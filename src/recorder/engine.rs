//! The thread that listens: feeds the recording being made and the last
//! minutes kept in memory. It holds no device open when neither is on.

use super::capture::{Clock, RATE, Source, playing_level};
use super::files;
use super::mix::{Files, Reel, Ring, Save, What, save};
use super::screen::{self, Out, Packet, Quality, Screen};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

pub enum Cmd {
    Start(Save, String),
    /// Ends the recording; the sender hears when its file is closed.
    Stop(Option<Sender<()>>),
    /// Saves the last minutes; the recording and the memory go on.
    SaveLast(Save, String),
    /// Keeps this many seconds in memory, with the screen or without; or nothing.
    Keep(Option<(usize, What, Option<Kept>)>),
}

/// How the screen is kept in the last minutes.
#[derive(Clone, Copy)]
pub struct Kept {
    pub quality: Quality,
    /// Fewer pictures (`CALM`) while no game or full screen is in front.
    pub calm: bool,
}

/// Pictures a second of a desktop: enough to follow it, at a quarter of the
/// work 60 take.
pub const CALM: u32 = 15;

/// What happened, for the user.
#[derive(Debug)]
pub enum Note {
    Started { mic_missing: bool, screen: bool },
    Saved { paths: Vec<PathBuf>, secs: f64, last: bool },
    /// The screen can't be recorded; the sound goes on.
    NoScreen(String),
    /// The last minutes were silent.
    Silent,
    Failed(String),
}

static RECORDING: AtomicBool = AtomicBool::new(false);
static KEEPING: AtomicBool = AtomicBool::new(false);
static FRAMES: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU32 = AtomicU32::new(0);
static HELD_BYTES: AtomicU64 = AtomicU64::new(0);
static SCREEN: AtomicBool = AtomicBool::new(false);
static KEEPS_SCREEN: AtomicBool = AtomicBool::new(false);
static PC: AtomicU32 = AtomicU32::new(0);
static MIC: AtomicU32 = AtomicU32::new(0);
/// The files being written now, which the list leaves out.
static WRITING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// What it's doing right now.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub recording: bool,
    pub secs: f64,
    pub keeping: bool,
    /// Seconds in memory, and how much they take.
    pub held: u32,
    pub held_mb: f32,
    /// The recording has the screen in it.
    pub screen: bool,
    /// The last minutes have it.
    pub keeps_screen: bool,
}

pub fn state() -> State {
    State { recording: RECORDING.load(Relaxed), secs: FRAMES.load(Relaxed) as f64 / RATE as f64, keeping: KEEPING.load(Relaxed), held: HELD.load(Relaxed), held_mb: HELD_BYTES.load(Relaxed) as f32 / 1_048_576.0, screen: SCREEN.load(Relaxed), keeps_screen: KEEPS_SCREEN.load(Relaxed) }
}

/// The loudest the computer and the microphone were since this was last
/// asked, 0..1.
pub fn levels() -> (f32, f32) {
    (f32::from_bits(PC.swap(0, Relaxed)), f32::from_bits(MIC.swap(0, Relaxed)))
}

pub fn is_writing(p: &std::path::Path) -> bool {
    WRITING.lock().unwrap().iter().any(|w| w == p)
}

fn louder(a: &AtomicU32, v: f32) {
    if v > f32::from_bits(a.load(Relaxed)) {
        a.store(v.to_bits(), Relaxed);
    }
}

/// Starts the thread; orders go in the sender, `report` hears what came of them.
pub fn start(report: fn(Note)) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("sound recorder".into()).spawn(move || run(rx, report));
    tx
}

/// Reads this far behind now, so both devices have delivered.
const BEHIND: u64 = RATE as u64 / 5;

enum Piece {
    Sound(Option<Vec<i16>>, Option<Vec<i16>>, usize),
    /// A picture, and how many frames after the start it was there.
    Picture(Packet, u64),
    /// There won't be any.
    NoScreen,
    End(Option<Sender<()>>),
}

/// A recording being made; its file is written on a thread of its own.
struct Rec {
    what: What,
    screen: Option<(Quality, isize)>,
    /// A whole picture has come: the ones after it can follow.
    rolling: bool,
    /// Time the PC slept, which isn't in the file.
    slept: u64,
    tx: Sender<Piece>,
    from: u64,
    until: Option<u64>,
    done: Option<Sender<()>>,
}

const NAMES: (&str, &str) = ("computer", "mic");

fn writer(s: Save, name: String, rx: Receiver<Piece>, report: fn(Note)) {
    // With the screen, the file is made once the first picture says what it
    // is; the sound until then waits here.
    let mut early = Vec::new();
    let mut first = None;
    if s.screen.is_some() {
        for p in &rx {
            let sound = matches!(p, Piece::Sound(..));
            if sound {
                early.push(p);
            } else {
                first = Some(p);
                break;
            }
        }
    }
    let kind = match &first {
        Some(Piece::Picture(p, _)) => Some(p.kind.clone()),
        _ => None,
    };
    let mut f = match Files::create(&s, &name, NAMES, kind.as_deref()) {
        Ok(f) => f,
        // The engine sees that nobody listens any more, and stops.
        Err(e) => return report(Note::Failed(e)),
    };
    let paths = f.paths();
    WRITING.lock().unwrap().extend(paths.iter().cloned());
    let mut problem = None;
    let mut done = None;
    for p in early.into_iter().chain(first).chain(&rx) {
        let r = match p {
            Piece::Sound(pc, mic, n) => f.push(pc.as_deref(), mic.as_deref(), n),
            Piece::Picture(p, at) => f.picture(&p, at),
            Piece::NoScreen => Ok(()),
            Piece::End(d) => {
                done = d;
                break;
            }
        };
        if let Err(e) = r {
            problem = Some(e);
            break;
        }
    }
    let secs = f.frames as f64 / RATE as f64;
    let closed = f.finish();
    WRITING.lock().unwrap().retain(|w| !paths.contains(w));
    match (problem, closed) {
        (None, Ok(paths)) => report(Note::Saved { paths, secs, last: false }),
        (Some(e), _) | (None, Err(e)) => report(Note::Failed(e)),
    }
    if let Some(d) = done {
        let _ = d.send(());
    }
}

/// With only the last minutes on, and nobody at the PC and nothing to hear
/// for this long, the devices are let go: Windows won't sleep while one is open.
const AWAY: Duration = Duration::from_secs(300);

/// How often to look whether a game or a full screen is in front.
const LOOK: Duration = Duration::from_millis(500);

fn since_input() -> Duration {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut i).as_bool() {
            return Duration::ZERO;
        }
        Duration::from_millis(GetTickCount().wrapping_sub(i.dwTime) as u64)
    }
}

fn run(rx: Receiver<Cmd>, report: fn(Note)) {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut task = 0;
        let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Audio"), &mut task);
    }
    let clock = Clock::new();
    let (mut pc, mut mic): (Option<Source>, Option<Source>) = (None, None);
    let mut ring: Option<Ring> = None;
    let mut rec: Option<Rec> = None;
    // The screen being captured, where its pictures come out, and the last
    // minutes of them (`keep_screen`: how, when they're kept).
    let mut screen: Option<(Screen, Receiver<Out>)> = None;
    let mut keep_screen: Option<Kept> = None;
    // A game or a full screen is in front, and when that was looked at.
    let mut lively = (true, Instant::now() - LOOK);
    // The seconds asked for.
    let mut asked = 0;
    let mut reel = Reel::default();
    // It couldn't be captured: tried again after a while.
    let mut no_screen: Option<Instant> = None;
    // Saving the last minutes, once everything up to this frame is in.
    let mut saves: Vec<(u64, Save, String)> = Vec::new();
    // The next frame to read, and when something was last heard.
    let mut at = clock.now();
    let mut heard = Instant::now();
    let mut away = false;
    loop {
        let idle = ring.is_none() && rec.is_none();
        if idle {
            // Let go before the wait, which lasts until the next order: a screen
            // left open goes on sending pictures that nobody takes, and fills
            // the memory for as long as the app runs.
            (pc, mic, screen) = (None, None, None);
        }
        let wait = Duration::from_millis(if away { 500 } else { 15 });
        let cmd = if idle {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            }
        } else {
            match rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        };
        let now = clock.now();
        let mut started = false;
        match cmd {
            Some(Cmd::Start(s, name)) if rec.is_none() => {
                let (tx, prx) = channel();
                let on = s.screen.map(|q| (q, screen::under_pointer()));
                rec = Some(Rec { what: s.what, screen: on, rolling: false, slept: 0, tx, from: now, until: None, done: None });
                SCREEN.store(on.is_some(), Relaxed);
                no_screen = None;
                if let Some((s, _)) = &screen {
                    s.whole_picture();
                }
                let _ = std::thread::Builder::new().name("recording file".into()).spawn(move || writer(s, name, prx, report));
                FRAMES.store(0, Relaxed);
                RECORDING.store(true, Relaxed);
                started = true;
            }
            Some(Cmd::Stop(done)) => match &mut rec {
                Some(r) => {
                    r.until.get_or_insert(now);
                    r.done = done.or(r.done.take());
                }
                None => {
                    if let Some(d) = done {
                        let _ = d.send(());
                    }
                }
            },
            Some(Cmd::SaveLast(s, name)) => saves.push((now, s, name)),
            Some(Cmd::Keep(k)) => {
                keep_screen = k.and_then(|k| k.2);
                asked = k.map_or(0, |k| k.0);
                KEEPS_SCREEN.store(keep_screen.is_some(), Relaxed);
                if keep_screen.is_none() {
                    reel.clear();
                }
                // With the screen, what's saved starts at a whole picture: a bit
                // more is kept, so it's never less than asked for.
                let k = k.map(|(secs, what, q)| (secs + if q.is_some() { screen::KEY_EVERY.as_secs() as usize } else { 0 }, what, q));
                match (k, &mut ring) {
                    (None, r) => *r = None,
                    // Only longer or shorter: what's in memory stays.
                    (Some((secs, what, _)), Some(r)) if r.what == what => r.secs = secs,
                    (Some((secs, what, _)), r) => *r = Some(Ring::new(secs, what)),
                }
            }
            _ => {}
        }
        KEEPING.store(ring.is_some(), Relaxed);
        if idle {
            at = now;
            heard = Instant::now();
        }

        // Nobody here: let the devices go, and look now and then.
        away = rec.is_none() && ring.is_some() && heard.elapsed() > AWAY && since_input() > AWAY && {
            let sound = away && playing_level() > 0.0;
            if sound {
                heard = Instant::now();
            }
            !sound
        };

        // Open what's needed, close what isn't.
        let need = |w: fn(What) -> bool| !away && (rec.as_ref().is_some_and(|r| w(r.what)) || ring.as_ref().is_some_and(|r| w(r.what)));
        for (src, on, is_mic) in [(&mut pc, need(What::computer), false), (&mut mic, need(What::mic), true)] {
            match (on, &src) {
                (true, None) => *src = Some(Source::new(is_mic)),
                (false, Some(_)) => *src = None,
                _ => {}
            }
        }
        // The screen, the same way. A recording decides which one and how; the
        // last minutes take what they get then.
        let want = match (&rec, keep_screen) {
            _ if no_screen.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) => None,
            (Some(Rec { screen: Some((q, m)), .. }), _) => Some((*q, Some(*m))),
            (_, Some(k)) if !away => Some((k.quality, None)),
            _ => None,
        };
        let fits = |s: &Screen, (q, m): (Quality, Option<isize>)| s.quality == q && m.is_none_or(|m| m == s.monitor);
        match (want, &screen) {
            (None, Some(_)) => screen = None,
            (Some(w), s) if !s.as_ref().is_some_and(|(s, _)| fits(s, w)) => {
                let (tx, rx) = channel();
                screen = Some((Screen::start(w.0, w.1.unwrap_or_else(screen::main_screen), clock, tx), rx));
            }
            _ => {}
        }
        if let Some((s, _)) = &screen {
            let calm = rec.as_ref().is_none_or(|r| r.screen.is_none()) && keep_screen.is_some_and(|k| k.calm) && s.quality.fps > CALM;
            if calm && lively.1.elapsed() >= LOOK {
                lively = (crate::sysinfo::full_screen() == Some(s.monitor) || !crate::library::track::running().is_empty(), Instant::now());
            }
            s.pace(if calm && !lively.0 { CALM } else { s.quality.fps });
        }
        let mut lost = None;
        if let Some((_, rx)) = &screen {
            for o in rx.try_iter() {
                match o {
                    Out::Picture(p) => {
                        if let Some(r) = &mut rec
                            && r.screen.is_some()
                            && p.at >= r.from
                            && r.until.is_none_or(|u| p.at < u)
                            && (r.rolling || p.key)
                        {
                            r.rolling = true;
                            let _ = r.tx.send(Piece::Picture(p.clone(), (p.at - r.from).saturating_sub(r.slept)));
                        }
                        if keep_screen.is_some()
                            && let Some(r) = &ring
                        {
                            reel.push(p, now.saturating_sub(r.secs as u64 * RATE as u64));
                        }
                    }
                    Out::Failed(e) => lost = Some(e),
                }
            }
        }
        if let Some(e) = lost {
            screen = None;
            no_screen = Some(Instant::now());
            if let Some(r) = &mut rec
                && r.screen.is_some()
            {
                let _ = r.tx.send(Piece::NoScreen);
                report(Note::NoScreen(e));
            }
        }
        if started {
            let want_mic = rec.as_ref().is_some_and(|r| r.what.mic());
            report(Note::Started { mic_missing: want_mic && !mic.as_ref().is_some_and(|m| m.is_open()), screen: SCREEN.load(Relaxed) });
        }
        if let Some(s) = &mut pc {
            s.poll(&clock);
            let p = s.take_peak();
            louder(&PC, p);
            if p > 0.0005 {
                heard = Instant::now();
            }
        }
        if let Some(s) = &mut mic {
            s.poll(&clock);
            let p = s.take_peak();
            louder(&MIC, p);
            // Louder than an empty room.
            if p > 0.02 {
                heard = Instant::now();
            }
        }

        // Hand on what's complete.
        let ready = clock.now().saturating_sub(BEHIND);
        if ready > at + 10 * RATE as u64 {
            // The PC slept: that time isn't part of anything.
            if let Some(r) = &mut rec {
                r.slept += ready - RATE as u64 - at;
            }
            reel.clear();
            if let Some((s, _)) = &screen {
                s.whole_picture();
            }
            at = ready - RATE as u64;
        }
        while at < ready {
            // Stops exactly where a recording ends or the last minutes are taken.
            let mut n = (ready - at).min(RATE as u64 / 2);
            for stop in saves.iter().map(|s| s.0).chain(rec.iter().flat_map(|r| [Some(r.from), r.until].into_iter().flatten())) {
                if stop > at {
                    n = n.min(stop - at);
                }
            }
            if let Some(r) = &mut rec
                && r.until.is_some_and(|u| u <= at)
            {
                let _ = r.tx.send(Piece::End(r.done.take()));
                rec = None;
                RECORDING.store(false, Relaxed);
                SCREEN.store(false, Relaxed);
            }
            saves.retain(|(when, s, name)| {
                if *when > at {
                    return true;
                }
                let all = ring.as_ref().map(|r| r.copy()).unwrap_or_default();
                let from = at - all.iter().map(|x| x.frames as u64).sum::<u64>().min(at);
                let pictures = if s.screen.is_some() { reel.copy().into_iter().filter(|p| p.at < at).collect() } else { Vec::new() };
                save_last(all, from, pictures, s.clone(), name.clone(), report);
                false
            });
            let frames = n as usize;
            let p = pc.as_mut().map(|s| s.track.take(at, frames));
            let m = mic.as_mut().map(|s| s.track.take(at, frames));
            if let Some(r) = &mut ring {
                r.push(p.as_deref(), m.as_deref(), frames);
                HELD.store(r.held().min(asked) as u32, Relaxed);
                HELD_BYTES.store((r.bytes() + reel.bytes) as u64, Relaxed);
            }
            if let Some(r) = &rec
                && r.from <= at
            {
                FRAMES.fetch_add(n, Relaxed);
                let part = |w: bool, v: Option<Vec<i16>>| if w { v } else { None };
                if r.tx.send(Piece::Sound(part(r.what.computer(), p), part(r.what.mic(), m), frames)).is_err() {
                    // Its file couldn't be made or written (already said).
                    if let Some(d) = rec.take().and_then(|r| r.done) {
                        let _ = d.send(());
                    }
                    RECORDING.store(false, Relaxed);
                    SCREEN.store(false, Relaxed);
                }
            }
            at += n;
        }
        if ring.is_none() {
            HELD.store(0, Relaxed);
            HELD_BYTES.store(0, Relaxed);
        }
    }
}

fn save_last(all: Vec<super::mix::Second>, at: u64, reel: Vec<Packet>, mut s: Save, name: String, report: fn(Note)) {
    if all.iter().all(|x| x.pc.is_none() && x.mic.is_none()) {
        if reel.is_empty() {
            return report(Note::Silent);
        }
        // Nothing was heard: only the video.
        s.own = false;
    }
    std::thread::spawn(move || {
        files::start();
        // Kept without the microphone: nothing to split or mix.
        if s.split && s.what == What::Both && all.iter().all(|x| x.mic.is_none()) {
            s.split = false;
        }
        match save(&all, at, &reel, &s, &name, NAMES) {
            Ok((paths, frames)) => report(Note::Saved { paths, secs: frames as f64 / RATE as f64, last: true }),
            Err(e) => report(Note::Failed(e)),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    static NOTES: Mutex<Vec<Note>> = Mutex::new(Vec::new());

    /// For real, into a folder of its own that goes at the end: the screen and
    /// the computer's sound, without the microphone.
    fn save(folder: &std::path::Path) -> Save {
        let q = Quality { lines: 1080, fps: 60, level: 1, pointer: true };
        Save { what: What::Computer, split: false, format: 1, quality: 1, folder: folder.into(), screen: Some(q), inside: true, own: false }
    }

    fn used() -> f64 {
        crate::ram::heaps().0 as f64 / 1_048_576.0
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let d = std::env::temp_dir().join(format!("inputforge-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Folder(d)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn stop(tx: &Sender<Cmd>) {
        let (d, closed) = channel();
        tx.send(Cmd::Stop(Some(d))).unwrap();
        closed.recv_timeout(Duration::from_secs(10)).expect("its file is closed");
    }

    /// Once a recording ends, the screen and the sound are let go: nothing is
    /// captured any more, and nothing piles up. Twice, as it's used.
    #[test]
    #[ignore = "records the screen for a few seconds"]
    fn nothing_goes_on_after_a_recording() {
        let f = Folder::new("after");
        let tx = start(|n| NOTES.lock().unwrap().push(n));
        for n in 1..=2 {
            tx.send(Cmd::Start(save(&f.0), format!("try {n}"))).unwrap();
            std::thread::sleep(Duration::from_secs(4));
            assert_eq!(screen::running(), 1);
            stop(&tx);
            std::thread::sleep(Duration::from_millis(1500));
            let (left, before) = (screen::running(), used());
            std::thread::sleep(Duration::from_secs(8));
            println!("{n}: captures going on {left}; {:+.2} MB in 8 s after it", used() - before);
        }
        let saved: Vec<f64> = NOTES.lock().unwrap().iter().filter_map(|n| if let Note::Saved { secs, .. } = n { Some(*secs) } else { None }).collect();
        println!("saved: {saved:.1?} s");
        assert!(saved.len() == 2 && saved.iter().all(|s| (3.0..6.0).contains(s)));
        assert_eq!(screen::running(), 0, "the screen is still captured");
    }

    /// What's in memory while a recording goes on, and its file's size.
    /// (TENS: how many times ten seconds.)
    #[test]
    #[ignore = "records the screen for most of a minute"]
    fn a_recording_stays_small_in_memory() {
        let f = Folder::new("during");
        let tx = start(|_| {});
        tx.send(Cmd::Start(save(&f.0), "try".into())).unwrap();
        std::thread::sleep(Duration::from_secs(8));
        let size = || std::fs::read_dir(&f.0).unwrap().flatten().map(|e| std::fs::metadata(e.path()).map_or(0, |m| m.len())).sum::<u64>() as f64 / 1_048_576.0;
        let (first, was) = (used(), size());
        let tens = std::env::var("TENS").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
        for s in 1..=tens {
            std::thread::sleep(Duration::from_secs(10));
            println!("{:2} s: {:+.1} MB in memory, {:+.1} MB in the file", s * 10, used() - first, size() - was);
        }
        let grew = used() - first;
        stop(&tx);
        println!("closed: {:+.1} MB in memory, the file {:.1} MB", used() - first, size());
        assert!(grew < 6.0 + size() / 10.0, "{grew:.1} MB stayed");
    }
}
