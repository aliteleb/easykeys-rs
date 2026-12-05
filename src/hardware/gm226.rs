//! XTRIKE ME GM-226 (30FA:1201): its two top buttons are switched off in the
//! mouse and reported to InputForge instead; DPI stages and lighting modes.
//! Control goes through 8-byte feature report 7 on the FF01 collection.

use super::hid::{self, Device};
use std::time::Duration;

pub const VID: u16 = 0x30FA;
pub const PID: u16 = 0x1201;
pub const DPI_STAGES: [u16; 6] = [800, 1600, 2400, 3200, 4800, 7200];

pub struct Gm226 {
    dev: Device,
    original: Vec<u8>,
    dpi_ok: Option<bool>,
}

fn cmd(dev: &Device, bytes: [u8; 8]) -> bool {
    let ok = dev.set_feature(&bytes);
    std::thread::sleep(Duration::from_millis(3));
    ok
}

fn read_settings(dev: &Device, addr: u8, count: u8) -> Option<Vec<u8>> {
    let last = count.saturating_sub(1);
    let mut out = vec![0u8; count as usize];
    let mut ok = true;
    for i in 0..count {
        ok &= cmd(dev, [7, 0x18, 3, i, addr, 0, 0, last]);
    }
    ok &= cmd(dev, [7, 0x18, 0, 0, addr, 0, 0, 0]);
    for i in 0..count {
        ok &= cmd(dev, [7, 0x18, 5, i, addr, 0, 0, last]);
        let mut buf = [0u8; 8];
        buf[0] = 7;
        if !dev.get_feature(&mut buf) {
            ok = false;
        }
        out[i as usize] = buf[1];
    }
    cmd(dev, [7, 0x18, 0, 0, 0, 0, 0, 0]);
    ok.then_some(out)
}

impl Gm226 {
    /// Finds the control channel, checks the firmware layout and disables the
    /// top buttons' own actions.
    pub fn prepare() -> Option<Gm226> {
        let info = hid::list().into_iter().find(|i| i.vid == VID && i.pid == PID && i.usage_page == 0xFF01 && i.feature_len == 8)?;
        let dev = Device::open_any(&info)?;
        let mut status = [0u8; 8];
        status[0] = 7;
        if !dev.get_feature(&mut status) || status[0] != 7 || status[6] & 0x0C != 0 {
            crate::log::warn("GM-226: this profile is not supported");
            return None;
        }
        let buttons = read_settings(&dev, 8, 8)?;
        let expected = [0x21, 0x22, 0x23, 0x24, 0x25, 0x35];
        if buttons[..6] != expected || buttons[7] != 0x26 {
            crate::log::warn("GM-226: button layout is not supported");
            return None;
        }
        if !cmd(&dev, [7, 0x10, 8, 0, 0, 0, 0, 0]) || !cmd(&dev, [7, 0x10, 6, 0, 0, 0, 0, 0]) {
            let g = Gm226 { dev, original: buttons, dpi_ok: None };
            g.restore();
            return None;
        }
        crate::log::info("GM-226: top buttons handled by InputForge");
        Some(Gm226 { dev, original: buttons, dpi_ok: None })
    }

    fn restore(&self) {
        for btn in [8u8, 6] {
            cmd(&self.dev, [7, 0x10, btn, self.original[btn as usize - 1] & 0x1F, 0, 0, 0, 0]);
        }
    }

    /// DPI and lighting need a known settings block.
    fn settings_ok(&mut self) -> bool {
        if self.dpi_ok.is_none() {
            let s = read_settings(&self.dev, 16, 16);
            self.dpi_ok = Some(s.is_some_and(|s| s[3..8] == [0x20, 0x08, 0x48, 0xCD, 0xF2] && s[9] == 0x3F));
        }
        self.dpi_ok == Some(true)
    }

    pub fn set_dpi(&mut self, dpi: u16) -> bool {
        let Some(stage) = DPI_STAGES.iter().position(|d| *d == dpi) else { return false };
        self.settings_ok() && cmd(&self.dev, [7, 0x09, stage as u8, 0x48, 0x3F, 0, 0, 0])
    }

    /// 0..5 color cycle slow→fast, 6 steady, 7 off.
    pub fn set_lighting(&mut self, mode: u8) -> bool {
        mode <= 7 && self.settings_ok() && cmd(&self.dev, [7, 0x13, 0x7F, 0x10 + mode, 0, 0, 0, 0])
    }
}

impl Drop for Gm226 {
    fn drop(&mut self) {
        self.restore();
    }
}

/// A top-button report from the FF00 collection: (button 8 or 6, down).
pub fn parse(data: &[u8]) -> Option<(u8, bool)> {
    (data.len() == 3 && data[0] == 6 && (data[1] == 0xF6 || data[1] == 0xF8)).then(|| (data[1] - 0xF0, data[2] & 0x80 == 0))
}
