//! Find my mouse (a spotlight on the pointer) and the shortcut guide (the
//! shortcuts of the profile in front, while a key is held).

use super::*;
use tiny_skia::{GradientStop, Point, RadialGradient, SpreadMode};
use windows::Win32::Graphics::Gdi::{HBITMAP, HGDIOBJ};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect};

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

fn monitor_of(p: POINT, work: bool) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let m = MonitorFromPoint(p, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(m, &mut mi);
    }
    if work { mi.rcWork } else { mi.rcMonitor }
}

fn ease(k: f32) -> f32 {
    1.0 - (1.0 - k.clamp(0.0, 1.0)).powi(3)
}

// ---------------------------------------------------------------- find my mouse

/// How dark the screen gets around the spotlight (premultiplied black).
const DIM: u8 = 170;

/// A screen-sized picture kept between frames: only the part around the
/// spotlight is redrawn and sent to the window each frame.
struct Canvas {
    mon: RECT,
    mem: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
    /// One row of plain dim pixels, copied to wipe the old spotlight.
    row: Vec<u8>,
}

impl Canvas {
    fn new(mon: RECT) -> Option<Canvas> {
        let (w, h) = (mon.right - mon.left, mon.bottom - mon.top);
        unsafe {
            let mem = CreateCompatibleDC(None);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mem);
                return None;
            };
            let old = SelectObject(mem, dib.into());
            let row: Vec<u8> = [0, 0, 0, DIM].repeat(w as usize);
            let c = Canvas { mon, mem, dib, old, bits: bits as *mut u8, w, h, row };
            c.wipe(RECT { left: 0, top: 0, right: w, bottom: h });
            Some(c)
        }
    }

    fn pixels(&self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) }
    }

    /// Back to plain dim inside `r`.
    fn wipe(&self, r: RECT) {
        let px = self.pixels();
        let (a, b) = (r.left as usize * 4, r.right as usize * 4);
        for y in r.top..r.bottom {
            let at = y as usize * self.w as usize * 4;
            px[at + a..at + b].copy_from_slice(&self.row[a..b]);
        }
    }

    /// Copies `pm` (already in BGRA order) to `r`.
    fn put(&self, pm: &Pixmap, r: RECT, ox: i32, oy: i32) {
        let px = self.pixels();
        let src = pm.data();
        let pw = pm.width() as usize * 4;
        let n = (r.right - r.left) as usize * 4;
        for y in r.top..r.bottom {
            let at = y as usize * self.w as usize * 4 + r.left as usize * 4;
            let from = (y - oy) as usize * pw + (r.left - ox) as usize * 4;
            px[at..at + n].copy_from_slice(&src[from..from + n]);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.mem);
        }
    }
}

struct Run {
    started: Instant,
    ending: Option<Instant>,
    last: Instant,
    /// Where the spotlight is (it glides after the pointer).
    at: (f32, f32),
    prev: Option<RECT>,
    /// Mouse buttons and Esc as they were last frame (a new press closes it).
    down: [bool; 6],
    shown: bool,
}

const CLOSE_KEYS: [i32; 6] = [0x01, 0x02, 0x04, 0x05, 0x06, 0x1B];

fn pressed(vk: i32) -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) < 0 }
}

/// The screen dims, a spotlight closes in on the pointer and follows it,
/// until a click (or Esc, or the shortcut again).
pub(super) struct Spot {
    hwnd: HWND,
    canvas: Option<Canvas>,
    run: Option<Run>,
}

impl Spot {
    pub(super) fn new() -> Spot {
        Spot { hwnd: create(w!("InputForgeOverlay")), canvas: None, run: None }
    }

    pub(super) fn begin(&mut self) {
        if let Some(r) = &mut self.run {
            // The shortcut again: put it away.
            if r.ending.is_none() {
                r.ending = Some(Instant::now());
            }
            return;
        }
        let p = cursor();
        self.run = Some(Run {
            started: Instant::now(),
            ending: None,
            last: Instant::now(),
            at: (p.x as f32, p.y as f32),
            prev: None,
            down: CLOSE_KEYS.map(pressed),
            shown: false,
        });
    }

    fn close(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.run = None;
        // A screen-sized picture is a lot of memory to keep around.
        self.canvas = None;
    }

    /// One frame; false when finished.
    pub(super) fn frame(&mut self) -> bool {
        let Some(run) = &mut self.run else { return false };
        let now = Instant::now();
        let dt = now.duration_since(run.last).as_secs_f32().min(0.1);
        run.last = now;
        for (i, vk) in CLOSE_KEYS.iter().enumerate() {
            let d = pressed(*vk);
            if d && !run.down[i] && run.ending.is_none() {
                run.ending = Some(now);
            }
            run.down[i] = d;
        }
        // Never left on screen.
        if run.started.elapsed() > Duration::from_secs(120) && run.ending.is_none() {
            run.ending = Some(now);
        }
        let out = run.ending.map(|e| now.duration_since(e).as_secs_f32() / 0.22).unwrap_or(0.0);
        if out >= 1.0 {
            self.close();
            return false;
        }
        let p = cursor();
        let mon = monitor_of(p, false);
        let fresh = self.canvas.as_ref().is_none_or(|c| c.mon != mon);
        if fresh {
            self.canvas = Canvas::new(mon);
            run.prev = None;
            run.at = (p.x as f32, p.y as f32);
        }
        let Some(canvas) = &self.canvas else {
            self.close();
            return false;
        };
        // Glide after the pointer: quick, but never a jump.
        let k = 1.0 - (-dt * 30.0).exp();
        run.at.0 += (p.x as f32 - run.at.0) * k;
        run.at.1 += (p.y as f32 - run.at.1) * k;

        let s = scale();
        let t = run.started.elapsed().as_secs_f32();
        let intro = ease(t / 0.5);
        let gone = out * out;
        let fade = (t / 0.16).min(1.0) * (1.0 - out);
        let breathe = (t * std::f32::consts::TAU / 1.8).sin() * 2.5 * s * intro;
        let r = 400.0 * s + (76.0 * s - 400.0 * s) * intro + breathe + 120.0 * s * gone;
        let feather = 22.0 * s;
        let outer = r + feather + 12.0 * s;
        let (cx, cy) = (run.at.0 - mon.left as f32, run.at.1 - mon.top as f32);
        let ox = (cx - outer).floor() as i32;
        let oy = (cy - outer).floor() as i32;
        let side = (outer * 2.0).ceil() as i32 + 2;
        let rect = RECT {
            left: ox.max(0),
            top: oy.max(0),
            right: (ox + side).min(canvas.w),
            bottom: (oy + side).min(canvas.h),
        };
        if let Some(prev) = run.prev {
            canvas.wipe(prev);
        }
        if rect.right > rect.left && rect.bottom > rect.top {
            if let Some(mut pm) = Pixmap::new(side as u32, side as u32) {
                let (lx, ly) = (cx - ox as f32, cy - oy as f32);
                let c = Point::from_xy(lx, ly);
                let edge = r / (r + feather);
                let stops = vec![
                    GradientStop::new(0.0, Color::from_rgba8(0, 0, 0, 0)),
                    GradientStop::new(edge, Color::from_rgba8(0, 0, 0, 0)),
                    GradientStop::new(1.0, Color::from_rgba8(0, 0, 0, DIM)),
                ];
                if let Some(shader) = RadialGradient::new(c, 0.0, c, r + feather, stops, SpreadMode::Pad, Transform::identity()) {
                    let mut p = Paint::default();
                    p.shader = shader;
                    if let Some(all) = tiny_skia::Rect::from_xywh(0.0, 0.0, side as f32, side as f32) {
                        pm.fill_rect(all, &p, Transform::identity(), None);
                    }
                }
                // The picture goes out as BGRA, so the accent is given blue first.
                let a = look().accent;
                let bgr = (a.2, a.1, a.0);
                ring(&mut pm, lx, ly, r + 5.0 * s, 7.0 * s, rgba(bgr, 0x2C));
                ring(&mut pm, lx, ly, r, 2.5 * s, rgba(bgr, 0xF0));
                canvas.put(&pm, rect, ox, oy);
            }
        }
        let dirty = match run.prev {
            Some(p) if !fresh && run.shown => RECT {
                left: p.left.min(rect.left),
                top: p.top.min(rect.top),
                right: p.right.max(rect.right),
                bottom: p.bottom.max(rect.bottom),
            },
            _ => RECT { left: 0, top: 0, right: canvas.w, bottom: canvas.h },
        };
        run.prev = Some(rect);
        unsafe {
            let pos = POINT { x: mon.left, y: mon.top };
            let size = SIZE { cx: canvas.w, cy: canvas.h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (fade.clamp(0.0, 1.0) * 255.0) as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: HDC::default(),
                pptDst: &pos,
                psize: &size,
                hdcSrc: canvas.mem,
                pptSrc: &src,
                crKey: COLORREF(0),
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &dirty,
            };
            let _ = UpdateLayeredWindowIndirect(self.hwnd, &info);
            if !run.shown || fresh {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                run.shown = true;
            }
        }
        true
    }
}

// ---------------------------------------------------------------- shortcut guide

pub(super) struct Row {
    pub keys: Vec<String>,
    pub target: String,
}

/// The shortcuts of the profile in front (and System's): (title, rows).
fn sections() -> Vec<(String, Vec<Row>)> {
    let doc = app().store.lock().unwrap().doc.clone();
    let active = crate::engine::engine().active_profile();
    let with_system = app().store.lock().unwrap().setting_bool("GuideSystem", true);
    let name = |n: &str| if n == "System" || n == "Desktop" { crate::i18n::tr(n) } else { n.to_string() };
    let key = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => s.clone(),
        o => o.to_string(),
    };
    let mut out = Vec::new();
    let mut names = vec![active.clone()];
    if with_system && active != "System" {
        names.push("System".into());
    }
    for n in names {
        let Some(p) = doc["Profiles"].as_array().into_iter().flatten().find(|p| p["Name"].as_str() == Some(&n)) else { continue };
        let rows: Vec<Row> = p["Configurations"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let keys = crate::ui::profiles::key_labels(c);
                let target = if c["Type"] == "KeysToKey" {
                    crate::ui::keys::label(c["ToKey"]["Device"].as_str().unwrap_or(""), &key(&c["ToKey"]["Key"]), true)
                } else {
                    c["Macro"].as_str().unwrap_or("").to_string()
                };
                Row { keys, target }
            })
            .collect();
        if !rows.is_empty() {
            out.push((name(&n), rows));
        }
    }
    out
}

const FACE_KEYS: &str = "Segoe UI Variable Text";

pub(super) fn render_guide(s: f32, look: Look, sections: &[(String, Vec<Row>)], profile: &str) -> Option<Pixmap> {
    let face = face();
    let rtl = crate::i18n::is_arabic();
    let pad = 24.0 * s;
    let sp = (26.0 * s).ceil();
    let col_w = 400.0 * s;
    let row_h = 36.0 * s;
    let head_h = 30.0 * s;
    let key_px = (12.0 * s) as i32;
    // Lay the entries out in columns of up to 13.
    enum E<'a> {
        Head(&'a str),
        Row(&'a Row),
    }
    let mut entries = Vec::new();
    for (t, rows) in sections {
        entries.push(E::Head(t));
        for r in rows {
            entries.push(E::Row(r));
        }
    }
    let per = 13usize;
    let cols: Vec<&[E]> = entries.chunks(per).collect();
    let ncols = cols.len().max(1) as f32;
    let tallest = cols.iter().map(|c| c.iter().map(|e| if matches!(e, E::Head(_)) { head_h } else { row_h }).sum::<f32>()).fold(0.0, f32::max);
    let top_h = 54.0 * s;
    let w = pad * 2.0 + col_w * ncols + 28.0 * s * (ncols - 1.0);
    let body_h = if entries.is_empty() { 40.0 * s } else { tallest };
    let h = pad * 2.0 + top_h + body_h + 30.0 * s;
    let mut pm = Pixmap::new((w + sp * 2.0) as u32, (h + sp * 2.0) as u32)?;
    let r = 18.0 * s;
    shadow(&mut pm, |g| rounded(sp - g * 0.5, sp - g * 0.5, w + g, h + g, r + g * 0.5), 4.0 * s, 24.0 * s, 0.6);
    if let Some(p) = rounded(sp, sp, w, h, r) {
        pm.fill_path(&p, &paint(rgba(look.panel, 0xF8)), FillRule::Winding, Transform::identity(), None);
        pm.stroke_path(&p, &paint(rgba(look.line, 0xFF)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
    }
    let (x0, y0) = (sp + pad, sp + pad);
    // Title.
    let tile = 42.0 * s;
    let tx = if rtl { sp + w - pad - tile } else { x0 };
    if let Some(p) = rounded(tx, y0, tile, tile, 12.0 * s) {
        pm.fill_path(&p, &paint(rgba(look.accent, 0x2A)), FillRule::Winding, Transform::identity(), None);
    }
    icon(&mut pm, super::KEYBOARD, tx + 10.0 * s, y0 + 10.0 * s, 22.0 * s, rgba(look.accent, 0xFF));
    let title = text_mask_in(&crate::i18n::tr("Shortcuts"), (19.0 * s) as i32, 700, face);
    let sub = text_mask_in(&profile, (12.5 * s) as i32, 500, face);
    let place = |mw: u32| if rtl { (tx - 14.0 * s - mw as f32) as i32 } else { (tx + tile + 14.0 * s) as i32 };
    blit_text_color(&mut pm, &title, place(title.0), (y0 - 1.0 * s) as i32, look.text);
    blit_text_color(&mut pm, &sub, place(sub.0), (y0 + 25.0 * s) as i32, look.accent);
    let body_y = y0 + top_h;
    if entries.is_empty() {
        let t = text_mask_in(&crate::i18n::tr("No shortcuts here yet."), (13.0 * s) as i32, 400, face);
        blit_text_color(&mut pm, &t, (sp + (w - t.0 as f32) / 2.0) as i32, (body_y + 8.0 * s) as i32, look.muted);
    }
    for (ci, col) in cols.iter().enumerate() {
        // Columns run right to left in Arabic.
        let cx = if rtl { sp + w - pad - col_w - ci as f32 * (col_w + 28.0 * s) } else { x0 + ci as f32 * (col_w + 28.0 * s) };
        let mut y = body_y;
        for e in col.iter() {
            match e {
                E::Head(t) => {
                    let m = text_mask_in(&t.to_uppercase(), (11.0 * s) as i32, 700, face);
                    let x = if rtl { cx + col_w - m.0 as f32 } else { cx };
                    blit_text_color(&mut pm, &m, x as i32, (y + head_h - m.1 as f32 - 6.0 * s) as i32, look.muted);
                    y += head_h;
                }
                E::Row(r) => {
                    let kh = 24.0 * s;
                    let ky = y + (row_h - kh) / 2.0;
                    // Keys on the left, what they do on the right (always, like key caps read).
                    let mut kx = cx;
                    for (i, k) in r.keys.iter().enumerate() {
                        if i > 0 {
                            let plus = text_mask_in("+", key_px, 600, FACE_KEYS);
                            blit_text_color(&mut pm, &plus, (kx + 3.0 * s) as i32, (ky + (kh - plus.1 as f32) / 2.0) as i32, look.muted);
                            kx += plus.0 as f32 + 6.0 * s;
                        }
                        let m = text_mask_in(k, key_px, 650, FACE_KEYS);
                        let kw = m.0 as f32 + 16.0 * s;
                        if let Some(p) = rounded(kx, ky, kw, kh, 6.0 * s) {
                            pm.fill_path(&p, &paint(rgba(look.panel3, 0xFF)), FillRule::Winding, Transform::identity(), None);
                            pm.stroke_path(&p, &paint(rgba(look.line, 0xFF)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
                        }
                        blit_text_color(&mut pm, &m, (kx + 8.0 * s) as i32, (ky + (kh - m.1 as f32) / 2.0) as i32, look.text);
                        kx += kw;
                    }
                    let room = cx + col_w - kx - 16.0 * s;
                    let mut target = r.target.clone();
                    let mut m = text_mask_in(&target, (13.0 * s) as i32, 500, FACE_KEYS);
                    while m.0 as f32 > room && target.chars().count() > 1 {
                        target.pop();
                        m = text_mask_in(&format!("{target}…"), (13.0 * s) as i32, 500, FACE_KEYS);
                    }
                    blit_text_color(&mut pm, &m, (cx + col_w - m.0 as f32) as i32, (y + (row_h - m.1 as f32) / 2.0) as i32, look.text);
                    y += row_h;
                }
            }
        }
    }
    let hint = text_mask_in(&crate::i18n::tr("Let go, click or press Esc to close"), (11.5 * s) as i32, 400, face);
    blit_text_color(&mut pm, &hint, (sp + (w - hint.0 as f32) / 2.0) as i32, (sp + h - pad - hint.1 as f32 + 4.0 * s) as i32, look.muted);
    Some(pm)
}

/// The shortcut guide window: fades in on show, out on hide.
pub(super) struct Guide {
    layer: Layer,
    pm: Option<Pixmap>,
    at: (i32, i32),
    shown_at: Instant,
    hide_at: Option<Instant>,
    closing: Option<Instant>,
    /// Drawn fully opaque already (nothing to redraw).
    steady: bool,
    /// Opened by a quick tap (a double tap, or a short press): it stays
    /// until a click, Esc or the shortcut again.
    sticky: bool,
    down: [bool; 6],
}

impl Guide {
    pub(super) fn new() -> Guide {
        Guide { layer: Layer::new(), pm: None, at: (0, 0), shown_at: Instant::now(), hide_at: None, closing: None, steady: false, sticky: false, down: [false; 6] }
    }

    pub(super) fn show(&mut self, auto_hide: Option<u64>) {
        // Open and staying: the shortcut again puts it away.
        if self.pm.is_some() && self.closing.is_none() && self.sticky {
            self.close();
            return;
        }
        let s = scale();
        let active = crate::engine::engine().active_profile();
        let profile = if active == "System" || active == "Desktop" { crate::i18n::tr(&active) } else { active };
        let Some(pm) = render_guide(s, look(), &sections(), &format!("InputForge · {profile}")) else { return };
        let m = monitor_of(cursor(), true);
        self.at = (m.left + (m.right - m.left - pm.width() as i32) / 2, m.top + (m.bottom - m.top - pm.height() as i32) / 2);
        self.pm = Some(pm);
        self.shown_at = Instant::now();
        self.closing = None;
        self.steady = false;
        self.sticky = false;
        self.down = CLOSE_KEYS.map(pressed);
        self.hide_at = auto_hide.map(|ms| Instant::now() + Duration::from_millis(ms));
    }

    /// The key that opened it was let go.
    pub(super) fn hide(&mut self) {
        // A quick tap rather than a hold: keep it open.
        if self.pm.is_some() && self.closing.is_none() && self.shown_at.elapsed() < Duration::from_millis(300) {
            self.sticky = true;
            return;
        }
        self.close();
    }

    fn close(&mut self) {
        if self.pm.is_some() && self.closing.is_none() {
            self.closing = Some(Instant::now());
        }
    }

    /// One frame; false when hidden.
    pub(super) fn frame(&mut self) -> bool {
        if self.hide_at.is_some_and(|t| Instant::now() >= t) {
            self.hide_at = None;
            self.close();
        }
        // A click or Esc closes it.
        for (i, vk) in CLOSE_KEYS.iter().enumerate() {
            let d = pressed(*vk);
            if d && !self.down[i] {
                self.close();
            }
            self.down[i] = d;
        }
        // Never stuck on screen (if the key's release was missed).
        if self.shown_at.elapsed() > Duration::from_secs(60) {
            self.close();
        }
        let Some(pm) = &self.pm else { return false };
        let opacity = if let Some(c) = self.closing {
            let k = c.elapsed().as_millis() as f32 / 140.0;
            if k >= 1.0 {
                self.layer.hide();
                self.pm = None;
                self.closing = None;
                return false;
            }
            1.0 - k
        } else {
            (self.shown_at.elapsed().as_millis() as f32 / 120.0).min(1.0)
        };
        if !self.steady {
            self.layer.present(pm, self.at.0, self.at.1, opacity);
            self.steady = opacity >= 1.0 && self.closing.is_none();
        }
        true
    }
}

// ---------------------------------------------------------------- always on top

/// A glowing border around a window kept on top: it fades in when the window
/// is pinned, then (if set) keeps glowing softly until it's let go.
pub(super) struct Pin {
    target: isize,
    edges: Vec<Layer>,
    /// The frame the edges were drawn for, and where they are now.
    drawn: Option<(i32, i32)>,
    at: RECT,
    started: Instant,
    ending: Option<(Instant, f32)>,
    stay: bool,
    level: f32,
    hidden: bool,
}

/// How long it shows, when it isn't set to stay.
const FLASH: f32 = 1.15;

fn frame_of(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if cloaked != 0 {
            return None;
        }
        let mut r = RECT::default();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        (r.right - r.left > 10 && r.bottom - r.top > 10).then_some(r)
    }
}

fn still_on_top(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, IsWindow};
    unsafe { IsWindow(Some(hwnd)).as_bool() && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

/// Glow outside the frame and the line just inside it, in px.
fn reach(s: f32) -> (i32, i32) {
    ((16.0 * s) as i32, (2.0 * s).ceil() as i32)
}

/// The four edges (top, bottom, left, right) of the glow around a `w`×`h`
/// frame, each with its offset from the frame's top-left.
pub(super) fn render_pin(w: i32, h: i32, s: f32, accent: (u8, u8, u8)) -> Vec<(Pixmap, i32, i32)> {
    let (o, i) = reach(s);
    let (cw, ch) = (w + 2 * o, h + 2 * o);
    let band = o + i;
    let path = rounded(o as f32 + 0.5, o as f32 + 0.5, w as f32 - 1.0, h as f32 - 1.0, 8.0 * s);
    let parts = [(0, 0, cw, band), (0, ch - band, cw, band), (0, band, band, ch - 2 * band), (cw - band, band, band, ch - 2 * band)];
    let mut out = Vec::new();
    for (x, y, pw, ph) in parts {
        let Some(mut pm) = Pixmap::new(pw.max(1) as u32, ph.max(1) as u32) else { continue };
        if let Some(path) = &path {
            let t = Transform::from_translate(-x as f32, -y as f32);
            // Soft glow, widest and faintest first.
            for (k, a) in [(2.0, 18u8), (1.45, 28), (1.0, 44), (0.6, 70), (0.3, 110)] {
                let mut p = paint(rgba(accent, a));
                p.anti_alias = true;
                let st = Stroke { width: o as f32 * k, ..Default::default() };
                pm.stroke_path(path, &p, &st, t, None);
            }
            let st = Stroke { width: 2.2 * s, ..Default::default() };
            pm.stroke_path(path, &paint(rgba(accent, 255)), &st, t, None);
            let st = Stroke { width: 0.9 * s, ..Default::default() };
            pm.stroke_path(path, &paint(rgba((255, 255, 255), 150)), &st, t, None);
        }
        out.push((pm, x - o, y - o));
    }
    out
}

impl Pin {
    pub(super) fn new(target: isize, stay: bool) -> Pin {
        Pin { target, edges: Vec::new(), drawn: None, at: RECT::default(), started: Instant::now(), ending: None, stay, level: 0.0, hidden: true }
    }

    pub(super) fn target(&self) -> isize {
        self.target
    }

    /// Let go: fades out from where it is.
    pub(super) fn end(&mut self) {
        if self.ending.is_none() {
            self.ending = Some((Instant::now(), self.level));
        }
    }

    pub(super) fn restart(&mut self, stay: bool) {
        self.started = Instant::now();
        self.ending = None;
        self.stay = stay;
    }

    pub(super) fn top(&self) {
        if !self.hidden {
            for e in &self.edges {
                e.top();
            }
        }
    }

    fn hide(&mut self) {
        for e in &mut self.edges {
            e.hide();
        }
        self.hidden = true;
    }

    /// One frame; false once it's gone.
    pub(super) fn frame(&mut self) -> bool {
        let hwnd = HWND(self.target as _);
        if self.ending.is_none() && !still_on_top(hwnd) {
            self.end();
        }
        let t = self.started.elapsed().as_secs_f32();
        let mut level = if t < 0.35 {
            // Fades in.
            0.6 * ease(t / 0.35)
        } else if self.stay {
            // Breathing softly.
            0.6 + 0.18 * ((t - 0.35) * std::f32::consts::TAU / 2.6).sin()
        } else if t < FLASH {
            0.6
        } else {
            (1.0 - (t - FLASH) / 0.35).max(0.0) * 0.6
        };
        if let Some((at, from)) = self.ending {
            let k = at.elapsed().as_secs_f32() / 0.3;
            level = from * (1.0 - k).max(0.0);
            if k >= 1.0 {
                self.hide();
                return false;
            }
        } else if !self.stay && t >= FLASH + 0.35 {
            self.hide();
            return false;
        }
        self.level = level;
        let Some(r) = frame_of(hwnd) else {
            self.hide();
            return true;
        };
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if self.drawn != Some((w, h)) {
            if self.edges.is_empty() {
                self.edges = (0..4).map(|_| Layer::new()).collect();
            }
            let s = scale();
            for (e, (pm, dx, dy)) in self.edges.iter_mut().zip(render_pin(w, h, s, look().accent)) {
                e.present(&pm, r.left + dx, r.top + dy, level);
                e.offset = (dx, dy);
            }
            self.drawn = Some((w, h));
            self.at = r;
            self.hidden = false;
            return true;
        }
        let moved = r.left != self.at.left || r.top != self.at.top;
        self.at = r;
        for e in &mut self.edges {
            e.fade(r.left + e.offset.0, r.top + e.offset.1, level, moved);
        }
        self.hidden = false;
        true
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        for e in &self.edges {
            unsafe {
                let _ = DestroyWindow(e.hwnd);
            }
        }
    }
}
