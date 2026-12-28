//! PlayStation controllers: DualShock 4 (PS4), DualSense (PS5), and the many
//! copies that present themselves as one. They don't speak XInput, so they're
//! read straight from HID, over a cable or Bluetooth, and turned into
//! XInput's shape: from there on everything (button swaps, profiles, the
//! virtual controller) works the same as for an Xbox one.

use crate::hardware::hid::{self, Device, Info};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::UI::Input::XboxController::{XINPUT_GAMEPAD, XINPUT_GAMEPAD_BUTTON_FLAGS, XINPUT_STATE};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// DualShock 4 and controllers made to work like one.
    Ds4,
    DualSense,
}

/// Known controllers: vendor, product, kind, name.
const KNOWN: &[(u16, u16, Kind, &str)] = &[
    (0x054C, 0x05C4, Kind::Ds4, "DualShock 4"),
    (0x054C, 0x09CC, Kind::Ds4, "DualShock 4"),
    (0x054C, 0x0BA0, Kind::Ds4, "DualShock 4"),
    (0x054C, 0x0BA1, Kind::Ds4, "DualShock 4"),
    (0x054C, 0x0CE6, Kind::DualSense, "DualSense"),
    (0x054C, 0x0DF2, Kind::DualSense, "DualSense Edge"),
    // Licensed and compatible PS4 controllers.
    (0x0F0D, 0x0055, Kind::Ds4, "HORI FIGHTING COMMANDER 4"),
    (0x0F0D, 0x0066, Kind::Ds4, "HORI FIGHTING COMMANDER 4"),
    (0x0F0D, 0x00EE, Kind::Ds4, "HORI Wired Controller Light"),
    (0x1532, 0x1000, Kind::Ds4, "Razer Raiju"),
    (0x1532, 0x1004, Kind::Ds4, "Razer Raiju Ultimate"),
    (0x1532, 0x1007, Kind::Ds4, "Razer Raiju Tournament"),
    (0x1532, 0x1008, Kind::Ds4, "Razer Panthera"),
    (0x1532, 0x1009, Kind::Ds4, "Razer Raiju Ultimate"),
    (0x146B, 0x0D01, Kind::Ds4, "Nacon Revolution Pro"),
    (0x146B, 0x0D02, Kind::Ds4, "Nacon Revolution Pro"),
    (0x2E95, 0x7725, Kind::Ds4, "SCUF Vantage"),
    (0x7545, 0x0104, Kind::Ds4, "PS4 controller"),
    (0x0C12, 0x0E10, Kind::Ds4, "PS4 controller"),
    (0x0C12, 0x0E16, Kind::Ds4, "PS4 controller"),
    (0x0C12, 0x0E20, Kind::Ds4, "PS4 controller"),
    (0x0C12, 0x1E1C, Kind::Ds4, "PS4 controller"),
    (0x0C12, 0x57AB, Kind::Ds4, "PS4 controller"),
];

/// Which kind a HID collection is, and its name; None if it isn't one.
pub fn identify(info: &Info) -> Option<(Kind, String)> {
    // The gamepad collection only (some have more).
    if info.usage_page != 1 || info.usage != 5 {
        return None;
    }
    if let Some((_, _, kind, name)) = KNOWN.iter().find(|(v, p, ..)| *v == info.vid && *p == info.pid) {
        return Some((*kind, name.to_string()));
    }
    // A copy with its own ids that still calls itself a PS4 controller.
    let product = hid::product(&info.path);
    if product.eq_ignore_ascii_case("Wireless Controller") && info.input_len >= 64 {
        return Some((Kind::Ds4, "PS4 controller".into()));
    }
    None
}

/// A controller's state now, in XInput's shape.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub state: XINPUT_STATE,
    /// The touchpad pressed (no XInput button for it).
    pub touch: bool,
    /// 0 empty … 3 full, 4 wired or charging, -1 unknown.
    pub battery: i32,
}

/// One input report, turned into XInput's shape. None if it isn't a
/// report with the controls in it.
pub fn parse(kind: Kind, r: &[u8]) -> Option<Reading> {
    let id = *r.first()?;
    // Where the USB report's byte 1 is, and which layout follows.
    // DualShock 4: USB 0x01 (64 bytes); Bluetooth 0x01 short (no battery) or
    // 0x11 (two more bytes in front). DualSense: USB 0x01 (64 bytes);
    // Bluetooth 0x01 short (laid out like the DualShock 4's) or 0x31 (one more byte).
    let (shift, ds5_layout) = match (kind, id) {
        (Kind::Ds4, 0x01) => (0, false),
        (Kind::Ds4, 0x11) => (2, false),
        (Kind::DualSense, 0x01) if r.len() >= 64 => (0, true),
        (Kind::DualSense, 0x01) => (0, false),
        (Kind::DualSense, 0x31) => (1, true),
        _ => return None,
    };
    let at = |i: usize| r.get(i + shift).copied();
    let (lx, ly, rx, ry) = (at(1)?, at(2)?, at(3)?, at(4)?);
    let (face, mid, ps, l2, r2) = if ds5_layout { (at(8)?, at(9)?, at(10)?, at(5)?, at(6)?) } else { (at(5)?, at(6)?, at(7)?, at(8)?, at(9)?) };

    let mut b = 0u16;
    // The D-pad is a hat: 0 up, clockwise to 7 up-left, 8 none.
    b |= match face & 0x0F {
        0 => 0x0001,
        1 => 0x0001 | 0x0008,
        2 => 0x0008,
        3 => 0x0002 | 0x0008,
        4 => 0x0002,
        5 => 0x0002 | 0x0004,
        6 => 0x0004,
        7 => 0x0001 | 0x0004,
        _ => 0,
    };
    for (on, bit) in [
        (face & 0x10, 0x4000), // square: X
        (face & 0x20, 0x1000), // cross: A
        (face & 0x40, 0x2000), // circle: B
        (face & 0x80, 0x8000), // triangle: Y
        (mid & 0x01, 0x0100),  // L1: LB
        (mid & 0x02, 0x0200),  // R1: RB
        (mid & 0x10, 0x0020),  // Share / Create: Back
        (mid & 0x20, 0x0010),  // Options: Start
        (mid & 0x40, 0x0040),  // L3
        (mid & 0x80, 0x0080),  // R3
        (ps & 0x01, 0x0400),   // PS: Guide
    ] {
        if on != 0 {
            b |= bit;
        }
    }
    // 0..255 with 128 the middle and down growing → XInput's ±32767, up positive.
    let axis = |v: u8| (if v >= 128 { (v as i32 - 128) * 32767 / 127 } else { (v as i32 - 128) * 256 }) as i16;
    let flip = |v: u8| axis(255 - v);

    let battery = if ds5_layout {
        // Low half the level (0–10), high half 1 charging / 2 full.
        at(53).map_or(-1, |s| if s >> 4 == 1 || s >> 4 == 2 { 4 } else { level((s & 0x0F) as i32) })
    } else if r.len() > 30 + shift {
        // Low half the level (0–10, 11 full on a cable), 0x10 on a cable.
        at(30).map_or(-1, |s| if s & 0x10 != 0 { 4 } else { level((s & 0x0F) as i32) })
    } else {
        -1
    };
    Some(Reading {
        state: XINPUT_STATE {
            dwPacketNumber: 0,
            Gamepad: XINPUT_GAMEPAD {
                wButtons: XINPUT_GAMEPAD_BUTTON_FLAGS(b),
                bLeftTrigger: l2,
                bRightTrigger: r2,
                sThumbLX: axis(lx),
                sThumbLY: flip(ly),
                sThumbRX: axis(rx),
                sThumbRY: flip(ry),
            },
        },
        touch: ps & 0x02 != 0,
        battery,
    })
}

fn level(l: i32) -> i32 {
    match l {
        0..=1 => 0,
        2..=4 => 1,
        5..=7 => 2,
        _ => 3,
    }
}

/// An open PlayStation controller, read on a thread of its own (it sends
/// hundreds of reports a second; only the latest matters).
pub struct Pad {
    pub kind: Kind,
    pub name: String,
    dev: Arc<Device>,
    latest: Arc<Mutex<Option<Reading>>>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    bluetooth: bool,
    out: Mutex<Out>,
    /// Bluetooth DualSense reports are numbered.
    seq: AtomicU8,
}

impl Pad {
    /// The first PlayStation controller attached, opened.
    pub fn find() -> Option<Pad> {
        hid::list().into_iter().find_map(|info| {
            let (kind, name) = identify(&info)?;
            Pad::open(&info, kind, name)
        })
    }

    fn open(info: &Info, kind: Kind, name: String) -> Option<Pad> {
        let dev = Arc::new(Device::open(info)?);
        // Over Bluetooth they send a short report until a feature report is
        // read; then the full one (with the battery, and the DualSense's
        // layout). Harmless over a cable.
        let mut feature = [0u8; 64];
        feature[0] = 0x05;
        let _ = dev.get_feature(&mut feature[..41]);
        let bluetooth = info.input_len > 64;
        let latest: Arc<Mutex<Option<Reading>>> = Arc::new(Mutex::new(None));
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (dev, latest, alive, stop) = (dev.clone(), latest.clone(), alive.clone(), stop.clone());
            std::thread::Builder::new()
                .name("playstation pad".into())
                .spawn(move || {
                    crate::priority::first();
                    let mut fails = 0;
                    while !stop.load(Ordering::Relaxed) {
                        match dev.read(200) {
                            Ok(Some(r)) => {
                                fails = 0;
                                if let Some(p) = parse(kind, &r) {
                                    let mut l = latest.lock().unwrap();
                                    // A short report has no battery: keep the last known.
                                    let battery = if p.battery >= 0 { p.battery } else { l.map_or(-1, |o: Reading| o.battery) };
                                    *l = Some(Reading { battery, ..p });
                                }
                            }
                            Ok(None) => {}
                            Err(()) => {
                                fails += 1;
                                if fails > 3 {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                        }
                    }
                    alive.store(false, Ordering::Relaxed);
                })
                .ok()?;
        }
        crate::log::info(&format!("gamepad: {name} ({:04x}:{:04x}){}", info.vid, info.pid, if bluetooth { " over Bluetooth" } else { "" }));
        Some(Pad { kind, name, dev, latest, alive, stop, bluetooth, out: Mutex::new(Out::default()), seq: AtomicU8::new(0) })
    }

    /// The latest state; None once it's gone (unplugged, switched off).
    pub fn read(&self) -> Option<Reading> {
        if !self.alive.load(Ordering::Relaxed) {
            return None;
        }
        Some(self.latest.lock().unwrap().unwrap_or_default())
    }

    pub fn bluetooth(&self) -> bool {
        self.bluetooth
    }

    /// Rumble (0–255 each).
    pub fn rumble(&self, large: u8, small: u8) {
        let mut o = self.out.lock().unwrap();
        o.large = large;
        o.small = small;
        self.send(&o);
    }

    /// The light bar's colour; None leaves it to the controller.
    pub fn light(&self, rgb: Option<[u8; 3]>) {
        let mut o = self.out.lock().unwrap();
        o.light = rgb;
        self.send(&o);
    }

    fn send(&self, o: &Out) {
        let report = output_report(self.kind, self.bluetooth, o, &self.seq);
        let _ = self.dev.write(&report);
    }
}

/// What the controller is told: both motors and the light bar.
#[derive(Clone, Copy, Default)]
struct Out {
    large: u8,
    small: u8,
    light: Option<[u8; 3]>,
}

/// One output report with all of `o` (each report sets everything it flags).
/// Over Bluetooth it ends in a CRC-32 of 0xA2 and the report.
fn output_report(kind: Kind, bluetooth: bool, o: &Out, seq: &AtomicU8) -> Vec<u8> {
    let rgb = o.light.unwrap_or_default();
    let mut r = match (kind, bluetooth) {
        // 0x05: flags (0x01 rumble, 0x02 light), two spare, small and large motor, red, green, blue.
        (Kind::Ds4, false) => {
            let mut r = vec![0u8; 32];
            r[0] = 0x05;
            r[1] = 0x01 | if o.light.is_some() { 0x02 } else { 0 };
            r[4] = o.small;
            r[5] = o.large;
            r[6..9].copy_from_slice(&rgb);
            return r;
        }
        // 0x11: like 0x05 two bytes further on, after "HID + CRC".
        (Kind::Ds4, true) => {
            let mut r = vec![0u8; 78];
            r[0] = 0x11;
            r[1] = 0xC0;
            r[3] = 0x01 | if o.light.is_some() { 0x02 } else { 0 };
            r[6] = o.small;
            r[7] = o.large;
            r[8..11].copy_from_slice(&rgb);
            r
        }
        (Kind::DualSense, bt) => {
            // USB 0x02; Bluetooth 0x31 with a sequence number and a tag in front.
            let (mut r, at) = if bt {
                let mut r = vec![0u8; 78];
                r[0] = 0x31;
                r[1] = (seq.fetch_add(1, Ordering::Relaxed) & 0x0F) << 4;
                r[2] = 0x10;
                (r, 3)
            } else {
                let mut r = vec![0u8; 63];
                r[0] = 0x02;
                (r, 1)
            };
            // Rumble like a DualShock 4 (0x01|0x02).
            r[at] = 0x03;
            r[at + 2] = o.small;
            r[at + 3] = o.large;
            if o.light.is_some() {
                r[at + 1] = 0x04; // light bar colour
                r[at + 38] = 0x02; // light bar setup: end the blue start-up glow
                r[at + 41] = 0x02;
                r[at + 44..at + 47].copy_from_slice(&rgb);
            }
            r
        }
    };
    let n = r.len() - 4;
    let crc = crc32(&[&[0xA2], &r[..n]]);
    r[n..].copy_from_slice(&crc.to_le_bytes());
    r
}

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for b in parts.iter().flat_map(|p| p.iter()) {
        c ^= *b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

impl Drop for Pad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ds4_usb() -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&[128, 0, 255, 128]);
        r[5] = 0x08 | 0x20; // no D-pad, cross
        r[6] = 0x01 | 0x20; // L1, Options
        r[7] = 0x01 | 0x02; // PS, touchpad
        r[8] = 200;
        r[30] = 0x10 | 5; // on a cable
        r
    }

    #[test]
    fn dualshock4() {
        let p = parse(Kind::Ds4, &ds4_usb()).unwrap();
        let g = p.state.Gamepad;
        assert_eq!(g.wButtons.0, 0x1000 | 0x0100 | 0x0010 | 0x0400);
        assert!(p.touch);
        assert_eq!((g.sThumbLX, g.sThumbLY, g.sThumbRX), (0, 32767, 32767));
        assert_eq!(g.bLeftTrigger, 200);
        assert_eq!(p.battery, 4);
        // The same over Bluetooth (0x11: two bytes more in front).
        let mut bt = vec![0x11, 0xC0, 0x00];
        bt.extend_from_slice(&ds4_usb()[1..]);
        let q = parse(Kind::Ds4, &bt).unwrap();
        assert_eq!(q.state.Gamepad.wButtons.0, g.wButtons.0);
        // The short Bluetooth report: no battery.
        let short = &ds4_usb()[..10];
        assert_eq!(parse(Kind::Ds4, short).unwrap().battery, -1);
    }

    #[test]
    fn dualsense() {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&[128, 255, 128, 128]);
        r[5] = 10; // L2
        r[6] = 250; // R2
        r[8] = 0x06 | 0x80; // D-pad left, triangle
        r[9] = 0x02 | 0x10; // R1, Create
        r[10] = 0x01; // PS
        r[53] = 0x03; // discharging, low
        let p = parse(Kind::DualSense, &r).unwrap();
        let g = p.state.Gamepad;
        assert_eq!(g.wButtons.0, 0x0004 | 0x8000 | 0x0200 | 0x0020 | 0x0400);
        assert_eq!((g.bLeftTrigger, g.bRightTrigger), (10, 250));
        assert_eq!(g.sThumbLY, -32768);
        assert_eq!(p.battery, 1);
        // Bluetooth 0x31: one byte more in front.
        let mut bt = vec![0x31, 0x00];
        bt.extend_from_slice(&r[1..]);
        bt.push(0);
        assert_eq!(parse(Kind::DualSense, &bt).unwrap().state.Gamepad.wButtons.0, g.wButtons.0);
    }
}
