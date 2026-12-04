//! Logitech HID++ 2.0 over the vendor collection (usage page FF00): the button
//! spy (feature 0x8110) that reports the extra buttons, host mode (0x8100) so
//! the mouse stops changing DPI on its own, and DPI (0x2201).

use super::hid::Device;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SW_ID: u8 = 0x0C;
pub const SPY: u16 = 0x8110;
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
}

impl Link {
    pub fn new(key: String, pid: u16, out: Arc<Device>) -> Link {
        let report_id = if out.info.output_len == 7 { 0x10 } else { 0x11 };
        Link { key, pid, out, report_id, gate: Mutex::new(()), pending: Mutex::new(None) }
    }

    /// Every report read on this transport passes through here.
    pub fn on_report(&self, data: &[u8]) {
        if data.len() < 7 || (data[0] != 0x10 && data[0] != 0x11) {
            return;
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
    pub spy: u8,
    pub dpi: Option<u8>,
    profiles: Option<u8>,
    original_mode: Option<u8>,
    original_stage: Option<u8>,
    pub host: bool,
    pub desired_dpi: Option<u16>,
}

impl Lease {
    /// Turns on the button spy and host mode. Tries the wired index (0xFF),
    /// then receiver slots.
    pub fn prepare(link: Arc<Link>) -> Option<Lease> {
        let slots: Vec<u8> = if link.pid == 0xC53F { vec![0xFF, 1] } else { vec![0xFF, 1, 2, 3, 4, 5, 6] };
        for dev in slots {
            let Some(spy) = link.feature(dev, SPY) else { continue };
            let count = link.request(dev, spy, 0, &[]).map(|r| r[4]).unwrap_or(0);
            if !(1..=16).contains(&count) {
                continue;
            }
            if link.request(dev, spy, 1, &[]).is_none() {
                link.send(dev, spy, 2, &[]);
                continue;
            }
            let mut lease = Lease { link: link.clone(), dev, spy, dpi: None, profiles: None, original_mode: None, original_stage: None, host: false, desired_dpi: None };
            lease.host_mode();
            crate::log::info(&format!(
                "Logitech {:04X}: button capture ready{}",
                link.pid,
                if lease.host { ", DPI buttons handled by Easy Keys" } else { "; native DPI changes could not be disabled" }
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
        let Some(prof) = self.profiles else { return true };
        if self.host && self.link.request(self.dev, prof, 2, &[]).map(|r| r[4]) == Some(2) {
            return true;
        }
        let desired = self.desired_dpi;
        if let Some(spy) = self.link.feature(self.dev, SPY) {
            self.spy = spy;
            let _ = self.link.request(self.dev, spy, 1, &[]);
        }
        self.original_mode = None;
        self.host_mode();
        if let Some(d) = desired {
            let _ = self.set_dpi(d);
        }
        false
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
        self.restore();
        self.link.send(self.dev, self.spy, 2, &[]);
    }

    /// The 16-button bitmap if `data` is a spy report for this lease.
    pub fn buttons(&self, data: &[u8]) -> Option<u16> {
        (data.len() >= 6 && data[0] == 0x11 && data[1] == self.dev && data[2] == self.spy && data[3] == 0)
            .then(|| (data[4] as u16) << 8 | data[5] as u16)
    }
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
