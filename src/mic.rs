//! Microphone mute through Core Audio, like the C# version: the default
//! capture device for every role (console, multimedia, communications), or
//! every active one when there is no default.
//!
//! Also here: the mute *lock* (puts InputForge's mute state back when another app
//! changes it) and one shared voice meter that the overlays and the RGB sync
//! read, so the level is measured once.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications,
    eConsole, eMultimedia,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

fn com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// The default capture devices (deduplicated); with `fallback`, every active
/// capture device when there is no default.
fn devices(fallback: bool) -> Vec<IMMDevice> {
    com();
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = Vec::new();
        let mut out: Vec<IMMDevice> = Vec::new();
        let roles: [ERole; 3] = [eConsole, eMultimedia, eCommunications];
        for role in roles {
            if let Ok(d) = enumerator.GetDefaultAudioEndpoint(eCapture, role) {
                let id = d.GetId().map(|p| crate::ram::take_text(p)).unwrap_or_default();
                if !ids.contains(&id) {
                    ids.push(id);
                    out.push(d);
                }
            }
        }
        if out.is_empty()
            && fallback
            && let Ok(all) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
        {
            for i in 0..all.GetCount().unwrap_or(0) {
                if let Ok(d) = all.Item(i) {
                    out.push(d);
                }
            }
        }
        out
    }
}

fn volumes() -> Vec<IAudioEndpointVolume> {
    devices(true).iter().filter_map(|d| unsafe { d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() }).collect()
}

fn muted_of(v: &IAudioEndpointVolume) -> bool {
    unsafe { v.GetMute().map(|b| b.as_bool()).unwrap_or(false) }
}

/// True when every microphone is muted (false when there is none).
pub fn is_muted() -> bool {
    let vols = volumes();
    !vols.is_empty() && vols.iter().all(muted_of)
}

static LOCK_ON: AtomicBool = AtomicBool::new(false);
/// The state the lock keeps: 0 none yet, 1 muted, 2 on.
static LOCKED: AtomicU32 = AtomicU32::new(0);
static SET_LOCK: Mutex<()> = Mutex::new(());

/// Sets every microphone and checks it took (two tries). Returns success.
pub fn set_muted(muted: bool) -> bool {
    let _g = SET_LOCK.lock().unwrap();
    if LOCK_ON.load(Ordering::Relaxed) {
        LOCKED.store(if muted { 1 } else { 2 }, Ordering::Relaxed);
    }
    for _ in 0..2 {
        let vols = volumes();
        if vols.is_empty() {
            return false;
        }
        for v in &vols {
            unsafe {
                let _ = v.SetMute(muted, std::ptr::null());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
        if volumes().iter().all(|v| muted_of(v) == muted) {
            return true;
        }
    }
    false
}

/// Flips the mute state and returns the new one. With the lock on, flips the
/// locked state (what the user last chose), not whatever an app set since.
pub fn toggle_mute() -> bool {
    let current = match LOCKED.load(Ordering::Relaxed) {
        1 if LOCK_ON.load(Ordering::Relaxed) => true,
        2 if LOCK_ON.load(Ordering::Relaxed) => false,
        _ => is_muted(),
    };
    let target = !current;
    if set_muted(target) { target } else { is_muted() }
}

/// Turns the mute lock on or off (setting LockMicState).
pub fn set_lock(on: bool) {
    if on && !LOCK_ON.load(Ordering::Relaxed) {
        LOCKED.store(if is_muted() { 1 } else { 2 }, Ordering::Relaxed);
    }
    LOCK_ON.store(on, Ordering::Relaxed);
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("mic lock".into()).spawn(|| {
            com();
            loop {
                std::thread::sleep(Duration::from_millis(300));
                if !LOCK_ON.load(Ordering::Relaxed) {
                    continue;
                }
                let want = match LOCKED.load(Ordering::Relaxed) {
                    1 => true,
                    2 => false,
                    _ => continue,
                };
                let _g = SET_LOCK.lock().unwrap();
                for v in volumes() {
                    if muted_of(&v) != want {
                        unsafe {
                            let _ = v.SetMute(want, std::ptr::null());
                        }
                    }
                }
            }
        });
    });
}

/// What the meter sees right now.
#[derive(Clone, Copy, Debug, Default)]
pub struct Live {
    /// Every default mic muted (or none present).
    pub muted: bool,
    /// Loudest unmuted mic, 0..1.
    pub peak: f32,
}

type Listener = Box<dyn Fn(Live) + Send + Sync>;
static LISTENERS: Mutex<Vec<(&'static str, Listener)>> = Mutex::new(Vec::new());

/// Gets the meter reading every 25 ms while registered under `name`.
pub fn listen(name: &'static str, f: impl Fn(Live) + Send + Sync + 'static) {
    let mut l = LISTENERS.lock().unwrap();
    l.retain(|(n, _)| *n != name);
    l.push((name, Box::new(f)));
    drop(l);
    start_meter();
}

pub fn unlisten(name: &'static str) {
    LISTENERS.lock().unwrap().retain(|(n, _)| *n != name);
}

fn start_meter() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("mic meter".into()).spawn(|| {
            com();
            let mut devs: Vec<(IAudioEndpointVolume, IAudioMeterInformation)> = Vec::new();
            let mut refreshed = Instant::now() - Duration::from_secs(10);
            let mut mute_read = Instant::now() - Duration::from_secs(10);
            let mut live = Live { muted: true, peak: 0.0 };
            loop {
                std::thread::sleep(Duration::from_millis(25));
                if LISTENERS.lock().unwrap().is_empty() {
                    devs.clear();
                    continue;
                }
                if refreshed.elapsed() >= Duration::from_secs(2) {
                    refreshed = Instant::now();
                    devs = devices(false)
                        .iter()
                        .filter_map(|d| unsafe {
                            Some((d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?, d.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()?))
                        })
                        .collect();
                    mute_read = Instant::now() - Duration::from_secs(10);
                }
                let mut failed = false;
                let mut mutes: Vec<bool> = Vec::with_capacity(devs.len());
                if mute_read.elapsed() >= Duration::from_millis(150) {
                    mute_read = Instant::now();
                    for (v, _) in &devs {
                        match unsafe { v.GetMute() } {
                            Ok(b) => mutes.push(b.as_bool()),
                            Err(_) => failed = true,
                        }
                    }
                    live.muted = devs.is_empty() || mutes.iter().all(|m| *m);
                }
                let mut peak = 0f32;
                if !live.muted {
                    for (v, m) in &devs {
                        if muted_of(v) {
                            continue;
                        }
                        match unsafe { m.GetPeakValue() } {
                            Ok(p) => peak = peak.max(p),
                            Err(_) => failed = true,
                        }
                    }
                }
                live.peak = peak;
                if failed {
                    refreshed = Instant::now() - Duration::from_secs(10);
                }
                for (_, f) in LISTENERS.lock().unwrap().iter() {
                    f(live);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    /// The lock looks three times a second, day and night.
    #[test]
    fn looking_leaves_nothing_behind() {
        let each = crate::ram::tests::stays("mic", 300, || {
            super::volumes().iter().for_each(|v| {
                super::muted_of(v);
            })
        });
        assert!(each < 20.0, "{each} bytes");
    }
}
