//! Plays one app's sound in its place: louder than the 100% Windows stops
//! at, at an even level, on a device the app won't move to by itself, or on
//! more than one device at once.
//!
//! The app's channels are turned down to next to nothing (`QUIET`), its
//! sound is captured there with nothing lost (the samples are 32-bit floats),
//! brought back up and played by InputForge, about 45 ms later. The app isn't
//! touched in any other way, and its slider in Windows still works.

use super::dsp::{Frame, Level, Limiter, Stretch, amp};
use super::tap::{self, Came, RATE, Tap};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW};
use windows::core::{HSTRING, Interface, Result, w};

/// The volume of the app's channels while it's played here: 60 dB down.
pub const QUIET: f32 = 0.001;
/// After the volume changed, sound captured before it is still on its way.
const SETTLE: usize = RATE as usize / 20;

/// A device the app is to play on, and how much louder than the app's own
/// volume lets through (1.0 = as it is).
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub device: String,
    pub gain: f32,
}

/// The same, while it plays.
struct Line {
    device: String,
    gain: AtomicU32,
    /// The loudest sample since last asked.
    peak: AtomicU32,
    /// Not wanted any more: fades out.
    stop: AtomicBool,
    ready: AtomicBool,
    failed: AtomicBool,
}

/// What can be changed while it plays, and what it tells.
pub struct Knobs {
    lines: Mutex<Vec<Arc<Line>>>,
    /// `lines` has others than before.
    changed: AtomicBool,
    /// The app's own volume (its slider in Windows): the automatic level
    /// measures what the app played before it.
    own: AtomicU32,
    /// The automatic level's aim in LUFS; 0: off.
    target: AtomicU32,
    /// The app's channels may not be `QUIET` now: what comes in isn't used.
    pub hold: AtomicBool,
    stop: AtomicBool,
    failed: AtomicBool,
    /// The automatic level's change, dB.
    gain: AtomicU32,
}

fn f(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Relaxed))
}

pub struct Boost {
    pub knobs: Arc<Knobs>,
    /// The app's own device: the first of its places.
    pub home: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Boost {
    /// Starts playing the app of `pid` on `places`. Its channels must be
    /// `QUIET` before `hold` is let go.
    pub fn start(pid: u32, places: &[Place], own: f32, target: f32) -> Boost {
        let knobs = Arc::new(Knobs {
            lines: Mutex::default(),
            changed: AtomicBool::new(false),
            own: AtomicU32::new(own.to_bits()),
            target: AtomicU32::new(target.to_bits()),
            hold: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            gain: AtomicU32::new(0f32.to_bits()),
        });
        let mut boost = Boost { knobs: knobs.clone(), home: String::new(), thread: None };
        boost.set(places, own, target);
        boost.thread = std::thread::Builder::new()
            .name("app sound".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                if play(pid, &knobs).is_err() {
                    knobs.failed.store(true, Relaxed);
                }
            })
            .ok();
        boost
    }

    /// Devices that stay play on without a break; others come and go.
    pub fn set(&mut self, places: &[Place], own: f32, target: f32) {
        self.home = places.first().map(|p| p.device.clone()).unwrap_or_default();
        self.knobs.own.store(own.to_bits(), Relaxed);
        self.knobs.target.store(target.to_bits(), Relaxed);
        let mut lines = self.knobs.lines.lock().unwrap();
        lines.retain(|l| {
            let wanted = places.iter().any(|p| p.device == l.device);
            if !wanted {
                l.stop.store(true, Relaxed);
            }
            wanted
        });
        for p in places {
            match lines.iter().find(|l| l.device == p.device) {
                Some(l) => l.gain.store(p.gain.to_bits(), Relaxed),
                None => {
                    lines.push(Arc::new(Line {
                        device: p.device.clone(),
                        gain: AtomicU32::new(p.gain.to_bits()),
                        peak: AtomicU32::new(0f32.to_bits()),
                        stop: AtomicBool::new(false),
                        ready: AtomicBool::new(false),
                        failed: AtomicBool::new(false),
                    }));
                    self.knobs.changed.store(true, Relaxed);
                }
            }
        }
    }

    /// The automatic level's change now, in dB.
    pub fn gain_db(&self) -> f32 {
        f(&self.knobs.gain)
    }

    /// The loudest sample played on each device since the last call.
    pub fn peaks(&self) -> Vec<(String, f32)> {
        self.knobs.lines.lock().unwrap().iter().map(|l| (l.device.clone(), f32::from_bits(l.peak.swap(0f32.to_bits(), Relaxed)))).collect()
    }

    /// It can't be played at all, or not on its own device.
    pub fn failed(&self) -> bool {
        self.knobs.failed.load(Relaxed) || self.lines(|l| &l.failed).contains(&self.home)
    }

    /// The devices that didn't take the sound, and the ones that did.
    pub fn refused(&self) -> Vec<String> {
        self.lines(|l| &l.failed)
    }
    pub fn taken(&self) -> Vec<String> {
        let no = self.refused();
        self.lines(|l| &l.ready).into_iter().filter(|d| !no.contains(d)).collect()
    }

    fn lines(&self, is: fn(&Line) -> &AtomicBool) -> Vec<String> {
        self.knobs.lines.lock().unwrap().iter().filter(|l| is(l).load(Relaxed)).map(|l| l.device.clone()).collect()
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        self.knobs.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The speakers' side: small steps where the device allows them.
struct Out {
    client: IAudioClient,
    render: IAudioRenderClient,
    /// What has been heard so far, and its steps in a second.
    clock: IAudioClock,
    pace: u64,
    /// Frames given to it so far.
    given: u64,
    /// Set each time it took frames, `step` of them. The sound's own arrival
    /// sets the pace; this only tells how late the device is.
    ready: HANDLE,
    step: f64,
    size: u32,
    channels: usize,
    running: bool,
}

impl Out {
    fn open(device: &str) -> Result<Out> {
        unsafe {
            let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let dev = e.GetDevice(&HSTRING::from(device))?;
            let ready = CreateEventW(None, false, false, None)?;
            let (client, channels, step) = match Self::small_steps(&dev) {
                Some(x) => x,
                None => {
                    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &tap::format(), None)?;
                    let mut usual = 0i64;
                    client.GetDevicePeriod(Some(&mut usual), None)?;
                    (client, 2, usual as f64 * RATE as f64 / 1e7)
                }
            };
            client.SetEventHandle(ready)?;
            let clock: IAudioClock = client.GetService()?;
            let pace = clock.GetFrequency()?.max(1);
            Ok(Out { render: client.GetService()?, size: client.GetBufferSize()?, client, clock, pace, given: 0, ready, step, channels, running: false })
        }
    }

    /// The device's own format, with the shortest steps it offers.
    fn small_steps(dev: &IMMDevice) -> Option<(IAudioClient, usize, f64)> {
        unsafe {
            let client: IAudioClient3 = dev.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()?.cast().ok()?;
            let mix = client.GetMixFormat().ok()?;
            let m = *mix;
            let bits = m.wBitsPerSample;
            // Shared mixing is in floats; a rate of its own goes the usual way.
            let fits = m.nSamplesPerSec == RATE && bits == 32 && m.nChannels >= 2;
            let mut out = None;
            if fits {
                let (mut usual, mut unit, mut least, mut most) = (0, 0, 0, 0);
                if client.GetSharedModeEnginePeriod(mix, &mut usual, &mut unit, &mut least, &mut most).is_ok()
                    && client.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, least, mix, None).is_ok()
                {
                    out = client.cast().ok().map(|c| (c, m.nChannels as usize, least as f64));
                }
            }
            CoTaskMemFree(Some(mix as _));
            out
        }
    }

    /// Frames given to it and not played yet.
    fn waiting(&self) -> Result<u32> {
        unsafe { self.client.GetCurrentPadding() }
    }

    /// How many frames after it's given to the device one is heard, as far as
    /// the device tells.
    fn behind(&self) -> Option<f64> {
        let (mut heard, mut at, mut now, mut tick) = (0u64, 0u64, 0i64, 0i64);
        unsafe {
            self.clock.GetPosition(&mut heard, Some(&mut at)).ok()?;
            QueryPerformanceCounter(&mut now).ok()?;
            QueryPerformanceFrequency(&mut tick).ok()?;
        }
        if heard == 0 || at == 0 {
            return None;
        }
        let since = now as f64 / tick as f64 - at as f64 / 1e7;
        Some(self.given as f64 - (heard as f64 / self.pace as f64 + since) * RATE as f64)
    }

    fn put(&mut self, frames: &[Frame]) -> Result<()> {
        if frames.is_empty() {
            return Ok(());
        }
        self.given += frames.len() as u64;
        unsafe {
            let p = self.render.GetBuffer(frames.len() as u32)? as *mut f32;
            let out = std::slice::from_raw_parts_mut(p, frames.len() * self.channels);
            for (o, f) in out.chunks_exact_mut(self.channels).zip(frames) {
                o.fill(0.0);
                o[..2].copy_from_slice(f);
            }
            self.render.ReleaseBuffer(frames.len() as u32, 0)
        }
    }

    /// Empties it, with its clock at 0: that counts gaps in the sound too.
    fn again(&mut self) {
        self.run(false);
        unsafe {
            let _ = self.client.Reset();
        }
        self.given = 0;
    }

    fn run(&mut self, on: bool) {
        if on != self.running {
            self.running = on;
            unsafe {
                let _ = if on { self.client.Start() } else { self.client.Stop() };
            }
        }
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.ready);
        }
    }
}

/// Handed from the thread that opened it to the one that plays: both use COM
/// for many threads.
struct Opened(Out);
unsafe impl Send for Opened {}

/// The room for lateness: frames left when the next ones come, besides the
/// ones the device takes at a time. It grows when that wasn't enough.
const SPARE: std::ops::Range<f64> = 144.0..960.0;
/// Fading for a jump in time (5 ms).
const DIP: f32 = 1.0 / 240.0;
/// Devices this far apart (60 ms) aren't brought together: the nearer one
/// would be late for the picture.
const APART: f64 = RATE as f64 * 0.06;
/// Closer than this (1.5 ms) is together, and while one still finds its pace
/// (5 ms).
const NEAR: [f64; 2] = [72.0, 240.0];

/// The app on one device.
struct Voice {
    line: Arc<Line>,
    out: Out,
    stretch: Stretch,
    limiter: Limiter,
    volume: f32,
    silent: usize,
    /// What the device has no room for yet.
    queue: VecDeque<Frame>,
    spare: f64,
    /// Keeps that much there: the two clocks don't quite agree.
    speed: f64,
    /// Held back so the slower devices are heard at the same time: frames,
    /// how many there should be, and the fading while that changes.
    late: VecDeque<Frame>,
    want: usize,
    dip: f32,
    /// How many frames from here one is heard, apart from those: measured
    /// over a fifth of a second, not the first one after a start.
    sum: (f64, u32),
    seen: usize,
    calm: bool,
    behind: Option<f64>,
    /// How much of that is the device itself, and what tells it.
    own: Option<f64>,
    marks: Vec<f64>,
    block: Vec<Frame>,
}

impl Voice {
    fn new(line: Arc<Line>, out: Out) -> Voice {
        line.ready.store(true, Relaxed);
        Voice { line, out, stretch: Stretch::new(), limiter: Limiter::new(), volume: 0.0, silent: 0, queue: VecDeque::new(), spare: SPARE.start, speed: 1.0, late: VecDeque::new(), want: 0, dip: 1.0, sum: (0.0, 0), seen: 0, calm: false, behind: None, own: None, marks: Vec::new(), block: Vec::new() }
    }

    /// Faded out after it was told to stop.
    fn over(&self) -> bool {
        self.line.stop.load(Relaxed) && (self.volume < 0.001 || !self.out.running)
    }

    fn learns(&self) -> bool {
        self.own.is_none() && self.out.running
    }

    /// Called when the device has just taken frames: how far those are from
    /// being heard is how late it is itself.
    fn learn(&mut self) {
        let Some((behind, waiting)) = self.out.behind().zip(self.out.waiting().ok()) else { return };
        self.marks.push(behind - waiting as f64 - self.out.step);
        if self.marks.len() == 40 {
            // Not the first ones, while its clock gets going. This runs a
            // little after the device took them, never before: the later ones count.
            let last = &mut self.marks[16..];
            last.sort_by(f64::total_cmp);
            self.own = Some(last[last.len() * 3 / 4]);
        }
    }

    /// Plays `source`; the frames before `from` are silence.
    fn play(&mut self, source: &[Frame], from: usize, level: f32) -> Result<()> {
        let gain = if self.line.stop.load(Relaxed) { 0.0 } else { f(&self.line.gain) * level };
        let mut top = f(&self.line.peak);
        self.block.clear();
        for (i, x) in source.iter().enumerate() {
            // Moves to a new volume over about 10 ms: no clicks.
            self.volume = if i < from { 0.0 } else { self.volume + (gain - self.volume) * 0.002 };
            let y = self.limiter.run([x[0] * self.volume, x[1] * self.volume]);
            let p = y[0].abs().max(y[1].abs());
            top = top.max(p);
            self.silent = if p < 1e-6 { self.silent + 1 } else { 0 };
            self.stretch.push(y, self.speed, &mut self.block);
        }
        self.line.peak.store(top.to_bits(), Relaxed);
        hold_back(&mut self.block, &mut self.late, self.want, &mut self.dip);
        if self.silent > RATE as usize * 2 {
            self.out.run(false);
            return Ok(());
        }
        let mut waiting = self.out.waiting()? as usize;
        if !self.out.running || waiting == 0 {
            // The start, or it came too late for the last ones: some silence
            // first, so the next ones are in time.
            if self.out.running {
                self.spare = (self.spare * 1.5).min(SPARE.end);
            }
            self.out.again();
            self.queue.clear();
            self.queue.resize((self.out.step + self.spare) as usize, [0.0; 2]);
            waiting = 0;
            // A device that rested may be later or sooner than it was.
            self.own = None;
            self.marks.clear();
            (self.sum, self.seen, self.calm, self.speed) = ((0.0, 0), 0, false, 1.0);
        } else if let Some(x) = self.out.behind() {
            self.sum = (self.sum.0 + x + self.queue.len() as f64, self.sum.1 + 1);
        }
        self.seen += source.len();
        if self.seen > RATE as usize / 5 {
            if self.calm && self.sum.1 > 10 {
                let behind = self.sum.0 / self.sum.1 as f64;
                self.behind = Some(behind);
                // What is left when the next ones come, and what should be.
                let off = self.own.map_or(0.0, |own| behind - own - self.out.step - self.spare);
                self.speed = if off.abs() < 48.0 { 1.0 } else { 1.0 + (off / 48_000.0).clamp(-0.004, 0.004) };
            }
            (self.sum, self.seen, self.calm) = ((0.0, 0), 0, true);
        }
        self.queue.extend(self.block.drain(..));
        let now = self.queue.len().min(self.out.size as usize - waiting);
        self.block.extend(self.queue.drain(..now));
        self.out.put(&self.block)?;
        // It takes nothing any more: not later and later when it does again.
        if self.queue.len() > RATE as usize / 5 {
            self.queue.clear();
        }
        self.out.run(true);
        Ok(())
    }
}

/// Keeps `want` frames of the sound back in `late`: `block` leaves with as
/// many frames as it came with. A new `want` is reached in a short fade.
fn hold_back(block: &mut [Frame], late: &mut VecDeque<Frame>, want: usize, dip: &mut f32) {
    if late.is_empty() && want == 0 && *dip >= 1.0 {
        return;
    }
    for x in block {
        late.push_back(*x);
        let have = late.len() - 1;
        if have == want {
            *dip = (*dip + DIP).min(1.0);
        } else if *dip > 0.0 {
            *dip = (*dip - DIP).max(0.0);
        } else if have > want {
            late.drain(..have - want);
        } else {
            // Silence, while it fills.
            *x = [0.0; 2];
            continue;
        }
        let y = late.pop_front().unwrap_or_default();
        *x = [y[0] * *dip, y[1] * *dip];
    }
}

/// How long each device's sound is held back, from how late each one is by
/// itself (the app's own first), so they're all heard together. Differences
/// up to `least` are left alone.
fn together(behind: &[f64], now: &[usize], least: f64) -> Vec<usize> {
    let near = |x: f64| (x - behind[0]).abs() < APART;
    let last = behind.iter().copied().filter(|x| near(*x)).fold(f64::MIN, f64::max);
    behind
        .iter()
        .zip(now)
        .map(|(x, now)| {
            let want = if near(*x) { last - x } else { 0.0 };
            if (want - *now as f64).abs() < least && (want > 0.0 || *now == 0) { *now } else { want as usize }
        })
        .collect()
}

fn play(pid: u32, k: &Knobs) -> Result<()> {
    let task = unsafe {
        let mut i = 0;
        AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut i)
    };
    let r = play_loop(pid, k);
    if let Ok(t) = task {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(t);
        }
    }
    r
}

fn play_loop(pid: u32, k: &Knobs) -> Result<()> {
    let tap = Tap::open(pid)?;
    let mut voices: Vec<Voice> = Vec::new();
    // Opening a device takes a while: apart from here, so the others play on.
    let (tx, opened) = mpsc::channel::<(Arc<Line>, Option<Opened>)>();
    let (mut known, mut opening): (Vec<Arc<Line>>, usize) = (Vec::new(), 0);
    let mut level = Level::new(-20.0);
    let (mut skip, mut idle, mut checked) = (SETTLE, 0, 0usize);
    let (mut raw, mut source) = (Vec::<f32>::new(), Vec::<Frame>::new());
    while !k.stop.load(Relaxed) {
        if k.changed.swap(false, Relaxed) {
            let lines = k.lines.lock().unwrap().clone();
            known.retain(|x| lines.iter().any(|l| Arc::ptr_eq(l, x)));
            for l in lines {
                if !known.iter().any(|x| Arc::ptr_eq(&l, x)) {
                    known.push(l.clone());
                    opening += 1;
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        unsafe {
                            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                        }
                        let out = Out::open(&l.device).ok().map(Opened);
                        let _ = tx.send((l, out));
                    });
                }
            }
        }
        for (l, out) in opened.try_iter() {
            opening -= 1;
            match out {
                Some(o) => voices.push(Voice::new(l, o.0)),
                None => l.failed.store(true, Relaxed),
            }
        }
        if voices.is_empty() && opening == 0 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        raw.clear();
        source.clear();
        let came = loop {
            let learning: Vec<usize> = (0..voices.len()).filter(|i| voices[*i].learns()).collect();
            let others: Vec<HANDLE> = learning.iter().map(|i| voices[*i].out.ready).collect();
            match tap.wait(50, &others) {
                Came::Sound => break tap.take(&mut raw)?,
                Came::Other(i) => voices[learning[i]].learn(),
                Came::Nothing => break false,
            }
        };
        if !came {
            // The app plays nothing: after a while the devices may rest.
            idle += 1;
            if idle > 20 {
                voices.iter_mut().for_each(|v| v.out.run(false));
                voices.retain(|v| !v.over());
            }
            continue;
        }
        idle = 0;
        let target = f(&k.target);
        if target < 0.0 {
            level.target = target;
        }
        // Louder than the turned-down app can be: it isn't turned down.
        if k.hold.load(Relaxed) || raw.iter().any(|x| x.abs() > QUIET * 4.0) {
            skip = SETTLE;
        }
        let own = f(&k.own);
        let own = if own > 0.005 { own } else { 1.0 };
        let from = skip.min(raw.len() / 2);
        skip -= from;
        for (i, s) in raw.as_chunks::<2>().0.iter().enumerate() {
            if i < from {
                source.push([0.0; 2]);
                continue;
            }
            let x = [s[0] / QUIET, s[1] / QUIET];
            if target < 0.0 {
                level.hear([x[0] / own, x[1] / own]);
            }
            source.push(x);
        }
        let auto = if target < 0.0 { level.gain_db() } else { 0.0 };
        k.gain.store(auto.to_bits(), Relaxed);
        voices.retain_mut(|v| {
            let ok = v.play(&source, from, amp(auto)).is_ok();
            if !ok {
                v.line.failed.store(true, Relaxed);
            }
            ok && !v.over()
        });
        checked += source.len();
        if checked > RATE as usize / 5 {
            checked = 0;
            // The app's own device is the first of the lines.
            let own = k.lines.lock().unwrap().first().cloned();
            voices.sort_by_key(|v| own.as_ref().is_none_or(|o| !Arc::ptr_eq(o, &v.line)));
            // One that rests has nothing to be heard with the others.
            let mut on: Vec<&mut Voice> = voices.iter_mut().filter(|v| v.out.running).collect();
            let behind: Vec<f64> = on.iter().filter_map(|v| v.behind).collect();
            if !on.is_empty() && behind.len() == on.len() {
                let now: Vec<usize> = on.iter().map(|v| v.want).collect();
                let moving = on.iter().any(|v| (v.speed - 1.0).abs() > 0.0015);
                for (v, want) in on.iter_mut().zip(together(&behind, &now, NEAR[moving as usize])) {
                    v.want = want;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_heard_together() {
        // The slowest near the app's own sets the time; a far one is left out.
        assert_eq!(together(&[500.0], &[0], NEAR[0]), [0]);
        assert_eq!(together(&[500.0, 1400.0, 480.0], &[0, 0, 0], NEAR[0]), [900, 0, 920]);
        assert_eq!(together(&[500.0, 9000.0], &[0, 0], NEAR[0]), [0, 0]);
        // Close enough stays; alone again it isn't held back any more.
        assert_eq!(together(&[500.0, 1430.0], &[900, 0], NEAR[0]), [900, 0]);
        assert_eq!(together(&[500.0], &[900], NEAR[0]), [0]);
        assert_eq!(together(&[500.0], &[40], NEAR[0]), [0]);
        assert_eq!(together(&[500.0, 700.0], &[0, 0], NEAR[1]), [0, 0]);
    }

    #[test]
    fn holding_back_only_moves_the_sound() {
        let (mut late, mut dip, mut n) = (VecDeque::new(), 1.0, 0);
        let mut run = |want: usize, frames: usize| {
            let mut block: Vec<Frame> = (0..frames)
                .map(|_| {
                    n += 1;
                    [n as f32; 2]
                })
                .collect();
            for b in block.chunks_mut(480) {
                hold_back(b, &mut late, want, &mut dip);
            }
            (block, n)
        };
        let (a, _) = run(0, 960);
        assert_eq!(a[0][0], 1.0);
        // The same frames, 1000 later; back again; and never a jump in volume.
        let (b, n) = run(1000, 4800);
        assert_eq!(b.last().unwrap()[0], n as f32 - 1000.0);
        assert!(b.iter().any(|x| x[0] == 0.0));
        let (c, n) = run(0, 4800);
        assert_eq!((c.len(), c.last().unwrap()[0]), (4800, n as f32));
    }
}
