//! Gamepads: an Xbox-style controller read through XInput, or a
//! PlayStation one (DualShock 4, DualSense) read through HID (playstation.rs).
//!
//! Its buttons reach the engine like any key ("Gamepad" device: "A", "LB",
//! "Up"…), so a profile can bind them to keys and macros. With the virtual
//! controller on, InputForge also plugs in a controller of its own (ViGEmBus)
//! and sends games the real one's state, changed: buttons swapped, the sticks
//! swapped or turned, a dead zone, and without the buttons a profile uses.
//! A hiding driver (hidhide.rs) keeps games from seeing the real one as well;
//! drivers.rs installs both drivers when asked.

pub mod drivers;
pub mod hidhide;
pub mod playstation;

use crate::data::Key;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::XboxController::{XINPUT_STATE, XINPUT_VIBRATION, XInputGetBatteryInformation, XInputGetState, XInputSetState, XINPUT_BATTERY_INFORMATION, BATTERY_DEVTYPE_GAMEPAD};

/// The buttons, as InputForge names them, with their XInput bits. LT and RT
/// are the triggers pressed past `PRESS`; they get bits of their own.
pub const BUTTONS: [(&str, u32); 18] = [
    ("A", 0x1000),
    ("B", 0x2000),
    ("X", 0x4000),
    ("Y", 0x8000),
    ("LB", 0x0100),
    ("RB", 0x0200),
    ("LT", LT),
    ("RT", RT),
    ("Back", 0x0020),
    ("Start", 0x0010),
    ("Guide", 0x0400),
    ("LS", 0x0040),
    ("RS", 0x0080),
    ("Up", 0x0001),
    ("Down", 0x0002),
    ("Left", 0x0004),
    ("Right", 0x0008),
    // A PlayStation controller's touchpad pressed (Xbox ones have none).
    ("Touch", TOUCH),
];
pub const LT: u32 = 1 << 16;
pub const RT: u32 = 1 << 17;
pub const TOUCH: u32 = 1 << 18;
/// A trigger counts as pressed from here (0–255).
const PRESS: u8 = 40;

pub fn bit(name: &str) -> u32 {
    BUTTONS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b).unwrap_or(0)
}

pub fn is_button(name: &str) -> bool {
    bit(name) != 0
}

/// How the virtual controller changes what the real one does.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Plug in InputForge's own controller and send games the changed state.
    pub virtual_pad: bool,
    /// Hide the real controller from games.
    pub hide: bool,
    /// A button and what it does instead ("" nothing). Missing: itself.
    pub map: HashMap<String, String>,
    pub swap_sticks: bool,
    pub invert_ly: bool,
    pub invert_ry: bool,
    /// Stick dead zone, 0.0–0.5 of the way out.
    pub deadzone: f32,
    /// A PlayStation controller's light bar, brightness applied; None leaves it be.
    pub light: Option<[u8; 3]>,
    /// The colour picked (an index in LIGHTS) and the brightness (percent), as saved.
    pub light_pick: Option<usize>,
    pub light_level: i64,
}

impl Default for Config {
    fn default() -> Config {
        Config { virtual_pad: false, hide: false, map: HashMap::new(), swap_sticks: false, invert_ly: false, invert_ry: false, deadzone: 0.0, light: None, light_pick: None, light_level: 100 }
    }
}

/// Light bar colours offered (Settings › Gamepad › Light is the index).
pub const LIGHTS: [[u8; 3]; 10] = [
    [0, 0, 0],       // off
    [0, 80, 255],    // blue
    [0, 210, 255],   // cyan
    [0, 255, 70],    // green
    [255, 200, 0],   // yellow
    [255, 90, 0],    // orange
    [255, 0, 25],    // red
    [255, 0, 150],   // pink
    [140, 40, 255],  // purple
    [255, 255, 255], // white
];

/// Light bar brightness choices (percent).
pub const LIGHT_LEVELS: [i64; 5] = [10, 25, 50, 75, 100];

/// Dead zone choices offered (percent).
pub const DEADZONES: [i64; 6] = [0, 5, 10, 15, 20, 25];

impl Config {
    /// From the "Gamepad" settings.
    pub fn from_settings(v: &serde_json::Value) -> Config {
        let map = v["Map"]
            .as_object()
            .map(|m| m.iter().filter(|(k, _)| is_button(k)).filter_map(|(k, t)| Some((k.clone(), t.as_str()?.to_string()))).filter(|(_, t)| t.is_empty() || is_button(t)).collect())
            .unwrap_or_default();
        Config {
            virtual_pad: v["Virtual"].as_bool().unwrap_or(false),
            hide: v["Hide"].as_bool().unwrap_or(false),
            map,
            swap_sticks: v["SwapSticks"].as_bool().unwrap_or(false),
            invert_ly: v["InvertLY"].as_bool().unwrap_or(false),
            invert_ry: v["InvertRY"].as_bool().unwrap_or(false),
            deadzone: v["Deadzone"].as_i64().unwrap_or(0).clamp(0, 50) as f32 / 100.0,
            light_pick: v["Light"].as_i64().filter(|i| (0..LIGHTS.len() as i64).contains(i)).map(|i| i as usize),
            light_level: v["LightLevel"].as_i64().unwrap_or(100).clamp(1, 100),
            light: v["Light"].as_i64().filter(|i| (0..LIGHTS.len() as i64).contains(i)).map(|i| {
                let level = v["LightLevel"].as_i64().unwrap_or(100).clamp(1, 100) as u32;
                LIGHTS[i as usize].map(|c| (c as u32 * level / 100) as u8)
            }),
        }
    }

    /// What `from` does now.
    pub fn target<'a>(&'a self, from: &'a str) -> &'a str {
        self.map.get(from).map(String::as_str).unwrap_or(from)
    }
}

/// The controller as it is now, for the Gamepad page.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub connected: bool,
    /// What it is: "Xbox controller", "DualShock 4", "DualSense"…
    pub model: String,
    /// A PlayStation controller (its buttons go by their own names).
    pub playstation: bool,
    /// XInput slot, 0–3.
    pub slot: u32,
    /// Buttons held (BUTTONS bits).
    pub mask: u32,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    /// 0 empty … 3 full, 4 wired, -1 unknown.
    pub battery: i32,
    /// The virtual controller is plugged in.
    pub virtual_on: bool,
    /// ViGEmBus: 0 not installed, 1 ready, 2 failed.
    pub bus: i32,
    /// Something went wrong (shown on the page), else empty.
    pub problem: String,
    /// Hiding is on, but the driver isn't attached to the controller yet: it
    /// has to be unplugged and plugged in again (or switched off and on).
    pub replug: bool,
}

struct Shared {
    config: Mutex<Config>,
    config_gen: AtomicU64,
    live: Mutex<Live>,
    /// Buttons pressed on the virtual controller by bindings ("Gamepad" keys).
    forced: AtomicU32,
    /// Rumble the games asked the virtual controller for: large << 8 | small.
    rumble: AtomicU32,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared {
        config: Mutex::new(Config::default()),
        config_gen: AtomicU64::new(0),
        live: Mutex::new(Live { battery: -1, ..Default::default() }),
        forced: AtomicU32::new(0),
        rumble: AtomicU32::new(0),
    })
}

pub fn live() -> Live {
    shared().live.lock().unwrap().clone()
}

pub fn config() -> Config {
    shared().config.lock().unwrap().clone()
}

/// New settings: the reader picks them up on its next round.
pub fn configure(c: Config) {
    let s = shared();
    let hide_changed = {
        let mut cur = s.config.lock().unwrap();
        let changed = cur.hide != c.hide || cur.virtual_pad != c.virtual_pad;
        *cur = c;
        changed
    };
    s.config_gen.fetch_add(1, Ordering::Relaxed);
    if hide_changed {
        apply_hiding();
    }
}

/// The setups: Global (Settings › Gamepad, which also holds the controller's
/// own settings: virtual, hiding, light bar) and each profile's own one
/// (its "Gamepad"). A profile's setup is whole: nothing in it comes from
/// Global, and a profile without one uses Global.
#[derive(Default)]
struct Setups {
    global: serde_json::Value,
    profiles: HashMap<String, serde_json::Value>,
    /// The profile on now (its app is in front).
    active: String,
}

fn setups() -> &'static Mutex<Setups> {
    static S: OnceLock<Mutex<Setups>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Setups::default()))
}

/// What the controller does now: the controller's own settings from Global,
/// the layout from the profile on now if it has a setup, else from Global.
fn effective(s: &Setups) -> Config {
    let mut c = Config::from_settings(&s.global);
    if let Some(v) = s.profiles.get(&s.active) {
        let l = Config::from_settings(v);
        c.map = l.map;
        c.swap_sticks = l.swap_sticks;
        c.invert_ly = l.invert_ly;
        c.invert_ry = l.invert_ry;
        c.deadzone = l.deadzone;
    }
    c
}

/// The settings saved in data.db (again after they change).
pub fn load_settings() {
    let doc = crate::app::app().store.lock().unwrap().doc.clone();
    let c = {
        let mut s = setups().lock().unwrap();
        s.global = doc["Settings"]["Gamepad"].clone();
        s.profiles = doc["Profiles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["Gamepad"].is_object())
            .filter_map(|p| Some((p["Name"].as_str()?.to_string(), p["Gamepad"].clone())))
            .collect();
        effective(&s)
    };
    configure(c);
}

/// The profile on now changed: its setup (or Global) takes over.
pub fn use_profile(name: &str) {
    let c = {
        let mut s = setups().lock().unwrap();
        if s.active == name {
            return;
        }
        let differs = s.profiles.contains_key(&s.active) || s.profiles.contains_key(name);
        s.active = name.to_string();
        if !differs {
            return;
        }
        crate::log::info(&format!("gamepad: {} setup", if s.profiles.contains_key(name) { name } else { "Global" }));
        effective(&s)
    };
    configure(c);
}

/// The profile whose own setup is on now, or "" when it's Global's.
pub fn setup_on() -> String {
    let s = setups().lock().unwrap();
    if s.profiles.contains_key(&s.active) { s.active.clone() } else { String::new() }
}

/// A setup as saved: Global's ("") or a profile's (None: it has none).
pub fn setup_of(profile: &str) -> Option<serde_json::Value> {
    let s = setups().lock().unwrap();
    if profile.is_empty() { Some(s.global.clone()) } else { s.profiles.get(profile).cloned() }
}

/// The profiles with a setup of their own.
pub fn profiles_with_setups() -> Vec<String> {
    let s = setups().lock().unwrap();
    let mut v: Vec<String> = s.profiles.keys().cloned().collect();
    v.sort_by_key(|n| n.to_lowercase());
    v
}

/// Hiding on or off to match the settings (only while the virtual
/// controller is on: hidden with nothing in its place, games see nothing).
pub fn apply_hiding() {
    let c = config();
    let on = c.hide && c.virtual_pad;
    std::thread::spawn(move || {
        // One at a time (a controller plugged in while the page turns it on).
        static BUSY: Mutex<()> = Mutex::new(());
        let _one = BUSY.lock();
        if hidhide::state() != hidhide::State::Ready {
            shared().live.lock().unwrap().replug = false;
            return;
        }
        let r = hidhide::set_hidden(on);
        // A controller plugged in before the driver came can't be hidden
        // until it's plugged in again: try that for the person, else ask.
        let mut loose = if on && r.is_ok() { hidhide::unattached() } else { Vec::new() };
        if !loose.is_empty() {
            crate::log::info(&format!("hiding: not attached to {loose:?}; starting them again"));
            // Once each: starting it again unplugs it for a moment, and it's found again.
            static TRIED: Mutex<Vec<String>> = Mutex::new(Vec::new());
            let fresh: Vec<String> = {
                let mut t = TRIED.lock().unwrap();
                let fresh: Vec<String> = loose.iter().filter(|id| !t.contains(id)).cloned().collect();
                t.extend(fresh.iter().cloned());
                fresh
            };
            for id in &fresh {
                hidhide::restart(id);
            }
            if !fresh.is_empty() {
                std::thread::sleep(Duration::from_millis(1500));
                loose = hidhide::unattached();
            }
            if !loose.is_empty() {
                crate::log::info("hiding: still not attached; asking to plug the controller in again");
            }
        }
        let mut l = shared().live.lock().unwrap();
        l.replug = !loose.is_empty();
        match r {
            Ok(()) => {
                if l.problem.starts_with("Hiding: ") {
                    l.problem.clear();
                }
            }
            Err(e) => {
                crate::log::warn(&format!("hiding the controller: {e}"));
                l.problem = format!("Hiding: {e}");
            }
        }
    });
}

/// Before InputForge closes: games see the real controller again.
pub fn shutdown() {
    if config().hide && hidhide::state() == hidhide::State::Ready {
        let _ = hidhide::set_hidden(false);
    }
}

/// A binding presses or lets go of a button on the virtual controller.
pub fn press(name: &str, down: bool) {
    let b = bit(name);
    if down {
        shared().forced.fetch_or(b, Ordering::Relaxed);
    } else {
        shared().forced.fetch_and(!b, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- XInput

type GetState = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

/// XInputGetStateEx (ordinal 100): the same, with the Guide button.
fn get_state_ex() -> Option<GetState> {
    static F: OnceLock<Option<GetState>> = OnceLock::new();
    *F.get_or_init(|| unsafe {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let h = LoadLibraryW(windows::core::w!("xinput1_4.dll")).ok()?;
        let f = GetProcAddress(h, windows::core::PCSTR(100usize as *const u8))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(f))
    })
}

fn read(slot: u32) -> Option<XINPUT_STATE> {
    let mut st = XINPUT_STATE::default();
    let r = unsafe {
        match get_state_ex() {
            Some(f) => f(slot, &mut st),
            None => XInputGetState(slot, &mut st),
        }
    };
    (r == 0).then_some(st)
}

fn battery(slot: u32) -> i32 {
    let mut b = XINPUT_BATTERY_INFORMATION::default();
    if unsafe { XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut b) } != 0 {
        return -1;
    }
    match b.BatteryType.0 {
        1 => 4,         // wired
        0 | 0xFF => -1, // disconnected, unknown
        _ => b.BatteryLevel.0 as i32,
    }
}

fn mask_of(st: &XINPUT_STATE) -> u32 {
    let g = &st.Gamepad;
    let mut m = g.wButtons.0 as u32 & 0xF7FF;
    if g.bLeftTrigger >= PRESS {
        m |= LT;
    }
    if g.bRightTrigger >= PRESS {
        m |= RT;
    }
    m
}

// ---------------------------------------------------------------- the virtual controller

struct Virtual {
    pad: vigem_client::Xbox360Wired<vigem_client::Client>,
    /// Its XInput slot, so it isn't read as the real one.
    slot: Option<u32>,
}

impl Virtual {
    fn plug() -> Result<Virtual, vigem_client::Error> {
        let client = vigem_client::Client::connect()?;
        let mut pad = vigem_client::Xbox360Wired::new(client, vigem_client::TargetId::XBOX360_WIRED);
        pad.plugin()?;
        pad.wait_ready()?;
        let slot = user_index(&mut pad);
        if let Ok(n) = pad.request_notification() {
            n.spawn_thread(|_, n| {
                shared().rumble.store((n.large_motor as u32) << 8 | n.small_motor as u32, Ordering::Relaxed);
            });
        }
        Ok(Virtual { pad, slot })
    }
}

/// A new controller gets its XInput slot once Windows has set it up: a
/// moment after it's plugged in.
fn user_index(pad: &mut vigem_client::Xbox360Wired<vigem_client::Client>) -> Option<u32> {
    for _ in 0..40 {
        if let Ok(n) = pad.get_user_index() {
            return Some(n);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn bus_error(e: vigem_client::Error) -> (i32, String) {
    match e {
        vigem_client::Error::BusNotFound => (0, String::new()),
        e => (2, format!("ViGEmBus: {e}")),
    }
}

/// Is ViGEmBus there? (Without plugging anything in.)
pub fn bus_ready() -> bool {
    vigem_client::Client::connect().is_ok()
}

/// The changed state the virtual controller sends: the buttons a binding
/// uses are left out (`taken`), the rest go where the map says.
pub fn changed(st: &XINPUT_STATE, extra: u32, c: &Config, taken: u32, forced: u32) -> vigem_client::XGamepad {
    let g = &st.Gamepad;
    let held = mask_of(st) | extra;
    let (mut buttons, mut lt, mut rt) = (0u16, 0u8, 0u8);
    for (name, b) in BUTTONS {
        // The trigger's own pull, or all the way for a button.
        let amount = match name {
            "LT" => g.bLeftTrigger,
            "RT" => g.bRightTrigger,
            _ => 255,
        };
        let on = held & b != 0 && taken & b == 0;
        let forced_on = forced & b != 0;
        if !on && !forced_on {
            continue;
        }
        // Pressed by a binding: as it is. From the controller: where it's mapped.
        for (to, amount) in [(if on { c.target(name) } else { "" }, if on { amount } else { 0 }), (if forced_on { name } else { "" }, 255)] {
            match to {
                "" => {}
                "LT" => lt = lt.max(if name == "LT" || name == "RT" { amount } else { 255 }),
                "RT" => rt = rt.max(if name == "LT" || name == "RT" { amount } else { 255 }),
                t => buttons |= bit(t) as u16,
            }
        }
    }
    // The triggers' small pulls (below PRESS) still go through as they are.
    if taken & LT == 0 && c.target("LT") == "LT" {
        lt = lt.max(g.bLeftTrigger);
    }
    if taken & RT == 0 && c.target("RT") == "RT" {
        rt = rt.max(g.bRightTrigger);
    }
    let dz = |x: i16, y: i16| -> (i16, i16) {
        let (fx, fy) = (x as f32 / 32767.0, y as f32 / 32767.0);
        let m = (fx * fx + fy * fy).sqrt();
        if m <= c.deadzone || m == 0.0 {
            return (0, 0);
        }
        let k = ((m - c.deadzone) / (1.0 - c.deadzone)).min(1.0) / m;
        ((fx * k * 32767.0).round().clamp(-32768.0, 32767.0) as i16, (fy * k * 32767.0).round().clamp(-32768.0, 32767.0) as i16)
    };
    let flip = |v: i16| (-(v as i32)).clamp(-32768, 32767) as i16;
    let (mut lx, mut ly) = dz(g.sThumbLX, g.sThumbLY);
    let (mut rx, mut ry) = dz(g.sThumbRX, g.sThumbRY);
    if c.invert_ly {
        ly = flip(ly);
    }
    if c.invert_ry {
        ry = flip(ry);
    }
    if c.swap_sticks {
        std::mem::swap(&mut lx, &mut rx);
        std::mem::swap(&mut ly, &mut ry);
    }
    vigem_client::XGamepad { buttons: vigem_client::XButtons(buttons), left_trigger: lt, right_trigger: rt, thumb_lx: lx, thumb_ly: ly, thumb_rx: rx, thumb_ry: ry }
}

// ---------------------------------------------------------------- the reader

/// Starts reading controllers (once).
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    shared().live.lock().unwrap().bus = if bus_ready() { 1 } else { 0 };
    std::thread::Builder::new().name("gamepad".into()).spawn(run).ok();
}

fn run() {
    crate::priority::first();
    let s = shared();
    let mut config = config();
    let mut seen = s.config_gen.load(Ordering::Relaxed);
    let mut slot: Option<u32> = None;
    // A PlayStation controller, when that's the one (then `slot` is None).
    let mut ps: Option<playstation::Pad> = None;
    let mut virt: Option<Virtual> = None;
    // Don't try plugging in again and again when it fails.
    let mut plug_after = Instant::now();
    let mut last_scan = Instant::now() - Duration::from_secs(5);
    let mut last_battery = Instant::now() - Duration::from_secs(60);
    let mut held = 0u32;
    // Buttons a binding took when pressed: kept from the game until let go.
    let mut taken = 0u32;
    let mut rumble = 0u32;
    let mut last_sent: Option<vigem_client::XGamepad> = None;
    // The light bar as last set on this controller (None: not yet).
    let mut lit: Option<Option<[u8; 3]>> = None;
    let mut nav = Nav::default();
    loop {
        let g = s.config_gen.load(Ordering::Relaxed);
        if g != seen {
            seen = g;
            config = self::config();
        }

        // The virtual controller: in while wanted and a real one is there.
        let want = config.virtual_pad && (slot.is_some() || ps.is_some());
        if want && virt.is_none() && Instant::now() >= plug_after {
            match Virtual::plug() {
                Ok(v) => {
                    crate::log::info(&format!("gamepad: virtual controller plugged in (slot {:?})", v.slot));
                    virt = Some(v);
                    last_sent = None;
                    let mut l = s.live.lock().unwrap();
                    l.bus = 1;
                    l.virtual_on = true;
                    if l.problem.starts_with("ViGEmBus") {
                        l.problem.clear();
                    }
                }
                Err(e) => {
                    let (bus, problem) = bus_error(e);
                    crate::log::warn(&format!("gamepad: virtual controller failed: {e}"));
                    let mut l = s.live.lock().unwrap();
                    l.bus = bus;
                    l.problem = problem;
                    plug_after = Instant::now() + Duration::from_secs(10);
                }
            }
        } else if !want && virt.is_some() {
            if let Some(mut v) = virt.take() {
                let _ = v.pad.unplug();
            }
            s.live.lock().unwrap().virtual_on = false;
            crate::log::info("gamepad: virtual controller unplugged");
        }
        let own = virt.as_ref().and_then(|v| v.slot);

        // Which controller is the real one: an XInput slot, else a PlayStation one.
        if slot.is_none() && ps.is_none() {
            if last_scan.elapsed() < Duration::from_millis(1500) {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            last_scan = Instant::now();
            slot = (0..4).filter(|n| Some(*n) != own).find(|n| read(*n).is_some());
            if slot.is_none() {
                ps = playstation::Pad::find();
                lit = None;
            }
            if slot.is_none() && ps.is_none() {
                continue;
            }
            if let Some(n) = slot {
                crate::log::info(&format!("gamepad: controller in slot {n}"));
            }
            last_battery = Instant::now() - Duration::from_secs(60);
            if config.hide && config.virtual_pad {
                apply_hiding();
            }
            let mut l = s.live.lock().unwrap();
            l.connected = true;
            l.slot = slot.unwrap_or(0);
            l.playstation = ps.is_some();
            l.model = ps.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Xbox controller".into());
        }
        let n = slot.unwrap_or(0);
        let reading = match &ps {
            Some(p) => p.read().map(|r| (r.state, if r.touch { TOUCH } else { 0 }, r.battery)),
            None => read(n).map(|st| (st, 0, -2)),
        };
        let Some((st, extra, ps_battery)) = reading else {
            // Gone: what it held is let go.
            crate::log::info("gamepad: controller gone");
            release(held);
            held = 0;
            taken = 0;
            slot = None;
            ps = None;
            let mut l = s.live.lock().unwrap();
            *l = Live { battery: -1, bus: l.bus, problem: l.problem.clone(), virtual_on: l.virtual_on, replug: l.replug, ..Default::default() };
            continue;
        };

        if let Some(p) = &ps
            && lit != Some(config.light)
        {
            // Left alone when not set; once set, "not set" means back to the default blue.
            if config.light.is_some() || lit.is_some_and(|l| l.is_some()) {
                p.light(Some(config.light.unwrap_or([0, 0, 64])));
            }
            lit = Some(config.light);
        }

        // Presses and releases go to the engine like keys; while Big Picture
        // is in front they drive it instead.
        let now = mask_of(&st) | extra;
        if nav.active() {
            if held != 0 {
                release(held);
                taken = 0;
            }
            held = now;
            nav.step(now, st.Gamepad.sThumbLX, st.Gamepad.sThumbLY);
        }
        let diff = now ^ held;
        if diff != 0 {
            for (name, b) in BUTTONS {
                if diff & b == 0 {
                    continue;
                }
                let down = now & b != 0;
                let v = crate::engine::engine().on_input(Key::Pad(name.to_string()), down);
                if down && v == crate::engine::Verdict::Block {
                    taken |= b;
                } else if !down {
                    taken &= !b;
                }
            }
            held = now;
        }

        {
            let mut l = s.live.lock().unwrap();
            let g = &st.Gamepad;
            l.mask = now;
            l.lt = g.bLeftTrigger;
            l.rt = g.bRightTrigger;
            l.lx = g.sThumbLX;
            l.ly = g.sThumbLY;
            l.rx = g.sThumbRX;
            l.ry = g.sThumbRY;
            if ps_battery != -2 {
                l.battery = ps_battery;
            } else if last_battery.elapsed() > Duration::from_secs(30) {
                last_battery = Instant::now();
                l.battery = battery(n);
            }
        }

        if let Some(v) = virt.as_mut() {
            let out = changed(&st, extra, &config, taken, s.forced.load(Ordering::Relaxed));
            if last_sent != Some(out) {
                if v.pad.update(&out).is_ok() {
                    last_sent = Some(out);
                }
            }
            // What the game asks to rumble, on the real one.
            let r = s.rumble.load(Ordering::Relaxed);
            if r != rumble {
                rumble = r;
                match &ps {
                    Some(p) => p.rumble(((r >> 8) & 0xFF) as u8, (r & 0xFF) as u8),
                    None => {
                        let vib = XINPUT_VIBRATION { wLeftMotorSpeed: ((r >> 8) & 0xFF) as u16 * 257, wRightMotorSpeed: (r & 0xFF) as u16 * 257 };
                        unsafe {
                            let _ = XInputSetState(n, &vib);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// The Big Picture window while it's open (its HWND), else 0.
pub static NAV_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Big Picture's controller: presses, and the d-pad or left stick held
/// repeating like a key.
#[derive(Default)]
struct Nav {
    prev: u32,
    dirs: u32,
    /// How many times the held direction came again: it speeds up.
    held: u32,
    next: Option<Instant>,
    checked: Option<Instant>,
    front: bool,
}

impl Nav {
    /// Big Picture is open and in front (asked of Windows every 50 ms).
    fn active(&mut self) -> bool {
        let h = NAV_HWND.load(Ordering::Relaxed);
        if h == 0 {
            self.front = false;
            return false;
        }
        if self.checked.is_none_or(|t| t.elapsed() > Duration::from_millis(50)) {
            self.checked = Some(Instant::now());
            let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
            let front = fg.0 as isize == h;
            if front && !self.front {
                // Coming in: what's held now doesn't count as pressed.
                self.prev = u32::MAX;
            }
            self.front = front;
        }
        self.front
    }

    fn step(&mut self, mask: u32, lx: i16, ly: i16) {
        const STICK: i16 = 16000;
        let mut m = mask;
        if lx > STICK {
            m |= bit("Right");
        } else if lx < -STICK {
            m |= bit("Left");
        }
        if ly > STICK {
            m |= bit("Up");
        } else if ly < -STICK {
            m |= bit("Down");
        }
        if self.prev == u32::MAX {
            self.prev = m;
            self.dirs = m & 0xF;
            self.next = Some(Instant::now() + Duration::from_millis(400));
        }
        let pressed = m & !self.prev & !0xF;
        for (name, b) in BUTTONS {
            if pressed & b != 0 {
                crate::events::emit(crate::events::Event::Nav(name));
            }
        }
        let dirs = m & 0xF;
        let now = Instant::now();
        if dirs != self.dirs {
            let new = dirs & !self.dirs;
            self.dirs = dirs;
            self.held = 0;
            if new != 0 {
                Self::dir(new);
                self.next = Some(now + Duration::from_millis(380));
            }
        } else if dirs != 0 && self.next.is_some_and(|t| now >= t) {
            Self::dir(dirs);
            self.held += 1;
            self.next = Some(now + Duration::from_millis(if self.held < 6 { 110 } else { 75 }));
        }
        self.prev = m;
    }

    fn dir(bits: u32) {
        let low = bits & bits.wrapping_neg();
        if let Some((name, _)) = BUTTONS.iter().find(|(_, b)| *b == low) {
            crate::events::emit(crate::events::Event::Nav(name));
        }
    }
}

fn release(held: u32) {
    for (name, b) in BUTTONS {
        if held & b != 0 {
            crate::engine::engine().on_input(Key::Pad(name.to_string()), false);
        }
    }
}

/// `--fake-pad [seconds]`: plugs in a ViGEm controller that presses its
/// buttons and moves its sticks by itself, for trying InputForge without a
/// real one. Run it beside InputForge; it reads it like a real controller.
pub fn fake_pad(seconds: u64) {
    let client = match vigem_client::Client::connect() {
        Ok(c) => c,
        Err(e) => {
            println!("ViGEmBus: {e}");
            return;
        }
    };
    let mut pad = vigem_client::Xbox360Wired::new(client, vigem_client::TargetId::XBOX360_WIRED);
    if let Err(e) = pad.plugin().and_then(|_| pad.wait_ready()) {
        println!("plug in: {e}");
        return;
    }
    println!("fake controller in slot {:?}", user_index(&mut pad));
    let start = Instant::now();
    let mut i = 0usize;
    while start.elapsed().as_secs() < seconds {
        let t = start.elapsed().as_secs_f32();
        let (name, b) = BUTTONS[(i / 25) % BUTTONS.len()];
        let pressed = (i % 25) < 12;
        let mut g = vigem_client::XGamepad {
            thumb_lx: ((t * 1.3).cos() * 30000.0) as i16,
            thumb_ly: ((t * 1.3).sin() * 30000.0) as i16,
            thumb_rx: ((t * 0.7).sin() * 20000.0) as i16,
            thumb_ry: ((t * 0.9).cos() * 20000.0) as i16,
            ..Default::default()
        };
        if pressed {
            match name {
                "LT" => g.left_trigger = 255,
                "RT" => g.right_trigger = 255,
                "Guide" => {}
                _ => g.buttons = vigem_client::XButtons(b as u16),
            }
        }
        if i % 25 == 0 {
            println!("{name}");
        }
        let _ = pad.update(&g);
        i += 1;
        std::thread::sleep(Duration::from_millis(40));
    }
    let _ = pad.unplug();
}

/// `--pad-probe`: prints the four XInput slots' buttons and left stick.
pub fn probe(seconds: u64) {
    for info in crate::hardware::hid::list() {
        if let Some((kind, name)) = playstation::identify(&info) {
            println!("{name} ({kind:?}) {:04x}:{:04x} input {} bytes", info.vid, info.pid, info.input_len);
        }
    }
    let pad = playstation::Pad::find();
    let start = Instant::now();
    while start.elapsed().as_secs() < seconds {
        let line: Vec<String> = (0..4)
            .map(|n| match read(n) {
                Some(st) => {
                    let held: Vec<&str> = BUTTONS.iter().filter(|(_, b)| mask_of(&st) & b != 0).map(|(n, _)| *n).collect();
                    format!("{n}: [{}] lx {}", held.join(" "), st.Gamepad.sThumbLX)
                }
                None => format!("{n}: -"),
            })
            .collect();
        let mut line = line.join("   ");
        if let Some(r) = pad.as_ref().and_then(|p| p.read()) {
            let m = mask_of(&r.state) | if r.touch { TOUCH } else { 0 };
            let held: Vec<&str> = BUTTONS.iter().filter(|(_, b)| m & b != 0).map(|(n, _)| *n).collect();
            line += &format!("   PS: [{}] lx {} ly {} battery {}", held.join(" "), r.state.Gamepad.sThumbLX, r.state.Gamepad.sThumbLY, r.battery);
        }
        println!("{line}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::XboxController::{XINPUT_GAMEPAD, XINPUT_GAMEPAD_BUTTON_FLAGS};

    fn changed_t(st: &XINPUT_STATE, c: &Config, taken: u32, forced: u32) -> vigem_client::XGamepad {
        changed(st, 0, c, taken, forced)
    }

    fn state(buttons: u16, lt: u8, lx: i16, ry: i16) -> XINPUT_STATE {
        XINPUT_STATE { dwPacketNumber: 0, Gamepad: XINPUT_GAMEPAD { wButtons: XINPUT_GAMEPAD_BUTTON_FLAGS(buttons), bLeftTrigger: lt, bRightTrigger: 0, sThumbLX: lx, sThumbLY: 0, sThumbRX: 0, sThumbRY: ry } }
    }

    #[test]
    fn swaps_and_takes() {
        let mut c = Config::default();
        c.map.insert("A".into(), "B".into());
        c.map.insert("X".into(), "".into());
        c.map.insert("LB".into(), "RT".into());
        let out = changed_t(&state(0x1000 | 0x4000 | 0x0100 | 0x8000, 0, 0, 0), &c, bit("Y"), 0);
        assert_eq!(out.buttons.raw, 0x2000, "A sends B, X nothing, Y is taken by a binding");
        assert_eq!(out.right_trigger, 255, "LB pulls RT all the way");
        // A trigger's light pull still goes through.
        let out = changed_t(&state(0, 20, 0, 0), &Config::default(), 0, 0);
        assert_eq!(out.left_trigger, 20);
        // A binding pressing a button on the virtual controller.
        let out = changed_t(&state(0, 0, 0, 0), &Config::default(), 0, bit("Start"));
        assert_eq!(out.buttons.raw, 0x0010);
    }

    #[test]
    fn sticks() {
        let c = Config { deadzone: 0.2, swap_sticks: true, invert_ry: true, ..Default::default() };
        let out = changed_t(&state(0, 0, 3000, 0), &c, 0, 0);
        assert_eq!((out.thumb_rx, out.thumb_lx), (0, 0), "inside the dead zone");
        let out = changed_t(&state(0, 0, 32767, -32768), &c, 0, 0);
        assert_eq!(out.thumb_rx, 32767, "left went right, full stays full");
        assert_eq!(out.thumb_ly, 32767, "right Y went left and turned over");
    }

    /// `cargo test fake_pad_is_read -- --ignored --nocapture`: plugs in a
    /// ViGEm controller and reads it back through XInput.
    #[test]
    #[ignore]
    fn fake_pad_is_read() {
        let mut pad = vigem_client::Xbox360Wired::new(vigem_client::Client::connect().unwrap(), vigem_client::TargetId::XBOX360_WIRED);
        pad.plugin().unwrap();
        pad.wait_ready().unwrap();
        let g = vigem_client::XGamepad { buttons: vigem_client::XButtons(0x1000), left_trigger: 200, thumb_lx: 12345, ..Default::default() };
        for i in 0..40 {
            match pad.update(&g) {
                Ok(()) => break,
                Err(e) => println!("update {i}: {e:?}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let slot = user_index(&mut pad).expect("a slot");
        pad.update(&g).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let st = read(slot).expect("XInput sees it");
        println!("slot {slot}: mask {:#x} lt {} lx {}", mask_of(&st), st.Gamepad.bLeftTrigger, st.Gamepad.sThumbLX);
        assert_eq!(mask_of(&st), 0x1000 | LT);
        assert_eq!(st.Gamepad.sThumbLX, 12345);
        pad.unplug().unwrap();
    }
}
