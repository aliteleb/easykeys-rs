//! Logitech HID++ 2.0 over the vendor collection (usage page FF00, FF43 over
//! Bluetooth): two ways to read the extra buttons, the button spy (0x8110,
//! older gaming mice like the G305/G402) and diverted controls (0x1B04, the
//! G502 / G502 X, MX and most newer mice), host mode (0x8100) so the mouse
//! stops changing DPI on its own, and DPI (0x2201).

use super::hid::Device;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SW_ID: u8 = 0x0C;
pub const SPY: u16 = 0x8110;
pub const REPROG: u16 = 0x1B04;
const PROFILES: u16 = 0x8100;
const DPI: u16 = 0x2201;
const RATE: u16 = 0x8060;
/// Enough for a mouse that's still starting; one that can't isn't asked for good.
const TRIES: u8 = 5;

/// Collections of one physical Logitech device (or receiver) share a
/// transport: requests go out on one, replies may come back on another.
pub fn transport_key(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    // Drop "&colNN" and the 4-hex-digit "&xxxx" right before "#{".
    let mut s = String::new();
    let mut i = 0;
    let b = lower.as_bytes();
    while i < b.len() {
        if lower[i..].starts_with("&col") && i + 6 <= b.len() && b[i + 4].is_ascii_hexdigit() && b[i + 5].is_ascii_hexdigit() {
            i += 6;
            continue;
        }
        if b[i] == b'&' && i + 7 <= b.len() && lower[i + 1..i + 5].bytes().all(|c| c.is_ascii_hexdigit()) && lower[i + 5..].starts_with("#{") {
            i += 5;
            continue;
        }
        s.push(b[i] as char);
        i += 1;
    }
    s
}

struct Pending {
    dev: u8,
    feat: u8,
    fnb: u8,
    tx: Sender<Option<Vec<u8>>>,
}

/// Which reports of a mouse are its buttons: the button spy's and the
/// diverted controls' (their feature numbers on that mouse).
#[derive(Clone, Copy)]
struct Ears {
    dev: u8,
    spy: Option<u8>,
    reprog: Option<u8>,
}

/// What a report says about buttons.
pub enum Heard {
    None,
    /// A button spy report from this device index.
    Spy(u8),
    /// The diverted controls held now on this device index.
    Controls(u8, Vec<u16>),
}

/// One HID++ transport: where requests are written and replies are matched.
pub struct Link {
    pub key: String,
    pub pid: u16,
    out: Box<dyn Fn(&[u8]) -> bool + Send + Sync>,
    report_id: u8,
    gate: Mutex<()>,
    pending: Mutex<Option<Pending>>,
    /// The receiver said a device (re)connected: switched on, or woke up.
    pub woke: std::sync::atomic::AtomicBool,
    /// Here and not in the leases: whoever sets a mouse up holds those, and
    /// waits for replies that come through the same reader as the buttons.
    ears: Mutex<Vec<Ears>>,
}

impl Link {
    pub fn new(key: String, pid: u16, out: Arc<Device>) -> Link {
        let len = out.info.output_len;
        Link::over(key, pid, len, Box::new(move |b| out.write(b)))
    }

    /// `len`: how long its requests are; `out` sends one.
    fn over(key: String, pid: u16, len: u16, out: Box<dyn Fn(&[u8]) -> bool + Send + Sync>) -> Link {
        let report_id = if len == 7 { 0x10 } else { 0x11 };
        Link { key, pid, out, report_id, gate: Mutex::new(()), pending: Mutex::new(None), woke: std::sync::atomic::AtomicBool::new(false), ears: Mutex::new(Vec::new()) }
    }

    /// What `data` says about the buttons of its mice.
    pub fn heard(&self, data: &[u8]) -> Heard {
        if data.len() < 6 || data[0] != 0x11 {
            return Heard::None;
        }
        for e in self.ears.lock().unwrap().iter().filter(|e| e.dev == data[1]) {
            if Some(data[2]) == e.spy && data[3] == 0 {
                return Heard::Spy(e.dev);
            }
            // Up to four controls at a time.
            if Some(data[2]) == e.reprog && data[3] >> 4 == 0 && data.len() >= 12 {
                return Heard::Controls(e.dev, (0..4).map(|i| (data[4 + i * 2] as u16) << 8 | data[5 + i * 2] as u16).filter(|c| *c != 0).collect());
            }
        }
        Heard::None
    }

    /// Every report read on this transport passes through here.
    pub fn on_report(&self, data: &[u8]) {
        if data.len() < 7 || (data[0] != 0x10 && data[0] != 0x11) {
            return;
        }
        // Device connection (0x41) with the link up (bit 6 clear).
        if data[0] == 0x10 && data[2] == 0x41 && data[4] & 0x40 == 0 {
            self.woke.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let mut p = self.pending.lock().unwrap();
        let Some(want) = p.as_ref() else { return };
        let ok = data[1] == want.dev && data[2] == want.feat && data[3] == want.fnb;
        let err = (data[2] == 0x8F || data[2] == 0xFF) && data[3] == want.feat && data[4] == want.fnb;
        if ok || err {
            let w = p.take().unwrap();
            let _ = w.tx.send(ok.then(|| data.to_vec()));
        }
    }

    /// Sends a request and waits (350 ms) for its reply.
    pub fn request(&self, dev: u8, feat: u8, function: u8, params: &[u8]) -> Option<Vec<u8>> {
        let _g = self.gate.lock().unwrap();
        let fnb = (function << 4) | SW_ID;
        let (tx, rx) = channel();
        *self.pending.lock().unwrap() = Some(Pending { dev, feat, fnb, tx });
        let mut req = vec![self.report_id, dev, feat, fnb];
        req.extend_from_slice(params);
        if !(self.out)(&req) {
            *self.pending.lock().unwrap() = None;
            return None;
        }
        let r = rx.recv_timeout(Duration::from_millis(350)).ok().flatten();
        *self.pending.lock().unwrap() = None;
        r
    }

    /// Fire and forget.
    pub fn send(&self, dev: u8, feat: u8, function: u8, params: &[u8]) {
        let _g = self.gate.lock().unwrap();
        let mut req = vec![self.report_id, dev, feat, (function << 4) | SW_ID];
        req.extend_from_slice(params);
        let _ = (self.out)(&req);
    }

    pub fn feature(&self, dev: u8, id: u16) -> Option<u8> {
        let r = self.request(dev, 0, 0, &[(id >> 8) as u8, id as u8])?;
        (r[4] != 0).then_some(r[4])
    }
}

/// Button capture and host mode on one device (index) of a transport.
pub struct Lease {
    pub link: Arc<Link>,
    pub dev: u8,
    /// Feature index of the button spy, when the mouse has one that works.
    pub spy: Option<u8>,
    /// Feature index of the controls (0x1B04), and the controls that can be
    /// diverted to InputForge (not left or right click).
    pub reprog: Option<u8>,
    pub controls: Vec<u16>,
    /// Controls diverted now: their presses come to InputForge instead of
    /// doing their normal job.
    pub diverted: Vec<u16>,
    /// The ones that should be (a mouse that doesn't answer keeps its own).
    wanted: Vec<u16>,
    /// It didn't answer the last time: asleep, or switched off.
    asleep: bool,
    /// How often what it refused or didn't answer is tried again.
    tries: u8,
    /// A spy button asked to keep its own job: the mouse stays on its own
    /// profile (its DPI button changes DPI), and the spy still reports.
    pub native: bool,
    pub dpi: Option<u8>,
    profiles: Option<u8>,
    original_mode: Option<u8>,
    original_stage: Option<u8>,
    pub host: bool,
    pub desired_dpi: Option<u16>,
}

impl Lease {
    /// Turns on the button spy (or finds the divertable controls) and host
    /// mode. Tries the wired index (0xFF), then receiver slots.
    pub fn prepare(link: Arc<Link>) -> Option<Lease> {
        let slots: Vec<u8> = if link.pid == 0xC53F { vec![0xFF, 1] } else { vec![0xFF, 1, 2, 3, 4, 5, 6] };
        for dev in slots {
            let mut spy = link.feature(dev, SPY);
            if let Some(f) = spy {
                let count = link.request(dev, f, 0, &[]).map(|r| r[4]).unwrap_or(0);
                if !(1..=16).contains(&count) || link.request(dev, f, 1, &[]).is_none() {
                    link.send(dev, f, 2, &[]);
                    spy = None;
                }
            }
            let reprog = link.feature(dev, REPROG);
            let controls = reprog.map(|f| controls(&link, dev, f)).unwrap_or_default();
            if spy.is_none() && controls.is_empty() {
                continue;
            }
            let mut lease = Lease {
                link: link.clone(),
                dev,
                spy,
                reprog: reprog.filter(|_| !controls.is_empty()),
                controls,
                diverted: Vec::new(),
                wanted: Vec::new(),
                asleep: false,
                tries: TRIES,
                native: false,
                dpi: None,
                profiles: None,
                original_mode: None,
                original_stage: None,
                host: false,
                desired_dpi: None,
            };
            lease.listen();
            lease.host_mode();
            crate::log::info(&format!(
                "Logitech {:04X}: button capture ready{}",
                link.pid,
                if lease.host { ", DPI buttons handled by InputForge" } else { "; native DPI changes could not be disabled" }
            ));
            return Some(lease);
        }
        None
    }

    fn get_dpi(&self) -> Option<u16> {
        let r = self.link.request(self.dev, self.dpi?, 2, &[0])?;
        (r[4] == 0).then(|| (r[5] as u16) << 8 | r[6] as u16)
    }

    /// Host mode: the mouse stops handling its DPI buttons itself.
    fn host_mode(&mut self) {
        let (link, dev) = (self.link.clone(), self.dev);
        let Some(prof) = link.feature(dev, PROFILES) else { return };
        self.profiles = Some(prof);
        let Some(mode) = link.request(dev, prof, 2, &[]).map(|r| r[4]) else { return };
        if mode != 1 && mode != 2 {
            return;
        }
        let Some(dpi) = link.feature(dev, DPI) else { return };
        if link.request(dev, dpi, 0, &[]).map(|r| r[4]) != Some(1) {
            return;
        }
        self.dpi = Some(dpi);
        let Some(current) = self.get_dpi() else { return };
        if mode == 2 {
            self.host = true;
            self.desired_dpi = Some(current);
            return;
        }
        let stage = link.request(dev, prof, 11, &[]).map(|r| r[4]).filter(|s| *s <= 4);
        let rate_feat = link.feature(dev, RATE);
        let rate = rate_feat.and_then(|f| link.request(dev, f, 1, &[])).map(|r| r[4]).filter(|r| *r != 0);
        self.original_mode = Some(mode);
        self.original_stage = stage;
        let _ = link.request(dev, prof, 1, &[2]);
        let _ = link.request(dev, dpi, 3, &[0, (current >> 8) as u8, current as u8]);
        if let (Some(f), Some(rate)) = (rate_feat, rate)
            && link.request(dev, f, 1, &[]).map(|r| r[4]) != Some(rate)
        {
            let _ = link.request(dev, f, 2, &[rate]);
        }
        let ok = link.request(dev, prof, 2, &[]).map(|r| r[4]) == Some(2) && self.get_dpi() == Some(current);
        if ok {
            self.host = true;
            self.desired_dpi = Some(current);
        } else {
            self.restore();
        }
    }

    fn restore(&mut self) {
        if let (Some(prof), Some(mode)) = (self.profiles, self.original_mode.take()) {
            let _ = self.link.request(self.dev, prof, 1, &[mode]);
            if let Some(stage) = self.original_stage {
                let _ = self.link.request(self.dev, prof, 12, &[stage]);
            }
        }
        self.host = false;
    }

    /// Tells the reader which reports are this mouse's buttons.
    fn listen(&self) {
        let mut all = self.link.ears.lock().unwrap();
        all.retain(|e| e.dev != self.dev);
        all.push(Ears { dev: self.dev, spy: self.spy, reprog: self.reprog });
    }

    /// Asks twice: one reply can get lost on the way (the air is busy).
    fn ask(&self, feat: u8, function: u8) -> Option<Vec<u8>> {
        let once = || self.link.request(self.dev, feat, function, &[]);
        once().or_else(once)
    }

    /// Looks whether the buttons still come here, every few seconds. A mouse
    /// that slept or was switched off may have forgotten any part of it, and
    /// not every one says that it's back: it's told everything again. Returns
    /// false when its buttons didn't come here for a while.
    pub fn maintain(&mut self) -> bool {
        let hosted = self.profiles.filter(|_| self.host && !self.native);
        let answer = match hosted {
            Some(prof) => self.ask(prof, 2).map(|r| r[4] == 2),
            // Any question does.
            None => self.ask(0, 1).map(|_| true),
        };
        let Some(ours) = answer else {
            if std::mem::replace(&mut self.asleep, true) {
                return true;
            }
            crate::log::info(&format!("Logitech {:04X}: the mouse is asleep or off", self.link.pid));
            return false;
        };
        let slept = std::mem::take(&mut self.asleep);
        if slept || !ours || self.diversion_lost() {
            self.tries = TRIES;
            self.take_again();
            crate::log::info(&format!("Logitech {:04X}: {}, its buttons are taken again{}", self.link.pid, if slept { "the mouse is awake" } else { "the mouse was reset" }, if self.host || self.native { "" } else { " (not its DPI button)" }));
            return false;
        }
        // Whether the spy is on can't be asked, and some mice turn it off by
        // themselves: told again (it changes nothing when it's on).
        if let Some(spy) = self.spy {
            let _ = self.link.request(self.dev, spy, 1, &[]);
        }
        // Something it didn't answer to when it was set up.
        let missing = (!self.native && !self.host) || self.diverted.len() < self.wanted.len();
        if missing && self.tries > 0 {
            self.tries -= 1;
            self.take_again();
        }
        true
    }

    /// Everything the mouse has to be told for its buttons to come here.
    fn take_again(&mut self) {
        if self.spy.is_some()
            && let Some(spy) = self.link.feature(self.dev, SPY)
        {
            self.spy = Some(spy);
            self.listen();
            let _ = self.link.request(self.dev, spy, 1, &[]);
        }
        self.diverted.clear();
        self.divert(&self.wanted.clone());
        if self.native {
            return;
        }
        let (desired, mode) = (self.desired_dpi, self.original_mode.take());
        self.host = false;
        self.host_mode();
        // Still in our mode, it doesn't say what it was in before.
        self.original_mode = self.original_mode.or(mode);
        if let Some(d) = desired {
            let _ = self.set_dpi(d);
            self.desired_dpi = Some(d);
        }
    }

    /// The first diverted control answers that it isn't diverted any more.
    /// No answer (the mouse is asleep) counts as not lost.
    fn diversion_lost(&self) -> bool {
        let (Some(f), Some(&c)) = (self.reprog, self.diverted.first()) else { return false };
        match self.link.request(self.dev, f, 2, &[(c >> 8) as u8, c as u8]) {
            Some(r) if r.len() > 6 && (r[4] as u16) << 8 | r[5] as u16 == c => r[6] & 0x01 == 0,
            _ => false,
        }
    }

    /// DPI values this sensor accepts, from its list (ranges are expanded).
    pub fn dpi_values(&self) -> Vec<u16> {
        let Some(f) = self.dpi else { return Vec::new() };
        let Some(r) = self.link.request(self.dev, f, 1, &[0]) else { return Vec::new() };
        if r[4] != 0 {
            return Vec::new();
        }
        let mut vals = Vec::new();
        let mut step = None;
        let mut i = 5;
        while i + 1 < r.len() {
            let v = (r[i] as u16) << 8 | r[i + 1] as u16;
            if v == 0 {
                break;
            }
            if v > 0xE000 {
                step = Some(v - 0xE000);
            } else {
                vals.push(v);
            }
            i += 2;
        }
        if let (Some(step), [min, max]) = (step, vals.as_slice()) {
            let (min, max) = (*min, *max);
            let mut out = Vec::new();
            let mut v = min;
            while v < max {
                out.push(v);
                v = v.saturating_add(step.max(1));
            }
            out.push(max);
            return out;
        }
        vals
    }

    pub fn current_dpi(&self) -> Option<u16> {
        self.get_dpi()
    }

    pub fn set_dpi(&mut self, dpi: u16) -> Option<u16> {
        let f = self.dpi?;
        self.link.request(self.dev, f, 3, &[0, (dpi >> 8) as u8, dpi as u8])?;
        let now = self.get_dpi()?;
        self.desired_dpi = Some(now);
        Some(now)
    }

    /// Puts the mouse back the way it was.
    pub fn release(&mut self) {
        self.divert(&[]);
        self.restore();
        if let Some(spy) = self.spy {
            self.link.send(self.dev, spy, 2, &[]);
        }
    }

    /// Leaves the mouse on its own profile (true) or takes it into host
    /// mode, where InputForge handles its DPI buttons (false).
    pub fn set_native(&mut self, on: bool) {
        if on == self.native {
            return;
        }
        self.native = on;
        if on {
            self.restore();
        } else {
            self.host_mode();
        }
    }

    /// Diverts exactly these controls (the others go back to normal).
    pub fn divert(&mut self, cids: &[u16]) {
        let Some(f) = self.reprog else { return };
        let want: Vec<u16> = cids.iter().copied().filter(|c| self.controls.contains(c)).collect();
        self.wanted = want.clone();
        for c in self.diverted.clone() {
            if !want.contains(&c) {
                let _ = self.link.request(self.dev, f, 3, &[(c >> 8) as u8, c as u8, 0x02, 0, 0]);
            }
        }
        let mut now = Vec::new();
        for c in want {
            if self.diverted.contains(&c) || self.link.request(self.dev, f, 3, &[(c >> 8) as u8, c as u8, 0x03, 0, 0]).is_some() {
                now.push(c);
            }
        }
        self.diverted = now;
    }
}

/// Controls of a mouse (0x1B04) that can be diverted, left and right click left out.
fn controls(link: &Link, dev: u8, f: u8) -> Vec<u16> {
    let count = link.request(dev, f, 0, &[]).map(|r| r[4]).unwrap_or(0).min(32);
    let mut out = Vec::new();
    for i in 0..count {
        let Some(r) = link.request(dev, f, 1, &[i]) else { continue };
        if r.len() < 9 {
            continue;
        }
        let cid = (r[4] as u16) << 8 | r[5] as u16;
        let divertable = r[8] & 0x20 != 0;
        if divertable && cid != 0x50 && cid != 0x51 {
            out.push(cid);
        }
    }
    out
}

/// A readable name for well-known Logitech control ids.
pub fn control_name(cid: u16) -> Option<&'static str> {
    Some(match cid {
        0x52 => "Middle Button",
        0x53 => "Back",
        0x56 => "Forward",
        0x5B => "Wheel Left",
        0x5D => "Wheel Right",
        0xC3 => "Gesture Button",
        0xC4 => "Shift Wheel Mode",
        0xD7 => "DPI Switch",
        0xFD => "DPI Button",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up wireless mouse, as its receiver passes it on.
    #[derive(Default)]
    struct Mouse {
        /// A button spy (G305), or controls that can be diverted (G502 X).
        has_spy: bool,
        spy: bool,
        diverted: Vec<u16>,
        mode: u8,
        dpi: u16,
        asleep: bool,
        /// How many requests from now on get no reply.
        lost: u32,
    }

    const CONTROLS: [u16; 3] = [0x53, 0x56, 0xFD];

    impl Mouse {
        fn answer(&mut self, q: &[u8]) -> Option<Vec<u8>> {
            if self.asleep || q[1] != 1 {
                return None;
            }
            if self.lost > 0 {
                self.lost -= 1;
                return None;
            }
            let p = |i: usize| q.get(4 + i).copied().unwrap_or(0);
            let word = |i: usize| (p(i) as u16) << 8 | p(i + 1) as u16;
            let out: Vec<u8> = match (q[2], q[3] >> 4) {
                (0, 0) => vec![match word(0) {
                    SPY if self.has_spy => 8,
                    REPROG if !self.has_spy => 9,
                    PROFILES => 7,
                    DPI => 6,
                    _ => 0,
                }],
                (0, 1) => vec![4, 5, 0],
                (8, 0) => vec![6],
                (8, f) => {
                    self.spy = f == 1;
                    vec![]
                }
                (9, 0) => vec![CONTROLS.len() as u8],
                (9, 1) => {
                    let c = CONTROLS[p(0) as usize];
                    vec![(c >> 8) as u8, c as u8, 0, 0, 0x20]
                }
                (9, 2) => vec![p(0), p(1), self.diverted.contains(&word(0)) as u8],
                (9, 3) => {
                    let c = word(0);
                    self.diverted.retain(|x| *x != c);
                    if p(2) & 1 != 0 {
                        self.diverted.push(c);
                    }
                    vec![p(0), p(1)]
                }
                (7, 1) => {
                    self.mode = p(0);
                    vec![]
                }
                (7, 2) => vec![self.mode],
                (7, 11) => vec![1],
                (6, 0) => vec![1],
                (6, 2) => vec![0, (self.dpi >> 8) as u8, self.dpi as u8],
                (6, 3) => {
                    self.dpi = word(1);
                    vec![]
                }
                _ => vec![],
            };
            let mut r = vec![0x11, q[1], q[2], q[3]];
            r.extend(out);
            r.resize(20, 0);
            Some(r)
        }

        /// Its extra button goes down: what it sends then, if it was told to.
        fn press(&self) -> Option<Vec<u8>> {
            let mut r = vec![0x11, 1, 8, 0, 0, 0x20];
            if !self.has_spy {
                r = vec![0x11, 1, 9, 0, 0, 0xFD];
            }
            r.resize(20, 0);
            if self.has_spy { self.spy && self.mode == 2 } else { self.diverted.contains(&0xFD) }.then_some(r)
        }
    }

    /// The mouse, its buttons taken, and how often its extra button was heard.
    struct Desk {
        mouse: Arc<Mutex<Mouse>>,
        lease: Mutex<Lease>,
        tx: Sender<Vec<u8>>,
        heard: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Desk {
        fn new(has_spy: bool) -> Desk {
            let mouse = Arc::new(Mutex::new(Mouse { has_spy, mode: 1, dpi: 800, ..Default::default() }));
            let (tx, rx) = channel::<Vec<u8>>();
            let (m, t) = (mouse.clone(), tx.clone());
            let out = move |q: &[u8]| {
                if let Some(r) = m.lock().unwrap().answer(q) {
                    let _ = t.send(r);
                }
                true
            };
            let link = Arc::new(Link::over("test".into(), 0xFFF0, 7, Box::new(out)));
            let heard = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            // One reader for the replies and the buttons, as the real one.
            let (l, h) = (link.clone(), heard.clone());
            std::thread::spawn(move || {
                for r in rx {
                    l.on_report(&r);
                    if matches!(l.heard(&r), Heard::Spy(1)) || matches!(l.heard(&r), Heard::Controls(1, c) if c == [0xFD]) {
                        h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
            let mut lease = Lease::prepare(link).expect("it answers");
            lease.divert(&[0x53, 0xFD]);
            assert!(lease.host);
            Desk { mouse, lease: Mutex::new(lease), tx, heard }
        }

        fn look(&self) -> bool {
            self.lease.lock().unwrap().maintain()
        }

        fn button_works(&self) -> bool {
            let before = self.heard.load(std::sync::atomic::Ordering::SeqCst);
            if let Some(r) = self.mouse.lock().unwrap().press() {
                let _ = self.tx.send(r);
            }
            std::thread::sleep(Duration::from_millis(30));
            self.heard.load(std::sync::atomic::Ordering::SeqCst) == before + 1
        }
    }

    /// A wireless mouse sleeps and wakes, and its receiver says nothing:
    /// whatever it forgot, its extra buttons are back at the next look.
    #[test]
    fn buttons_come_back_after_sleep() {
        for has_spy in [true, false] {
            let d = Desk::new(has_spy);
            d.lease.lock().unwrap().set_dpi(1600);
            assert!(d.button_works() && d.look() && d.button_works());
            for (seen, mode) in [(true, 1), (true, 2), (false, 1), (false, 2)] {
                d.mouse.lock().unwrap().asleep = true;
                if seen {
                    assert!(!d.look(), "held buttons are let go of, once");
                    assert!(d.look());
                }
                {
                    let mut m = d.mouse.lock().unwrap();
                    (m.asleep, m.spy, m.mode, m.dpi) = (false, false, mode, 800);
                    m.diverted.clear();
                }
                assert!(!d.button_works(), "it forgot");
                d.look();
                let what = format!("spy {has_spy}, sleep seen {seen}, mode {mode}");
                assert!(d.button_works(), "{what}");
                assert_eq!(d.mouse.lock().unwrap().diverted.len(), if has_spy { 0 } else { 2 }, "{what}");
                assert_eq!(d.lease.lock().unwrap().original_mode, Some(1), "on exit it's put back: {what}");
                assert!(d.look(), "nothing more to do: {what}");
            }
        }
    }

    /// A reply lost in the air isn't a mouse asleep: a held button stays held.
    #[test]
    fn one_lost_reply_is_nothing() {
        let d = Desk::new(true);
        for _ in 0..3 {
            d.mouse.lock().unwrap().lost = 1;
            assert!(d.look() && d.button_works());
        }
    }

    /// It answered only half of it when it was set up (it was just waking).
    #[test]
    fn what_was_missed_is_tried_again() {
        let d = Desk::new(false);
        {
            let mut l = d.lease.lock().unwrap();
            l.diverted.clear();
            (l.host, l.profiles) = (false, None);
        }
        d.mouse.lock().unwrap().diverted.clear();
        (0..2).for_each(|_| {
            d.look();
        });
        assert!(d.button_works() && d.lease.lock().unwrap().host);
    }

    #[test]
    fn transport_key_merges_collections() {
        let a = r"\\?\hid#vid_046d&pid_c53f&mi_02&col01#9&2a5f4e4a&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let b = r"\\?\hid#vid_046d&pid_c53f&mi_02&col02#9&2a5f4e4a&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(super::transport_key(a), super::transport_key(b));
    }
}
