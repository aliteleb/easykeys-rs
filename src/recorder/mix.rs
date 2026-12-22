//! From captured sound to files: the computer and the microphone mixed (or a
//! file for each), in the format picked, and made small and plain for speech.

use super::capture::RATE;
use super::files::{Decoder, Encoder, Spec};
use super::movie::Movie;
use super::screen::{Kind, Packet, Quality};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// What to record.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Computer,
    Both,
    Mic,
}

impl What {
    pub fn computer(self) -> bool {
        self != What::Mic
    }
    pub fn mic(self) -> bool {
        self != What::Computer
    }
}

/// How to save it.
#[derive(Clone, PartialEq, Debug)]
pub struct Save {
    pub what: What,
    /// The computer and the microphone in a file each.
    pub split: bool,
    /// Index in `FORMATS`.
    pub format: usize,
    /// Index in `KBPS`, for MP3 and M4A.
    pub quality: usize,
    pub folder: PathBuf,
    /// The screen too, this way.
    pub screen: Option<Quality>,
    /// With the screen: the sound inside the video, in a file of its own
    /// (as the settings above say), or both.
    pub inside: bool,
    pub own: bool,
}

impl Save {
    /// The sound inside a video, in thousand bits a second: a light video
    /// shouldn't be mostly sound.
    pub fn sound_kbps(&self) -> u32 {
        if self.screen.is_some_and(|q| q.level == 0) { 96 } else { 160 }
    }
}

/// The formats, in the order of the page: ending, and whether it's the
/// small, one-channel kind that speech-to-text tools want.
pub const FORMATS: [(&str, bool); 6] = [("mp3", false), ("m4a", false), ("flac", false), ("wav", false), ("mp3", true), ("wav", true)];
pub const KBPS: [u32; 3] = [128, 192, 320];
/// Speech-to-text works on 16,000 samples a second, one channel.
const SPEECH_RATE: u32 = 16_000;
const SPEECH_KBPS: u32 = 32;

fn spec(s: &Save, mono: bool) -> Spec {
    let (ext, speech) = FORMATS[s.format.min(FORMATS.len() - 1)];
    if speech {
        return Spec { ext, rate: SPEECH_RATE, ch: 1, kbps: SPEECH_KBPS };
    }
    let kbps = KBPS[s.quality.min(2)];
    // One voice needs one channel, and half the bits.
    if mono { Spec { ext, rate: RATE, ch: 1, kbps: kbps / 2 } } else { Spec { ext, rate: RATE, ch: 2, kbps } }
}

/// 48,000 to 16,000 samples a second, one channel, with what's too high to
/// fit taken out first (it would come back as noise).
struct Down {
    taps: Vec<f32>,
    /// The last samples, for the filter to look back on.
    past: Vec<f32>,
    skip: usize,
}

impl Down {
    fn new() -> Down {
        const N: usize = 95;
        // A windowed sinc, passing up to 7.4 kHz.
        let cut = 7400.0 / RATE as f32;
        let mid = (N - 1) as f32 / 2.0;
        let mut taps: Vec<f32> = (0..N)
            .map(|i| {
                let x = i as f32 - mid;
                let sinc = if x == 0.0 { 2.0 * cut } else { (2.0 * std::f32::consts::PI * cut * x).sin() / (std::f32::consts::PI * x) };
                let w = 0.42 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (N - 1) as f32).cos() + 0.08 * (4.0 * std::f32::consts::PI * i as f32 / (N - 1) as f32).cos();
                sinc * w
            })
            .collect();
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        Down { past: vec![0.0; N - 1], taps, skip: 0 }
    }

    fn run(&mut self, mono: impl Iterator<Item = f32>) -> Vec<i16> {
        let n = self.taps.len();
        self.past.extend(mono);
        let mut out = Vec::with_capacity(self.past.len() / 3 + 1);
        let mut i = self.skip;
        while i + n <= self.past.len() {
            let v: f32 = self.past[i..i + n].iter().zip(&self.taps).map(|(a, b)| a * b).sum();
            out.push(v.round().clamp(-32768.0, 32767.0) as i16);
            i += 3;
        }
        // `i` is where the next one starts; keep what it needs.
        let keep = (self.past.len() + 1).saturating_sub(n).min(i);
        self.past.drain(..keep);
        self.skip = i - keep;
        out
    }
}

/// Two sounds together can be too loud: above 80% it bends instead of cutting off.
fn soft(v: f32) -> i16 {
    const T: f32 = 26214.0;
    const ROOM: f32 = 32767.0 - T;
    let a = v.abs();
    let a = if a <= T { a } else { T + ROOM * ((a - T) / ROOM).tanh() };
    (a * v.signum()) as i16
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Computer,
    Mic,
    Mixed,
}

struct Out {
    part: Part,
    path: PathBuf,
    enc: Encoder,
    down: Option<Down>,
}

/// The file (or two) being written.
pub struct Files {
    out: Vec<Out>,
    movie: Option<(PathBuf, Movie)>,
    pub frames: u64,
}

/// The computer and the microphone together, two channels.
fn mixed<'a>(pc: Option<&'a [i16]>, mic: Option<&[i16]>, frames: usize) -> Cow<'a, [i16]> {
    match (pc, mic) {
        (Some(p), None) => Cow::Borrowed(p),
        (None, None) => Cow::Owned(vec![0; frames * 2]),
        (pc, Some(m)) => Cow::Owned((0..frames * 2).map(|i| soft(pc.map_or(0.0, |p| p[i] as f32) + m[i / 2] as f32)).collect()),
    }
}

/// `name` in `folder`, with a number after it if it's taken.
pub fn free_path(folder: &Path, name: &str, ext: &str) -> PathBuf {
    let mut p = folder.join(format!("{name}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = folder.join(format!("{name} ({n}).{ext}"));
        n += 1;
    }
    p
}

impl Files {
    /// `names`: added to the file names when there are two (computer, mic).
    /// `kind`: what the pictures are, when the screen is recorded.
    pub fn create(s: &Save, name: &str, names: (&str, &str), kind: Option<&Kind>) -> Result<Files, String> {
        std::fs::create_dir_all(&s.folder).map_err(|e| e.to_string())?;
        let movie = match kind {
            Some(k) => {
                let path = free_path(&s.folder, name, "mp4");
                match Movie::new(&path, k, s.inside.then(|| s.sound_kbps())) {
                    Ok(m) => Some((path, m)),
                    Err(e) => {
                        let _ = std::fs::remove_file(&path);
                        return Err(e);
                    }
                }
            }
            None => None,
        };
        let parts: &[Part] = match s.what {
            _ if movie.is_some() && !s.own => &[],
            What::Computer => &[Part::Computer],
            What::Mic => &[Part::Mic],
            What::Both if s.split => &[Part::Computer, Part::Mic],
            What::Both => &[Part::Mixed],
        };
        let mut out: Vec<Out> = Vec::new();
        for part in parts {
            let sp = spec(s, *part == Part::Mic);
            let name = match part {
                Part::Computer if parts.len() > 1 => format!("{name} - {}", names.0),
                Part::Mic if parts.len() > 1 => format!("{name} - {}", names.1),
                _ => name.to_string(),
            };
            let path = free_path(&s.folder, &name, sp.ext);
            match Encoder::new(&path, sp) {
                Ok(enc) => out.push(Out { part: *part, path, enc, down: (sp.rate != RATE).then(Down::new) }),
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    for o in out {
                        drop(o.enc);
                        let _ = std::fs::remove_file(&o.path);
                    }
                    if let Some((path, m)) = movie {
                        drop(m);
                        let _ = std::fs::remove_file(path);
                    }
                    return Err(e);
                }
            }
        }
        Ok(Files { out, movie, frames: 0 })
    }

    /// Adds a picture of the screen, `at` frames after the start.
    pub fn picture(&mut self, p: &Packet, at: u64) -> Result<(), String> {
        match &mut self.movie {
            Some((_, m)) => m.picture(p, at),
            None => Ok(()),
        }
    }

    /// Adds `frames` of sound; `None` is silence. `pc` has two channels, `mic` one.
    pub fn push(&mut self, pc: Option<&[i16]>, mic: Option<&[i16]>, frames: usize) -> Result<(), String> {
        self.frames += frames as u64;
        if let Some((_, m)) = &mut self.movie
            && m.has_sound()
        {
            m.sound(&mixed(pc, mic, frames))?;
        }
        for o in &mut self.out {
            let left = |i: usize| pc.map_or(0.0, |p| p[i * 2] as f32);
            let right = |i: usize| pc.map_or(0.0, |p| p[i * 2 + 1] as f32);
            let voice = |i: usize| mic.map_or(0.0, |m| m[i] as f32);
            let one = |i: usize| match o.part {
                Part::Computer => (left(i) + right(i)) / 2.0,
                Part::Mic => voice(i),
                Part::Mixed => soft((left(i) + right(i)) / 2.0 + voice(i)) as f32,
            };
            if let Some(d) = &mut o.down {
                let v = d.run((0..frames).map(one));
                o.enc.write(&v)?;
                continue;
            }
            match (o.part, pc, mic) {
                (Part::Computer, Some(p), _) => o.enc.write(p)?,
                (Part::Mic, _, Some(m)) => o.enc.write(m)?,
                (Part::Mic, _, None) => o.enc.write(&vec![0; frames])?,
                (Part::Mixed, ..) => o.enc.write(&mixed(pc, mic, frames))?,
                _ => o.enc.write(&vec![0; frames * 2])?,
            }
        }
        Ok(())
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.movie.iter().map(|m| m.0.clone()).chain(self.out.iter().map(|o| o.path.clone())).collect()
    }

    /// Closes the files and says where they are, the video first.
    pub fn finish(self) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::new();
        let mut problem = None;
        if let Some((path, m)) = self.movie {
            match m.finish(self.frames) {
                Ok(()) => paths.push(path),
                Err(e) => problem = Some(e),
            }
        }
        for o in self.out {
            match o.enc.finish() {
                Ok(()) => paths.push(o.path),
                Err(e) => problem = Some(e),
            }
        }
        match problem {
            Some(e) => Err(e),
            None => Ok(paths),
        }
    }
}

// ---------------------------------------------------------------- the last minutes

/// A second of sound in memory. `None`: silent the whole time, which costs nothing.
#[derive(Clone)]
pub struct Second {
    pub pc: Option<std::sync::Arc<[i16]>>,
    pub mic: Option<std::sync::Arc<[i16]>>,
    pub frames: usize,
}

/// The last minutes, in memory only.
pub struct Ring {
    pub secs: usize,
    pub what: What,
    full: std::collections::VecDeque<Second>,
    pc: Vec<i16>,
    mic: Vec<i16>,
}

fn pack(v: &[i16]) -> Option<std::sync::Arc<[i16]>> {
    v.iter().any(|s| *s != 0).then(|| v.into())
}

impl Ring {
    pub fn new(secs: usize, what: What) -> Ring {
        Ring { secs, what, full: Default::default(), pc: Vec::new(), mic: Vec::new() }
    }

    fn waiting(&self) -> usize {
        if self.what.computer() { self.pc.len() / 2 } else { self.mic.len() }
    }

    pub fn push(&mut self, pc: Option<&[i16]>, mic: Option<&[i16]>, frames: usize) {
        let second = RATE as usize;
        let mut from = 0;
        while from < frames {
            let n = (second - self.waiting()).min(frames - from);
            if self.what.computer() {
                match pc {
                    Some(p) => self.pc.extend_from_slice(&p[from * 2..(from + n) * 2]),
                    None => self.pc.resize(self.pc.len() + n * 2, 0),
                }
            }
            if self.what.mic() {
                match mic {
                    Some(m) => self.mic.extend_from_slice(&m[from..from + n]),
                    None => self.mic.resize(self.mic.len() + n, 0),
                }
            }
            from += n;
            if self.waiting() == second {
                self.full.push_back(Second { pc: pack(&self.pc), mic: pack(&self.mic), frames: second });
                self.pc.clear();
                self.mic.clear();
                while self.full.len() > self.secs {
                    self.full.pop_front();
                }
            }
        }
    }

    /// What it holds now: `secs` seconds and the one that has begun. It keeps going.
    pub fn copy(&self) -> Vec<Second> {
        let frames = self.waiting();
        let mut v: Vec<Second> = self.full.iter().cloned().collect();
        if frames > 0 {
            v.push(Second { pc: pack(&self.pc), mic: pack(&self.mic), frames });
        }
        v
    }

    pub fn held(&self) -> usize {
        self.full.len()
    }

    /// How much memory it takes now.
    pub fn bytes(&self) -> usize {
        let one = |v: &Option<std::sync::Arc<[i16]>>| v.as_ref().map_or(0, |v| v.len() * 2);
        self.full.iter().map(|s| one(&s.pc) + one(&s.mic)).sum()
    }
}

/// The pictures of the last minutes, packed, in memory only.
#[derive(Default)]
pub struct Reel {
    list: std::collections::VecDeque<Packet>,
    pub bytes: usize,
}

impl Reel {
    /// Adds a picture and lets go of those before `from`, up to a whole one:
    /// what's kept always starts with a picture that shows by itself.
    pub fn push(&mut self, p: Packet, from: u64) {
        // Another size or quality: the older ones can't be in one file with it.
        if self.list.back().is_some_and(|l| !std::sync::Arc::ptr_eq(&l.kind, &p.kind) && l.kind != p.kind) {
            self.clear();
        }
        if self.list.is_empty() && !p.key {
            return;
        }
        self.bytes += p.data.len();
        self.list.push_back(p);
        while let Some(next) = self.list.iter().skip(1).position(|p| p.key).map(|i| i + 1).filter(|i| self.list[*i].at <= from) {
            for p in self.list.drain(..next) {
                self.bytes -= p.data.len();
            }
        }
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.bytes = 0;
    }

    pub fn copy(&self) -> Vec<Packet> {
        self.list.iter().cloned().collect()
    }
}

/// Saves what `Ring::copy` and `Reel::copy` gave; the sound starts at frame
/// `at` of the timeline.
pub fn save(seconds: &[Second], at: u64, reel: &[Packet], s: &Save, name: &str, names: (&str, &str)) -> Result<(Vec<PathBuf>, u64), String> {
    // With pictures it starts at the first whole one (what's before it can't be shown).
    let first = reel.iter().position(|p| p.key && p.at >= at).or_else(|| reel.iter().rposition(|p| p.key));
    let reel = first.map_or(&[][..], |i| &reel[i..]);
    let start = reel.first().map_or(at, |p| p.at);
    let mut f = Files::create(s, name, names, reel.first().map(|p| &*p.kind))?;
    let mut go = || -> Result<(), String> {
        let mut pictures = reel.iter().peekable();
        let mut skip = start.saturating_sub(at) as usize;
        if at > start {
            f.push(None, None, (at - start) as usize)?;
        }
        for x in seconds {
            let from = skip.min(x.frames);
            skip -= from;
            if from < x.frames {
                f.push(x.pc.as_deref().map(|p| &p[from * 2..]), x.mic.as_deref().map(|m| &m[from..]), x.frames - from)?;
            }
            // Side by side with the sound, as a player reads them.
            while let Some(p) = pictures.next_if(|p| p.at - start < f.frames) {
                f.picture(p, p.at - start)?;
            }
        }
        Ok(())
    };
    let r = go();
    let (paths, frames) = (f.paths(), f.frames);
    let done = r.and(f.finish()).map(|p| (p, frames));
    if done.is_err() {
        paths.iter().for_each(|p| {
            let _ = std::fs::remove_file(p);
        });
    }
    done
}

/// The sound of a video as a file of its own, in the format picked.
pub fn sound_of(video: &Path, name: &str, s: &Save) -> Result<PathBuf, String> {
    let mut d = Decoder::open_as(video, RATE, 2)?;
    let s = Save { what: What::Computer, split: false, screen: None, ..s.clone() };
    let mut f = Files::create(&s, name, ("", ""), None)?;
    let path = f.paths().remove(0);
    let mut go = || -> Result<(), String> {
        while let Some((_, v)) = d.next()? {
            f.push(Some(&v), None, v.len() / 2)?;
        }
        Ok(())
    };
    let r = go();
    let done = r.and(f.finish().map(|_| ()));
    if let Err(e) = done {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::super::files::{cut, duration, peaks};
    use super::*;

    fn tone(hz: f32, secs: f32, ch: usize, amp: f32) -> Vec<i16> {
        (0..(secs * RATE as f32) as usize).flat_map(|i| std::iter::repeat_n(((i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * amp) as i16, ch)).collect()
    }

    fn read(p: &Path) -> (Vec<i16>, u32, u16) {
        let mut d = Decoder::open(p).unwrap();
        let mut v = Vec::new();
        while let Some((_, x)) = d.next().unwrap() {
            v.extend(x);
        }
        (v, d.rate, d.ch)
    }

    /// How much of the sound is at `hz`, 0..32768.
    fn at(v: &[i16], ch: u16, rate: u32, hz: f32) -> f32 {
        let (mut a, mut b) = (0f64, 0f64);
        let n = v.len() / ch as usize;
        for i in 0..n {
            let t = i as f64 * hz as f64 * std::f64::consts::TAU / rate as f64;
            let s = v[i * ch as usize] as f64;
            a += s * t.sin();
            b += s * t.cos();
        }
        ((a * a + b * b).sqrt() * 2.0 / n as f64) as f32
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("inputforge-rec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn every_format_keeps_the_sound() {
        let dir = folder("formats");
        let (pc, mic) = (tone(440.0, 5.0, 2, 8000.0), tone(1000.0, 5.0, 1, 6000.0));
        for format in 0..FORMATS.len() {
            for (what, split) in [(What::Computer, false), (What::Both, false), (What::Both, true), (What::Mic, false)] {
                let s = Save { what, split, format, quality: 1, folder: dir.clone(), screen: None, inside: true, own: true };
                let mut f = Files::create(&s, "t", ("pc", "mic"), None).unwrap_or_else(|e| panic!("{:?} {what:?}: {e}", FORMATS[format]));
                // In uneven pieces, as they come in.
                let mut i = 0;
                for n in [777, 4800, 1, 12_345].iter().cycle() {
                    let n = (*n).min(5 * RATE as usize - i);
                    if n == 0 {
                        break;
                    }
                    f.push(what.computer().then(|| &pc[i * 2..(i + n) * 2]), what.mic().then(|| &mic[i..i + n]), n).unwrap();
                    i += n;
                }
                let paths = f.finish().unwrap();
                assert_eq!(paths.len(), if split { 2 } else { 1 });
                for (k, p) in paths.iter().enumerate() {
                    let (v, rate, ch) = read(p);
                    let secs = v.len() as f32 / ch as f32 / rate as f32;
                    assert!((secs - 5.0).abs() < 0.15, "{p:?} {secs}");
                    assert!((duration(p).unwrap() - 5.0).abs() < 0.15, "{p:?} {:?}", duration(p));
                    if FORMATS[format].1 {
                        assert_eq!((rate, ch), (16_000, 1), "{p:?}");
                    }
                    let (a, b) = (at(&v, ch, rate, 440.0), at(&v, ch, rate, 1000.0));
                    let has_pc = what.computer() && (!split || k == 0);
                    let has_mic = what.mic() && (!split || k == 1);
                    assert!(if has_pc { (a - 8000.0).abs() < 800.0 } else { a < 100.0 }, "{p:?} 440 Hz: {a}");
                    assert!(if has_mic { (b - 6000.0).abs() < 600.0 } else { b < 100.0 }, "{p:?} 1000 Hz: {b}");
                    println!("{:<14} {what:?} split={split} {rate} Hz {ch} ch {:>8} bytes {secs:.3} s", p.file_name().unwrap().to_string_lossy(), std::fs::metadata(p).unwrap().len());
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn speech_has_no_ghosts() {
        // 12 kHz doesn't fit in 16,000 samples a second: gone, not turned into 4 kHz.
        let mut d = Down::new();
        let hi = tone(12_000.0, 1.0, 1, 10_000.0);
        let v = d.run(hi.iter().map(|s| *s as f32));
        assert!((v.len() as i32 - 16_000).abs() < 40, "{}", v.len());
        // (Past the first moment: a tone that starts at once is a click.)
        assert!(v[100..].iter().map(|s| s.unsigned_abs()).max().unwrap() < 60);
        // In pieces or at once: the same.
        let lo = tone(300.0, 1.0, 1, 10_000.0);
        let whole = Down::new().run(lo.iter().map(|s| *s as f32));
        let mut d = Down::new();
        let mut parts = Vec::new();
        for c in lo.chunks(701) {
            parts.extend(d.run(c.iter().map(|s| *s as f32)));
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn the_ring_keeps_the_last_seconds() {
        let mut r = Ring::new(3, What::Both);
        // Second k holds the value k.
        for k in 1..=5i16 {
            for _ in 0..100 {
                r.push(Some(&[k; 960]), Some(&[k; 480]), 480);
            }
        }
        r.push(Some(&[9; 960]), None, 480);
        let v = r.copy();
        assert_eq!(v.iter().map(|s| s.frames).collect::<Vec<_>>(), [48_000, 48_000, 48_000, 480]);
        assert_eq!(v[0].pc.as_ref().unwrap()[0], 3);
        assert!(v[3].mic.is_none());
        // It wasn't emptied.
        assert_eq!(r.held(), 3);
        // Silence takes no memory.
        let mut r = Ring::new(3, What::Computer);
        r.push(None, None, 48_000 * 4);
        assert_eq!(r.held(), 3);
        assert!(r.copy().iter().all(|s| s.pc.is_none()));
    }

    #[test]
    fn cutting_keeps_the_part() {
        let dir = folder("cut");
        // 4 s at 440 Hz, then 4 s at 1000 Hz.
        let mut pc = tone(440.0, 4.0, 2, 8000.0);
        pc.extend(tone(1000.0, 4.0, 2, 8000.0));
        for format in 0..FORMATS.len() {
            let s = Save { what: What::Computer, split: false, format, quality: 1, folder: dir.clone(), screen: None, inside: true, own: true };
            let mut f = Files::create(&s, "c", ("", ""), None).unwrap();
            f.push(Some(&pc), None, 8 * RATE as usize).unwrap();
            let p = f.finish().unwrap().remove(0);
            let q = free_path(&dir, "part", FORMATS[format].0);
            cut(&p, &q, 5.0, 7.0).unwrap();
            let (v, rate, ch) = read(&q);
            let secs = v.len() as f32 / ch as f32 / rate as f32;
            assert!((secs - 2.0).abs() < 0.15, "{q:?} {secs}");
            assert!(at(&v, ch, rate, 1000.0) > 7000.0 && at(&v, ch, rate, 440.0) < 200.0, "{q:?}");
            let w = peaks(&p, 100, &|| false).unwrap();
            // The last one can hold the few samples an encoder adds.
            assert!(w[..98].iter().all(|x| *x > 0.2 && *x < 0.4), "{w:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_reel_starts_with_a_whole_picture() {
        let kind = std::sync::Arc::new(Kind { w: 64, h: 64, fps: 10, kbps: 100, header: vec![] });
        let mut r = Reel::default();
        for i in 0..100u64 {
            r.push(Packet { at: i * 4800, key: i % 10 == 0, data: vec![0; 10].into(), kind: kind.clone() }, (i * 4800).saturating_sub(3 * RATE as u64));
        }
        let v = r.copy();
        // The last 3 s are in, from the whole picture right before them.
        assert_eq!((v[0].at / 4800, v[0].key, v.len()), (60, true, 40));
        assert_eq!(r.bytes, 400);
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = folder("names");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), b"").unwrap();
        assert_eq!(free_path(&dir, "a", "mp3"), dir.join("a (2).mp3"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
