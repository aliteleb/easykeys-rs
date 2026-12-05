//! The color picker (the "Pick Color" command): a still of the screen with a
//! magnifier at the pointer, in the app's look.
//!
//! - Click or Enter copies the color and closes; middle-click or Space copies
//!   it and stays, to pick more (each pick is a line on the clipboard).
//! - Arrows move one pixel; Shift + arrows jump to where the color changes.
//! - The wheel zooms; Alt + wheel sets how many pixels are averaged.
//! - 1 … 0 pick the format (HTML, HEX, RGB, HSL, HSV, CMYK, Float, Delphi,
//!   VB Hex, Long). Options and recent colors live in Settings (Tools page).
//! - Esc or right-click closes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use tiny_skia::{Color, FillRule, Mask, Pixmap, Stroke, Transform};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

static OPEN: AtomicBool = AtomicBool::new(false);

pub const FORMATS: [&str; 10] = ["HTML", "HEX", "RGB", "HSL", "HSV", "CMYK", "Float", "Delphi", "VB Hex", "Long"];
const ZOOMS: [i32; 7] = [3, 4, 6, 8, 11, 15, 20];
const HISTORY: usize = 8;

/// Opens the picker (once at a time).
pub fn open() {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            crate::log::warn(&format!("color picker: {e:?}"));
        }
        OPEN.store(false, Ordering::SeqCst);
    });
}

// ---------------------------------------------------------------- formats

fn hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    (hue(r, g, b, max, d), s, l)
}

fn hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let s = if max == 0.0 { 0.0 } else { d / max };
    (if d == 0.0 { 0.0 } else { hue(r, g, b, max, d) }, s, max)
}

fn hue(r: f64, g: f64, b: f64, max: f64, d: f64) -> f64 {
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h * 60.0
}

/// The color (r, g, b) written in format `f`.
pub fn format(f: usize, (r, g, b): (u8, u8, u8)) -> String {
    let (fr, fg, fb) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let pc = |x: f64| (x * 100.0).round() as i64;
    match f {
        0 => format!("#{r:02X}{g:02X}{b:02X}"),
        1 => format!("{r:02X}{g:02X}{b:02X}"),
        2 => format!("rgb({r}, {g}, {b})"),
        3 => {
            let (h, s, l) = hsl(fr, fg, fb);
            format!("hsl({}, {}%, {}%)", h.round() as i64 % 360, pc(s), pc(l))
        }
        4 => {
            let (h, s, v) = hsv(fr, fg, fb);
            format!("hsv({}, {}%, {}%)", h.round() as i64 % 360, pc(s), pc(v))
        }
        5 => {
            let k = 1.0 - fr.max(fg).max(fb);
            let c = |x: f64| if k >= 1.0 { 0 } else { pc((1.0 - x - k) / (1.0 - k)) };
            format!("cmyk({}%, {}%, {}%, {}%)", c(fr), c(fg), c(fb), pc(k))
        }
        6 => format!("{fr:.3}, {fg:.3}, {fb:.3}"),
        7 => format!("$00{b:02X}{g:02X}{r:02X}"),
        8 => format!("&H00{b:02X}{g:02X}{r:02X}&"),
        _ => format!("{}", r as u32 | (g as u32) << 8 | (b as u32) << 16),
    }
}

// ---------------------------------------------------------------- saved state

/// "#RRGGBB" → (r, g, b).
pub fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).ok().filter(|_| h.len() == 6)?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// The options from the Tools page: format, zoom step, averaged area, notice, recent colors.
fn load() -> (usize, usize, i32, bool, Vec<(u8, u8, u8)>) {
    let store = crate::app::app().store.lock().unwrap();
    let st = store.settings();
    let int = |k: &str, d: i64| st.get(k).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(d);
    let history = st.get("PickerHistory").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| parse_hex(v.as_str()?)).take(HISTORY).collect();
    let notify = store.setting_bool("PickerNotify", true);
    (int("PickerFormat", 0).clamp(0, 9) as usize, int("PickerZoom", 3).clamp(0, 6) as usize, int("PickerAvg", 0).clamp(0, 4) as i32 * 2 + 1, notify, history)
}

fn save(fmt: usize, history: &[(u8, u8, u8)]) {
    let list: Vec<String> = history.iter().map(|c| hex(*c)).collect();
    let _ = crate::api::edit(|doc| {
        doc["Settings"]["PickerFormat"] = serde_json::json!(fmt);
        doc["Settings"]["PickerHistory"] = serde_json::json!(list);
        Ok(())
    });
}

/// Puts text on the clipboard.
pub fn copy_text(text: &str) {
    copy(HWND::default(), text);
}

fn copy(hwnd: HWND, text: &str) {
    let mut w: Vec<u16> = text.encode_utf16().collect();
    w.push(0);
    unsafe {
        if OpenClipboard(if hwnd.is_invalid() { None } else { Some(hwnd) }).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(13, Some(HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

// ---------------------------------------------------------------- the window

struct Picker {
    hwnd: HWND,
    /// The virtual screen: left, top, width, height.
    vx: i32,
    vy: i32,
    w: i32,
    h: i32,
    snap: HDC,
    snap_bmp: HBITMAP,
    back: HDC,
    back_bmp: HBITMAP,
    /// The still, as 0x00RRGGBB per pixel, row by row.
    px: Vec<u32>,
    /// The pointer, in screen pixels.
    cx: i32,
    cy: i32,
    zoom: usize,
    avg: i32,
    fmt: usize,
    notify: bool,
    history: Vec<(u8, u8, u8)>,
    /// Picked this time (Space / middle-click), as written.
    picked: Vec<String>,
    changed: bool,
    /// Where the card was last drawn (client coordinates, with its shadow).
    card: RECT,
    look: crate::overlay::Look,
}

thread_local! {
    static P: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Picker) -> R) -> Option<R> {
    // Messages sent while one is handled (DestroyWindow…) find it busy.
    P.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

const FACE: &str = "Segoe UI Variable Text";

fn col(c: (u8, u8, u8), a: u8) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, a)
}

impl Picker {
    fn color_at(&self, x: i32, y: i32) -> u32 {
        let (x, y) = ((x - self.vx).clamp(0, self.w - 1), (y - self.vy).clamp(0, self.h - 1));
        self.px[(y * self.w + x) as usize] & 0xFFFFFF
    }

    /// The color at the pointer, averaged over avg × avg pixels.
    fn color(&self) -> (u8, u8, u8) {
        let half = self.avg / 2;
        let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
        for y in self.cy - half..=self.cy + half {
            for x in self.cx - half..=self.cx + half {
                let c = self.color_at(x, y);
                r += c >> 16 & 0xFF;
                g += c >> 8 & 0xFF;
                b += c & 0xFF;
                n += 1;
            }
        }
        ((r / n) as u8, (g / n) as u8, (b / n) as u8)
    }

    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }.max(1.0)
    }

    /// The card's size: (width, height, cells across the lens, lens size, shadow pad).
    fn measure(&self) -> (i32, i32, i32, i32, i32) {
        let s = self.scale();
        let z = ZOOMS[self.zoom];
        let mut cells = (232.0 * s) as i32 / z;
        if cells % 2 == 0 {
            cells -= 1;
        }
        let lens = cells * z;
        let pad = (14.0 * s) as i32;
        let w = lens + pad * 2;
        let h = pad + lens + (14.0 * s + 44.0 * s + 14.0 * s + 22.0 * s + 12.0 * s + 18.0 * s + 14.0 * s + 22.0 * s) as i32 + pad;
        (w, h, cells, lens, (22.0 * s) as i32)
    }

    /// The card next to the pointer, kept on the pointer's screen
    /// (client coordinates, with room for its shadow).
    fn card_rect(&self) -> RECT {
        let s = self.scale();
        let (cw, ch, _, _, sp) = self.measure();
        let gap = (28.0 * s) as i32;
        let mut mon = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let m = MonitorFromPoint(POINT { x: self.cx, y: self.cy }, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(m, &mut mon);
        }
        let r = mon.rcMonitor;
        let mut x = self.cx + gap;
        if x + cw > r.right {
            x = self.cx - gap - cw;
        }
        let mut y = self.cy + gap;
        if y + ch > r.bottom {
            y = self.cy - gap - ch;
        }
        let (x, y) = (x.max(r.left) - self.vx, y.max(r.top) - self.vy);
        RECT { left: x - sp, top: y - sp, right: x + cw + sp, bottom: y + ch + sp }
    }

    /// The card, drawn with its shadow.
    fn render(&self) -> Option<Pixmap> {
        use crate::overlay::{blit_text_color, icon, paint, rounded, shadow, text_mask_in};
        let s = self.scale();
        let look = self.look;
        let (cw, ch, cells, lens, sp) = self.measure();
        let (cw, ch, spf) = (cw as f32, ch as f32, sp as f32);
        let mut pm = Pixmap::new((cw + spf * 2.0) as u32, (ch + spf * 2.0) as u32)?;
        let (x0, y0) = (spf, spf);
        let r = 16.0 * s;
        shadow(&mut pm, |g| rounded(x0 - g * 0.5, y0 - g * 0.5, cw + g, ch + g, r + g * 0.5), 4.0 * s, 20.0 * s, 0.55);
        if let Some(p) = rounded(x0, y0, cw, ch, r) {
            pm.fill_path(&p, &paint(col(look.panel, 0xFA)), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.0 * s, ..Default::default() };
            pm.stroke_path(&p, &paint(col(look.line, 0xFF)), &st, Transform::identity(), None);
        }
        let pad = 14.0 * s;
        // The lens: the pixels around the pointer, big.
        let z = ZOOMS[self.zoom] as f32;
        let (lx, ly, lf) = (x0 + pad, y0 + pad, lens as f32);
        let lr = 11.0 * s;
        let mut mask = Mask::new(pm.width(), pm.height())?;
        if let Some(p) = rounded(lx, ly, lf, lf, lr) {
            mask.fill_path(&p, FillRule::Winding, true, Transform::identity());
        }
        let half = cells / 2;
        for j in 0..cells {
            for i in 0..cells {
                let c = self.color_at(self.cx - half + i, self.cy - half + j);
                let rect = tiny_skia::Rect::from_xywh(lx + i as f32 * z, ly + j as f32 * z, z, z);
                if let Some(rect) = rect {
                    let mut p = paint(Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 0xFF));
                    p.anti_alias = false;
                    pm.fill_rect(rect, &p, Transform::identity(), Some(&mask));
                }
            }
        }
        if z >= 8.0 {
            let grid = paint(Color::from_rgba8(0, 0, 0, 0x30));
            for i in 1..cells {
                let o = i as f32 * z;
                if let Some(rect) = tiny_skia::Rect::from_xywh(lx + o, ly, 1.0, lf) {
                    pm.fill_rect(rect, &grid, Transform::identity(), Some(&mask));
                }
                if let Some(rect) = tiny_skia::Rect::from_xywh(lx, ly + o, lf, 1.0) {
                    pm.fill_rect(rect, &grid, Transform::identity(), Some(&mask));
                }
            }
        }
        // The picked area: a white frame with a dark edge.
        let a = self.avg.min(cells) as f32;
        let c0 = (half as f32 - (a / 2.0).floor()) * z;
        if let Some(p) = rounded(lx + c0 - 1.0, ly + c0 - 1.0, a * z + 2.0, a * z + 2.0, 3.0 * s) {
            pm.stroke_path(&p, &paint(Color::from_rgba8(0, 0, 0, 0xB0)), &Stroke { width: 3.0 * s, ..Default::default() }, Transform::identity(), None);
            pm.stroke_path(&p, &paint(Color::WHITE), &Stroke { width: 1.5 * s, ..Default::default() }, Transform::identity(), None);
        }
        if let Some(p) = rounded(lx, ly, lf, lf, lr) {
            pm.stroke_path(&p, &paint(col(look.line, 0xFF)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
        }
        // The color and its value.
        let color = self.color();
        let mut y = ly + lf + 14.0 * s;
        let sw = 44.0 * s;
        if let Some(p) = rounded(lx, y, sw, sw, 11.0 * s) {
            pm.fill_path(&p, &paint(col(color, 0xFF)), FillRule::Winding, Transform::identity(), None);
            pm.stroke_path(&p, &paint(Color::from_rgba8(255, 255, 255, 0x38)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
        }
        let tx = lx + sw + 12.0 * s;
        let value = text_mask_in(&format(self.fmt, color), (18.0 * s) as i32, 650, FACE);
        blit_text_color(&mut pm, &value, tx as i32, (y + 1.0 * s) as i32, look.text);
        let sub = text_mask_in(&format!("{}   ·   {}, {}", FORMATS[self.fmt], self.cx, self.cy), (12.0 * s) as i32, 500, FACE);
        blit_text_color(&mut pm, &sub, tx as i32, (y + 25.0 * s) as i32, look.muted);
        y += sw + 14.0 * s;
        // The formats, as number keys.
        let kw = (lf - 9.0 * 4.0 * s) / 10.0;
        let kh = 22.0 * s;
        for i in 0..10 {
            let kx = lx + i as f32 * (kw + 4.0 * s);
            let on = i == self.fmt;
            if let Some(p) = rounded(kx, y, kw, kh, 6.0 * s) {
                pm.fill_path(&p, &paint(if on { col(look.accent, 0xFF) } else { col(look.panel3, 0xFF) }), FillRule::Winding, Transform::identity(), None);
            }
            let t = text_mask_in(&format!("{}", (i + 1) % 10), (11.5 * s) as i32, 700, FACE);
            let fg = if on { (0x00, 0x14, 0x20) } else { look.muted };
            blit_text_color(&mut pm, &t, (kx + (kw - t.0 as f32) / 2.0) as i32, (y + (kh - t.1 as f32) / 2.0) as i32, fg);
        }
        y += kh + 12.0 * s;
        // Recent colors, or how many were picked this time.
        let hs = 18.0 * s;
        if !self.picked.is_empty() {
            let t = text_mask_in(&format!("{} picked · copied", self.picked.len()), (12.0 * s) as i32, 600, FACE);
            icon(&mut pm, CHECK, lx, y + (hs - 16.0 * s) / 2.0, 16.0 * s, col((0x3f, 0xd2, 0x7a), 0xFF));
            blit_text_color(&mut pm, &t, (lx + 22.0 * s) as i32, (y + (hs - t.1 as f32) / 2.0) as i32, (0x3f, 0xd2, 0x7a));
        } else if self.history.is_empty() {
            let t = text_mask_in("Recent colors show here", (12.0 * s) as i32, 400, FACE);
            blit_text_color(&mut pm, &t, lx as i32, (y + (hs - t.1 as f32) / 2.0) as i32, look.muted);
        } else {
            for (i, c) in self.history.iter().enumerate() {
                let hx = lx + i as f32 * (hs + 6.0 * s);
                if let Some(p) = rounded(hx, y, hs, hs, 5.0 * s) {
                    pm.fill_path(&p, &paint(col(*c, 0xFF)), FillRule::Winding, Transform::identity(), None);
                    pm.stroke_path(&p, &paint(Color::from_rgba8(255, 255, 255, 0x30)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
                }
            }
        }
        y += hs + 14.0 * s;
        // Keys, in English.
        let mut kx = lx;
        for (key, does) in [("Click", "copy"), ("Space", "more"), ("Esc", "close")] {
            let k = text_mask_in(key, (11.0 * s) as i32, 650, FACE);
            let d = text_mask_in(does, (11.0 * s) as i32, 400, FACE);
            let kw = k.0 as f32 + 12.0 * s;
            if let Some(p) = rounded(kx, y, kw, kh, 6.0 * s) {
                pm.fill_path(&p, &paint(col(look.panel3, 0xFF)), FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&p, &paint(col(look.line, 0xFF)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
            }
            blit_text_color(&mut pm, &k, (kx + 6.0 * s) as i32, (y + (kh - k.1 as f32) / 2.0) as i32, look.text);
            kx += kw + 5.0 * s;
            blit_text_color(&mut pm, &d, kx as i32, (y + (kh - d.1 as f32) / 2.0) as i32, look.muted);
            kx += d.0 as f32 + 10.0 * s;
        }
        Some(pm)
    }

    /// Puts the card over the still in the back buffer.
    unsafe fn draw(&mut self) {
        let card = self.card_rect();
        self.card = card;
        let Some(pm) = self.render() else { return };
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        let mut out = vec![0u32; (w * h) as usize];
        let src = pm.data();
        for j in 0..h {
            for i in 0..w {
                let (sx, sy) = (card.left + i, card.top + j);
                let under = if sx >= 0 && sy >= 0 && sx < self.w && sy < self.h { self.px[(sy * self.w + sx) as usize] } else { 0 };
                let k = ((j * w + i) * 4) as usize;
                let a = src[k + 3] as u32;
                let mix = |s: u8, d: u32| (s as u32 + d * (255 - a) / 255).min(255);
                let (r, g, b) = (mix(src[k], under >> 16 & 0xFF), mix(src[k + 1], under >> 8 & 0xFF), mix(src[k + 2], under & 0xFF));
                out[(j * w + i) as usize] = r << 16 | g << 8 | b;
            }
        }
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        unsafe {
            SetDIBitsToDevice(self.back, card.left, card.top, w as u32, h as u32, 0, 0, 0, h as u32, out.as_ptr() as _, &bi, DIB_RGB_COLORS);
        }
    }

    /// Repaints what changed: where the card was and where it is now.
    fn refresh(&mut self) {
        let old = self.card;
        let new = self.card_rect();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), Some(&old), false);
            let _ = InvalidateRect(Some(self.hwnd), Some(&new), false);
        }
    }

    /// Goes from the pointer toward (dx, dy) to the first pixel of another color.
    fn jump(&mut self, dx: i32, dy: i32) {
        let start = self.color_at(self.cx, self.cy);
        let diff = |a: u32, b: u32| (0..3).any(|i| ((a >> (i * 8) & 0xFF) as i32 - (b >> (i * 8) & 0xFF) as i32).abs() > 6);
        let (mut x, mut y) = (self.cx + dx, self.cy + dy);
        while x >= self.vx && y >= self.vy && x < self.vx + self.w && y < self.vy + self.h {
            if diff(self.color_at(x, y), start) {
                break;
            }
            x += dx;
            y += dy;
        }
        self.cx = x.clamp(self.vx, self.vx + self.w - 1);
        self.cy = y.clamp(self.vy, self.vy + self.h - 1);
    }

    /// Copies the color; `last` closes the picker.
    fn pick(&mut self, last: bool) {
        let c = self.color();
        self.picked.push(format(self.fmt, c));
        self.history.retain(|h| *h != c);
        self.history.insert(0, c);
        self.history.truncate(HISTORY);
        self.changed = true;
        copy(self.hwnd, &self.picked.join("\r\n"));
        if last {
            if self.notify {
                let text = if self.picked.len() == 1 { self.picked[0].clone() } else { self.picked.join("   ") };
                let title = if self.picked.len() == 1 { crate::i18n::tr("Color copied") } else { crate::trf!("{} colors copied", self.picked.len()) };
                crate::overlay::notice(crate::overlay::Notice { title, text, color: Some(c), warn: false });
            }
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        } else {
            self.refresh();
        }
    }
}

const CHECK: &str = "M21,7L9,19L3.5,13.5L4.91,12.09L9,16.17L19.59,5.59L21,7Z";

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|p| {
                    let r = ps.rcPaint;
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    let _ = BitBlt(p.back, r.left, r.top, w, h, Some(p.snap), r.left, r.top, SRCCOPY);
                    p.draw();
                    let _ = BitBlt(dc, r.left, r.top, w, h, Some(p.back), r.left, r.top, SRCCOPY);
                });
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                with(|p| {
                    if (pt.x, pt.y) != (p.cx, p.cy) {
                        (p.cx, p.cy) = (pt.x, pt.y);
                        p.refresh();
                    }
                });
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                with(|p| p.pick(true));
                return LRESULT(0);
            }
            WM_MBUTTONDOWN => {
                with(|p| p.pick(false));
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let up = (wp.0 >> 16) as i16 > 0;
                let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                with(|p| {
                    p.refresh();
                    if alt {
                        p.avg = if up { (p.avg + 2).min(15) } else { (p.avg - 2).max(1) };
                    } else {
                        p.zoom = if up { (p.zoom + 1).min(ZOOMS.len() - 1) } else { p.zoom.saturating_sub(1) };
                    }
                    p.refresh();
                });
                return LRESULT(0);
            }
            // Alt (for Alt + wheel) mustn't open a window menu.
            WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR => return LRESULT(0),
            WM_SYSCOMMAND if (wp.0 & 0xFFF0) as u32 == SC_KEYMENU => return LRESULT(0),
            WM_KEYDOWN => {
                let vk = wp.0 as u16;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                with(|p| {
                    let mv = |p: &mut Picker, dx: i32, dy: i32| {
                        if shift {
                            p.jump(dx, dy);
                        } else {
                            p.cx = (p.cx + dx).clamp(p.vx, p.vx + p.w - 1);
                            p.cy = (p.cy + dy).clamp(p.vy, p.vy + p.h - 1);
                        }
                        let _ = SetCursorPos(p.cx, p.cy);
                        p.refresh();
                    };
                    match VIRTUAL_KEY(vk) {
                        VK_ESCAPE => {
                            let _ = DestroyWindow(p.hwnd);
                        }
                        VK_RETURN => p.pick(true),
                        VK_SPACE => p.pick(false),
                        VK_LEFT => mv(p, -1, 0),
                        VK_RIGHT => mv(p, 1, 0),
                        VK_UP => mv(p, 0, -1),
                        VK_DOWN => mv(p, 0, 1),
                        VK_ADD | VK_OEM_PLUS => {
                            p.refresh();
                            p.zoom = (p.zoom + 1).min(ZOOMS.len() - 1);
                            p.refresh();
                        }
                        VK_SUBTRACT | VK_OEM_MINUS => {
                            p.refresh();
                            p.zoom = p.zoom.saturating_sub(1);
                            p.refresh();
                        }
                        _ => {
                            let digit = match vk {
                                0x30..=0x39 => Some(vk - 0x30),
                                0x60..=0x69 => Some(vk - 0x60),
                                _ => None,
                            };
                            if let Some(d) = digit {
                                p.fmt = (d as usize + 9) % 10;
                                p.changed = true;
                                p.refresh();
                            }
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_ACTIVATE if wp.0 & 0xFFFF == 0 => {
                // Another window came in front: close.
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

unsafe fn run() -> windows::core::Result<()> {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        // The still of the screen.
        let screen = GetDC(None);
        let snap = CreateCompatibleDC(Some(screen));
        let snap_bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(snap, snap_bmp.into());
        let _ = BitBlt(snap, 0, 0, w, h, Some(screen), vx, vy, SRCCOPY | CAPTUREBLT);
        let back = CreateCompatibleDC(Some(screen));
        let back_bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(back, back_bmp.into());
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut px = vec![0u32; (w * h) as usize];
        // GetDIBits wants the bitmap not selected into a DC.
        let tmp = CreateCompatibleBitmap(screen, 1, 1);
        let old = SelectObject(snap, tmp.into());
        GetDIBits(screen, snap_bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        SelectObject(snap, old);
        let _ = DeleteObject(tmp.into());
        ReleaseDC(None, screen);

        let inst = GetModuleHandleW(None)?;
        let class = w!("InputForgeColorPicker");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_CROSS)?, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, PCWSTR::null(), WS_POPUP, vx, vy, w, h, None, None, Some(inst.into()), None)?;

        let (fmt, zoom, avg, notify, history) = load();
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        P.with(|p| {
            *p.borrow_mut() = Some(Picker {
                hwnd,
                vx,
                vy,
                w,
                h,
                snap,
                snap_bmp,
                back,
                back_bmp,
                px,
                cx: pt.x,
                cy: pt.y,
                zoom,
                avg,
                fmt,
                notify,
                history,
                picked: Vec::new(),
                changed: false,
                card: RECT::default(),
                look: crate::overlay::look(),
            })
        });

        // Coming to the front from the background: Windows lets a program
        // that just sent input do it.
        let nothing = [
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), ..Default::default() } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: KEYEVENTF_KEYUP, ..Default::default() } } },
        ];
        SendInput(&nothing, size_of::<INPUT>() as i32);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(p) = P.with(|p| p.borrow_mut().take()) {
            let _ = DeleteDC(p.snap);
            let _ = DeleteObject(p.snap_bmp.into());
            let _ = DeleteDC(p.back);
            let _ = DeleteObject(p.back_bmp.into());
            if p.changed {
                save(p.fmt, &p.history);
            }
        }
        let _ = UnregisterClassW(class, Some(inst.into()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::format;

    /// `cargo test render_picker -- --ignored`: the card as a PNG in INPUTFORGE_RENDER_DIR.
    #[test]
    #[ignore]
    fn render_picker() {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::Graphics::Gdi::{HBITMAP, HDC};
        let (w, h) = (400, 300);
        let px: Vec<u32> = (0..w * h).map(|i| { let (x, y) = (i % w, i / w); ((x * 255 / w) << 16 | (y * 255 / h) << 8 | 0x80) as u32 }).collect();
        let p = super::Picker {
            hwnd: HWND::default(), vx: 0, vy: 0, w, h, snap: HDC::default(), snap_bmp: HBITMAP::default(), back: HDC::default(), back_bmp: HBITMAP::default(),
            px, cx: 200, cy: 150, zoom: 3, avg: 3, fmt: 0, notify: true,
            history: vec![(255, 128, 0), (20, 60, 200), (40, 200, 120)], picked: vec![], changed: false, card: RECT::default(),
            look: crate::overlay::Look { panel: (0x1c, 0x1d, 0x20), panel3: (0x2c, 0x2d, 0x31), line: (0x30, 0x31, 0x35), text: (0xf2, 0xf3, 0xf5), muted: (0x8b, 0x8d, 0x94), accent: (0x00, 0xb4, 0xff) },
        };
        let pm = p.render().unwrap();
        let dir = std::path::PathBuf::from(std::env::var("INPUTFORGE_RENDER_DIR").unwrap_or_else(|_| ".".into()));
        let mut bg = tiny_skia::Pixmap::new(pm.width(), pm.height()).unwrap();
        bg.fill(tiny_skia::Color::from_rgba8(0xd0, 0xd4, 0xdc, 255));
        bg.draw_pixmap(0, 0, pm.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
        std::fs::write(dir.join("picker.png"), crate::sysinfo::encode_png(bg.width(), bg.height(), bg.data())).unwrap();
    }
    #[test]
    fn formats() {
        let c = (255, 128, 0);
        assert_eq!(format(0, c), "#FF8000");
        assert_eq!(format(1, c), "FF8000");
        assert_eq!(format(2, c), "rgb(255, 128, 0)");
        assert_eq!(format(3, c), "hsl(30, 100%, 50%)");
        assert_eq!(format(4, c), "hsv(30, 100%, 100%)");
        assert_eq!(format(5, c), "cmyk(0%, 50%, 100%, 0%)");
        assert_eq!(format(7, c), "$000080FF");
        assert_eq!(format(8, c), "&H000080FF&");
        assert_eq!(format(9, c), "33023");
    }
}
