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

/// One HID++ transport: where requests are written and replies are matched.
pub struct Link {
    pub key: String,
    pub pid: u16,
    out: Arc<Device>,
    report_id: u8,
    gate: Mutex<()>,
    pending: Mutex<Option<Pending>>,
    /// The receiver said a device (re)connected: switched on, or woke up.
    pub woke: std::sync::atomic::AtomicBool,
}

impl Link {
    pub fn new(key: String, pid: u16, out: Arc<Device>) -> Link {
        let report_id = if out.info.output_len == 7 { 0x10 } else { 0x11 };
        Link { key, pid, out, report_id, gate: Mutex::new(()), pending: Mutex::new(None), woke: std::sync::atomic::AtomicBool::new(false) }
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
        if !self.out.write(&req) {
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
        let _ = self.out.write(&req);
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
                native: false,
                dpi: None,
                profiles: None,
                original_mode: None,
                original_stage: None,
                host: false,
                desired_dpi: None,
            };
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

    /// Still in host mode with the spy on? Recovers when the mouse reset
    /// itself (sleep, reconnect). Returns false when capture was lost.
    pub fn maintain(&mut self) -> bool {
        // Newer mice (G502 X…) wake from sleep still in host mode but with
        // every control back to normal: ask, and divert them again.
        let divert_lost = self.diversion_lost();
        if divert_lost {
            crate::log::info(&format!("Logitech {:04X}: buttons were reset (sleep or reconnect), taking them again", self.link.pid));
            let want = std::mem::take(&mut self.diverted);
            self.divert(&want);
        }
        let Some(prof) = self.profiles else { return !divert_lost };
        if self.native {
            return !divert_lost;
        }
        if self.host && self.link.request(self.dev, prof, 2, &[]).map(|r| r[4]) == Some(2) {
            return !divert_lost;
        }
        let desired = self.desired_dpi;
        if self.spy.is_some()
            && let Some(spy) = self.link.feature(self.dev, SPY)
        {
            self.spy = Some(spy);
            let _ = self.link.request(self.dev, spy, 1, &[]);
        }
        // A reset mouse forgets which controls were diverted.
        let want = std::mem::take(&mut self.diverted);
        self.divert(&want);
        self.original_mode = None;
        self.host_mode();
        if let Some(d) = desired {
            let _ = self.set_dpi(d);
        }
        false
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

    /// The 16-button bitmap if `data` is a spy report for this lease.
    pub fn buttons(&self, data: &[u8]) -> Option<u16> {
        let spy = self.spy?;
        (data.len() >= 6 && data[0] == 0x11 && data[1] == self.dev && data[2] == spy && data[3] == 0)
            .then(|| (data[4] as u16) << 8 | data[5] as u16)
    }

    /// The diverted controls held down now, if `data` is a controls event
    /// for this lease (up to four at a time).
    pub fn held_controls(&self, data: &[u8]) -> Option<Vec<u16>> {
        let f = self.reprog?;
        if data.len() < 12 || data[0] != 0x11 || data[1] != self.dev || data[2] != f || data[3] >> 4 != 0 {
            return None;
        }
        Some((0..4).map(|i| (data[4 + i * 2] as u16) << 8 | data[5 + i * 2] as u16).filter(|c| *c != 0).collect())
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
    #[test]
    fn transport_key_merges_collections() {
        let a = r"\\?\hid#vid_046d&pid_c53f&mi_02&col01#9&2a5f4e4a&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let b = r"\\?\hid#vid_046d&pid_c53f&mi_02&col02#9&2a5f4e4a&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(super::transport_key(a), super::transport_key(b));
    }
}
