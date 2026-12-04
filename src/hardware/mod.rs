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
use hidpp::{Lease, Link};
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
    spy_dev: u8,
    raw_button: Option<u8>,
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
        let mask = int(&v["BitMask"])? as u8;
        let pid = int(&v["PID"])? as u16;
        let raw = v["InputKind"].as_str() == Some("RawMouse");
        Some(Map {
            vid: int(&v["VID"])? as u16,
            pid,
            page: v["UsagePage"].as_str().unwrap_or("").to_ascii_uppercase(),
            report_id: int(&v["ReportID"]).unwrap_or(-1) as i32,
            byte: int(&v["ByteIndex"]).unwrap_or(0) as usize,
            mask,
            pressed: int(&v["PressedState"]).map(|p| p as u8).unwrap_or(mask),
            prefix: v["ReportPrefix"].as_array().map(|a| a.iter().filter_map(|b| int(b).map(|b| b as u8)).collect()).unwrap_or_default(),
            name: v["KeyName"].as_str()?.to_string(),
            spy: int(&v["LogitechFeatureId"]) == Some(hidpp::SPY as i64),
            spy_dev: int(&v["LogitechDeviceIndex"]).map(|d| d as u8).unwrap_or(if pid == 0xC53F { 1 } else { 0xFF }),
            raw_button: if raw { int(&v["RawButton"]).map(|b| b as u8) } else { None },
        })
    }

    fn matches(&self, info: &Info, data: &[u8], spy_report: Option<u8>) -> Option<bool> {
        if self.raw_button.is_some() || self.vid != info.vid || self.pid != info.pid || self.page != format!("{:04X}", info.usage_page) {
            return None;
        }
        if self.report_id != -1 && data.first().copied() != Some(self.report_id as u8) {
            return None;
        }
        if self.spy {
            if spy_report != Some(self.spy_dev) {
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
static MANAGER: Mutex<Option<Manager>> = Mutex::new(None);
static STATES: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
static LEARN: Mutex<Option<Learn>> = Mutex::new(None);

/// A hardware button changed: drive the engine and tell the page.
fn button(name: &str, down: bool) {
    {
        let mut st = STATES.lock().unwrap();
        let st = st.get_or_insert_with(HashMap::new);
        if st.get(name).copied().unwrap_or(false) == down {
            return;
        }
        st.insert(name.to_string(), down);
    }
    crate::engine::engine().on_input(Key::Mouse(name.to_string()), down);
    crate::events::emit(crate::events::Event::Hardware { name: name.to_string(), down });
}

fn release_held() {
    let held: Vec<String> = STATES.lock().unwrap().as_ref().map(|m| m.iter().filter(|(_, d)| **d).map(|(n, _)| n.clone()).collect()).unwrap_or_default();
    for n in held {
        button(&n, false);
    }
}

fn load_maps() -> Vec<Map> {
    let doc = app().store.lock().unwrap().doc.clone();
    doc["HardwareMaps"].as_array().map(|a| a.iter().filter_map(Map::from_json).collect()).unwrap_or_default()
}

/// Starts reading the devices (call again after HardwareMaps changes).
pub fn start() {
    std::thread::spawn(|| {
        stop_manager();
        let maps = load_maps();
        let raw_mask = maps.iter().fold(0u8, |m, x| match x.raw_button {
            Some(4) => m | 1,
            Some(5) => m | 2,
            _ => m,
        });
        raw::set_raw_buttons(raw_mask);
        if raw_mask != 0 {
            raw::start(on_raw);
        }
        *MAPS.lock().unwrap() = maps.clone();
        let all = hid::list();
        let mut groups: HashSet<(u16, u16, String)> = maps.iter().filter(|m| m.raw_button.is_none()).map(|m| (m.vid, m.pid, m.page.clone())).collect();
        groups.insert((gm226::VID, gm226::PID, "FF00".into()));
        let want = |i: &Info| {
            i.input_len > 0
                && ((i.vid == LOGITECH && i.usage_page == 0xFF00) || groups.contains(&(i.vid, i.pid, format!("{:04X}", i.usage_page))))
        };
        let mut m = Manager {
            stop: Arc::new(AtomicBool::new(false)),
            readers: Vec::new(),
            opened: Vec::new(),
            links: Vec::new(),
            leases: Arc::new(Mutex::new(Vec::new())),
            gm: Arc::new(Mutex::new(None)),
            logitech_paths: all.iter().filter(|i| i.vid == LOGITECH && i.usage_page == 0xFF00).map(|i| i.path.clone()).collect(),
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
            let leases = m.leases.clone();
            m.readers.push(
                std::thread::Builder::new()
                    .name("hid reader".into())
                    .spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            match o.dev.read(250) {
                                Ok(Some(data)) => on_report(&o, &data, link.as_deref(), &leases),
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
        let stop = m.stop.clone();
        *MANAGER.lock().unwrap() = Some(m);
        // Keep the devices in our mode; reload when they change.
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for _ in 0..30 {
                    std::thread::sleep(Duration::from_millis(100));
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                }
                if LEARN.lock().unwrap().is_some() {
                    continue;
                }
                let changed = {
                    let g = MANAGER.lock().unwrap();
                    let Some(m) = g.as_ref() else { return };
                    let now: HashSet<String> = hid::list().into_iter().filter(|i| i.vid == LOGITECH && i.usage_page == 0xFF00).map(|i| i.path).collect();
                    now != m.logitech_paths || m.failed.load(Ordering::Relaxed)
                };
                if changed {
                    release_held();
                    start();
                    return;
                }
                let leases = MANAGER.lock().unwrap().as_ref().map(|m| m.leases.clone());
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

fn on_report(o: &Opened, data: &[u8], link: Option<&Link>, leases: &Mutex<Vec<Lease>>) {
    if let Some(link) = link {
        link.on_report(data);
    }
    let info = &o.dev.info;
    // Which lease (device index) a spy report belongs to.
    let spy = if info.vid == LOGITECH && info.usage_page == 0xFF00 {
        leases.lock().unwrap().iter().filter(|l| l.link.key == o.transport).find_map(|l| l.buttons(data).map(|_| l.dev))
    } else {
        None
    };
    if LEARN.lock().unwrap().is_some() {
        learn_report(info, data, spy);
        return;
    }
    let maps = MAPS.lock().unwrap().clone();
    for m in &maps {
        if let Some(down) = m.matches(info, data, spy) {
            button(&m.name, down);
        }
    }
}

fn on_raw(vid: u16, pid: u16, b: u8, down: bool) {
    if LEARN.lock().unwrap().is_some() {
        learn_raw(vid, pid, b, down);
        return;
    }
    let maps = MAPS.lock().unwrap().clone();
    let named: Vec<&Map> = maps.iter().filter(|m| m.raw_button == Some(b) && m.vid == vid && m.pid == pid).collect();
    if named.is_empty() {
        let generic = if b == 4 { "XButton1" } else { "XButton2" };
        if raw::RAW_BUTTONS.load(Ordering::Relaxed) & if b == 4 { 1 } else { 2 } != 0 {
            crate::engine::engine().on_input(Key::Mouse(generic.into()), down);
        }
    } else {
        for m in named {
            button(&m.name, down);
        }
    }
}

// ---------------------------------------------------------------- learning

struct Learn {
    started: Instant,
    was_paused: bool,
    baselines: HashMap<String, (Vec<u8>, bool)>,
    pending: Option<(String, Value)>,
    extra: Vec<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

fn learn_event(v: Value) {
    crate::events::emit(crate::events::Event::Learn(v));
}

fn detected(map: Value) {
    let mut l = LEARN.lock().unwrap();
    if let Some(l) = l.as_mut() {
        l.pending = None;
    }
    drop(l);
    learn_event(json!({ "state": "detected", "map": map }));
}

fn learn_report(info: &Info, data: &[u8], spy: Option<u8>) {
    if data.iter().all(|b| *b == 0) {
        return;
    }
    learn_event(json!({ "state": "raw", "line": format!("{:04X}:{:04X} {:04X}  {}", info.vid, info.pid, info.usage_page, data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")) }));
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
                let name = if btn == 8 { "GM-226 Top Button 1" } else { "GM-226 Top Button 2" };
                l.pending = Some((key, merge(json!({ "ReportID": 6, "ByteIndex": 2, "BitMask": 128, "PressedState": 0, "ReportPrefix": [6, 0xF0 + btn as u32], "KeyName": name }))));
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
    // Logitech: only spy reports (and the old G305 report) are buttons.
    if info.vid == LOGITECH && info.usage_page == 0xFF00 && matches!(data.first(), Some(0x10 | 0x11)) {
        if let Some(dev) = spy {
            let bits = (data[4] as u16) << 8 | data[5] as u16;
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
    // Anything else: the first byte that differs from the first report seen.
    let key = format!("{}_{}_{}_{}_{}", info.vid, info.pid, info.usage_page, data[0], data.len());
    let mut g = LEARN.lock().unwrap();
    let Some(l) = g.as_mut() else { return };
    let early = l.started.elapsed() < Duration::from_millis(250);
    match l.baselines.get(&key) {
        None => {
            l.baselines.insert(key, (data.to_vec(), early));
        }
        Some((b, _)) if b.as_slice() == data => {}
        Some((b, first_early)) => {
            let Some(i) = (0..data.len().min(b.len())).find(|i| data[*i] != b[*i]) else { return };
            let (b1, b2) = (b[i], data[i]);
            let pressed = if *first_early { b2 } else { b1 };
            let map = merge(json!({ "ReportID": b[0], "ByteIndex": i, "BitMask": b1 ^ b2, "PressedState": pressed, "ReportPrefix": b[..i].to_vec() }));
            drop(g);
            detected(map);
        }
    }
}

fn learn_raw(vid: u16, pid: u16, b: u8, down: bool) {
    let key = format!("raw{vid}:{pid}:{b}");
    let mut g = LEARN.lock().unwrap();
    let Some(l) = g.as_mut() else { return };
    if down {
        l.pending = Some((
            key,
            json!({ "VID": vid, "PID": pid, "UsagePage": "RAW_MOUSE", "ReportID": -1, "ByteIndex": 0, "BitMask": 1, "PressedState": 1, "InputKind": "RawMouse", "RawButton": b }),
        ));
    } else if let Some((k, map)) = l.pending.clone()
        && k == key
    {
        drop(g);
        detected(map);
    }
}

fn learn_start() -> Reply {
    if LEARN.lock().unwrap().is_some() {
        return Ok(Value::Null);
    }
    let engine = crate::engine::engine();
    let was_paused = engine.is_paused();
    engine.set_paused(true);
    raw::start(on_raw);
    // Listen to every other collection too (not plain keyboards/mice).
    let opened: HashSet<String> = MANAGER.lock().unwrap().as_ref().map(|m| m.opened.iter().map(|o| o.dev.info.path.clone()).collect()).unwrap_or_default();
    let mut extra = Vec::new();
    for info in hid::list().into_iter().filter(|i| i.input_len > 0 && i.usage_page != 1 && i.usage_page != 2 && !opened.contains(&i.path)) {
        let Some(dev) = Device::open(&info) else { continue };
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let o = Opened { dev: Arc::new(dev), transport: hidpp::transport_key(&info.path) };
        let h = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match o.dev.read(250) {
                    Ok(Some(d)) => {
                        if LEARN.lock().unwrap().is_some() {
                            learn_report(&o.dev.info, &d, None);
                        }
                    }
                    Ok(None) => {}
                    Err(()) => break,
                }
            }
        });
        extra.push((stop, h));
    }
    *LEARN.lock().unwrap() = Some(Learn { started: Instant::now(), was_paused, baselines: HashMap::new(), pending: None, extra });
    learn_event(json!({ "state": "listening" }));
    Ok(Value::Null)
}

fn learn_stop() -> Reply {
    let l = LEARN.lock().unwrap().take();
    if let Some(l) = l {
        for (stop, h) in l.extra {
            stop.store(true, Ordering::Relaxed);
            let _ = h.join();
        }
        crate::engine::engine().set_paused(l.was_paused);
    }
    Ok(Value::Null)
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

/// Connected mice with what Easy Keys can do on each.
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
    let dpi = int(&msg["dpi"]).ok_or("No DPI given.")? as u16;
    let applied = {
        let g = MANAGER.lock().unwrap();
        let m = g.as_ref().ok_or("The mouse isn't ready yet.")?;
        if (vid, pid) == (gm226::VID, gm226::PID) {
            m.gm.lock().unwrap().as_mut().is_some_and(|gm| gm.set_dpi(dpi)).then_some(dpi)
        } else {
            m.leases.lock().unwrap().iter_mut().find(|l| l.link.pid == pid && l.dev == dev).and_then(|l| l.set_dpi(dpi))
        }
    };
    let applied = applied.ok_or("The mouse didn't accept this DPI.")?;
    crate::api::edit(|doc| {
        upsert_dpi(doc, vid, pid, dev, applied);
        Ok(())
    })?;
    Ok(json!({ "dpi": applied }))
}

fn set_lighting(msg: &Value) -> Reply {
    let mode = int(&msg["mode"]).ok_or("No mode given.")? as u8;
    let ok = MANAGER.lock().unwrap().as_ref().is_some_and(|m| m.gm.lock().unwrap().as_mut().is_some_and(|gm| gm.set_lighting(mode)));
    if !ok {
        return Err("The mouse didn't accept this lighting mode.".into());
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

fn save_map(msg: &Value) -> Reply {
    let mut map = msg["map"].clone();
    let name = map["KeyName"].as_str().unwrap_or("").trim().to_string();
    if name.is_empty() {
        return Err("Give the button a name.".into());
    }
    map["KeyName"] = json!(name);
    let r = crate::api::edit(|doc| {
        if !doc["HardwareMaps"].is_array() {
            doc["HardwareMaps"] = json!([]);
        }
        let list = doc["HardwareMaps"].as_array_mut().unwrap();
        if list.iter().any(|m| m["KeyName"].as_str() == Some(&name)) {
            return Err(format!("A button named \"{name}\" already exists."));
        }
        list.push(map);
        Ok(())
    })?;
    let _ = learn_stop();
    release_held();
    start();
    Ok(r)
}

fn remove_map(msg: &Value) -> Reply {
    let name = msg["name"].as_str().unwrap_or("").to_string();
    let r = crate::api::edit(|doc| {
        if let Some(list) = doc["HardwareMaps"].as_array_mut() {
            list.retain(|m| m["KeyName"].as_str() != Some(&name));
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
        "hwSaveMap" => save_map(msg),
        "hwRemoveMap" => remove_map(msg),
        "hwPressed" => Ok(json!(STATES.lock().unwrap().as_ref().map(|m| m.iter().filter(|(_, d)| **d).map(|(n, _)| n.clone()).collect::<Vec<_>>()).unwrap_or_default())),
        _ => return None,
    })
}

