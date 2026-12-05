//! The clipboard history popup, opened by the "Clipboard History" command
//! at the text cursor (or the pointer).
//!
//! Type to search. Up / Down pick, Enter pastes, Shift + Enter pastes the
//! text only, 1 – 9 paste one of the first nine at once, Ctrl + P pins,
//! Delete removes, Esc clears the search or closes. A click pastes.

use crate::clips::{Clip, Kind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use tiny_skia::{Color, FillRule, Pixmap, PixmapPaint, Stroke, Transform};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

static OPEN: AtomicBool = AtomicBool::new(false);
static HWND_NOW: AtomicIsize = AtomicIsize::new(0);
const WM_REFRESH: u32 = WM_APP + 7;

pub fn open() {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            crate::log::warn(&format!("clipboard history: {e:?}"));
        }
        HWND_NOW.store(0, Ordering::SeqCst);
        OPEN.store(false, Ordering::SeqCst);
    });
}

/// Something was copied: an open popup shows it.
pub fn changed() {
    let h = HWND_NOW.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), WM_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

const I_TEXT: &str = "M14,17H7V15H14M17,13H7V11H17M17,9H7V7H17M19,3H5C3.89,3 3,3.89 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19V5C21,3.89 20.1,3 19,3Z";
const I_IMAGE: &str = "M8.5,13.5L11,16.5L14.5,12L19,18H5M21,19V5C21,3.89 20.1,3 19,3H5A2,2 0 0,0 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19Z";
const I_FILES: &str = "M10,4H4C2.89,4 2,4.89 2,6V18A2,2 0 0,0 4,20H20A2,2 0 0,0 22,18V8C22,6.89 21.1,6 20,6H12L10,4Z";
const I_PIN: &str = "M16,12V4H17V2H7V4H8V12L6,14V16H11.2V22H12.8V16H18V14L16,12Z";
const I_DEL: &str = "M19,6.41L17.59,5L12,10.59L6.41,5L5,6.41L10.59,12L5,17.59L6.41,19L12,13.41L17.59,19L19,17.59L13.41,12L19,6.41Z";
const I_SEARCH: &str = "M9.5,3A6.5,6.5 0 0,1 16,9.5C16,11.11 15.41,12.59 14.44,13.73L14.71,14H15.5L20.5,19L19,20.5L14,15.5V14.71L13.73,14.44C12.59,15.41 11.11,16 9.5,16A6.5,6.5 0 0,1 3,9.5A6.5,6.5 0 0,1 9.5,3M9.5,5C7,5 5,7 5,9.5C5,12 7,14 9.5,14C12,14 14,12 14,9.5C14,7 12,5 9.5,5Z";
const I_CLIP: &str = "M19,3H14.82C14.4,1.84 13.3,1 12,1C10.7,1 9.6,1.84 9.18,3H5A2,2 0 0,0 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19V5A2,2 0 0,0 19,3M12,3A1,1 0 0,1 13,4A1,1 0 0,1 12,5A1,1 0 0,1 11,4A1,1 0 0,1 12,3Z";

const FACE: &str = "Segoe UI Variable Text";
const ROWS: usize = 8;

/// Colors go blue first: the picture is sent to Windows as BGRA.
fn bgr(c: (u8, u8, u8), a: u8) -> Color {
    Color::from_rgba8(c.2, c.1, c.0, a)
}

fn sw(c: (u8, u8, u8)) -> (u8, u8, u8) {
    (c.2, c.1, c.0)
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

fn ago(t: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let d = (now - t).max(0);
    match d {
        0..60 => crate::i18n::tr("now"),
        60..3600 => crate::trf!("{}m", d / 60),
        3600..86400 => crate::trf!("{}h", d / 3600),
        _ => crate::trf!("{}d", d / 86400),
    }
}

/// The first line worth showing, short.
fn preview(c: &Clip) -> String {
    match c.kind {
        Kind::Files => {
            let names: Vec<&str> = c.text.lines().map(|f| f.rsplit(['\\', '/']).next().unwrap_or(f)).collect();
            names.join(", ")
        }
        Kind::Image => crate::i18n::tr("Picture"),
        Kind::Text => {
            let line = c.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            line.chars().take(160).collect()
        }
    }
}

fn detail(c: &Clip) -> String {
    let mut parts = Vec::new();
    if !c.app.is_empty() {
        parts.push(c.app.clone());
    }
    parts.push(ago(c.time));
    match c.kind {
        Kind::Text => {
            let n = c.text.lines().count();
            if n > 1 {
                parts.push(crate::trf!("{} lines", n));
            } else {
                parts.push(crate::trf!("{} characters", c.text.chars().count()));
            }
        }
        Kind::Image => parts.push(format!("{} × {}", c.w, c.h)),
        Kind::Files => {
            let n = c.text.lines().count();
            parts.push(if n == 1 { crate::i18n::tr("1 file") } else { crate::trf!("{} files", n) });
        }
    }
    parts.join("  ·  ")
}

struct Pop {
    hwnd: HWND,
    target: HWND,
    s: f32,
    w: i32,
    h: i32,
    all: Vec<Clip>,
    shown: Vec<usize>,
    query: String,
    sel: usize,
    top: usize,
    hover: Option<usize>,
    /// The hovered row's pin (1) or delete (2) button.
    hover_btn: u8,
    look: crate::overlay::Look,
    thumbs: HashMap<u64, Option<Pixmap>>,
    texts: HashMap<(String, i32, i32, u8), (u32, u32, Vec<u8>)>,
    pm: Option<Pixmap>,
}

thread_local! {
    static P: RefCell<Option<Pop>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Pop) -> R) -> Option<R> {
    P.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

impl Pop {
    fn filter(&mut self) {
        let q = self.query.to_lowercase();
        self.shown = (0..self.all.len()).filter(|i| q.is_empty() || self.all[*i].text.to_lowercase().contains(&q) || self.all[*i].app.to_lowercase().contains(&q)).collect();
        self.sel = self.sel.min(self.shown.len().saturating_sub(1));
        self.keep_in_view();
    }

    fn keep_in_view(&mut self) {
        if self.sel < self.top {
            self.top = self.sel;
        } else if self.sel >= self.top + ROWS {
            self.top = self.sel + 1 - ROWS;
        }
        self.top = self.top.min(self.shown.len().saturating_sub(ROWS));
    }

    fn redraw(&mut self) {
        self.pm = None;
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn text(&mut self, t: &str, px: i32, weight: i32, max: i32) -> (u32, u32, Vec<u8>) {
        let face = if has_arabic(t) { crate::overlay::arabic_face() } else { FACE };
        let key = (t.to_string(), px, max, (weight / 100) as u8);
        if let Some(m) = self.texts.get(&key) {
            return m.clone();
        }
        let mut s = t.to_string();
        let mut m = crate::overlay::text_mask_in(&s, px, weight, face);
        if m.0 as i32 > max {
            // Cut to fit, with an ellipsis.
            let mut chars: Vec<char> = s.chars().collect();
            let mut lo = 0;
            let mut hi = chars.len();
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let cand: String = chars[..mid].iter().collect::<String>() + "…";
                if crate::overlay::text_width(&cand, px, weight, face) <= max { lo = mid } else { hi = mid - 1 }
            }
            chars.truncate(lo);
            s = chars.into_iter().collect::<String>() + "…";
            m = crate::overlay::text_mask_in(&s, px, weight, face);
        }
        self.texts.insert(key, m.clone());
        m
    }

    fn thumb(&mut self, c: &Clip, size: u32) -> Option<Pixmap> {
        self.thumbs
            .entry(c.id)
            .or_insert_with(|| {
                let bytes = std::fs::read(crate::clips::image_path(c.id)).ok()?;
                let (w, h, rgba) = crate::clips::load_png(&bytes)?;
                // Cover the square, sampled down.
                let k = (w.min(h) as f32 / size as f32).max(1e-3);
                let (ox, oy) = ((w as f32 - size as f32 * k) / 2.0, (h as f32 - size as f32 * k) / 2.0);
                let mut pm = Pixmap::new(size, size)?;
                let d = pm.data_mut();
                for y in 0..size {
                    for x in 0..size {
                        let sx = ((ox + (x as f32 + 0.5) * k) as u32).min(w - 1);
                        let sy = ((oy + (y as f32 + 0.5) * k) as u32).min(h - 1);
                        let s = ((sy * w + sx) * 4) as usize;
                        let o = ((y * size + x) * 4) as usize;
                        let a = rgba[s + 3] as u32;
                        d[o] = (rgba[s + 2] as u32 * a / 255) as u8;
                        d[o + 1] = (rgba[s + 1] as u32 * a / 255) as u8;
                        d[o + 2] = (rgba[s] as u32 * a / 255) as u8;
                        d[o + 3] = a as u8;
                    }
                }
                Some(pm)
            })
            .clone()
    }

    fn row_rect(&self, slot: usize) -> (f32, f32, f32, f32) {
        let s = self.s;
        (8.0 * s, 62.0 * s + slot as f32 * 56.0 * s, self.w as f32 - 16.0 * s, 52.0 * s)
    }

    fn render(&mut self) -> Option<Pixmap> {
        let s = self.s;
        let look = self.look;
        let (w, h) = (self.w as f32, self.h as f32);
        let mut pm = Pixmap::new(self.w as u32, self.h as u32)?;
        pm.fill(bgr(look.panel, 0xFF));
        let paint = |c: Color| crate::overlay::paint(c);
        // Search.
        if let Some(p) = crate::overlay::rounded(10.0 * s, 10.0 * s, w - 20.0 * s, 40.0 * s, 10.0 * s) {
            pm.fill_path(&p, &paint(bgr(look.panel3, 0xFF)), FillRule::Winding, Transform::identity(), None);
        }
        crate::overlay::icon(&mut pm, I_SEARCH, 22.0 * s, 21.0 * s, 18.0 * s, bgr(look.muted, 0xFF));
        let (q, qc) = if self.query.is_empty() { (crate::i18n::tr("Type to search"), look.muted) } else { (format!("{}|", self.query), look.text) };
        let m = self.text(&q, (13.5 * s) as i32, 500, (w - 140.0 * s) as i32);
        crate::overlay::blit_text_color(&mut pm, &m, (48.0 * s) as i32, (30.0 * s - m.1 as f32 / 2.0) as i32, sw(qc));
        let count = format!("{}", self.shown.len());
        let m = self.text(&count, (12.0 * s) as i32, 600, 200);
        crate::overlay::blit_text_color(&mut pm, &m, (w - 22.0 * s - m.0 as f32) as i32, (30.0 * s - m.1 as f32 / 2.0) as i32, sw(look.muted));
        // Rows.
        if self.shown.is_empty() {
            let t = if self.all.is_empty() { "Nothing copied yet" } else { "Nothing matches" };
            let m = self.text(t, (13.0 * s) as i32, 500, 1000);
            crate::overlay::blit_text_color(&mut pm, &m, ((w - m.0 as f32) / 2.0) as i32, (62.0 * s + 100.0 * s) as i32, sw(look.muted));
        }
        for slot in 0..ROWS {
            let i = self.top + slot;
            let Some(&ci) = self.shown.get(i) else { break };
            let c = self.all[ci].clone();
            let (x, y, rw, rh) = self.row_rect(slot);
            let selected = i == self.sel;
            let hovered = self.hover == Some(i);
            if (selected || hovered)
                && let Some(p) = crate::overlay::rounded(x, y, rw, rh, 10.0 * s)
            {
                let c = if selected { bgr(look.accent, 0x2C) } else { bgr(look.panel3, 0xFF) };
                pm.fill_path(&p, &paint(c), FillRule::Winding, Transform::identity(), None);
                if selected {
                    pm.stroke_path(&p, &paint(bgr(look.accent, 0x90)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
                }
            }
            // The number to paste it with.
            if i < 9 && self.query.is_empty() {
                let m = self.text(&format!("{}", i + 1), (11.0 * s) as i32, 700, 100);
                crate::overlay::blit_text_color(&mut pm, &m, (x + 10.0 * s) as i32, (y + (rh - m.1 as f32) / 2.0) as i32, sw(if selected { look.accent } else { look.muted }));
            }
            // Its picture, or what kind it is.
            let bx = x + 28.0 * s;
            let bs = 36.0 * s;
            let by = y + (rh - bs) / 2.0;
            let mut drew = false;
            if c.kind == Kind::Image
                && let Some(t) = self.thumb(&c, bs as u32)
            {
                pm.draw_pixmap(bx as i32, by as i32, t.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                drew = true;
            }
            if !drew {
                if let Some(p) = crate::overlay::rounded(bx, by, bs, bs, 9.0 * s) {
                    pm.fill_path(&p, &paint(bgr(look.panel3, 0xFF)), FillRule::Winding, Transform::identity(), None);
                }
                let (ic, col) = match c.kind {
                    Kind::Files => (I_FILES, (0xf2, 0xc1, 0x4e)),
                    Kind::Image => (I_IMAGE, (0x5f, 0xf0, 0xe0)),
                    _ => (I_TEXT, look.accent),
                };
                crate::overlay::icon(&mut pm, ic, bx + 9.0 * s, by + 9.0 * s, 18.0 * s, bgr(col, 0xFF));
            }
            // What it is.
            let tx = bx + bs + 12.0 * s;
            let btns = if hovered { 64.0 * s } else if c.pinned { 28.0 * s } else { 0.0 };
            let avail = (x + rw - tx - 12.0 * s - btns) as i32;
            let main = preview(&c);
            let m1 = self.text(&main, (13.0 * s) as i32, 600, avail);
            let m2 = self.text(&detail(&c), (11.0 * s) as i32, 400, avail);
            let rtl = has_arabic(&main);
            let mx = if rtl { tx + avail as f32 - m1.0 as f32 } else { tx };
            crate::overlay::blit_text_color(&mut pm, &m1, mx as i32, (y + 8.0 * s) as i32, sw(look.text));
            crate::overlay::blit_text_color(&mut pm, &m2, tx as i32, (y + 29.0 * s) as i32, sw(look.muted));
            // Pin and delete, on the hovered row; the pin mark on pinned ones.
            let iy = y + (rh - 16.0 * s) / 2.0;
            if hovered {
                let px = x + rw - 58.0 * s;
                let dx = x + rw - 30.0 * s;
                if self.hover_btn > 0
                    && let Some(p) = crate::overlay::rounded(if self.hover_btn == 1 { px - 5.0 * s } else { dx - 5.0 * s }, iy - 5.0 * s, 26.0 * s, 26.0 * s, 7.0 * s)
                {
                    pm.fill_path(&p, &paint(bgr(look.line, 0xFF)), FillRule::Winding, Transform::identity(), None);
                }
                crate::overlay::icon(&mut pm, I_PIN, px, iy, 16.0 * s, bgr(if c.pinned { look.accent } else { look.muted }, 0xFF));
                crate::overlay::icon(&mut pm, I_DEL, dx, iy, 16.0 * s, bgr(if self.hover_btn == 2 { (0xff, 0x5a, 0x6a) } else { look.muted }, 0xFF));
            } else if c.pinned {
                crate::overlay::icon(&mut pm, I_PIN, x + rw - 30.0 * s, iy, 16.0 * s, bgr(look.accent, 0xFF));
            }
        }
        // The keys, at the bottom.
        if let Some(r) = tiny_skia::Rect::from_xywh(0.0, h - 34.0 * s, w, 1.0 * s) {
            pm.fill_rect(r, &paint(bgr(look.line, 0xFF)), Transform::identity(), None);
        }
        let hint = crate::i18n::tr("Enter paste  ·  Shift+Enter text only  ·  Ctrl+P pin  ·  Del remove");
        let m = self.text(&hint, (11.0 * s) as i32, 500, (w - 20.0 * s) as i32);
        crate::overlay::blit_text_color(&mut pm, &m, ((w - m.0 as f32) / 2.0) as i32, (h - 17.0 * s - m.1 as f32 / 2.0) as i32, sw(look.muted));
        Some(pm)
    }

    fn slot_at(&self, x: i32, y: i32) -> Option<(usize, u8)> {
        for slot in 0..ROWS {
            let (rx, ry, rw, rh) = self.row_rect(slot);
            let (x, y) = (x as f32, y as f32);
            if x >= rx && x < rx + rw && y >= ry && y < ry + rh {
                let i = self.top + slot;
                if i >= self.shown.len() {
                    return None;
                }
                let btn = if x >= rx + rw - 64.0 * self.s && x < rx + rw - 36.0 * self.s {
                    1
                } else if x >= rx + rw - 36.0 * self.s {
                    2
                } else {
                    0
                };
                return Some((i, btn));
            }
        }
        None
    }

    fn reload(&mut self) {
        let id = self.shown.get(self.sel).map(|i| self.all[*i].id);
        self.all = crate::clips::list();
        self.filter();
        if let Some(id) = id
            && let Some(p) = self.shown.iter().position(|i| self.all[*i].id == id)
        {
            self.sel = p;
            self.keep_in_view();
        }
        self.redraw();
    }

    fn paste(&mut self, i: usize, plain: bool) {
        let Some(&ci) = self.shown.get(i) else { return };
        let c = self.all[ci].clone();
        let target = self.target.0 as isize;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        std::thread::spawn(move || crate::clips::paste(&c, plain, HWND(target as _)));
    }

    fn toggle_pin(&mut self, i: usize) {
        if let Some(&ci) = self.shown.get(i) {
            let c = &self.all[ci];
            crate::clips::set_pinned(c.id, !c.pinned);
            self.reload();
        }
    }

    fn remove(&mut self, i: usize) {
        if let Some(&ci) = self.shown.get(i) {
            crate::clips::remove(self.all[ci].id);
            self.reload();
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pt = || ((lp.0 & 0xFFFF) as i16 as i32, (lp.0 >> 16 & 0xFFFF) as i16 as i32);
    unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|p| {
                    if p.pm.is_none() {
                        p.pm = p.render();
                    }
                    if let Some(pm) = &p.pm {
                        let bi = BITMAPINFO {
                            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: pm.width() as i32, biHeight: -(pm.height() as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                            ..Default::default()
                        };
                        SetDIBitsToDevice(dc, 0, 0, pm.width(), pm.height(), 0, 0, 0, pm.height(), pm.data().as_ptr() as _, &bi, DIB_RGB_COLORS);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_REFRESH => {
                with(|p| p.reload());
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let (x, y) = pt();
                with(|p| {
                    let at = p.slot_at(x, y);
                    let (hv, b) = at.map(|(i, b)| (Some(i), b)).unwrap_or((None, 0));
                    if hv != p.hover || b != p.hover_btn {
                        p.hover = hv;
                        p.hover_btn = b;
                        p.redraw();
                    }
                });
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
                return LRESULT(0);
            }
            0x02A3 => {
                // WM_MOUSELEAVE
                with(|p| {
                    p.hover = None;
                    p.redraw();
                });
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let (x, y) = pt();
                with(|p| match p.slot_at(x, y) {
                    Some((i, 1)) => p.toggle_pin(i),
                    Some((i, 2)) => p.remove(i),
                    Some((i, _)) => p.paste(i, GetKeyState(VK_SHIFT.0 as i32) < 0),
                    None => {}
                });
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let up = (wp.0 >> 16) as i16 > 0;
                with(|p| {
                    let max = p.shown.len().saturating_sub(ROWS);
                    p.top = if up { p.top.saturating_sub(3) } else { (p.top + 3).min(max) };
                    p.redraw();
                });
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                let vk = VIRTUAL_KEY(wp.0 as u16);
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                with(|p| {
                    let n = p.shown.len();
                    let mv = |p: &mut Pop, to: usize| {
                        p.sel = to.min(n.saturating_sub(1));
                        p.keep_in_view();
                        p.redraw();
                    };
                    match vk {
                        VK_ESCAPE => {
                            if p.query.is_empty() {
                                let _ = DestroyWindow(p.hwnd);
                            } else {
                                p.query.clear();
                                p.filter();
                                p.redraw();
                            }
                        }
                        VK_RETURN => p.paste(p.sel, shift),
                        VK_DOWN => mv(p, p.sel + 1),
                        VK_UP => mv(p, p.sel.saturating_sub(1)),
                        VK_NEXT => mv(p, p.sel + ROWS),
                        VK_PRIOR => mv(p, p.sel.saturating_sub(ROWS)),
                        VK_HOME if ctrl || p.query.is_empty() => mv(p, 0),
                        VK_END if ctrl || p.query.is_empty() => mv(p, n),
                        VK_DELETE => p.remove(p.sel),
                        _ if ctrl && vk.0 == 0x50 => p.toggle_pin(p.sel),
                        _ => {}
                    }
                });
                return LRESULT(0);
            }
            WM_CHAR => {
                let c = wp.0 as u32;
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                with(|p| {
                    if c == 8 {
                        p.query.pop();
                    } else if ctrl || c < 32 {
                        return;
                    } else if p.query.is_empty() && (b'1' as u32..=b'9' as u32).contains(&c) {
                        let i = (c - b'1' as u32) as usize;
                        if i < p.shown.len() {
                            p.paste(i, false);
                        }
                        return;
                    } else if let Some(ch) = char::from_u32(c) {
                        p.query.push(ch);
                    }
                    p.sel = 0;
                    p.top = 0;
                    p.filter();
                    p.redraw();
                });
                return LRESULT(0);
            }
            WM_ACTIVATE if wp.0 & 0xFFFF == 0 => {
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

/// Where to open: under the text cursor of the app in front, else at the pointer.
unsafe fn anchor(target: HWND) -> POINT {
    unsafe {
        let tid = GetWindowThreadProcessId(target, None);
        let mut gi = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(tid, &mut gi).is_ok() && !gi.hwndCaret.is_invalid() {
            let mut p = POINT { x: gi.rcCaret.left, y: gi.rcCaret.bottom };
            let _ = ClientToScreen(gi.hwndCaret, &mut p);
            if p.x != 0 || p.y != 0 {
                return POINT { x: p.x, y: p.y + 6 };
            }
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        p
    }
}

unsafe fn run() -> windows::core::Result<()> {
    unsafe {
        let target = GetForegroundWindow();
        let s = GetDpiForSystem() as f32 / 96.0;
        let w = (460.0 * s) as i32;
        let h = ((62.0 + ROWS as f32 * 56.0 + 6.0 + 34.0) * s) as i32;
        let at = anchor(target);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut mi);
        let wa = mi.rcWork;
        let x = at.x.clamp(wa.left + 8, (wa.right - w - 8).max(wa.left));
        let y = if at.y + h + 8 <= wa.bottom { at.y } else { (at.y - h - 40).max(wa.top + 8) };

        let inst = GetModuleHandleW(None)?;
        let class = w!("EasyKeysClipboardHistory");
        let wc = WNDCLASSW { style: CS_DROPSHADOW, lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, PCWSTR::null(), WS_POPUP, x, y, w, h, None, None, Some(inst.into()), None)?;
        // Rounded corners and a thin edge, as Windows 11 draws its own popups.
        let round: u32 = 2;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd, windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let look = crate::overlay::look();
        let edge: u32 = (look.line.2 as u32) << 16 | (look.line.1 as u32) << 8 | look.line.0 as u32;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd, windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR, &edge as *const _ as _, 4);
        HWND_NOW.store(hwnd.0 as isize, Ordering::SeqCst);
        P.with(|p| {
            let mut pop = Pop { hwnd, target, s, w, h, all: crate::clips::list(), shown: Vec::new(), query: String::new(), sel: 0, top: 0, hover: None, hover_btn: 0, look, thumbs: HashMap::new(), texts: HashMap::new(), pm: None };
            pop.filter();
            *p.borrow_mut() = Some(pop);
        });
        // Lets this window take the focus from the app in front.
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
        P.with(|p| p.borrow_mut().take());
        let _ = UnregisterClassW(class, Some(inst.into()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn render_clips() {
        use super::*;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let t = |id, kind, text: &str, app: &str, pinned| Clip { id, kind, text: text.into(), html: None, rtf: None, w: 1920, h: 1080, time: now - id as i64 * 400, pinned, app: app.into(), hash: 0 };
        let all = vec![
            t(1, Kind::Text, "git commit -m \"Clipboard history\"", "WindowsTerminal", true),
            t(2, Kind::Text, "مرحبا بكم في Easy Keys", "chrome", false),
            t(3, Kind::Files, "C:\\Users\\me\\Pictures\\shot.png\nC:\\Users\\me\\notes.txt", "explorer", false),
            t(4, Kind::Image, "1920 × 1080", "EasyKeys", false),
            t(5, Kind::Text, "https://github.com/aliteleb/easykeys-rs\nsecond line", "msedge", false),
        ];
        let s = 1.5;
        let mut p = Pop {
            hwnd: HWND::default(), target: HWND::default(), s, w: (460.0 * s) as i32, h: ((62.0 + ROWS as f32 * 56.0 + 6.0 + 34.0) * s) as i32,
            all, shown: vec![], query: String::new(), sel: 1, top: 0, hover: Some(2), hover_btn: 1,
            look: crate::overlay::Look { panel: (0x1c, 0x1d, 0x20), panel3: (0x2c, 0x2d, 0x31), line: (0x30, 0x31, 0x35), text: (0xf2, 0xf3, 0xf5), muted: (0x8b, 0x8d, 0x94), accent: (0x00, 0xb4, 0xff) },
            thumbs: HashMap::new(), texts: HashMap::new(), pm: None,
        };
        p.filter();
        let pm = p.render().unwrap();
        let rgba: Vec<u8> = pm.data().chunks_exact(4).flat_map(|c| [c[2], c[1], c[0], 255]).collect();
        let dir = std::path::PathBuf::from(std::env::var("EASYKEYS_RENDER_DIR").unwrap_or_else(|_| ".".into()));
        std::fs::write(dir.join("clips.png"), crate::sysinfo::encode_png(pm.width(), pm.height(), &rgba)).unwrap();
    }
}
