//! The sound mixer: the volume of every app and device, which device each app
//! plays on (more than one, if wanted), volumes above 100% and an even level
//! for apps that jump between loud and quiet (boost.rs). The panel is
//! src/ui/mixer.rs.
//!
//! One thread owns everything of Windows' audio here. It sleeps until Windows
//! says something changed or the panel asks for something, and only while the
//! panel is open does it read the sound meters.

pub mod boost;
pub mod dsp;
pub mod policy;
pub mod tap;

use boost::{Boost, Knobs, Place, QUIET};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, STGM_READ};
use windows::core::{BOOL, GUID, Interface, PCWSTR, Ref, Result, implement};

/// The most an app can be turned up to.
pub const MOST: f32 = 3.0;
/// What the automatic level aims for ("MixLevel": soft, usual, loud), in LUFS.
const AIMS: [f32; 3] = [-24.0, -18.0, -14.0];
/// Marks our own changes, so they aren't taken for someone else's.
const OURS: GUID = GUID::from_u128(0x6a1f5d0e_9c1b_4b6e_8f0a_3f1d2c7b9e55);
pub const SYSTEM: &str = "system";
/// An app that plays on more than one device isn't turned further down than
/// this in Windows, or there would be nothing left for the other ones.
const LOW: f32 = 0.05;
/// A device that didn't take the sound is tried again after this long.
const AGAIN: Duration = Duration::from_secs(5);
/// An app that was moved gets this long to go by itself.
const GO: Duration = Duration::from_millis(1600);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// The program's path in lower case, or "system".
    pub key: String,
    pub name: String,
    /// For its icon.
    pub path: String,
    /// 1.0 = 100%, up to `MOST`.
    pub volume: f32,
    pub mute: bool,
    pub peak: f32,
    /// The automatic level is on, and what it does now in dB.
    pub auto: bool,
    pub gain: f32,
    /// Has a device of its own: it stays there whatever the default is.
    pub pinned: bool,
    /// Isn't on the default device.
    pub away: bool,
    pub playing: bool,
    /// Can't be turned up now: a program it started is playing too.
    pub blocked: bool,
    /// Plays here as well as on its own device.
    pub copy: bool,
    /// This device doesn't take its sound now.
    pub fault: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub id: String,
    /// "Speakers" (or what the user calls it), and what it belongs to:
    /// "Realtek(R) Audio".
    pub name: String,
    /// What Windows calls it.
    pub given: String,
    pub about: String,
    pub mic: bool,
    pub headphones: bool,
    /// The one Windows uses unless told otherwise.
    pub main: bool,
    pub volume: f32,
    pub mute: bool,
    pub peak: f32,
    pub apps: Vec<App>,
}

#[derive(Debug)]
enum Msg {
    /// Something changed in Windows; `true`: the devices themselves.
    Look(bool),
    /// The panel opened or closed.
    Show(bool),
    Volume(String, f32),
    Mute(String, bool),
    /// The app, on this device.
    AppVolume(String, String, f32),
    AppMute(String, String, bool),
    Auto(String, bool),
    /// From this device to that one.
    Move(String, String, String),
    /// Plays on this device as well, or no more.
    Also(String, String, bool),
    /// Stays where it is from now on, or follows the default device again.
    Pin(String, bool),
    Main(String),
    /// The default device, by the wheel over the icon.
    Wheel(i32),
    MainMute,
    Aim,
    Stop(Sender<()>),
}

static TX: OnceLock<Mutex<Sender<Msg>>> = OnceLock::new();
static STATE: Mutex<Vec<Device>> = Mutex::new(Vec::new());
/// What the user calls a device, by its id, and whether they're headphones.
/// Windows can't tell what is plugged into a socket: the one at the back is
/// "Speakers" with headphones in it too.
static NAMED: Mutex<Vec<(String, String, Option<bool>)>> = Mutex::new(Vec::new());
/// The apps being played by us, for the callback that must stop them at once.
static LIVE: Mutex<Vec<(u32, Arc<Knobs>)>> = Mutex::new(Vec::new());
/// The page was told of a change and hasn't looked yet: no need to tell again.
pub static TOLD: AtomicBool = AtomicBool::new(false);

/// The devices and their apps, as of now.
pub fn state() -> Vec<Device> {
    STATE.lock().unwrap().clone()
}

/// The default speakers' volume (percent) and whether they're muted.
pub fn main_volume() -> Option<(i32, bool)> {
    STATE.lock().unwrap().iter().find(|d| d.main && !d.mic).map(|d| ((d.volume * 100.0).round() as i32, d.mute))
}

/// Gives a device the name and the picture the user chose for it.
pub fn dress(d: &mut Device) {
    d.given = d.name.clone();
    if let Some((_, name, head)) = NAMED.lock().unwrap().iter().find(|n| n.0 == d.id) {
        if !name.is_empty() {
            d.name = name.clone();
        }
        d.headphones = head.unwrap_or(d.headphones);
    }
}

/// `name`: "" for Windows' own. `head`: None as Windows has it.
pub fn call(device: &str, name: &str, head: Option<bool>) {
    let mut s = crate::app::app().store.lock().unwrap();
    let mut all = s.settings().get("MixNames").and_then(Value::as_object).cloned().unwrap_or_default();
    if name.is_empty() && head.is_none() {
        all.remove(device);
    } else {
        all.insert(device.into(), json!({ "name": name, "head": head }));
    }
    *NAMED.lock().unwrap() = named(&all);
    s.set_setting("MixNames", Value::Object(all));
    s.save();
    drop(s);
    send(Msg::Look(false));
}

fn named(all: &serde_json::Map<String, Value>) -> Vec<(String, String, Option<bool>)> {
    all.iter().map(|(id, v)| (id.clone(), v["name"].as_str().unwrap_or_default().to_string(), v["head"].as_bool())).collect()
}

fn send(m: Msg) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel();
        let own = tx.clone();
        let _ = std::thread::Builder::new().name("mixer".into()).spawn(move || run(rx, own));
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(m);
}

/// Has the devices and their volume read, if they never were.
pub fn wake() {
    if TX.get().is_none() {
        send(Msg::Look(false));
    }
}
pub fn show(on: bool) {
    send(Msg::Show(on));
}
pub fn volume(device: &str, v: f32) {
    send(Msg::Volume(device.into(), v));
}
pub fn mute(device: &str, on: bool) {
    send(Msg::Mute(device.into(), on));
}
pub fn app_volume(key: &str, device: &str, v: f32) {
    send(Msg::AppVolume(key.into(), device.into(), v));
}
pub fn app_mute(key: &str, device: &str, on: bool) {
    send(Msg::AppMute(key.into(), device.into(), on));
}
pub fn auto(key: &str, on: bool) {
    send(Msg::Auto(key.into(), on));
}
pub fn move_app(key: &str, from: &str, to: &str) {
    send(Msg::Move(key.into(), from.into(), to.into()));
}
pub fn also(key: &str, device: &str, on: bool) {
    send(Msg::Also(key.into(), device.into(), on));
}
pub fn pin(key: &str, on: bool) {
    send(Msg::Pin(key.into(), on));
}
pub fn set_main(device: &str) {
    send(Msg::Main(device.into()));
}
pub fn wheel(steps: i32) {
    send(Msg::Wheel(steps));
}
pub fn mute_main() {
    send(Msg::MainMute);
}

/// Starts what the settings ask for: apps that are turned up or kept even,
/// and the icon's volume. Call at the start and after they change.
pub fn sync() {
    let wanted = {
        let s = crate::app::app().store.lock().unwrap();
        let st = s.settings();
        let icon = st.get("TrayTools").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x == "mixer"));
        icon || st.get("MixApps").and_then(Value::as_object).is_some_and(|m| !m.is_empty()) || s.setting_bool("MixHeld", false)
    };
    if wanted || TX.get().is_some() {
        send(Msg::Aim);
    }
}

/// Puts every app's own volume back (InputForge is closing).
pub fn shutdown() {
    if TX.get().is_none() {
        return;
    }
    let (tx, rx) = channel();
    send(Msg::Stop(tx));
    let _ = rx.recv_timeout(Duration::from_secs(3));
}

// ---------------------------------------------------------------- what Windows tells

#[implement(IMMNotificationClient)]
struct Devices(Sender<Msg>);

impl IMMNotificationClient_Impl for Devices_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        let _ = self.0.send(Msg::Look(true));
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        let _ = self.0.send(Msg::Look(true));
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        let _ = self.0.send(Msg::Look(true));
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if role == eMultimedia {
            let _ = self.0.send(Msg::Look(false));
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct DeviceVolume(Sender<Msg>);

impl IAudioEndpointVolumeCallback_Impl for DeviceVolume_Impl {
    fn OnNotify(&self, d: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if d.is_null() || unsafe { (*d).guidEventContext } != OURS {
            let _ = self.0.send(Msg::Look(false));
        }
        Ok(())
    }
}

#[implement(IAudioSessionNotification)]
struct NewSession(Sender<Msg>);

impl IAudioSessionNotification_Impl for NewSession_Impl {
    fn OnSessionCreated(&self, s: Ref<IAudioSessionControl>) -> Result<()> {
        // A new sound of an app we play isn't turned down yet: brought back
        // up it would be a thousand times too loud. Silence until it is.
        let pid = s.as_ref().and_then(|s| s.cast::<IAudioSessionControl2>().ok()).and_then(|s| unsafe { s.GetProcessId().ok() });
        for (live, k) in LIVE.lock().unwrap().iter() {
            if pid.is_none_or(|p| p == *live || descends(p, *live)) {
                k.hold.store(true, Relaxed);
            }
        }
        let _ = self.0.send(Msg::Look(false));
        Ok(())
    }
}

#[implement(IAudioSessionEvents)]
struct Session(Sender<Msg>);

impl IAudioSessionEvents_Impl for Session_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, by: *const GUID) -> Result<()> {
        if by.is_null() || unsafe { *by } != OURS {
            let _ = self.0.send(Msg::Look(false));
        }
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _: AudioSessionState) -> Result<()> {
        let _ = self.0.send(Msg::Look(false));
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        let _ = self.0.send(Msg::Look(false));
        Ok(())
    }
}

// ---------------------------------------------------------------- one app's sound on one device

struct Ses {
    id: String,
    pid: u32,
    key: String,
    control: IAudioSessionControl2,
    volume: ISimpleAudioVolume,
    channels: IChannelAudioVolume,
    meter: IAudioMeterInformation,
    events: IAudioSessionEvents,
    state: AudioSessionState,
    /// Its channels before we turned them down.
    before: Option<Vec<f32>>,
    /// Its volume on its own device, while it plays on others too.
    under: Option<Under>,
}

/// Muted or almost off on its own device only: Windows would turn it off on
/// all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Under {
    mute: bool,
    /// The volume, when it's below `LOW`.
    low: Option<f32>,
}

impl Under {
    /// What is left of the sound that Windows lets through.
    fn part(&self) -> f32 {
        if self.mute { 0.0 } else { self.low.map_or(1.0, |v| v / LOW) }
    }
}

impl Ses {
    fn channels(&self) -> Vec<f32> {
        unsafe { (0..self.channels.GetChannelCount().unwrap_or(0)).filter_map(|i| self.channels.GetChannelVolume(i).ok()).collect() }
    }

    fn turn_down(&mut self) {
        let now = self.channels();
        if self.before.is_none() {
            // Already down: left so by a copy that didn't close properly.
            self.before = Some(now.iter().map(|v| if *v <= QUIET * 1.5 { 1.0 } else { *v }).collect());
        }
        if now.iter().any(|v| *v > QUIET * 1.5) {
            unsafe {
                let _ = self.channels.SetAllVolumes(&vec![QUIET; now.len()], &OURS);
            }
        }
    }

    /// Works on an app that has closed too: Windows remembers the volume for
    /// its next start.
    fn put_back(&mut self) {
        self.alone();
        if let Some(b) = self.before.take() {
            unsafe {
                let _ = self.channels.SetAllVolumes(&b, &OURS);
            }
        }
    }
}

impl Ses {
    /// Its volume, and whether it's muted.
    fn level(&self) -> (f32, bool) {
        unsafe { (self.volume.GetMasterVolume().unwrap_or(1.0), self.volume.GetMute().is_ok_and(|m| m.as_bool())) }
    }

    fn set_level(&self, (v, mute): (f32, bool)) {
        unsafe {
            let _ = self.volume.SetMasterVolume(v, &OURS);
            let _ = self.volume.SetMute(mute, &OURS);
        }
    }

    /// The same on its own device, whatever Windows has for all of them.
    fn own_level(&self) -> (f32, bool) {
        let (v, mute) = self.level();
        self.under.map_or((v, mute), |u| (u.low.unwrap_or(v), mute || u.mute))
    }

    fn set_own_level(&mut self, (v, mute): (f32, bool)) {
        match &mut self.under {
            Some(u) => {
                *u = Under { mute, low: (v < LOW).then_some(v) };
                self.set_level((v.max(LOW), false));
            }
            None => self.set_level((v, mute)),
        }
    }

    /// It plays on other devices too from now on.
    fn share(&mut self, now: (f32, bool)) {
        if self.under.is_none() {
            self.under = Some(Under::default());
            self.set_own_level(now);
        }
    }

    /// Only on its own device again.
    fn alone(&mut self) {
        let now = self.own_level();
        if self.under.take().is_some() {
            self.set_level(now);
        }
    }
}

/// The volume an app takes along to another device.
#[derive(Clone)]
struct Bring {
    to: String,
    level: (f32, bool),
    /// When it first played there.
    came: Option<Instant>,
}

impl Drop for Ses {
    fn drop(&mut self) {
        self.put_back();
        unsafe {
            let _ = self.control.UnregisterAudioSessionNotification(&self.events);
        }
    }
}

struct Dev {
    id: String,
    name: String,
    about: String,
    mic: bool,
    headphones: bool,
    volume: IAudioEndpointVolume,
    meter: IAudioMeterInformation,
    on_volume: IAudioEndpointVolumeCallback,
    manager: Option<(IAudioSessionManager2, IAudioSessionNotification)>,
    sessions: Vec<Ses>,
}

impl Drop for Dev {
    fn drop(&mut self) {
        unsafe {
            let _ = self.volume.UnregisterControlChangeNotify(&self.on_volume);
            if let Some((m, n)) = &self.manager {
                let _ = m.UnregisterSessionNotification(n);
            }
        }
    }
}

const NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 2 };
/// What it looks like: 3 headphones, 5 a headset.
const FORM: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 0 };
const ABOUT: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822), pid: 2 };

fn text(d: &IMMDevice, key: &PROPERTYKEY) -> String {
    unsafe {
        let Ok(p) = d.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(key)) else { return String::new() };
        p.to_string()
    }
}

impl Dev {
    fn open(d: &IMMDevice, mic: bool, tx: &Sender<Msg>) -> Result<Dev> {
        unsafe {
            let id = crate::ram::take_text(d.GetId()?);
            let volume: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None)?;
            let on_volume: IAudioEndpointVolumeCallback = DeviceVolume(tx.clone()).into();
            volume.RegisterControlChangeNotify(&on_volume)?;
            let manager = if mic {
                None
            } else {
                d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok().map(|m| {
                    let n: IAudioSessionNotification = NewSession(tx.clone()).into();
                    let _ = m.RegisterSessionNotification(&n);
                    (m, n)
                })
            };
            let form = d.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(&FORM)).ok().and_then(|p| u32::try_from(&p).ok());
            Ok(Dev { headphones: matches!(form, Some(3 | 5)), id, name: text(d, &NAME), about: text(d, &ABOUT), mic, volume, meter: d.Activate(CLSCTX_ALL, None)?, on_volume, manager, sessions: Vec::new() })
        }
    }

    /// Finds the apps that came and lets go of the ones that ended.
    fn look(&mut self, tx: &Sender<Msg>) {
        let Some((m, _)) = &self.manager else { return };
        let me = std::process::id();
        unsafe {
            for s in &mut self.sessions {
                s.state = s.control.GetState().unwrap_or(AudioSessionStateExpired);
            }
            self.sessions.retain(|s| s.state != AudioSessionStateExpired);
            let Ok(all) = m.GetSessionEnumerator() else { return };
            for i in 0..all.GetCount().unwrap_or(0) {
                let Ok(control) = all.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                let id = control.GetSessionInstanceIdentifier().map(|p| crate::ram::take_text(p)).unwrap_or_default();
                let state = control.GetState().unwrap_or(AudioSessionStateExpired);
                if state == AudioSessionStateExpired || self.sessions.iter().any(|s| s.id == id) {
                    continue;
                }
                let system = control.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK;
                let pid = if system { 0 } else { control.GetProcessId().unwrap_or(0) };
                if pid == me || (pid == 0 && !system) {
                    continue;
                }
                let key = if system { SYSTEM.to_string() } else { host(pid).map(|p| p.1.to_lowercase()).unwrap_or_default() };
                if key.is_empty() {
                    continue;
                }
                // A program that wasn't there before, or its number used again.
                if !system && !self.sessions.iter().any(|s| s.pid == pid) {
                    *TREE.lock().unwrap() = Tree::default();
                }
                let (Ok(volume), Ok(channels), Ok(meter)) = (control.cast(), control.cast(), control.cast()) else { continue };
                let events: IAudioSessionEvents = Session(tx.clone()).into();
                let _ = control.RegisterAudioSessionNotification(&events);
                let mut s = Ses { id, pid, key, control, volume, channels, meter, events, state, before: None, under: None };
                // Left turned down by a copy that didn't close properly.
                if !system && s.channels().iter().all(|v| *v <= QUIET * 1.5) && !s.channels().is_empty() {
                    s.turn_down();
                }
                self.sessions.push(s);
            }
        }
    }
}

// ---------------------------------------------------------------- which program it is

/// The program a process belongs to. An app made of web pages plays from a
/// WebView2 process, so it's the program that started that one.
fn host(pid: u32) -> Option<(u32, String)> {
    let mut at = pid;
    for _ in 0..8 {
        let path = crate::engine::foreground::process_path(at)?;
        if !path.to_lowercase().ends_with("\\msedgewebview2.exe") {
            return Some((at, path));
        }
        match parent(at) {
            Some(p) => at = p,
            None => return Some((at, path)),
        }
    }
    None
}

pub(crate) fn started(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64)
    }
}

/// Who started whom. Asking Windows takes a while, so it's asked once for all
/// processes, and again only after a new sound came up.
#[derive(Default)]
struct Tree {
    all: HashMap<u32, u32>,
    checked: HashMap<u32, Option<u32>>,
}

static TREE: LazyLock<Mutex<Tree>> = LazyLock::new(Default::default);

pub(crate) fn processes() -> HashMap<u32, u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut all = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            all.insert(e.th32ProcessID, e.th32ParentProcessID);
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    all
}

/// The process that started `pid`, if it's still the same one.
pub(crate) fn parent(pid: u32) -> Option<u32> {
    let mut t = TREE.lock().unwrap();
    if let Some(p) = t.checked.get(&pid) {
        return *p;
    }
    if !t.all.contains_key(&pid) {
        t.all = processes();
    }
    // Numbers are used again: a parent is older than its child.
    let p = t.all.get(&pid).copied().filter(|p| *p != 0 && matches!((started(*p), started(pid)), (Some(a), Some(b)) if a <= b));
    t.checked.insert(pid, p);
    p
}

fn descends(pid: u32, from: u32) -> bool {
    let mut at = pid;
    for _ in 0..12 {
        match parent(at) {
            Some(p) if p == from => return true,
            Some(p) => at = p,
            None => return false,
        }
    }
    false
}

/// The name an app from the Store has in the Start menu.
fn store_name(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
    use windows::core::HSTRING;
    // Not from the windows crate: its part for this one function is large.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetApplicationUserModelId(process: windows::Win32::Foundation::HANDLE, length: *mut u32, id: *mut u16) -> u32;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut buf, mut n) = ([0u16; 512], 512u32);
        let r = GetApplicationUserModelId(h, &mut n, buf.as_mut_ptr());
        let _ = CloseHandle(h);
        if r != 0 {
            return None;
        }
        let id = String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)]);
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{id}")), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        name.filter(|n| !n.trim().is_empty() && !n.contains('!'))
    }
}

/// What to call the program at `path`: a game's own name, or what it calls itself.
pub(crate) fn name_of(pid: u32, path: &str) -> String {
    let low = path.to_lowercase();
    if crate::library::db_path().exists()
        && let Some(g) = crate::library::games().iter().find(|g| g.listed() && g.exe.to_lowercase() == low)
    {
        return g.name.clone();
    }
    store_name(pid).unwrap_or_else(|| crate::library::sources::manual::app_name(path))
}

// ---------------------------------------------------------------- the thread

/// What was asked for an app, saved in "MixApps".
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    /// Above 1.0 when it's turned up past 100%.
    more: f32,
    auto: bool,
    /// The other devices it plays on, and its own one with them.
    also: Vec<Also>,
    home: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Also {
    device: String,
    volume: f32,
    mute: bool,
}

impl Default for Kept {
    fn default() -> Kept {
        Kept { more: 1.0, auto: false, also: Vec::new(), home: String::new() }
    }
}

impl Kept {
    fn read(v: &Value) -> Kept {
        let volume = |v: &Value, least: f64| v.as_f64().unwrap_or(1.0).clamp(least, MOST as f64) as f32;
        let also = v["also"].as_array().into_iter().flatten();
        Kept {
            more: volume(&v["more"], 1.0),
            auto: v["auto"].as_bool().unwrap_or(false),
            also: also.filter_map(|a| Some(Also { device: a["device"].as_str()?.to_string(), volume: volume(&a["volume"], 0.0), mute: a["mute"].as_bool().unwrap_or(false) })).collect(),
            home: v["home"].as_str().unwrap_or_default().to_string(),
        }
    }

    fn write(&self) -> Value {
        let mut v = json!({ "more": self.more, "auto": self.auto });
        if !self.also.is_empty() {
            v["also"] = self.also.iter().map(|a| json!({ "device": a.device, "volume": a.volume, "mute": a.mute })).collect();
            v["home"] = json!(self.home);
        }
        v
    }

    /// Its own device is `home` from now on. When that was one of the others,
    /// the two trade places: it plays on the same devices as before. `was`:
    /// its volume on the one before. Tells its volume on the new one then.
    fn settle(&mut self, home: &str, was: Option<(f32, bool)>) -> Option<(f32, bool)> {
        let before = std::mem::replace(&mut self.home, home.to_string());
        if before == home || before.is_empty() {
            self.also.retain(|a| a.device != home);
            return None;
        }
        let a = self.also.iter_mut().find(|a| a.device == home)?;
        let now = (a.volume, a.mute);
        let (volume, mute) = was.unwrap_or(now);
        *a = Also { device: before, volume, mute };
        Some(now)
    }
}

/// How one process of an app is to be played.
struct Want {
    key: String,
    /// Its own device first.
    home: String,
    kept: Kept,
    /// The other ones that are there and take the sound.
    also: Vec<Also>,
}

struct Mixer {
    tx: Sender<Msg>,
    all: IMMDeviceEnumerator,
    given: Option<policy::AppDevices>,
    devs: Vec<Dev>,
    /// Default speakers and microphone.
    main: [String; 2],
    kept: HashMap<String, Kept>,
    boosts: HashMap<u32, Boost>,
    /// Apps sent to another device, and since when.
    moved: HashMap<String, (String, Instant)>,
    /// Ones that didn't go by themselves: we play them there.
    carried: HashMap<String, String>,
    /// The volume an app had, for its sound on the new device.
    bring: HashMap<String, Bring>,
    names: HashMap<String, (String, String)>,
    pinned: HashMap<String, Option<String>>,
    broken: HashSet<u32>,
    blocked: HashSet<String>,
    /// Devices that didn't take an app's sound, and when.
    faulty: HashMap<String, Instant>,
    /// How loud apps on several devices were shown on their own one last.
    heard: HashMap<String, (f32, bool)>,
    aim: f32,
    open: bool,
    /// The settings on disk are behind.
    unsaved: Option<Instant>,
    guard: Option<std::process::Child>,
}

fn run(rx: Receiver<Msg>, tx: Sender<Msg>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let all: IMMDeviceEnumerator = match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
        Ok(e) => e,
        Err(e) => return crate::log::warn(&format!("the mixer can't reach Windows' sound: {e}")),
    };
    let on_devices: IMMNotificationClient = Devices(tx.clone()).into();
    unsafe {
        let _ = all.RegisterEndpointNotificationCallback(&on_devices);
    }
    let mut m = Mixer {
        tx,
        all,
        given: policy::AppDevices::new(),
        devs: Vec::new(),
        main: Default::default(),
        kept: HashMap::new(),
        boosts: HashMap::new(),
        moved: HashMap::new(),
        carried: HashMap::new(),
        bring: HashMap::new(),
        names: HashMap::new(),
        pinned: HashMap::new(),
        broken: HashSet::new(),
        blocked: HashSet::new(),
        faulty: HashMap::new(),
        heard: HashMap::new(),
        aim: AIMS[1],
        open: false,
        unsaved: None,
        guard: None,
    };
    m.load();
    m.devices();
    m.look();
    m.publish();
    let mut looked = Instant::now();
    loop {
        // The meters 30 times a second while they're seen; otherwise only
        // what needs a second look (an app that moves, one that ended).
        let busy = !m.boosts.is_empty() || !m.moved.is_empty() || !m.faulty.is_empty() || m.unsaved.is_some();
        let wait = if m.open { 33 } else if busy { 700 } else { 3_600_000 };
        let mut msgs = match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(x) => vec![x],
            Err(RecvTimeoutError::Timeout) => vec![],
            Err(_) => return,
        };
        msgs.extend(rx.try_iter());
        let (mut look, mut devices) = (msgs.is_empty() && looked.elapsed() > Duration::from_millis(650), false);
        let any = !msgs.is_empty();
        for x in msgs {
            match x {
                Msg::Look(d) => {
                    look = true;
                    devices |= d;
                }
                Msg::Stop(done) => {
                    m.save(true);
                    m.boosts.clear();
                    LIVE.lock().unwrap().clear();
                    m.devs.clear();
                    m.held(false);
                    if let Some(mut g) = m.guard.take() {
                        let _ = g.kill();
                    }
                    unsafe {
                        let _ = m.all.UnregisterEndpointNotificationCallback(&on_devices);
                    }
                    let _ = done.send(());
                    return;
                }
                x => look |= m.does(x),
            }
        }
        if devices {
            m.devices();
        }
        if look || devices {
            m.look();
            looked = Instant::now();
        }
        if any || look || m.open {
            m.publish();
        }
        m.save(false);
    }
}

impl Mixer {
    fn load(&mut self) {
        let s = crate::app::app().store.lock().unwrap();
        let st = s.settings();
        self.aim = AIMS[st.get("MixLevel").and_then(Value::as_i64).unwrap_or(1).clamp(0, 2) as usize];
        *NAMED.lock().unwrap() = st.get("MixNames").and_then(Value::as_object).map(named).unwrap_or_default();
        if self.unsaved.is_none() {
            self.kept = st
                .get("MixApps")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), Kept::read(v)))
                .collect();
        }
    }

    /// Saves what was changed, once it has settled.
    fn save(&mut self, now: bool) {
        if !self.unsaved.is_some_and(|t| now || t.elapsed() > Duration::from_millis(900)) {
            return;
        }
        self.unsaved = None;
        let map: serde_json::Map<String, Value> = self.kept.iter().map(|(k, v)| (k.clone(), v.write())).collect();
        let mut s = crate::app::app().store.lock().unwrap();
        s.set_setting("MixApps", Value::Object(map));
        s.save();
    }

    /// Notes on disk that apps are turned down now, so the next start puts
    /// them back if this one doesn't get to; and a helper that does it at
    /// once if InputForge crashes.
    fn held(&mut self, on: bool) {
        let mut s = crate::app::app().store.lock().unwrap();
        if s.setting_bool("MixHeld", false) != on {
            s.set_setting("MixHeld", json!(on));
            s.save();
        }
        drop(s);
        if on && self.guard.is_none() {
            use std::os::windows::process::CommandExt;
            let Ok(exe) = std::env::current_exe() else { return };
            self.guard = std::process::Command::new(exe).args(["--sound-guard", &std::process::id().to_string()]).creation_flags(0x0800_0000).spawn().ok();
        }
    }

    /// The devices there are now; ones that stayed are kept as they are.
    fn devices(&mut self) {
        let mut old: Vec<Dev> = std::mem::take(&mut self.devs);
        for (flow, mic) in [(eRender, false), (eCapture, true)] {
            unsafe {
                let Ok(list) = self.all.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { continue };
                for i in 0..list.GetCount().unwrap_or(0) {
                    let Ok(d) = list.Item(i) else { continue };
                    let id = d.GetId().map(|p| crate::ram::take_text(p)).unwrap_or_default();
                    if let Some(at) = old.iter().position(|x| x.id == id) {
                        self.devs.push(old.swap_remove(at));
                    } else if let Ok(d) = Dev::open(&d, mic, &self.tx) {
                        self.devs.push(d);
                    }
                }
            }
        }
        // One that's gone can't play: whoever was sent there is free again.
        let there: Vec<&str> = self.devs.iter().map(|d| d.id.as_str()).collect();
        self.moved.retain(|_, (d, _)| there.contains(&d.as_str()));
        self.carried.retain(|_, d| there.contains(&d.as_str()));
        let gone: Vec<u32> = self.boosts.iter().filter(|(_, b)| !there.contains(&b.home.as_str())).map(|(p, _)| *p).collect();
        for p in gone {
            self.boosts.remove(&p);
        }
        self.broken.clear();
        self.faulty.clear();
    }

    fn sessions(&self) -> impl Iterator<Item = (&Dev, &Ses)> {
        self.devs.iter().filter(|d| !d.mic).flat_map(|d| d.sessions.iter().map(move |s| (d, s)))
    }

    fn pids(&self, key: &str) -> Vec<u32> {
        let mut v: Vec<u32> = self.sessions().filter(|(_, s)| s.key == key && s.pid != 0).map(|(_, s)| s.pid).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn look(&mut self) {
        for (i, flow) in [eRender, eCapture].into_iter().enumerate() {
            self.main[i] = unsafe { self.all.GetDefaultAudioEndpoint(flow, eMultimedia).and_then(|d| d.GetId()).map(|p| crate::ram::take_text(p)).unwrap_or_default() };
        }
        let before: HashSet<String> = self.sessions().map(|(_, s)| s.id.clone()).collect();
        let tx = self.tx.clone();
        for d in &mut self.devs {
            d.look(&tx);
        }
        // Sounds that just started on a device their app was sent to keep the
        // volume it had, instead of whatever it once had there.
        // One that we play there meanwhile comes by itself when it's started
        // again, with the volume it has by then.
        for k in self.carried.keys() {
            let now = self.sessions().find(|(_, s)| s.key == *k && s.state == AudioSessionStateActive).map(|(_, s)| s.own_level());
            if let (Some(now), Some(b)) = (now, self.bring.get(k)) {
                let b = Bring { level: now, ..b.clone() };
                self.bring.insert(k.clone(), b);
            }
        }
        self.bring.retain(|_, b| b.came.is_none_or(|t| t.elapsed() < Duration::from_secs(20)));
        for d in &self.devs {
            for s in d.sessions.iter().filter(|s| !before.contains(&s.id)) {
                if let Some(b) = self.bring.get_mut(&s.key)
                    && b.to == d.id
                {
                    s.set_level(b.level);
                    b.came.get_or_insert_with(Instant::now);
                }
            }
        }
        // Which apps have a device of their own.
        let keys: HashSet<String> = self.sessions().filter(|(_, s)| s.key != SYSTEM).map(|(_, s)| s.key.clone()).collect();
        self.pinned.retain(|k, _| keys.contains(k));
        for k in &keys {
            let pid = self.pids(k)[0];
            let own = self.given.as_ref().and_then(|g| g.get(pid, eRender)).filter(|d| self.devs.iter().any(|x| x.id == *d));
            // Given one it isn't playing on: it's taken there.
            if let Some(d) = &own
                && !self.moved.contains_key(k)
                && !self.carried.contains_key(k)
                && self.sessions().any(|(x, s)| s.key == *k && s.state == AudioSessionStateActive && x.id != *d)
            {
                self.moved.insert(k.clone(), (d.clone(), Instant::now()));
            }
            self.pinned.insert(k.clone(), own);
        }
        // The ones that were sent somewhere: there, or do they need a hand?
        let moved: Vec<(String, String, Duration)> = self.moved.iter().map(|(k, (d, t))| (k.clone(), d.clone(), t.elapsed())).collect();
        for (k, to, age) in moved {
            let at = |here: bool| self.sessions().any(|(d, s)| s.key == k && s.state == AudioSessionStateActive && (d.id == to) == here);
            let (there, elsewhere) = (at(true), at(false));
            if there && !elsewhere {
                self.carried.remove(&k);
            }
            if age > GO {
                if elsewhere && !there {
                    self.carried.insert(k.clone(), to);
                }
                if elsewhere || there || age > Duration::from_secs(20) {
                    self.moved.remove(&k);
                }
            }
        }
        self.carried.retain(|k, _| keys.contains(k));
        for s in self.devs.iter_mut().flat_map(|d| d.sessions.iter_mut()) {
            // Changed in Windows' own mixer: that's its volume now.
            let v = s.level().0;
            if let Some(u) = &mut s.under
                && (v - LOW).abs() > 0.004
            {
                u.low = None;
            }
        }
        self.trade(&keys);
        // Turned down in Windows' own mixer: that's its volume now.
        let past: Vec<String> = self.kept.iter().filter(|(_, v)| v.more > 1.0).map(|(k, _)| k.clone()).collect();
        for k in past {
            if self.front(&k).is_some_and(|s| unsafe { s.volume.GetMasterVolume().is_ok_and(|v| v < 0.995) }) {
                self.keep(&k, Kept { more: 1.0, ..self.kept(&k) });
            }
        }
        self.tend();
    }

    /// An app that plays on several devices goes on playing on all of them
    /// when its own one becomes one of the others (the default changed).
    fn trade(&mut self, keys: &HashSet<String>) {
        for k in keys {
            let home = self.home(k);
            let Some(mut v) = self.kept.get(k).filter(|v| !v.also.is_empty() && v.home != home).cloned() else { continue };
            let now = v.settle(&home, self.heard.get(k).copied());
            if let Some((volume, mute)) = now {
                v.more = volume.max(1.0);
                self.level_there(k, &home, (volume.min(1.0), mute));
            }
            self.keep(k, v);
        }
    }

    /// An app's volume on a device, also if it only comes there.
    fn level_there(&mut self, key: &str, device: &str, level: (f32, bool)) {
        for s in self.devs.iter_mut().filter(|d| d.id == device).flat_map(|d| d.sessions.iter_mut()).filter(|s| s.key == key) {
            s.set_own_level(level);
        }
        self.bring.insert(key.to_string(), Bring { to: device.to_string(), level, came: None });
    }

    fn kept(&self, key: &str) -> Kept {
        self.kept.get(key).cloned().unwrap_or_default()
    }

    /// Where an app is shown, and played when we play it.
    fn home(&self, key: &str) -> String {
        if let Some((d, _)) = self.moved.get(key) {
            return d.clone();
        }
        if let Some(d) = self.carried.get(key) {
            return d.clone();
        }
        let mut on: Vec<(&Dev, &Ses)> = self.sessions().filter(|(_, s)| s.key == key).collect();
        on.sort_by_key(|(d, s)| (s.state != AudioSessionStateActive, d.id != self.main[0]));
        match (on.first(), self.pinned.get(key)) {
            (Some((d, s)), _) if s.state == AudioSessionStateActive => d.id.clone(),
            (_, Some(Some(d))) => d.clone(),
            // A quiet one plays on the default next, wherever it was before.
            _ => self.main[0].clone(),
        }
    }

    /// The sound of an app that counts: on its device, and playing.
    fn front(&self, key: &str) -> Option<&Ses> {
        let home = self.home(key);
        self.sessions().filter(|(_, s)| s.key == key).min_by_key(|(d, s)| (d.id != home, s.state != AudioSessionStateActive)).map(|(_, s)| s)
    }

    /// Starts, sets and stops the playing of apps in their place.
    fn tend(&mut self) {
        let failed: Vec<u32> = self.boosts.iter().filter(|(_, b)| b.failed()).map(|(p, _)| *p).collect();
        for p in failed {
            crate::log::warn(&format!("the mixer couldn't play the app of process {p} itself"));
            self.boosts.remove(&p);
            self.broken.insert(p);
        }
        for b in self.boosts.values() {
            for d in b.taken() {
                self.faulty.remove(&d);
            }
        }
        for d in self.boosts.values().flat_map(|b| b.refused()) {
            match self.faulty.get_mut(&d) {
                None => {
                    crate::log::warn(&format!("the mixer couldn't play an app on {d} as well"));
                    self.faulty.insert(d, Instant::now());
                }
                Some(t) if t.elapsed() > AGAIN => *t = Instant::now(),
                _ => {}
            }
        }
        let mut want: HashMap<u32, Want> = HashMap::new();
        self.blocked.clear();
        let mut keys: HashSet<String> = self.kept.keys().chain(self.carried.keys()).cloned().collect();
        // While the panel is open one that's played stays so: the sound isn't
        // cut each time its slider passes 100%.
        if self.open {
            keys.extend(self.sessions().filter(|(_, s)| self.boosts.contains_key(&s.pid)).map(|(_, s)| s.key.clone()));
        }
        for k in keys {
            let (kept, home, pids) = (self.kept(&k), self.home(&k), self.pids(&k));
            let also: Vec<Also> = kept.also.iter().filter(|a| a.device != home && self.devs.iter().any(|d| d.id == a.device && !d.mic)).cloned().collect();
            let held = self.open && pids.iter().any(|p| self.boosts.contains_key(p));
            if kept.more <= 1.0 && !kept.auto && also.is_empty() && !self.carried.contains_key(&k) && !held {
                continue;
            }
            let also: Vec<Also> = also.into_iter().filter(|a| self.faulty.get(&a.device).is_none_or(|t| t.elapsed() > AGAIN)).collect();
            for p in &pids {
                // One process of it covers the ones it started.
                if self.broken.contains(p) || pids.iter().any(|q| q != p && descends(*p, *q)) {
                    continue;
                }
                // Its capture has every program it started in it. Another one
                // that plays (a game, from its launcher) can't be told apart.
                let other = self.sessions().any(|(_, s)| s.key != k && s.pid != 0 && s.state == AudioSessionStateActive && descends(s.pid, *p));
                // Nor can what InputForge plays itself.
                if other || descends(std::process::id(), *p) {
                    self.blocked.insert(k.clone());
                    continue;
                }
                want.insert(*p, Want { key: k.clone(), home: home.clone(), kept: kept.clone(), also: also.clone() });
            }
        }
        // First the ones that stop: silence, then their own volume back.
        let stop: Vec<u32> = self.boosts.keys().filter(|p| !want.contains_key(p)).copied().collect();
        for p in stop {
            if let Some(b) = self.boosts.remove(&p) {
                b.knobs.hold.store(true, Relaxed);
            }
        }
        // The processes whose sound each one brings along.
        let covered: HashSet<u32> = self.sessions().filter(|(_, s)| s.pid != 0).map(|(_, s)| s.pid).collect::<HashSet<_>>().into_iter().filter(|p| want.contains_key(p) || want.keys().any(|w| descends(*p, *w))).collect();
        // The apps that play on more than one device, with their volume on their own.
        let shared: HashMap<String, (f32, bool)> = want.values().filter(|w| !w.also.is_empty()).filter_map(|w| Some((w.key.clone(), self.front(&w.key)?.own_level()))).collect();
        let homes: HashMap<&str, &str> = want.values().map(|w| (w.key.as_str(), w.home.as_str())).collect();
        for d in &mut self.devs {
            for s in &mut d.sessions {
                if !covered.contains(&s.pid) {
                    s.put_back();
                    continue;
                }
                match shared.get(&s.key) {
                    Some(now) if homes[s.key.as_str()] == d.id => s.share(*now),
                    Some(_) => s.share(s.level()),
                    None => s.alone(),
                }
            }
        }
        if !want.is_empty() {
            self.held(true);
        }
        for s in self.devs.iter_mut().flat_map(|d| d.sessions.iter_mut()).filter(|s| covered.contains(&s.pid)) {
            s.turn_down();
        }
        for (p, w) in want {
            let (own, under) = {
                let s = self.sessions().filter(|(_, s)| s.pid == p).min_by_key(|(d, s)| (s.state != AudioSessionStateActive, d.id != w.home)).map(|(_, s)| s);
                (s.map_or(1.0, |s| s.level().0), s.and_then(|s| s.under).unwrap_or_default())
            };
            let mut places = vec![Place { device: w.home, gain: w.kept.more * under.part() }];
            // The app's volume in Windows is the one on its own device: it's
            // taken out of what the others get.
            places.extend(w.also.into_iter().map(|a| Place { device: a.device, gain: if a.mute { 0.0 } else { a.volume / own.max(LOW) } }));
            let target = if w.kept.auto { self.aim } else { 0.0 };
            let b = self.boosts.entry(p).or_insert_with(|| Boost::start(p, &places, own, target));
            b.set(&places, own, target);
            b.knobs.hold.store(false, Relaxed);
        }
        *LIVE.lock().unwrap() = self.boosts.iter().map(|(p, b)| (*p, b.knobs.clone())).collect();
    }

    /// Does what was asked. True: everything is looked at again.
    fn does(&mut self, m: Msg) -> bool {
        unsafe {
            match m {
                Msg::Show(on) => {
                    self.open = on;
                    return true;
                }
                Msg::Volume(id, v) => {
                    if let Some(d) = self.devs.iter().find(|d| d.id == id) {
                        let v = v.clamp(0.0, 1.0);
                        let _ = d.volume.SetMasterVolumeLevelScalar(v, &OURS);
                        if v > 0.0 && !d.mic {
                            let _ = d.volume.SetMute(false, &OURS);
                        }
                    }
                }
                Msg::Mute(id, on) => {
                    if let Some(d) = self.devs.iter().find(|d| d.id == id) {
                        // The microphone InputForge mutes has a lock of its own.
                        if d.mic && id == self.main[1] {
                            crate::mic::set_muted(on);
                            crate::events::emit(crate::events::Event::MicMuted(on));
                        } else {
                            let _ = d.volume.SetMute(on, &OURS);
                        }
                    }
                }
                Msg::Wheel(steps) => {
                    if let Some(d) = self.devs.iter().find(|d| d.id == self.main[0]) {
                        let now = d.volume.GetMasterVolumeLevelScalar().unwrap_or(0.0);
                        let v = ((now * 100.0).round() + steps as f32 * 2.0).clamp(0.0, 100.0) / 100.0;
                        let _ = d.volume.SetMasterVolumeLevelScalar(v, &OURS);
                        if steps > 0 {
                            let _ = d.volume.SetMute(false, &OURS);
                        }
                    }
                }
                Msg::MainMute => {
                    if let Some(d) = self.devs.iter().find(|d| d.id == self.main[0]) {
                        let on = d.volume.GetMute().is_ok_and(|m| m.as_bool());
                        let _ = d.volume.SetMute(!on, &OURS);
                    }
                }
                Msg::AppVolume(key, device, v) => {
                    let v = if key == SYSTEM { v.clamp(0.0, 1.0) } else { v.clamp(0.0, MOST) };
                    let mut k = self.kept(&key);
                    if let Some(a) = self.copy(&mut k, &key, &device) {
                        a.volume = v;
                        a.mute &= v == 0.0;
                        if v > 0.0 {
                            self.heard_again(&key);
                        }
                        self.keep(&key, k);
                        return false;
                    }
                    for s in self.devs.iter_mut().flat_map(|d| d.sessions.iter_mut()).filter(|s| s.key == key) {
                        let mute = v == 0.0 && s.own_level().1;
                        s.set_own_level((v.min(1.0), mute));
                    }
                    self.keep(&key, Kept { more: v.max(1.0), ..k });
                }
                Msg::AppMute(key, device, on) => {
                    let mut k = self.kept(&key);
                    if let Some(a) = self.copy(&mut k, &key, &device) {
                        // Muted in Windows' own mixer it's silent everywhere.
                        a.mute = on;
                        if !on {
                            self.heard_again(&key);
                        }
                        self.keep(&key, k);
                        return false;
                    }
                    for s in self.devs.iter_mut().flat_map(|d| d.sessions.iter_mut()).filter(|s| s.key == key) {
                        s.set_own_level((s.own_level().0, on));
                    }
                    if self.kept.contains_key(&key) {
                        self.tend();
                    }
                }
                Msg::Auto(key, on) => self.keep(&key, Kept { auto: on, ..self.kept(&key) }),
                Msg::Move(key, from, to) => {
                    let mut k = self.kept(&key);
                    let home = self.home(&key);
                    if self.copy(&mut k, &key, &from).is_none() {
                        self.go(&key, &to, to != self.main[0], None);
                    } else if to != from && self.devs.iter().any(|d| d.id == to && !d.mic) {
                        // Only this one of its devices is another one now.
                        if to == home || k.also.iter().any(|a| a.device == to) {
                            k.also.retain(|a| a.device != from);
                        } else if let Some(a) = k.also.iter_mut().find(|a| a.device == from) {
                            a.device = to;
                        }
                        self.keep(&key, k);
                    }
                }
                Msg::Also(key, device, on) => self.also(&key, &device, on),
                Msg::Pin(key, on) => {
                    let to = if on { self.home(&key) } else { self.main[0].clone() };
                    self.go(&key, &to, on, None);
                }
                Msg::Main(id) => {
                    if let Err(e) = policy::set_default(&id) {
                        crate::log::warn(&format!("the default device couldn't be changed: {e}"));
                    }
                    return true;
                }
                Msg::Aim => {
                    self.load();
                    return true;
                }
                Msg::Look(_) | Msg::Stop(_) => {}
            }
        }
        false
    }

    /// The app on a device that isn't its own one.
    fn copy<'a>(&self, k: &'a mut Kept, key: &str, device: &str) -> Option<&'a mut Also> {
        if self.home(key) == device {
            return None;
        }
        k.also.iter_mut().find(|a| a.device == device)
    }

    /// Muted in Windows' own mixer it's silent on all its devices: now only
    /// on its own one, as another one is to be heard.
    fn heard_again(&mut self, key: &str) {
        for s in self.devs.iter_mut().flat_map(|d| d.sessions.iter_mut()).filter(|s| s.key == key && s.level().1) {
            s.set_own_level(s.own_level());
        }
    }

    /// Plays an app on a device as well, or no more.
    fn also(&mut self, key: &str, device: &str, on: bool) {
        let there = |m: &Mixer, id: &str| m.devs.iter().any(|d| d.id == id && !d.mic);
        if key == SYSTEM || !there(self, device) {
            return;
        }
        let home = self.home(key);
        let mut k = self.kept(key);
        if on {
            if device == home || k.also.iter().any(|a| a.device == device) {
                return;
            }
            // As loud as it is now.
            let own = self.front(key).map_or(1.0, |s| s.own_level().0);
            let volume = if own < 0.995 { own } else { k.more.max(own) };
            k.also.push(Also { device: device.to_string(), volume, mute: false });
            k.home = home;
            self.faulty.remove(device);
            self.keep(key, k);
        } else if device != home {
            k.also.retain(|a| a.device != device);
            self.keep(key, k);
        } else if let Some(at) = k.also.iter().position(|a| there(self, &a.device)) {
            // Its own one: the next takes that place, as loud as it was.
            let a = k.also.remove(at);
            k.more = a.volume.max(1.0);
            self.store(key, k);
            self.go(key, &a.device, a.device != self.main[0], Some((a.volume.min(1.0), a.mute)));
        }
    }

    fn keep(&mut self, key: &str, k: Kept) {
        if self.store(key, k) {
            self.tend();
        }
    }

    /// True: something of it is to be done, or was.
    fn store(&mut self, key: &str, k: Kept) -> bool {
        let was = self.kept.get(key).cloned();
        let k = Kept { more: if k.more < 1.005 { 1.0 } else { k.more }, ..k };
        let new = (k.auto || k.more > 1.0 || !k.also.is_empty()).then_some(k);
        let any = new.is_some() || was.is_some();
        if was != new {
            match new {
                Some(k) => self.kept.insert(key.to_string(), k),
                None => self.kept.remove(key),
            };
            self.unsaved = Some(Instant::now());
            self.broken.clear();
        }
        any
    }

    /// Sends an app to a device. `stay`: it's there from then on, whatever
    /// the default is; otherwise it follows the default.
    /// `level`: its volume there, if not the one it has.
    fn go(&mut self, key: &str, to: &str, stay: bool, level: Option<(f32, bool)>) {
        if key == SYSTEM || !self.devs.iter().any(|d| d.id == to && !d.mic) {
            return;
        }
        if let Some(level) = level.or_else(|| self.front(key).map(Ses::own_level)) {
            self.level_there(key, to, level);
        }
        // It may have been there already, as one of its other devices.
        let mut k = self.kept(key);
        if !k.also.is_empty() {
            k.also.retain(|a| a.device != to);
            k.home = to.to_string();
            self.store(key, k);
        }
        let own = stay.then_some(to);
        if let Some(g) = &self.given {
            for p in self.pids(key) {
                if let Err(e) = g.set(p, eRender, own) {
                    crate::log::warn(&format!("sending {key} to another device: {e}"));
                }
            }
        }
        self.pinned.insert(key.to_string(), own.map(String::from));
        self.carried.remove(key);
        self.moved.insert(key.to_string(), (to.to_string(), Instant::now()));
        self.tend();
    }

    /// The state as the panel shows it.
    fn publish(&mut self) {
        let mut out: Vec<Device> = Vec::new();
        let mut shown: Vec<(usize, App)> = Vec::new();
        let mut new: Vec<(String, (String, String))> = Vec::new();
        let mut heard: Vec<(String, (f32, bool))> = Vec::new();
        let peaks: HashMap<u32, (Vec<(String, f32)>, f32)> = self.boosts.iter().map(|(p, b)| (*p, (b.peaks(), b.gain_db()))).collect();
        for d in &self.devs {
            unsafe {
                out.push(Device {
                    id: d.id.clone(),
                    given: String::new(),
                    name: if d.name.is_empty() { d.about.clone() } else { d.name.clone() },
                    about: d.about.clone(),
                    mic: d.mic,
                    headphones: d.headphones,
                    main: d.id == self.main[d.mic as usize],
                    volume: d.volume.GetMasterVolumeLevelScalar().unwrap_or(0.0),
                    mute: d.volume.GetMute().is_ok_and(|m| m.as_bool()),
                    peak: if self.open { d.meter.GetPeakValue().unwrap_or(0.0) } else { 0.0 },
                    apps: Vec::new(),
                });
            }
        }
        out.iter_mut().for_each(dress);
        let mut keys: Vec<String> = self.sessions().map(|(_, s)| s.key.clone()).collect();
        keys.sort_unstable();
        keys.dedup();
        for k in keys {
            let home = self.home(&k);
            let Some(at) = self.devs.iter().position(|d| d.id == home) else { continue };
            let mine: Vec<&Ses> = self.sessions().filter(|(_, s)| s.key == k).map(|(_, s)| s).collect();
            let Some(first) = self.front(&k) else { continue };
            let (own, mute) = first.own_level();
            let silent = first.level().1;
            let kept = self.kept(&k);
            let boosted = mine.iter().find_map(|s| peaks.get(&s.pid));
            let loud = |device: &str| boosted.and_then(|b| b.0.iter().find(|p| p.0 == device)).map_or(0.0, |p| p.1);
            let peak = match boosted {
                _ if !self.open => 0.0,
                Some(_) => loud(&home),
                None => mine.iter().map(|s| unsafe { s.meter.GetPeakValue().unwrap_or(0.0) }).fold(0.0, f32::max) * own,
            };
            let (name, path) = match self.names.get(&k) {
                _ if k == SYSTEM => Default::default(),
                Some(n) => n.clone(),
                None => {
                    let (pid, path) = host(first.pid).unwrap_or_default();
                    new.push((k.clone(), (name_of(pid, &path), path)));
                    new.last().unwrap().1.clone()
                }
            };
            // Turned down from Windows' own mixer meanwhile: that counts.
            let volume = if own < 0.995 { own } else { kept.more.max(own) };
            let playing = mine.iter().any(|s| s.state == AudioSessionStateActive);
            let blocked = self.blocked.contains(&k);
            let broken = mine.iter().any(|s| self.broken.contains(&s.pid));
            for a in kept.also.iter().filter(|a| a.device != home) {
                let Some(at) = self.devs.iter().position(|d| d.id == a.device && !d.mic) else { continue };
                let mute = a.mute || silent;
                shown.push((
                    at,
                    App {
                        key: k.clone(),
                        name: name.clone(),
                        path: path.clone(),
                        volume: a.volume,
                        mute,
                        peak: if mute || !self.open { 0.0 } else { loud(&a.device) },
                        auto: kept.auto,
                        gain: boosted.map_or(0.0, |b| b.1),
                        playing,
                        blocked,
                        copy: true,
                        fault: !blocked && (broken || self.faulty.contains_key(&a.device)),
                        ..Default::default()
                    },
                ));
            }
            if !kept.also.is_empty() {
                heard.push((k.clone(), (volume, mute)));
            }
            shown.push((
                at,
                App {
                    name,
                    path,
                    volume,
                    mute,
                    peak: if mute { 0.0 } else { peak },
                    auto: kept.auto,
                    gain: boosted.map_or(0.0, |b| b.1),
                    pinned: self.pinned.get(&k).is_some_and(|p| p.is_some()),
                    away: home != self.main[0],
                    playing,
                    blocked,
                    copy: false,
                    fault: false,
                    key: k,
                },
            ));
        }
        self.names.extend(new);
        self.heard = heard.into_iter().collect();
        // By name, the system's own sounds last.
        shown.sort_by_key(|(_, a)| (a.key == SYSTEM, a.name.to_lowercase()));
        for (at, a) in shown {
            out[at].apps.push(a);
        }
        // The default one first, microphones last.
        out.sort_by_key(|d| (d.mic, !d.main));
        let mut st = STATE.lock().unwrap();
        if *st != out {
            *st = out;
            drop(st);
            if !TOLD.swap(true, Relaxed) {
                crate::events::emit(crate::events::Event::Mixer);
            }
        }
    }
}

/// `--sound-guard <pid>`: waits for InputForge to end. If it ended without
/// putting back the volumes of the apps it played, this does.
pub fn stand_guard(pid: u32) {
    use windows::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, INFINITE);
        }
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(all) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return };
        let Ok(list) = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(sessions) = list.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)).and_then(|m| m.GetSessionEnumerator()) else { continue };
            for i in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(c) = sessions.GetSession(i).and_then(|s| s.cast::<IChannelAudioVolume>()) else { continue };
                let n = c.GetChannelCount().unwrap_or(0);
                if n > 0 && (0..n).all(|i| c.GetChannelVolume(i).is_ok_and(|v| v <= QUIET * 1.5)) {
                    let _ = c.SetAllVolumes(&vec![1.0; n as usize], &OURS);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_has_the_name_it_was_given() {
        let all = json!({ "a": { "name": "My headset", "head": true }, "b": { "name": "", "head": true }, "c": { "name": "Desk", "head": null } });
        *NAMED.lock().unwrap() = named(all.as_object().unwrap());
        let look = |id: &str, headphones: bool| {
            let mut d = Device { id: id.into(), name: "Speakers".into(), headphones, ..Default::default() };
            dress(&mut d);
            (d.name, d.given, d.headphones)
        };
        let own = "Speakers".to_string();
        assert_eq!(look("a", false), ("My headset".into(), own.clone(), true));
        assert_eq!(look("b", false), (own.clone(), own.clone(), true));
        assert_eq!(look("c", true), ("Desk".into(), own.clone(), true));
        assert_eq!(look("other", false), (own.clone(), own, false));
        NAMED.lock().unwrap().clear();
    }

    fn also(device: &str, volume: f32, mute: bool) -> Also {
        Also { device: device.into(), volume, mute }
    }

    #[test]
    fn devices_an_app_plays_on_are_kept() {
        let k = Kept { more: 1.5, auto: true, also: vec![also("b", 0.25, false), also("c", 2.0, true)], home: "a".into() };
        assert_eq!(Kept::read(&k.write()), k);
        // As saved before there were several.
        assert_eq!(Kept::read(&json!({ "more": 2.0, "auto": false })), Kept { more: 2.0, ..Kept::default() });
        assert_eq!(Kept { more: 2.0, ..Kept::default() }.write(), json!({ "more": 2.0, "auto": false }));
    }

    #[test]
    fn a_new_default_keeps_the_same_devices() {
        let mut k = Kept { also: vec![also("b", 0.25, false), also("c", 1.0, true)], home: "a".into(), ..Kept::default() };
        // To one of them: they trade places, each as loud as it was.
        assert_eq!(k.settle("b", Some((0.75, false))), Some((0.25, false)));
        assert_eq!(k.also, [also("a", 0.75, false), also("c", 1.0, true)]);
        // To another one: that takes the place of its own.
        assert_eq!(k.settle("d", Some((0.25, false))), None);
        assert_eq!((k.also.len(), k.home.as_str()), (2, "d"));
        // And back.
        assert_eq!(k.settle("a", None), Some((0.75, false)));
        assert_eq!(k.also, [also("d", 0.75, false), also("c", 1.0, true)]);
    }

    #[test]
    fn muted_on_its_own_device_only() {
        assert_eq!(Under { mute: true, low: None }.part(), 0.0);
        assert_eq!(Under::default().part(), 1.0);
        assert!((Under { mute: false, low: Some(0.02) }.part() * LOW - 0.02).abs() < 1e-6);
    }

    /// Every app's sounds are looked at again all the time while one of them
    /// is played by us. (Only looks: no volume is touched.)
    #[test]
    fn looking_leaves_nothing_behind() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let Ok(all) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }) else { return };
        let given = policy::AppDevices::new();
        let mut n = 0;
        let each = crate::ram::tests::stays("the apps' sounds", 100, || unsafe {
            n = 0;
            let Ok(list) = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(d) = list.Item(i) else { continue };
                let _ = d.GetId().map(|p| crate::ram::take_text(p));
                let Ok(m) = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let Ok(all) = m.GetSessionEnumerator() else { continue };
                for i in 0..all.GetCount().unwrap_or(0) {
                    let Ok(c) = all.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                    n += 1;
                    let _ = c.GetSessionInstanceIdentifier().map(|p| crate::ram::take_text(p));
                    let _ = c.GetState();
                    let pid = c.GetProcessId().unwrap_or(0);
                    let _ = (host(pid), given.as_ref().and_then(|g| g.get(pid, eRender)));
                }
            }
        });
        assert!(each < 100.0, "{each} bytes stay for {n} sounds");
    }
}
