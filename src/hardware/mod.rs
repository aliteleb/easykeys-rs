//! Extra mouse buttons read from the devices themselves (HardwareMaps), DPI
//! and lighting, and learning new buttons. See docs/csharp-reference.md.

pub mod gm226;
pub mod hid;
pub mod hidpp;
pub mod raw;
pub mod rgb;

use crate::api::Reply;
use crate::app::app;
use crate::data::Key;
use hid::{Device, Info};
use hidpp::{Heard as Hpp, Lease, Link};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LOGITECH: u16 = 0x046D;

/// One learned button (an entry of HardwareMaps).
#[derive(Clone, Debug)]
struct Map {
    vid: u16,
    pid: u16,
    page: String,
    report_id: i32,
    byte: usize,
    mask: u8,
    pressed: u8,
    prefix: Vec<u8>,
    name: String,
    spy: bool,
    /// Logitech device index, for spy and control maps.
    hpp_dev: u8,
    /// A Logitech control (feature 0x1B04) diverted to InputForge.
    cid: Option<u16>,
    raw_button: Option<u8>,
    /// A key the mouse sends, with the modifiers sent with it.
    key: Option<(u16, Vec<u16>)>,
    /// Keep the button's own job (Back, a key…) while InputForge uses it too.
    keep_own: bool,
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

impl Map {
    fn from_json(v: &Value) -> Option<Map> {
        let pid = int(&v["PID"])? as u16;
        let kind = v["InputKind"].as_str().unwrap_or("");
        Some(Map {
            vid: int(&v["VID"])? as u16,
            pid,
            page: v["UsagePage"].as_str().unwrap_or("").to_ascii_uppercase(),
            report_id: int(&v["ReportID"]).unwrap_or(-1) as i32,
            byte: int(&v["ByteIndex"]).unwrap_or(0) as usize,
            mask: int(&v["BitMask"]).unwrap_or(0) as u8,
            pressed: int(&v["PressedState"]).or(int(&v["BitMask"])).unwrap_or(0) as u8,
            prefix: v["ReportPrefix"].as_array().map(|a| a.iter().filter_map(|b| int(b).map(|b| b as u8)).collect()).unwrap_or_default(),
            name: v["KeyName"].as_str()?.to_string(),
            spy: int(&v["LogitechFeatureId"]) == Some(hidpp::SPY as i64),
            hpp_dev: int(&v["LogitechDeviceIndex"]).map(|d| d as u8).unwrap_or(if pid == 0xC53F { 1 } else { 0xFF }),
            cid: if int(&v["LogitechFeatureId"]) == Some(hidpp::REPROG as i64) { int(&v["LogitechCid"]).map(|c| c as u16) } else { None },
            raw_button: if kind == "RawMouse" { int(&v["RawButton"]).map(|b| b as u8) } else { None },
            key: if kind == "Key" {
                Some((int(&v["VKey"])? as u16, v["Modifiers"].as_array().map(|a| a.iter().filter_map(|m| int(m).map(|m| m as u16)).collect()).unwrap_or_default()))
            } else {
                None
            },
            keep_own: v["KeepOwnJob"].as_bool().unwrap_or(false),
        })
    }

    fn matches(&self, info: &Info, data: &[u8], hpp: &Hpp) -> Option<bool> {
        if self.raw_button.is_some() || self.key.is_some() || self.vid != info.vid || self.pid != info.pid {
            return None;
        }
        if let Some(cid) = self.cid {
            return match hpp {
                Hpp::Controls(dev, held) if *dev == self.hpp_dev => Some(held.contains(&cid)),
                _ => None,
            };
        }
        if self.page != format!("{:04X}", info.usage_page) {
            return None;
        }
        if self.report_id != -1 && data.first().copied() != Some(self.report_id as u8) {
            return None;
        }
        if self.spy {
            if !matches!(hpp, Hpp::Spy(d) if *d == self.hpp_dev) {
                return None;
            }
        } else if !self.prefix.is_empty() {
            if !data.starts_with(&self.prefix) {
                return None;
            }
        } else if info.vid == LOGITECH && self.report_id == 0x11 {
            let ok = match info.pid {
                0xC53F => data.starts_with(&[0x11, 0x01, 0x08, 0x00, 0x00]),
                0xC07E => data.starts_with(&[0x11, 0xFF, 0x0F, 0x10]),
                _ => true,
            };
            if !ok {
                return None;
            }
        }
        let b = *data.get(self.byte)?;
        Some(b & self.mask == self.pressed & self.mask)
    }
}

/// Logitech's HID++ collections: FF00 over USB and receivers, FF43 over Bluetooth.
fn is_hidpp(i: &Info) -> bool {
    i.vid == LOGITECH && (i.usage_page == 0xFF00 || i.usage_page == 0xFF43)
}

struct Opened {
    dev: Arc<Device>,
    transport: String,
}

struct Manager {
    stop: Arc<AtomicBool>,
    readers: Vec<std::thread::JoinHandle<()>>,
    opened: Vec<Arc<Opened>>,
    links: Vec<Arc<Link>>,
    leases: Arc<Mutex<Vec<Lease>>>,
    gm: Arc<Mutex<Option<gm226::Gm226>>>,
    logitech_paths: HashSet<String>,
    failed: Arc<AtomicBool>,
}

static MAPS: Mutex<Vec<Map>> = Mutex::new(Vec::new());
/// Keys learned from mice: (vk, modifiers, name, keep its own job).
static KEY_MAPS: Mutex<Vec<(u16, Vec<u16>, String, bool)>> = Mutex::new(Vec::new());
static MANAGER: Mutex<Option<Manager>> = Mutex::new(None);
static STATES: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
static LEARN: Mutex<Option<Learn>> = Mutex::new(None);
/// Raw buttons whose press was sent on to Windows, so their release is too.
static PASSED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// A hardware button changed: drive the engine and tell the page. True when
/// a binding took it (the button's own input should not go on).
fn button(name: &str, down: bool) -> bool {
    {
        let mut st = STATES.lock().unwrap();
        let st = st.get_or_insert_with(HashMap::new);
        if st.get(name).copied().unwrap_or(false) == down {
            return false;
        }
        st.insert(name.to_string(), down);
    }
    let v = crate::engine::engine().on_input(Key::Mouse(name.to_string()), down);
    crate::events::emit(crate::events::Event::Hardware { name: name.to_string(), down });
    v == crate::engine::Verdict::Block
}

fn is_held(name: &str) -> bool {
    STATES.lock().unwrap().as_ref().is_some_and(|m| m.get(name).copied().unwrap_or(false))
}

fn release_held() {
    let held: Vec<String> = STATES.lock().unwrap().as_ref().map(|m| m.iter().filter(|(_, d)| **d).map(|(n, _)| n.clone()).collect()).unwrap_or_default();
    for n in held {
        button(&n, false);
    }
}

/// A key from the keyboard hook that a learned mouse button sends. Some(true)
/// when a binding took it; None when it isn't one.
pub fn key_button(vk: u16, down: bool) -> Option<bool> {
    let (name, keep) = {
        let keys = KEY_MAPS.lock().unwrap();
        if keys.is_empty() {
            return None;
        }
        keys.iter()
            .find(|(k, mods, name, _)| {
                *k == vk && if down { mods.iter().all(|m| unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(*m as i32) } as u16 & 0x8000 != 0) } else { is_held(name) }
            })
            .map(|(_, _, n, keep)| (n.clone(), *keep))?
    };
    if crate::engine::engine().is_paused() || LEARN.lock().unwrap().is_some() {
        return None;
    }
    let taken = button(&name, down);
    Some(taken && !keep)
}

fn load_maps() -> Vec<Map> {
    let doc = app().store.lock().unwrap().doc.clone();
    doc["HardwareMaps"].as_array().map(|a| a.iter().filter_map(Map::from_json).collect()).unwrap_or_default()
}

/// Diverts the Logitech controls that have learned maps (and only those).
fn apply_diversions(leases: &Mutex<Vec<Lease>>) {
    let maps = MAPS.lock().unwrap().clone();
    for l in leases.lock().unwrap().iter_mut() {
        let mine: Vec<&Map> = maps.iter().filter(|m| m.vid == LOGITECH && m.pid == l.link.pid && m.hpp_dev == l.dev).collect();
        let cids: Vec<u16> = mine.iter().filter_map(|m| m.cid).collect();
        l.divert(&cids);
        let spies: Vec<&&Map> = mine.iter().filter(|m| m.spy).collect();
        l.set_native(!spies.is_empty() && spies.iter().all(|m| m.keep_own));
    }
}

/// Starts reading the devices (call again after HardwareMaps changes).
pub fn start() {
    // One at a time: two would both take the devices, and one never let go.
    static ONE: Mutex<()> = Mutex::new(());
    std::thread::spawn(|| {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        stop_manager();
        let maps = load_maps();
        let raw_mask = maps.iter().fold(0u8, |m, x| m | x.raw_button.map(raw::bit).unwrap_or(0));
        raw::set_raw_buttons(raw_mask);
        if raw_mask != 0 {
            raw::start(on_raw);
        }
        *KEY_MAPS.lock().unwrap() = maps.iter().filter_map(|m| m.key.clone().map(|(k, mods)| (k, mods, m.name.clone(), m.keep_own))).collect();
        *MAPS.lock().unwrap() = maps.clone();
        let all = hid::list();
        let mut groups: HashSet<(u16, u16, String)> = maps.iter().filter(|m| m.raw_button.is_none() && m.key.is_none() && m.cid.is_none()).map(|m| (m.vid, m.pid, m.page.clone())).collect();
        groups.insert((gm226::VID, gm226::PID, "FF00".into()));
        let want = |i: &Info| i.input_len > 0 && (is_hidpp(i) || groups.contains(&(i.vid, i.pid, format!("{:04X}", i.usage_page))));
        let mut m = Manager {
            stop: Arc::new(AtomicBool::new(false)),
            readers: Vec::new(),
            opened: Vec::new(),
            links: Vec::new(),
            leases: Arc::new(Mutex::new(Vec::new())),
            gm: Arc::new(Mutex::new(None)),
            logitech_paths: all.iter().filter(|i| is_hidpp(i)).map(|i| i.path.clone()).collect(),
            failed: Arc::new(AtomicBool::new(false)),
        };
        for info in all.iter().filter(|i| want(i)) {
            if let Some(dev) = Device::open(info) {
                m.opened.push(Arc::new(Opened { dev: Arc::new(dev), transport: hidpp::transport_key(&info.path) }));
            }
        }
        // HID++ links: one per transport, writing on its 7 (or 20) byte channel.
        let transports: HashSet<String> = m.opened.iter().filter(|o| o.dev.info.vid == LOGITECH).map(|o| o.transport.clone()).collect();
        for t in transports {
            let outs: Vec<&Arc<Opened>> = m.opened.iter().filter(|o| o.transport == t && matches!(o.dev.info.output_len, 7 | 20)).collect();
            if let Some(out) = outs.iter().find(|o| o.dev.info.output_len == 7).or(outs.first()) {
                m.links.push(Arc::new(Link::new(t.clone(), out.dev.info.pid, out.dev.clone())));
            }
        }
        for o in &m.opened {
            let o = o.clone();
            let stop = m.stop.clone();
            let failed = m.failed.clone();
            let link = m.links.iter().find(|l| l.key == o.transport).cloned();
            m.readers.push(
                std::thread::Builder::new()
                    .name("hid reader".into())
                    .spawn(move || {
                        crate::priority::first();
                        while !stop.load(Ordering::Relaxed) {
                            match o.dev.read(250) {
                                Ok(Some(data)) => on_report(&o.dev.info, &data, link.as_deref()),
                                Ok(None) => {}
                                Err(()) => {
                                    if !stop.load(Ordering::Relaxed) {
                                        failed.store(true, Ordering::Relaxed);
                                    }
                                    break;
                                }
                            }
                        }
                    })
                    .expect("reader"),
            );
        }
        // Take over the devices (needs the readers running for replies).
        *m.gm.lock().unwrap() = gm226::Gm226::prepare();
        for link in &m.links {
            if let Some(lease) = Lease::prepare(link.clone()) {
                m.leases.lock().unwrap().push(lease);
            }
        }
        restore_saved(&m);
        apply_diversions(&m.leases);
        let stop = m.stop.clone();
        let links = m.links.clone();
        *MANAGER.lock().unwrap() = Some(m);
        // Keep the devices in our mode; reload when they change.
        std::thread::spawn(move || {
            let mut round = 0u32;
            let mut missing = true;
            while !stop.load(Ordering::Relaxed) {
                round += 1;
                // Every 3 s, or at once when the receiver says a mouse
                // connected (switched on, or woke from sleep). One that
                // doesn't answer yet is asked every second at first.
                let mut woke = false;
                for _ in 0..if missing && round <= 20 { 10 } else { 30 } {
                    std::thread::sleep(Duration::from_millis(100));
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if links.iter().any(|l| l.woke.swap(false, Ordering::Relaxed)) {
                        woke = true;
                        break;
                    }
                }
                if woke {
                    // It answers once it has settled.
                    std::thread::sleep(Duration::from_millis(800));
                }
                let learning = LEARN.lock().unwrap().is_some();
                // A mouse switched on or awake again: set everything up from
                // the start, the same as when its receiver is plugged in (a
                // part-way fix left some buttons on the mouse's own job).
                if woke && !learning {
                    crate::log::info("Logitech: a mouse connected, setting it up again");
                    release_held();
                    start();
                    return;
                }
                // While learning, only keep the buttons coming here.
                if learning {
                    if let Some(leases) = MANAGER.lock().unwrap().as_ref().map(|m| m.leases.clone()) {
                        for l in leases.lock().unwrap().iter_mut() {
                            l.maintain();
                        }
                    }
                    continue;
                }
                let changed = {
                    let g = MANAGER.lock().unwrap();
                    let Some(m) = g.as_ref() else { return };
                    let now: HashSet<String> = hid::list().into_iter().filter(is_hidpp).map(|i| i.path).collect();
                    now != m.logitech_paths || m.failed.load(Ordering::Relaxed)
                };
                if changed {
                    release_held();
                    start();
                    return;
                }
                let leases = MANAGER.lock().unwrap().as_ref().map(|m| m.leases.clone());
                // A mouse off or asleep when this started didn't answer: try
                // again, often at first, then every 10 s (only one with learned
                // buttons).
                if round <= 20 || round % 3 == 0 {
                    missing = retry_missing();
                }
                if let Some(leases) = leases {
                    let mut lost = false;
                    for l in leases.lock().unwrap().iter_mut() {
                        lost |= !l.maintain();
                    }
                    if lost {
                        release_held();
                    }
                }
            }
        });
    });
}

fn stop_manager() {
    let m = MANAGER.lock().unwrap().take();
    if let Some(mut m) = m {
        for l in m.leases.lock().unwrap().iter_mut() {
            l.release();
        }
        *m.gm.lock().unwrap() = None; // restores the GM-226 buttons
        m.stop.store(true, Ordering::Relaxed);
        for r in m.readers.drain(..) {
            let _ = r.join();
        }
    }
}

/// Puts every device back the way it was (on exit).
pub fn shutdown() {
    stop_manager();
}

/// (Never waits for the leases: whoever sets a mouse up holds them until the
/// replies come, and those come through here.)
fn on_report(info: &Info, data: &[u8], link: Option<&Link>) {
    if let Some(link) = link {
        link.on_report(data);
    }
    let hpp = link.filter(|_| is_hidpp(info)).map_or(Hpp::None, |l| l.heard(data));
    if LEARN.lock().unwrap().is_some() {
        learn_report(info, data, &hpp);
        return;
    }
    let maps = MAPS.lock().unwrap().clone();
    for m in &maps {
        if let Some(down) = m.matches(info, data, &hpp) {
            button(&m.name, down);
            // A diverted Back / Forward… asked to keep its own job: send it on.
            if m.keep_own
                && let Some(name) = m.cid.and_then(native_button)
                && !crate::engine::engine().is_paused()
            {
                crate::engine::input::mouse_button(name, down);
            }
        }
    }
}

fn on_raw(ev: raw::RawEvent) {
    let learning = LEARN.lock().unwrap().is_some();
    match ev {
        raw::RawEvent::Key { vid, pid, vk, down } => {
            if learning {
                learn_key(vid, pid, vk, down);
            }
        }
        raw::RawEvent::Button { vid, pid, button: b, down } => {
            if learning {
                learn_raw(vid, pid, b, down);
                return;
            }
            let tilt = b >= 6;
            let maps = MAPS.lock().unwrap().clone();
            let named: Vec<&Map> = maps.iter().filter(|m| m.raw_button == Some(b) && m.vid == vid && m.pid == pid).collect();
            let mut taken = false;
            for m in &named {
                if tilt {
                    taken |= button(&m.name, true);
                    button(&m.name, false);
                } else {
                    taken |= button(&m.name, down);
                }
            }
            // Asked to keep its own job: the binding ran, and so does Back / Forward.
            if !named.is_empty() && named.iter().all(|m| m.keep_own) {
                taken = false;
            }
            // The hook held this button back. When no binding took it (it
            // isn't learned on this mouse, or its name isn't bound), send it
            // on as it was, so Back / Forward keep working.
            let engine = crate::engine::engine();
            if raw::RAW_BUTTONS.load(Ordering::Relaxed) & raw::bit(b) == 0 || engine.is_paused() {
                return;
            }
            let key = Key::Mouse(raw::generic_name(b).into());
            if named.is_empty() && engine.on_input(key.clone(), down) == crate::engine::Verdict::Block {
                taken = true;
            }
            let mut passed = PASSED.lock().unwrap();
            if down || tilt {
                if !taken {
                    if !tilt {
                        passed.push(b);
                    }
                    drop(passed);
                    crate::engine::input::press(&key, true);
                }
            } else if let Some(i) = passed.iter().position(|x| *x == b) {
                passed.remove(i);
                drop(passed);
                crate::engine::input::press(&key, false);
            }
        }
    }
}

// ---------------------------------------------------------------- learning

/// A vendor report that changed: waiting for it to change back (the release).
struct Changed {
    key: String,
    /// The report before the press, if one was seen.
    base: Option<Vec<u8>>,
    press: Vec<u8>,
}

struct Learn {
    started: Instant,
    was_paused: bool,
    /// A button was found: nothing else is taken until "listen again".
    found: bool,
    baselines: HashMap<String, Vec<u8>>,
    /// Bytes that change on their own (counters, sensors), per report kind.
    volatile: HashMap<String, HashSet<usize>>,
    changed: Option<Changed>,
    pending: Option<(String, Value)>,
    /// Mice connected now (keys are only taken from these).
    mice: HashSet<(u16, u16)>,
    /// Modifiers held per mouse, and the last key pressed on it.
    mods: HashMap<(u16, u16), Vec<u16>>,
    extra: Vec<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

/// Reports in this first stretch only teach what's normal (no button yet).
const SETTLE: Duration = Duration::from_millis(600);

fn learn_event(v: Value) {
    crate::events::emit(crate::events::Event::Learn(v));
}

/// What identifies a button, to find the same one learned twice.
fn identity(m: &Value) -> String {
    let n = |k: &str| int(&m[k]).unwrap_or(-1);
    let base = format!("{}:{}", n("VID"), n("PID"));
    match m["InputKind"].as_str() {
        Some("RawMouse") => format!("{base}:raw:{}", n("RawButton")),
        Some("Key") => format!("{base}:key:{}:{}", n("VKey"), m["Modifiers"]),
        _ if int(&m["LogitechFeatureId"]) == Some(hidpp::REPROG as i64) => format!("{base}:cid:{}:{}", n("LogitechDeviceIndex"), n("LogitechCid")),
        _ => format!("{base}:{}:{}:{}:{}:{}", m["UsagePage"].as_str().unwrap_or(""), n("ReportID"), n("ByteIndex"), n("BitMask"), n("PressedState")),
    }
}

fn short_device(vid: u16, pid: u16) -> String {
    let n = device_name(vid, pid, "");
    let last = n.rsplit(' ').next().unwrap_or("Mouse").to_string();
    if last.contains(':') { "Mouse".into() } else { last }
}

fn vk_label(vk: u16) -> String {
    crate::ui::keys::label("Keyboard", &vk.to_string(), false)
}

/// For the page: what kind of button a map is, and a note about it.
pub fn describe(m: &Value) -> (String, String) {
    let n = |k: &str| int(&m[k]).unwrap_or(-1);
    match m["InputKind"].as_str() {
        Some("RawMouse") => match n("RawButton") {
            4 => (crate::i18n::tr("Side button (Back)"), String::new()),
            5 => (crate::i18n::tr("Side button (Forward)"), String::new()),
            6 => (crate::i18n::tr("Wheel tilt left"), String::new()),
            7 => (crate::i18n::tr("Wheel tilt right"), String::new()),
            b => (crate::trf!("Button {}", b), String::new()),
        },
        Some("Key") => {
            let mods: Vec<String> = m["Modifiers"].as_array().into_iter().flatten().filter_map(|x| int(x)).map(|x| vk_label(x as u16)).collect();
            let mut keys = mods;
            keys.push(vk_label(n("VKey") as u16));
            (crate::trf!("Sends {}", keys.join(" + ")), crate::i18n::tr("The same keys from a keyboard trigger it too."))
        }
        _ if int(&m["LogitechFeatureId"]) == Some(hidpp::REPROG as i64) => {
            let cid = n("LogitechCid") as u16;
            (format!("Logitech {}", hidpp::control_name(cid).map(str::to_string).unwrap_or_else(|| crate::trf!("control {}", format!("{cid:#04X}")))), String::new())
        }
        _ if int(&m["LogitechFeatureId"]) == Some(hidpp::SPY as i64) => (crate::i18n::tr("Logitech button"), String::new()),
        _ if n("VID") == gm226::VID as i64 && n("PID") == gm226::PID as i64 => (crate::i18n::tr("Top button"), String::new()),
        _ => (crate::trf!("Device report · byte {}", n("ByteIndex")), String::new()),
    }
}

/// Can InputForge turn off a button's own job? 0: no, the mouse does it by
/// itself; 1: yes, the user picks (KeepOwnJob); 2: it's always off.
pub fn own_job(m: &Value) -> i32 {
    match m["InputKind"].as_str() {
        Some("RawMouse") | Some("Key") => 1,
        // The spy reports either way: kept, the mouse stays on its own profile.
        _ if int(&m["LogitechFeatureId"]) == Some(hidpp::SPY as i64) => 1,
        // A diverted control: InputForge sends Back / Forward / Middle on itself.
        _ if int(&m["LogitechFeatureId"]) == Some(hidpp::REPROG as i64) => {
            if int(&m["LogitechCid"]).and_then(|c| native_button(c as u16)).is_some() { 1 } else { 2 }
        }
        _ if int(&m["VID"]) == Some(gm226::VID as i64) && int(&m["PID"]) == Some(gm226::PID as i64) => 2,
        _ => 0,
    }
}

/// The mouse button a Logitech control does by itself, when InputForge can
/// send it on.
fn native_button(cid: u16) -> Option<&'static str> {
    Some(match cid {
        0x52 => "MButton",
        0x53 => "XButton1",
        0x56 => "XButton2",
        0x5B => "WheelLeft",
        0x5D => "WheelRight",
        _ => return None,
    })
}

fn suggest_name(m: &Value) -> String {
    let n = |k: &str| int(&m[k]).unwrap_or(-1);
    let dev = short_device(n("VID") as u16, n("PID") as u16);
    let what = match m["InputKind"].as_str() {
        Some("RawMouse") => match n("RawButton") {
            4 => "Back".to_string(),
            5 => "Forward".to_string(),
            6 => "Tilt Left".to_string(),
            _ => "Tilt Right".to_string(),
        },
        Some("Key") => vk_label(n("VKey") as u16),
        _ if int(&m["LogitechFeatureId"]) == Some(hidpp::REPROG as i64) => {
            let cid = n("LogitechCid") as u16;
            hidpp::control_name(cid).map(str::to_string).unwrap_or(format!("Button {cid:02X}"))
        }
        _ => "Button".to_string(),
    };
    let base = format!("{dev} {what}");
    let taken: HashSet<String> = MAPS.lock().unwrap().iter().map(|m| m.name.to_lowercase()).collect();
    if !taken.contains(&base.to_lowercase()) {
        return base;
    }
    (2..).map(|i| format!("{base} {i}")).find(|c| !taken.contains(&c.to_lowercase())).unwrap()
}

fn detected(map: Value) {
    {
        let mut l = LEARN.lock().unwrap();
        let Some(l) = l.as_mut() else { return };
        if l.found {
            return;
        }
        l.found = true;
        l.pending = None;
        l.changed = None;
    }
    let id = identity(&map);
    let doc = app().store.lock().unwrap().doc.clone();
    let existing = doc["HardwareMaps"].as_array().into_iter().flatten().find(|m| identity(m) == id).and_then(|m| m["KeyName"].as_str().map(str::to_string));
    let (kind, note) = describe(&map);
    learn_event(json!({ "state": "detected", "map": map, "name": suggest_name(&map), "kind": kind, "note": note, "existing": existing, "own": own_job(&map) }));
}

fn found() -> bool {
    LEARN.lock().unwrap().as_ref().is_none_or(|l| l.found)
}

fn learn_report(info: &Info, data: &[u8], hpp: &Hpp) {
    if data.is_empty() || found() || clicking() {
        return;
    }
    // Left / right click in a Logitech spy report: not an extra button.
    if matches!(hpp, Hpp::Spy(_)) && data.len() >= 6 && ((data[4] as u16) << 8 | data[5] as u16) & !0x0003 == 0 && LEARN.lock().unwrap().as_ref().is_some_and(|l| l.pending.is_none()) {
        return;
    }
    if !data.iter().all(|b| *b == 0) {
        learn_event(json!({ "state": "raw", "line": format!("{:04X}:{:04X} {:04X}  {}", info.vid, info.pid, info.usage_page, data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")) }));
    }
    let base = json!({ "VID": info.vid, "PID": info.pid, "UsagePage": format!("{:04X}", info.usage_page) });
    let merge = |extra: Value| {
        let mut m = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        m
    };
    // GM-226 top buttons.
    if info.vid == gm226::VID && info.pid == gm226::PID {
        if let Some((btn, down)) = gm226::parse(data) {
            let key = format!("gm{btn}");
            let mut g = LEARN.lock().unwrap();
            let Some(l) = g.as_mut() else { return };
            if down {
                l.pending = Some((key, merge(json!({ "ReportID": 6, "ByteIndex": 2, "BitMask": 128, "PressedState": 0, "ReportPrefix": [6, 0xF0 + btn as u32] }))));
                return;
            }
            if let Some((k, map)) = l.pending.clone()
                && k == key
            {
                drop(g);
                detected(map);
            }
            return;
        }
    }
    // Logitech diverted controls (G502, G502 X, MX…): taken on release.
    if let Hpp::Controls(dev, held) = hpp {
        let key = format!("cid{dev}");
        let mut g = LEARN.lock().unwrap();
        let Some(l) = g.as_mut() else { return };
        match (held.first(), l.pending.clone()) {
            (Some(&cid), None) => {
                l.pending = Some((
                    format!("{key}:{cid}"),
                    merge(json!({ "UsagePage": "FF00", "ReportID": 0x11, "ByteIndex": 0, "BitMask": 0, "PressedState": 0, "LogitechFeatureId": hidpp::REPROG, "LogitechDeviceIndex": dev, "LogitechCid": cid })),
                ));
            }
            (_, Some((k, map))) if k.starts_with(&format!("{key}:")) => {
                let cid: u16 = k.rsplit(':').next().and_then(|c| c.parse().ok()).unwrap_or(0);
                if !held.contains(&cid) {
                    drop(g);
                    detected(map);
                }
            }
            _ => {}
        }
        return;
    }
    // Logitech button spy (G305, G402…): only those reports are buttons.
    if is_hidpp(info) {
        if let Hpp::Spy(dev) = *hpp
            && data.len() >= 6
        {
            let bits = ((data[4] as u16) << 8 | data[5] as u16) & !0x0003;
            let key = format!("spy{dev}");
            let mut g = LEARN.lock().unwrap();
            let Some(l) = g.as_mut() else { return };
            match l.pending.clone() {
                None if bits.count_ones() == 1 => {
                    let (byte, mask) = if bits > 0xFF { (4, (bits >> 8) as u8) } else { (5, bits as u8) };
                    l.pending = Some((
                        format!("{key}:{byte}:{mask}"),
                        merge(json!({ "ReportID": 0x11, "ByteIndex": byte, "BitMask": mask, "PressedState": mask, "ReportPrefix": [0x11, dev, data[2], 0], "LogitechFeatureId": hidpp::SPY, "LogitechDeviceIndex": dev })),
                    ));
                }
                Some((k, map)) if k.starts_with(&format!("{key}:")) => {
                    let mut parts = k.rsplit(':');
                    let mask: u16 = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
                    let byte: u16 = parts.next().and_then(|b| b.parse().ok()).unwrap_or(5);
                    let bit = if byte == 4 { mask << 8 } else { mask };
                    if bits & bit == 0 {
                        drop(g);
                        detected(map);
                    }
                }
                _ => {}
            }
        }
        return;
    }
    // Any other device (Redragon, unbranded mice…): a report that changes
    // and then changes back. Bytes that move on their own are left out.
    let key = format!("{}_{}_{}_{}_{}", info.vid, info.pid, info.usage_page, data[0], data.len());
    let mut g = LEARN.lock().unwrap();
    let Some(l) = g.as_mut() else { return };
    let settling = l.started.elapsed() < SETTLE;
    let volatile = l.volatile.entry(key.clone()).or_default().clone();
    let diff = |a: &[u8], b: &[u8]| -> Vec<usize> { (0..a.len().min(b.len())).filter(|i| a[*i] != b[*i] && !volatile.contains(i)).collect() };
    if settling {
        if let Some(b) = l.baselines.get(&key) {
            let moved: Vec<usize> = (0..b.len().min(data.len())).filter(|i| b[*i] != data[*i]).collect();
            l.volatile.entry(key.clone()).or_default().extend(moved);
        }
        l.baselines.insert(key, data.to_vec());
        return;
    }
    // A press waiting for its release.
    if let Some(c) = l.changed.as_mut()
        && c.key == key
    {
        if data == c.press.as_slice() {
            return;
        }
        let base = c.base.clone().unwrap_or_else(|| data.to_vec());
        let back = c.base.is_none() || diff(&base, data).is_empty();
        if !back {
            return;
        }
        let d = diff(&base, &c.press);
        let press = c.press.clone();
        l.changed = None;
        let Some(&i) = d.first() else { return };
        let x = base[i] ^ press[i];
        let (mask, pressed) = if x.count_ones() == 1 { (x, press[i] & x) } else { (0xFF, press[i]) };
        let stop = volatile.iter().copied().filter(|v| *v < i).min().unwrap_or(i);
        let prefix: Vec<u8> = base[..stop.max(1).min(i)].to_vec();
        drop(g);
        detected(merge(json!({ "ReportID": base[0], "ByteIndex": i, "BitMask": mask, "PressedState": pressed, "ReportPrefix": prefix })));
        return;
    }
    match l.baselines.get(&key) {
        // Devices that only report changes: the first report is the press.
        None => {
            if data.iter().skip(1).all(|b| *b == 0) {
                l.baselines.insert(key, data.to_vec());
            } else {
                l.changed = Some(Changed { key, base: None, press: data.to_vec() });
            }
        }
        Some(b) => {
            if !diff(b, data).is_empty() {
                l.changed = Some(Changed { key, base: Some(b.clone()), press: data.to_vec() });
            }
        }
    }
}

fn learn_raw(vid: u16, pid: u16, b: u8, down: bool) {
    if found() {
        return;
    }
    let map = json!({ "VID": vid, "PID": pid, "UsagePage": "RAW_MOUSE", "ReportID": -1, "ByteIndex": 0, "BitMask": 1, "PressedState": 1, "InputKind": "RawMouse", "RawButton": b });
    // A tilt has no release.
    if b >= 6 {
        detected(map);
        return;
    }
    let key = format!("raw{vid}:{pid}:{b}");
    let mut g = LEARN.lock().unwrap();
    let Some(l) = g.as_mut() else { return };
    if down {
        l.pending = Some((key, map));
    } else if let Some((k, map)) = l.pending.clone()
        && k == key
    {
        drop(g);
        detected(map);
    }
}

fn modifier(vk: u16) -> Option<u16> {
    Some(match vk {
        0x10 | 0xA0 | 0xA1 => 0x10,
        0x11 | 0xA2 | 0xA3 => 0x11,
        0x12 | 0xA4 | 0xA5 => 0x12,
        0x5B | 0x5C => 0x5B,
        _ => return None,
    })
}

/// A key from a mouse (seen through raw input, with its device).
fn learn_key(vid: u16, pid: u16, vk: u16, down: bool) {
    if found() {
        return;
    }
    let mut g = LEARN.lock().unwrap();
    let Some(l) = g.as_mut() else { return };
    if !l.mice.contains(&(vid, pid)) || l.started.elapsed() < SETTLE {
        return;
    }
    let held = l.mods.entry((vid, pid)).or_default();
    let map = |vk: u16, mods: &[u16]| {
        json!({ "VID": vid, "PID": pid, "UsagePage": "KEY", "ReportID": -1, "ByteIndex": 0, "BitMask": 0, "PressedState": 0, "InputKind": "Key", "VKey": vk, "Modifiers": mods })
    };
    let key = format!("key{vid}:{pid}");
    if let Some(m) = modifier(vk) {
        if down {
            if !held.contains(&m) {
                held.push(m);
            }
            if l.pending.is_none() {
                // Only a modifier so far: it's the button unless a key follows.
                l.pending = Some((format!("{key}:mod:{m}"), map(m, &[])));
            }
        } else {
            held.retain(|x| *x != m);
            if let Some((k, found)) = l.pending.clone()
                && k == format!("{key}:mod:{m}")
            {
                drop(g);
                detected(found);
            }
        }
        return;
    }
    if down {
        let mods = held.clone();
        l.pending = Some((format!("{key}:{vk}"), map(vk, &mods)));
    } else if let Some((k, found)) = l.pending.clone()
        && k == format!("{key}:{vk}")
    {
        drop(g);
        detected(found);
    }
}

fn learn_start() -> Reply {
    if LEARN.lock().unwrap().is_some() {
        return Ok(Value::Null);
    }
    let engine = crate::engine::engine();
    let was_paused = engine.is_paused();
    engine.set_paused(true);
    let all = hid::list();
    let mice: HashSet<(u16, u16)> = all.iter().filter(|i| i.usage_page == 1 && i.usage == 2).map(|i| (i.vid, i.pid)).collect();
    *LEARN.lock().unwrap() = Some(Learn {
        started: Instant::now(),
        was_paused,
        found: false,
        baselines: HashMap::new(),
        volatile: HashMap::new(),
        changed: None,
        pending: None,
        mice,
        mods: HashMap::new(),
        extra: Vec::new(),
    });
    raw::start(on_raw);
    raw::listen_keys(true);
    // Logitech: every control that can be diverted, so any of them reports.
    if let Some(leases) = MANAGER.lock().unwrap().as_ref().map(|m| m.leases.clone()) {
        for l in leases.lock().unwrap().iter_mut() {
            let all = l.controls.clone();
            l.divert(&all);
        }
    }
    // Listen to every other collection too (not plain keyboards/mice).
    let opened: HashSet<String> = MANAGER.lock().unwrap().as_ref().map(|m| m.opened.iter().map(|o| o.dev.info.path.clone()).collect()).unwrap_or_default();
    let mut extra = Vec::new();
    for info in all.into_iter().filter(|i| i.input_len > 0 && i.usage_page != 1 && i.usage_page != 2 && !opened.contains(&i.path)) {
        let Some(dev) = Device::open(&info) else { continue };
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let o = Opened { dev: Arc::new(dev), transport: hidpp::transport_key(&info.path) };
        let h = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match o.dev.read(250) {
                    Ok(Some(d)) => {
                        if LEARN.lock().unwrap().is_some() {
                            learn_report(&o.dev.info, &d, &Hpp::None);
                        }
                    }
                    Ok(None) => {}
                    Err(()) => break,
                }
            }
        });
        extra.push((stop, h));
    }
    if let Some(l) = LEARN.lock().unwrap().as_mut() {
        l.extra = extra;
    }
    learn_event(json!({ "state": "listening" }));
    Ok(Value::Null)
}

/// Found the wrong thing: listen again from scratch.
fn learn_again() -> Reply {
    if let Some(l) = LEARN.lock().unwrap().as_mut() {
        l.found = false;
        l.pending = None;
        l.changed = None;
        l.mods.clear();
        l.started = Instant::now();
        l.baselines.clear();
        l.volatile.clear();
    }
    learn_event(json!({ "state": "listening" }));
    Ok(Value::Null)
}

fn learn_stop() -> Reply {
    let l = LEARN.lock().unwrap().take();
    if let Some(l) = l {
        raw::listen_keys(false);
        // Don't wait for the extra readers (each takes up to 250 ms to see it).
        for (stop, _) in &l.extra {
            stop.store(true, Ordering::Relaxed);
        }
        std::thread::spawn(move || {
            for (_, h) in l.extra {
                let _ = h.join();
            }
        });
        if let Some(leases) = MANAGER.lock().unwrap().as_ref().map(|m| m.leases.clone()) {
            apply_diversions(&leases);
        }
        crate::engine::engine().set_paused(l.was_paused);
    }
    Ok(Value::Null)
}

/// Left or right mouse button held now: reports now are the click, not an
/// extra button (some mice repeat their clicks on other channels).
fn clicking() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(0x01) as u16 & 0x8000 != 0 || GetAsyncKeyState(0x02) as u16 & 0x8000 != 0 }
}

// ---------------------------------------------------------------- DPI, lighting

fn upsert_dpi(doc: &mut Value, vid: u16, pid: u16, dev: u8, dpi: u16) {
    if !doc["HardwareDpiSettings"].is_array() {
        doc["HardwareDpiSettings"] = json!([]);
    }
    let list = doc["HardwareDpiSettings"].as_array_mut().unwrap();
    let entry = json!({ "VID": vid, "PID": pid, "DeviceIndex": dev, "DPI": dpi });
    match list.iter_mut().find(|e| int(&e["VID"]) == Some(vid as i64) && int(&e["PID"]) == Some(pid as i64) && int(&e["DeviceIndex"]) == Some(dev as i64)) {
        Some(e) => *e = entry,
        None => list.push(entry),
    }
}

fn saved_dpi(doc: &Value, vid: u16, pid: u16, dev: u8) -> Option<u16> {
    doc["HardwareDpiSettings"]
        .as_array()?
        .iter()
        .find(|e| int(&e["VID"]) == Some(vid as i64) && int(&e["PID"]) == Some(pid as i64) && int(&e["DeviceIndex"]) == Some(dev as i64))
        .and_then(|e| int(&e["DPI"]))
        .map(|d| d as u16)
}

fn saved_lighting(doc: &Value) -> Option<u8> {
    let v = &doc["HardwareLightingSettings"];
    let e = if v.is_array() { v.as_array()?.iter().find(|e| int(&e["PID"]) == Some(gm226::PID as i64))? } else { v };
    int(&e["Mode"]).map(|m| m as u8)
}

/// Takes over the Logitech mice that have learned buttons but no capture yet.
/// True while there's one that doesn't answer.
fn retry_missing() -> bool {
    let (links, leases) = {
        let g = MANAGER.lock().unwrap();
        let Some(m) = g.as_ref() else { return false };
        (m.links.clone(), m.leases.clone())
    };
    let wanted: HashSet<u16> = MAPS.lock().unwrap().iter().filter(|m| m.vid == LOGITECH).map(|m| m.pid).collect();
    let have: HashSet<String> = leases.lock().unwrap().iter().map(|l| l.link.key.clone()).collect();
    let (mut found, mut missing) = (false, false);
    for link in links.iter().filter(|l| wanted.contains(&l.pid) && !have.contains(&l.key)) {
        if let Some(lease) = Lease::prepare(link.clone()) {
            leases.lock().unwrap().push(lease);
            found = true;
        } else {
            missing = true;
        }
    }
    if found {
        apply_diversions(&leases);
        if let Some(m) = MANAGER.lock().unwrap().as_ref() {
            restore_saved(m);
        }
    }
    missing
}

fn restore_saved(m: &Manager) {
    let doc = app().store.lock().unwrap().doc.clone();
    if let Some(gm) = m.gm.lock().unwrap().as_mut() {
        if let Some(mode) = saved_lighting(&doc) {
            gm.set_lighting(mode);
        }
        if let Some(d) = saved_dpi(&doc, gm226::VID, gm226::PID, 0) {
            gm.set_dpi(d);
        }
    }
    for l in m.leases.lock().unwrap().iter_mut().filter(|l| l.host) {
        if let Some(d) = saved_dpi(&doc, LOGITECH, l.link.pid, l.dev) {
            let vals = l.dpi_values();
            let nearest = vals.iter().min_by_key(|v| (**v as i32 - d as i32).abs()).copied().unwrap_or(d);
            let _ = l.set_dpi(nearest);
        }
    }
}

fn device_name(vid: u16, pid: u16, product: &str) -> String {
    match (vid, pid) {
        (LOGITECH, 0xC07E) => "Logitech G402".into(),
        (LOGITECH, 0xC53F) => "Logitech G305".into(),
        (gm226::VID, gm226::PID) => "XTRIKE ME GM-226".into(),
        _ if !product.is_empty() => product.into(),
        (LOGITECH, _) => "Logitech mouse".into(),
        _ => format!("Mouse {vid:04X}:{pid:04X}"),
    }
}

/// Connected mice with what InputForge can do on each.
fn devices() -> Value {
    let all = hid::list();
    let mut seen: Vec<(u16, u16)> = Vec::new();
    for i in &all {
        // MSI's Mystic Light controller also reports a mouse collection.
        if i.usage_page == 1 && i.usage == 2 && i.vid != 0x1462 && !seen.contains(&(i.vid, i.pid)) {
            seen.push((i.vid, i.pid));
        }
    }
    let maps = MAPS.lock().unwrap().clone();
    let g = MANAGER.lock().unwrap();
    let doc = app().store.lock().unwrap().doc.clone();
    let mut out = Vec::new();
    for (vid, pid) in seen {
        let cols: Vec<&Info> = all.iter().filter(|i| i.vid == vid && i.pid == pid).collect();
        let product = cols.iter().map(|c| hid::product(&c.path)).find(|p| !p.is_empty()).unwrap_or_default();
        let channels = cols.iter().filter(|c| c.usage_page >= 0xFF00 && (c.input_len > 0 || c.output_len > 0 || c.feature_len > 0)).count();
        let mapped = maps.iter().filter(|m| m.vid == vid && m.pid == pid).count();
        let mut dpi = Vec::new();
        let mut lighting = Value::Null;
        if let Some(m) = g.as_ref() {
            for l in m.leases.lock().unwrap().iter().filter(|l| l.host && l.link.pid == pid && vid == LOGITECH) {
                dpi.push(json!({ "device": l.dev, "values": l.dpi_values(), "current": l.current_dpi() }));
            }
            if (vid, pid) == (gm226::VID, gm226::PID) && m.gm.lock().unwrap().is_some() {
                dpi.push(json!({ "device": 0, "values": gm226::DPI_STAGES, "current": saved_dpi(&doc, vid, pid, 0) }));
                lighting = json!({ "mode": saved_lighting(&doc) });
            }
        }
        out.push(json!({
            "vid": vid, "pid": pid, "name": device_name(vid, pid, &product), "channels": channels,
            "mapped": mapped, "dpi": dpi, "lighting": lighting,
        }));
    }
    Value::Array(out)
}

fn set_dpi(msg: &Value) -> Reply {
    let (vid, pid) = (int(&msg["vid"]).unwrap_or(0) as u16, int(&msg["pid"]).unwrap_or(0) as u16);
    let dev = int(&msg["device"]).unwrap_or(0) as u8;
    let dpi = int(&msg["dpi"]).ok_or_else(|| crate::i18n::tr("No DPI given."))? as u16;
    let applied = {
        let g = MANAGER.lock().unwrap();
        let m = g.as_ref().ok_or_else(|| crate::i18n::tr("The mouse isn't ready yet."))?;
        if (vid, pid) == (gm226::VID, gm226::PID) {
            m.gm.lock().unwrap().as_mut().is_some_and(|gm| gm.set_dpi(dpi)).then_some(dpi)
        } else {
            m.leases.lock().unwrap().iter_mut().find(|l| l.link.pid == pid && l.dev == dev).and_then(|l| l.set_dpi(dpi))
        }
    };
    let applied = applied.ok_or_else(|| crate::i18n::tr("The mouse didn't accept this DPI."))?;
    crate::api::edit(|doc| {
        upsert_dpi(doc, vid, pid, dev, applied);
        Ok(())
    })?;
    Ok(json!({ "dpi": applied }))
}

fn set_lighting(msg: &Value) -> Reply {
    let mode = int(&msg["mode"]).ok_or_else(|| crate::i18n::tr("No mode given."))? as u8;
    let ok = MANAGER.lock().unwrap().as_ref().is_some_and(|m| m.gm.lock().unwrap().as_mut().is_some_and(|gm| gm.set_lighting(mode)));
    if !ok {
        return Err(crate::i18n::tr("The mouse didn't accept this lighting mode."));
    }
    crate::api::edit(|doc| {
        let entry = json!({ "VID": gm226::VID, "PID": gm226::PID, "Mode": mode });
        let v = &mut doc["HardwareLightingSettings"];
        if let Some(list) = v.as_array_mut() {
            match list.iter_mut().find(|e| int(&e["PID"]) == Some(gm226::PID as i64)) {
                Some(e) => *e = entry,
                None => list.push(entry),
            }
        } else {
            *v = entry;
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Why a name can't be used for a learned button, if it can't.
fn bad_name(doc: &Value, name: &str, except: Option<&str>) -> Option<String> {
    if name.is_empty() {
        return Some(crate::i18n::tr("Give the button a name."));
    }
    if crate::ui::keys::STD_MOUSE.iter().any(|k| k.eq_ignore_ascii_case(name)) {
        return Some(crate::trf!("\"{}\" is a normal mouse button's name. Pick another.", name));
    }
    let clash = doc["HardwareMaps"].as_array().into_iter().flatten().filter_map(|m| m["KeyName"].as_str()).any(|n| n.eq_ignore_ascii_case(name) && Some(n) != except);
    clash.then(|| crate::trf!("A button named \"{}\" already exists.", name))
}

/// Does a binding press this mouse key (a learned button's name)?
fn uses(c: &Value, name: &str) -> bool {
    c["FromKeys"].as_array().into_iter().flatten().any(|k| k["Device"] == "Mouse" && k["Key"].as_str() == Some(name))
}

fn save_map(msg: &Value) -> Reply {
    let mut map = msg["map"].clone();
    let name = map["KeyName"].as_str().unwrap_or("").trim().to_string();
    map["KeyName"] = json!(name);
    let id = identity(&map);
    let r = crate::api::edit(|doc| {
        if let Some(problem) = bad_name(doc, &name, None) {
            return Err(problem);
        }
        if let Some(n) = doc["HardwareMaps"].as_array().into_iter().flatten().find(|m| identity(m) == id).and_then(|m| m["KeyName"].as_str()) {
            return Err(crate::trf!("This button is already learned as \"{}\".", n));
        }
        if !doc["HardwareMaps"].is_array() {
            doc["HardwareMaps"] = json!([]);
        }
        doc["HardwareMaps"].as_array_mut().unwrap().push(map);
        Ok(())
    })?;
    let _ = learn_stop();
    release_held();
    start();
    Ok(r)
}

fn rename_map(msg: &Value) -> Reply {
    let old = msg["old"].as_str().unwrap_or("").to_string();
    let new = msg["new"].as_str().unwrap_or("").trim().to_string();
    if old == new {
        return Ok(crate::api::doc());
    }
    let r = crate::api::edit(|doc| {
        if let Some(problem) = bad_name(doc, &new, Some(&old)) {
            return Err(problem);
        }
        for m in doc["HardwareMaps"].as_array_mut().into_iter().flatten() {
            if m["KeyName"].as_str() == Some(&old) {
                m["KeyName"] = json!(new);
            }
        }
        // Bindings follow the new name.
        for p in doc["Profiles"].as_array_mut().into_iter().flatten() {
            for c in p["Configurations"].as_array_mut().into_iter().flatten() {
                for k in c["FromKeys"].as_array_mut().into_iter().flatten() {
                    if k["Device"] == "Mouse" && k["Key"].as_str() == Some(&old) {
                        k["Key"] = json!(new);
                    }
                }
            }
        }
        Ok(())
    })?;
    release_held();
    start();
    Ok(r)
}

/// Switches whether a learned button keeps its own job.
fn keep_own(msg: &Value) -> Reply {
    let name = msg["name"].as_str().unwrap_or("").to_string();
    let mut keep = false;
    crate::api::edit(|doc| {
        let m = doc["HardwareMaps"].as_array_mut().into_iter().flatten().find(|m| m["KeyName"].as_str() == Some(&name)).ok_or_else(|| crate::i18n::tr("That button isn't learned."))?;
        if own_job(m) != 1 {
            return Err(crate::i18n::tr("This button's own job can't be changed."));
        }
        keep = !m["KeepOwnJob"].as_bool().unwrap_or(false);
        match m.as_object_mut() {
            Some(o) if keep => {
                o.insert("KeepOwnJob".into(), json!(true));
            }
            Some(o) => {
                o.remove("KeepOwnJob");
            }
            None => {}
        }
        Ok(())
    })?;
    release_held();
    start();
    Ok(json!({ "keep": keep }))
}

fn remove_map(msg: &Value) -> Reply {
    let name = msg["name"].as_str().unwrap_or("").to_string();
    let r = crate::api::edit(|doc| {
        if let Some(list) = doc["HardwareMaps"].as_array_mut() {
            list.retain(|m| m["KeyName"].as_str() != Some(&name));
        }
        // Bindings to it would do nothing now.
        for p in doc["Profiles"].as_array_mut().into_iter().flatten() {
            if let Some(cs) = p["Configurations"].as_array_mut() {
                cs.retain(|c| !uses(c, &name));
            }
        }
        Ok(())
    })?;
    release_held();
    start();
    Ok(r)
}

/// Hardware requests from the page; None when `cmd` isn't one of them.
pub fn api(cmd: &str, msg: &Value) -> Option<Reply> {
    Some(match cmd {
        "hwDevices" => Ok(devices()),
        "hwSetDpi" => set_dpi(msg),
        "hwSetLighting" => set_lighting(msg),
        "hwLearnStart" => learn_start(),
        "hwLearnStop" => learn_stop(),
        "hwLearnAgain" => learn_again(),
        "hwRenameMap" => rename_map(msg),
        "hwSaveMap" => save_map(msg),
        "hwRemoveMap" => remove_map(msg),
        "hwKeepOwn" => keep_own(msg),
        "hwPressed" => Ok(json!(STATES.lock().unwrap().as_ref().map(|m| m.iter().filter(|(_, d)| **d).map(|(n, _)| n.clone()).collect::<Vec<_>>()).unwrap_or_default())),
        _ => return None,
    })
}

