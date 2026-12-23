//! Plays one app's sound in its place: louder than the 100% Windows stops
//! at, at an even level, or on a device the app won't move to by itself.
//!
//! The app's channels are turned down to next to nothing (`QUIET`), its
//! sound is captured there with nothing lost (the samples are 32-bit floats),
//! brought back up and played by InputForge, about 45 ms later. The app isn't
//! touched in any other way, and its slider in Windows still works.

use super::dsp::{Frame, Level, Limiter, Stretch};
use super::tap::{self, RATE, Tap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW};
use windows::core::{HSTRING, Interface, Result, w};

/// The volume of the app's channels while it's played here: 60 dB down.
pub const QUIET: f32 = 0.001;
/// After the volume changed, sound captured before it is still on its way.
const SETTLE: usize = RATE as usize / 20;

/// What can be changed while it plays, and what it tells.
pub struct Knobs {
    /// How much louder than the app's own volume, 1.0 = as it is.
    more: AtomicU32,
    /// The app's own volume (its slider in Windows): the automatic level
    /// measures what the app played before it.
    own: AtomicU32,
    /// The automatic level's aim in LUFS; 0: off.
    target: AtomicU32,
    /// The app's channels may not be `QUIET` now: what comes in isn't used.
    pub hold: AtomicBool,
    stop: AtomicBool,
    pub failed: AtomicBool,
    /// The automatic level's change, dB; and the loudest sample since last asked.
    gain: AtomicU32,
    peak: AtomicU32,
}

fn f(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Relaxed))
}

pub struct Boost {
    pub knobs: Arc<Knobs>,
    pub device: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Boost {
    /// Starts playing the app of `pid` on `device`. Its channels must be
    /// `QUIET` before `hold` is let go.
    pub fn start(pid: u32, device: &str, more: f32, own: f32, target: f32) -> Boost {
        let knobs = Arc::new(Knobs {
            more: AtomicU32::new(more.to_bits()),
            own: AtomicU32::new(own.to_bits()),
            target: AtomicU32::new(target.to_bits()),
            hold: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            gain: AtomicU32::new(0f32.to_bits()),
            peak: AtomicU32::new(0f32.to_bits()),
        });
        let (k, d) = (knobs.clone(), device.to_string());
        let thread = std::thread::Builder::new()
            .name("app sound".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                if play(pid, &d, &k).is_err() {
                    k.failed.store(true, Relaxed);
                }
            })
            .ok();
        Boost { knobs, device: device.to_string(), thread }
    }

    pub fn set(&self, more: f32, own: f32, target: f32) {
        self.knobs.more.store(more.to_bits(), Relaxed);
        self.knobs.own.store(own.to_bits(), Relaxed);
        self.knobs.target.store(target.to_bits(), Relaxed);
    }

    /// The automatic level's change now, in dB.
    pub fn gain_db(&self) -> f32 {
        f(&self.knobs.gain)
    }

    /// The loudest sample played since the last call.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.knobs.peak.swap(0f32.to_bits(), Relaxed))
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
    /// Windows asks for one; the sound's own arrival sets the pace instead.
    ready: HANDLE,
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
            let (client, channels) = match Self::small_steps(&dev) {
                Some(x) => x,
                None => {
                    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &tap::format(), None)?;
                    (client, 2)
                }
            };
            client.SetEventHandle(ready)?;
            Ok(Out { render: client.GetService()?, size: client.GetBufferSize()?, client, ready, channels, running: false })
        }
    }

    /// The device's own format, with the shortest steps it offers.
    fn small_steps(dev: &IMMDevice) -> Option<(IAudioClient, usize)> {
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
                    out = client.cast().ok().map(|c| (c, m.nChannels as usize));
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

    fn put(&self, frames: &[Frame]) -> Result<()> {
        if frames.is_empty() {
            return Ok(());
        }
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

fn play(pid: u32, device: &str, k: &Knobs) -> Result<()> {
    let task = unsafe {
        let mut i = 0;
        AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut i)
    };
    let r = play_loop(pid, device, k);
    if let Ok(t) = task {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(t);
        }
    }
    r
}

/// Frames still waiting when the next ones come: the room for lateness. It
/// grows when that wasn't enough.
const SPARE: std::ops::Range<f64> = 96.0..960.0;

fn play_loop(pid: u32, device: &str, k: &Knobs) -> Result<()> {
    let tap = Tap::open(pid)?;
    let mut out = Out::open(device)?;
    let mut stretch = Stretch::new();
    let mut level = Level::new(-20.0);
    let mut limiter = Limiter::new();
    let mut volume = 0.0f32;
    let mut skip = SETTLE;
    let (mut silent, mut idle) = (0usize, 0);
    let (mut spare, mut least, mut seen, mut speed) = (SPARE.start, f64::MAX, 0usize, 1.0f64);
    let (mut raw, mut block) = (Vec::<f32>::new(), Vec::<Frame>::new());
    while !k.stop.load(Relaxed) {
        raw.clear();
        block.clear();
        if !tap.read(50, &mut raw)? {
            // The app plays nothing: after a while the device may rest.
            idle += 1;
            if idle > 20 {
                out.run(false);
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
        let (more, own) = (f(&k.more), f(&k.own));
        let own = if own > 0.005 { own } else { 1.0 };
        let mut top = f(&k.peak);
        for s in raw.as_chunks::<2>().0 {
            let mut x = [0.0; 2];
            if skip > 0 {
                skip -= 1;
                volume = 0.0;
            } else {
                x = [s[0] / QUIET, s[1] / QUIET];
                if target < 0.0 {
                    level.hear([x[0] / own, x[1] / own]);
                }
            }
            // Moves to a new volume over about 10 ms: no clicks.
            let g = if target < 0.0 { more * super::dsp::amp(level.gain_db()) } else { more };
            volume += (g - volume) * 0.002;
            let y = limiter.run([x[0] * volume, x[1] * volume]);
            let p = y[0].abs().max(y[1].abs());
            top = top.max(p);
            silent = if p < 1e-6 { silent + 1 } else { 0 };
            stretch.push(y, speed, &mut block);
        }
        k.peak.store(top.to_bits(), Relaxed);
        k.gain.store(if target < 0.0 { level.gain_db() } else { 0.0 }.to_bits(), Relaxed);
        if silent > RATE as usize * 2 {
            out.run(false);
            continue;
        }
        let mut waiting = out.waiting()?;
        if !out.running || waiting == 0 {
            // The start, or it came too late for the last ones: some silence
            // first, so the next ones are in time.
            if out.running {
                spare = (spare * 1.5).min(SPARE.end);
            }
            let first = vec![[0.0; 2]; spare as usize];
            out.put(&first[..first.len().min((out.size - waiting) as usize)])?;
            waiting = out.waiting()?;
            (least, seen, speed) = (f64::MAX, 0, 1.0);
        }
        least = least.min(waiting as f64);
        seen += raw.len() / 2;
        if seen > RATE as usize / 2 {
            // Half a second's lowest: how far the two clocks moved apart.
            let off = least - spare;
            speed = if off.abs() < 48.0 { 1.0 } else { 1.0 + (off / 48_000.0).clamp(-0.004, 0.004) };
            (least, seen) = (f64::MAX, 0);
        }
        let room = (out.size - waiting) as usize;
        if block.len() > room {
            block.drain(..block.len() - room);
        }
        out.put(&block)?;
        out.run(true);
    }
    Ok(())
}
