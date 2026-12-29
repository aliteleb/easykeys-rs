//! Small always-on-top indicators, as in the C# version: the microphone
//! indicator (with a voice meter), the running/paused indicator, the mute
//! toast and the 1 px screen border while the mic is on.
//!
//! They live on one thread, never take focus, and are drawn with per-pixel
//! alpha (tiny-skia) so edges stay smooth at any DPI. The mic and status
//! badges can be dragged anywhere; the rest is click-through.

mod extra;
pub(crate) mod svg;

use crate::app::app;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, FF_DONTCARE, GetDC, GetMonitorInfoW,
    GetTextExtentPoint32W, HDC, HMONITOR, MONITORINFO, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT, TextOutW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, HTCAPTION, IDC_SIZEALL, LoadCursorW, SetCursor, WM_EXITSIZEMOVE, WM_NCHITTEST, WM_SETCURSOR,
    WINDOW_EX_STYLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_TOPMOST, LWA_ALPHA, MA_NOACTIVATE, MSG,
    PM_REMOVE, PeekMessageW, RegisterClassW, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetLayeredWindowAttributes, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

pub const MIC: &str = "M12,2A3,3 0 0,1 15,5V11A3,3 0 0,1 12,14A3,3 0 0,1 9,11V5A3,3 0 0,1 12,2M19,11C19,14.53 16.39,17.44 13,17.93V21H11V17.93C7.61,17.44 5,14.53 5,11H7A5,5 0 0,0 12,16A5,5 0 0,0 17,11H19Z";
const SHIELD: &str = "M12,1L3,5V11C3,16.55 6.84,21.74 12,23C17.16,21.74 21,16.55 21,11V5L12,1M12,5A3,3 0 0,1 15,8A3,3 0 0,1 12,11A3,3 0 0,1 9,8A3,3 0 0,1 12,5M17.13,17C15.92,18.85 14.11,20.24 12,20.92C9.89,20.24 8.08,18.85 6.87,17C6.53,16.5 6.24,16 6,15.47C6,13.82 8.71,12.47 12,12.47C15.29,12.47 18,13.79 18,15.47C17.76,16 17.47,16.5 17.13,17Z";

const RED: (u8, u8, u8) = (0xFF, 0x55, 0x55);
const GREEN: (u8, u8, u8) = (0x55, 0xFF, 0x55);

enum Cmd {
    /// Settings or pause state changed.
    Refresh,
    Toast(bool),
    Notice(Notice),
    FindMouse,
    /// Show (with an optional auto-hide in ms) or hide the shortcut guide.
    Guide(bool, Option<u64>),
    /// Another window came to the front: stay on top.
    Foreground,
    /// A window was put on top (true, and whether its border stays) or let go.
    TopMost(isize, bool, bool),
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
/// A badge window the user just finished dragging, and where it ended up.
static MOVED: Mutex<Option<(isize, i32, i32)>> = Mutex::new(None);
static LIVE: Mutex<crate::mic::Live> = Mutex::new(crate::mic::Live { muted: true, peak: 0.0 });

fn send(c: Cmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(c);
    }
}

pub fn refresh() {
    send(Cmd::Refresh);
}

pub fn toast(muted: bool) {
    send(Cmd::Toast(muted));
}

/// A notice in the corner of the screen, in InputForge's own look.
#[derive(Clone, Default)]
pub struct Notice {
    pub title: String,
    pub text: String,
    /// A color shown beside it (the color picker's).
    pub color: Option<(u8, u8, u8)>,
    pub warn: bool,
}

pub fn find_mouse() {
    send(Cmd::FindMouse);
}

pub fn guide(show: bool, auto_hide: Option<u64>) {
    send(Cmd::Guide(show, auto_hide));
}

/// Shows `n`; false when the overlays aren't running.
pub fn notice(n: Notice) -> bool {
    if TX.get().is_none() {
        return false;
    }
    send(Cmd::Notice(n));
    true
}

/// The app's colors, for things drawn outside the window.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    pub panel: (u8, u8, u8),
    pub panel3: (u8, u8, u8),
    pub line: (u8, u8, u8),
    pub text: (u8, u8, u8),
    pub muted: (u8, u8, u8),
    pub accent: (u8, u8, u8),
}

const HUB: Look = Look { panel: (0x1c, 0x1d, 0x20), panel3: (0x2c, 0x2d, 0x31), line: (0x30, 0x31, 0x35), text: (0xf2, 0xf3, 0xf5), muted: (0x8b, 0x8d, 0x94), accent: (0x00, 0xb4, 0xff) };

pub(crate) fn look() -> Look {
    let neon = app().store.lock().unwrap().setting_str("UiTheme") == "Neon";
    if neon {
        Look { panel: (0x16, 0x16, 0x16), panel3: (0x28, 0x28, 0x28), line: (0x33, 0x33, 0x33), text: (0xf0, 0xf0, 0xf0), muted: (0x8a, 0x8a, 0x8a), accent: (0x44, 0xd6, 0x2c) }
    } else {
        HUB
    }
}

/// The font for text: Vazirmatn in Arabic (loaded from the program).
pub(crate) fn face() -> &'static str {
    if crate::i18n::is_arabic() { arabic_face() } else { "Segoe UI Variable Text" }
}

/// Vazirmatn, loaded from the program the first time.
pub(crate) fn arabic_face() -> &'static str {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| unsafe {
        let data = include_bytes!("../../assets/fonts/vazirmatn.ttf");
        let mut n = 0u32;
        let _ = windows::Win32::Graphics::Gdi::AddFontMemResourceEx(data.as_ptr() as _, data.len() as u32, None, &mut n);
    });
    "Vazirmatn"
}

/// Shows the glowing border of a window that was just put on top, or fades it.
pub fn top_most(hwnd: isize, on: bool, stay: bool) {
    send(Cmd::TopMost(hwnd, on, stay));
}

pub fn foreground_changed() {
    send(Cmd::Foreground);
}

pub fn start() {
    let (tx, rx) = channel();
    if TX.set(tx).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("overlays".into()).spawn(move || run(rx));
    refresh();
}

#[derive(Clone, Default, PartialEq)]
struct Config {
    mic: bool,
    status: bool,
    toast: bool,
    border: bool,
    position: String,
    /// The mic and status badges can be dragged (off: click-through).
    drag: bool,
    /// Where the badges were dragged to (window top-left), if they were.
    mic_at: Option<(i32, i32)>,
    status_at: Option<(i32, i32)>,
}

pub const MIC_AT: &str = "MicIndicatorAt";
pub const STATUS_AT: &str = "StatusIndicatorAt";

/// A saved "x,y", if it's still on a screen.
fn spot(v: &str) -> Option<(i32, i32)> {
    let (x, y) = v.split_once(',')?;
    let (x, y) = (x.trim().parse().ok()?, y.trim().parse().ok()?);
    let on_screen = unsafe { !MonitorFromPoint(POINT { x: x + 20, y: y + 20 }, MONITOR_DEFAULTTONULL).is_invalid() };
    on_screen.then_some((x, y))
}

fn save_spot(key: &'static str, x: i32, y: i32) {
    let _ = crate::api::edit(|doc| {
        doc["Settings"][key] = serde_json::json!(format!("{x},{y}"));
        Ok(())
    });
}

fn config() -> Config {
    let s = app().store.lock().unwrap();
    Config {
        mic: s.setting_bool("ShowMicOverlay", false),
        status: s.setting_bool("ShowAppStatus", false),
        toast: s.setting_bool("ShowMicToast", true),
        border: s.setting_bool("ShowMicScreenBorder", false),
        position: s.setting_str("IndicatorPosition"),
        drag: s.setting_bool("DragIndicators", false),
        mic_at: spot(&s.setting_str(MIC_AT)),
        status_at: spot(&s.setting_str(STATUS_AT)),
    }
}

// ---------------------------------------------------------------- windows

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // Only the badges get mouse input at all: anywhere on them drags them.
        WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
        WM_SETCURSOR => {
            unsafe {
                if let Ok(c) = LoadCursorW(None, IDC_SIZEALL) {
                    SetCursor(Some(c));
                }
            }
            return LRESULT(1);
        }
        WM_EXITSIZEMOVE => {
            let mut r = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok() {
                *MOVED.lock().unwrap() = Some((hwnd.0 as isize, r.left, r.top));
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn register() {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("InputForgeOverlay"), ..Default::default() };
        RegisterClassW(&wc);
        let border = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: w!("InputForgeBorder"),
            hbrBackground: CreateSolidBrush(COLORREF(0x55 << 16 | 0xFF << 8 | 0x55)),
            ..Default::default()
        };
        RegisterClassW(&border);
        let dim = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("InputForgeDim"), hbrBackground: CreateSolidBrush(COLORREF(0)), ..Default::default() };
        RegisterClassW(&dim);
    }
}

fn create(class: PCWSTR) -> HWND {
    create_ex(class, WS_EX_TRANSPARENT)
}

/// `extra`: WS_EX_TRANSPARENT for click-through, or nothing for a badge that can be dragged.
fn create_ex(class: PCWSTR, extra: WINDOW_EX_STYLE) -> HWND {
    unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | extra | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            GetModuleHandleW(None).ok().map(Into::into),
            None,
        )
        .unwrap_or_default()
    }
}

/// A window drawn from a premultiplied RGBA pixmap.
struct Layer {
    hwnd: HWND,
    shown: bool,
    /// Where it sits from what it follows (used by the always-on-top glow).
    offset: (i32, i32),
}

impl Layer {
    fn new() -> Layer {
        Layer { hwnd: create(w!("InputForgeOverlay")), shown: false, offset: (0, 0) }
    }

    /// Changes only how see-through it is (and where it is), keeping the picture.
    fn fade(&mut self, x: i32, y: i32, opacity: f32, moved: bool) {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
        let pos = POINT { x, y };
        unsafe {
            let _ = UpdateLayeredWindow(self.hwnd, None, moved.then_some(&pos as *const _), None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
    }

    /// Lets the mouse drag this one around, or lets clicks pass through it.
    fn set_movable(&self, on: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW};
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let t = WS_EX_TRANSPARENT.0 as isize;
            let want = if on { ex & !t } else { ex | t };
            if want != ex {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, want);
            }
        }
    }

    fn present(&mut self, pm: &Pixmap, x: i32, y: i32, opacity: f32) {
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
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
            if let Ok(dib) = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
                for (d, s) in dst.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
                let old = SelectObject(mem, dib.into());
                let pos = POINT { x, y };
                let size = SIZE { cx: w, cy: h };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(self.hwnd, Some(screen), Some(&pos), Some(&size), Some(mem), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
                SelectObject(mem, old);
                let _ = DeleteObject(dib.into());
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
    }

    fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    fn top(&self) {
        if self.shown {
            top(self.hwnd);
        }
    }
}

fn top(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn work_area() -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut r as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    r
}

fn scale() -> f32 {
    unsafe { GetDpiForSystem() as f32 / 96.0 }
}

/// Top-left of a `size`-px indicator box at `position`, in stack `slot`.
fn place(position: &str, w: i32, h: i32, slot: i32, s: f32) -> (i32, i32) {
    let wa = work_area();
    let margin = (15.0 * s) as i32;
    let off = slot * (h + (8.0 * s) as i32);
    let (row, col) = position.split_once(' ').unwrap_or(("Top", "Right"));
    let x = match col {
        "Left" => wa.left + margin,
        "Center" => wa.left + (wa.right - wa.left - w) / 2,
        _ => wa.right - w - margin,
    };
    let y = match row {
        "Middle" => wa.top + (wa.bottom - wa.top - h) / 2 + off,
        "Bottom" => wa.bottom - h - margin - off,
        _ => wa.top + margin + off,
    };
    (x, y)
}

// ---------------------------------------------------------------- drawing

pub(crate) fn rgba(c: (u8, u8, u8), a: u8) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, a)
}

pub(crate) fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

pub(crate) fn circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, c: Color) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pm.fill_path(&path, &paint(c), FillRule::Winding, Transform::identity(), None);
    }
}

pub(crate) fn ring(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, width: f32, c: Color) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        let st = Stroke { width, ..Default::default() };
        pm.stroke_path(&path, &paint(c), &st, Transform::identity(), None);
    }
}

pub(crate) fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.5523 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// A soft drop shadow under a shape: stacked, growing, faint copies.
pub(crate) fn shadow(pm: &mut Pixmap, shape: impl Fn(f32) -> Option<tiny_skia::Path>, dy: f32, blur: f32, strength: f32) {
    let steps = 6;
    for i in (1..=steps).rev() {
        let grow = blur * i as f32 / steps as f32;
        if let Some(p) = shape(grow) {
            let a = (strength * 255.0 / steps as f32 * 0.9) as u8;
            pm.fill_path(&p, &paint(Color::from_rgba8(0, 0, 0, a)), FillRule::Winding, Transform::from_translate(0.0, dy), None);
        }
    }
}

pub(crate) fn icon(pm: &mut Pixmap, d: &str, x: f32, y: f32, size: f32, c: Color) {
    if let Some(path) = svg::parse(d) {
        let k = size / 24.0;
        pm.fill_path(&path, &paint(c), FillRule::Winding, Transform::from_row(k, 0.0, 0.0, k, x, y), None);
    }
}

/// White text coverage drawn with GDI (Segoe UI): (width, height, alpha).
fn text_mask(text: &str, px: i32) -> (u32, u32, Vec<u8>) {
    text_mask_in(text, px, 600, "Segoe UI")
}

/// How wide `text` is in this font, in pixels.
pub(crate) fn text_width(text: &str, px: i32, weight: i32, face: &str) -> i32 {
    text_mask_in(text, px, weight, face).0 as i32
}

/// `text` broken into lines no wider than `max` pixels.
pub(crate) fn wrap(text: &str, px: i32, weight: i32, face: &str, max: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if !line.is_empty() && text_width(&next, px, weight, face) > max {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = next;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Whether the first letter (or a direction mark) is Arabic or Hebrew.
pub(crate) fn rtl_first(text: &str) -> bool {
    for c in text.chars() {
        match c {
            '\u{200F}' | '\u{061C}' => return true,
            '\u{200E}' => return false,
            '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' => return true,
            c if c.is_alphabetic() => return false,
            _ => {}
        }
    }
    false
}

/// A font for GDI, `px` pixels high.
pub(crate) fn font(face: &str, weight: i32, px: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    let face_w: Vec<u16> = real_weight(face, weight).encode_utf16().chain(Some(0)).collect();
    unsafe { CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, FF_DONTCARE.0 as u32, PCWSTR(face_w.as_ptr())) }
}

/// Vazirmatn's own heavier letters: asked for a weight, GDI thickens the
/// regular ones instead, and their dots run together.
fn real_weight(face: &str, weight: i32) -> &str {
    static NAMED: OnceLock<bool> = OnceLock::new();
    let name = match weight {
        _ if face != "Vazirmatn" => return face,
        ..=450 => return face,
        ..=550 => "Vazirmatn Medium",
        ..=650 => "Vazirmatn SemiBold",
        ..=750 => "Vazirmatn Bold",
        _ => "Vazirmatn ExtraBold",
    };
    // An older Windows may not know a font's weights by name.
    let named = NAMED.get_or_init(|| unsafe {
        use windows::Win32::Graphics::Gdi::GetTextFaceW;
        let wide: Vec<u16> = "Vazirmatn SemiBold".encode_utf16().chain(Some(0)).collect();
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(-20, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, FF_DONTCARE.0 as u32, PCWSTR(wide.as_ptr()));
        let old = SelectObject(dc, font.into());
        let mut got = [0u16; 64];
        let n = GetTextFaceW(dc, Some(&mut got)) as usize;
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        got[..n.min(64)].starts_with(&wide[..wide.len() - 1])
    });
    if *named { name } else { face }
}

/// Text coverage in a given font and weight: (width, height, alpha).
pub(crate) fn text_mask_in(text: &str, px: i32, weight: i32, face: &str) -> (u32, u32, Vec<u8>) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        ReleaseDC(None, screen);
        let font = font(face, weight, px);
        let old_font = SelectObject(dc, font.into());
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
        let (w, h) = (size.cx.max(1) as u32 + 2, size.cy.max(1) as u32);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut out = vec![0u8; (w * h) as usize];
        if let Ok(dib) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, dib.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            // Arabic first: read right to left, so English words inside it land in place.
            if rtl_first(text) {
                use windows::Win32::Graphics::Gdi::{SetTextAlign, TA_RTLREADING};
                SetTextAlign(dc, TA_RTLREADING);
            }
            let _ = TextOutW(dc, 1, 0, &wide);
            let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            for (i, p) in px.chunks_exact(4).enumerate() {
                out[i] = p[1];
            }
            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
        }
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        (w, h, out)
    }
}

/// Draws text coverage in a color.
pub(crate) fn blit_text_color(pm: &mut Pixmap, mask: &(u32, u32, Vec<u8>), x: i32, y: i32, c: (u8, u8, u8)) {
    let (w, h, cov) = mask;
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let data = pm.data_mut();
    for ty in 0..*h as i32 {
        for tx in 0..*w as i32 {
            let (px, py) = (x + tx, y + ty);
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let a = cov[(ty * *w as i32 + tx) as usize] as u32;
            if a == 0 {
                continue;
            }
            let i = ((py * pw + px) * 4) as usize;
            let src = [c.0 as u32 * a / 255, c.1 as u32 * a / 255, c.2 as u32 * a / 255, a];
            for k in 0..4 {
                let d = data[i + k] as u32;
                data[i + k] = (src[k] + d * (255 - a) / 255).min(255) as u8;
            }
        }
    }
}

fn blit_text(pm: &mut Pixmap, mask: &(u32, u32, Vec<u8>), x: i32, y: i32) {
    let (w, h, cov) = mask;
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let data = pm.data_mut();
    for ty in 0..*h as i32 {
        for tx in 0..*w as i32 {
            let (px, py) = (x + tx, y + ty);
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let a = cov[(ty * *w as i32 + tx) as usize] as u32;
            if a == 0 {
                continue;
            }
            let i = ((py * pw + px) * 4) as usize;
            for c in 0..4 {
                let d = data[i + c] as u32;
                data[i + c] = (a + d * (255 - a) / 255).min(255) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------- indicators

struct MicIndicator {
    layer: Layer,
    display: f32,
}

impl MicIndicator {
    fn draw(&mut self, live: crate::mic::Live, position: &str, at: Option<(i32, i32)>) {
        let s = scale();
        let Some((pm, pad)) = self.render(live, s) else { return };
        let size = 44.0 * s;
        let (x, y) = at.unwrap_or_else(|| {
            let (x, y) = place(position, size as i32, size as i32, 0, s);
            (x - pad as i32, y - pad as i32)
        });
        self.layer.present(&pm, x, y, 1.0);
    }

    fn render(&mut self, live: crate::mic::Live, s: f32) -> Option<(Pixmap, f32)> {
        let n = if live.muted { 0.0 } else { ((live.peak - 0.004).max(0.0) * 6.0).sqrt().min(1.0) };
        self.display = if n > self.display { n } else { self.display * 0.72 + n * 0.28 };

        let size = 44.0 * s;
        let pad = (16.0 * s).ceil();
        let dim = (size + pad * 2.0).ceil() as u32;
        let mut pm = Pixmap::new(dim, dim)?;
        let c = pad + size / 2.0;
        // While talking: a green glow around the badge that follows the voice.
        let g = if live.muted { 0.0 } else { self.display };
        if g > 0.01 {
            let reach = (4.0 + 11.0 * g) * s;
            let steps = 10;
            for i in (1..=steps).rev() {
                let k = i as f32 / steps as f32;
                let a = (g.min(1.0) * 46.0 * (1.0 - k * 0.85)) as u8;
                circle(&mut pm, c, c, size / 2.0 + reach * k, rgba(GREEN, a));
            }
        } else {
            shadow(&mut pm, |g| PathBuilder::from_circle(c, c, size / 2.0 + g * 0.5), 1.0 * s, 8.0 * s, 0.35);
        }
        circle(&mut pm, c, c, size / 2.0, Color::from_rgba8(0x1a, 0x1a, 0x2e, 0xCC));
        let (col, border) = if live.muted { (RED, rgba(RED, 0x88)) } else { (GREEN, rgba(GREEN, (0x88 as f32 + g * 0x77 as f32) as u8)) };
        ring(&mut pm, c, c, size / 2.0 - s, (2.0 + g * 1.5) * s, border);
        let isz = 16.0 * s;
        icon(&mut pm, MIC, c - isz / 2.0, c - isz / 2.0, isz, rgba(col, 0xFF));
        if live.muted {
            let mut pb = PathBuilder::new();
            pb.move_to(c - 10.0 * s, c - 10.0 * s);
            pb.line_to(c + 10.0 * s, c + 10.0 * s);
            if let Some(p) = pb.finish() {
                let st = Stroke { width: 2.5 * s, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
                pm.stroke_path(&p, &paint(rgba(RED, 0xFF)), &st, Transform::identity(), None);
            }
        }
        Some((pm, pad))
    }
}

fn draw_status(layer: &mut Layer, paused: bool, position: &str, at: Option<(i32, i32)>) {
    let s = scale();
    let Some((pm, pad)) = render_status(paused, s) else { return };
    let size = 36.0 * s;
    let (x, y) = at.unwrap_or_else(|| {
        let (x, y) = place(position, size as i32, size as i32, 1, s);
        (x - pad as i32, y - pad as i32)
    });
    layer.present(&pm, x, y, 1.0);
}

fn render_status(paused: bool, s: f32) -> Option<(Pixmap, f32)> {
    let size = 36.0 * s;
    let pad = (8.0 * s).ceil();
    let dim = (size + pad * 2.0).ceil() as u32;
    let mut pm = Pixmap::new(dim, dim)?;
    let c = pad + size / 2.0;
    shadow(&mut pm, |g| PathBuilder::from_circle(c, c, size / 2.0 + g * 0.5), 1.0 * s, 8.0 * s, 0.35);
    circle(&mut pm, c, c, size / 2.0, Color::from_rgba8(0x1a, 0x1a, 0x2e, 0xAA));
    let col = if paused { RED } else { GREEN };
    ring(&mut pm, c, c, size / 2.0 - s, 2.0 * s, rgba(col, 0x88));
    let isz = 16.0 * s;
    icon(&mut pm, SHIELD, c - isz / 2.0, c - isz / 2.0, isz, rgba(col, 0xFF));
    Some((pm, pad))
}

struct Toast {
    layer: Layer,
    started: Instant,
    pm: Option<Pixmap>,
    pad: i32,
}

impl Toast {
    fn begin(&mut self, muted: bool) {
        let s = scale();
        let text = if muted { "Mic Muted" } else { "Mic Active" };
        let mask = text_mask(text, (14.0 * s).round() as i32);
        let isz = 18.0 * s;
        let content_w = isz + 10.0 * s + mask.0 as f32;
        let w = (content_w + 32.0 * s).max(180.0 * s);
        let h = (isz.max(mask.1 as f32) + 20.0 * s).ceil();
        let pad = (14.0 * s).ceil();
        let Some(mut pm) = Pixmap::new((w + pad * 2.0).ceil() as u32, (h + pad * 2.0).ceil() as u32) else { return };
        shadow(&mut pm, |g| rounded(pad - g * 0.5, pad - g * 0.5, w + g, h + g, 10.0 * s + g * 0.5), 2.0 * s, 15.0 * s, 0.45);
        if let Some(p) = rounded(pad, pad, w, h, 10.0 * s) {
            pm.fill_path(&p, &paint(Color::from_rgba8(0x1a, 0x1a, 0x2e, 0xDD)), FillRule::Winding, Transform::identity(), None);
        }
        if let Some(p) = rounded(pad + 0.5 * s, pad + 0.5 * s, w - s, h - s, 10.0 * s) {
            let st = Stroke { width: 1.0 * s, ..Default::default() };
            pm.stroke_path(&p, &paint(Color::from_rgba8(0x55, 0x55, 0xaa, 0xff)), &st, Transform::identity(), None);
        }
        let x0 = pad + (w - content_w) / 2.0;
        icon(&mut pm, MIC, x0, pad + (h - isz) / 2.0, isz, rgba(if muted { RED } else { GREEN }, 0xFF));
        blit_text(&mut pm, &mask, (x0 + isz + 10.0 * s) as i32, (pad + (h - mask.1 as f32) / 2.0) as i32);
        self.pm = Some(pm);
        self.pad = pad as i32;
        self.started = Instant::now();
    }

    /// One frame; false when finished.
    fn frame(&mut self) -> bool {
        let Some(pm) = &self.pm else { return false };
        let s = scale();
        let t = self.started.elapsed().as_millis() as f32;
        let (opacity, dx) = if t < 200.0 {
            let k = t / 200.0;
            ((t / 150.0).min(1.0), -30.0 * (1.0 - k) * (1.0 - k))
        } else if t < 800.0 {
            (1.0, 0.0)
        } else if t < 1000.0 {
            let k = (t - 800.0) / 200.0;
            (1.0 - k, 30.0 * k * k)
        } else {
            self.layer.hide();
            self.pm = None;
            return false;
        };
        let wa = work_area();
        let inner_w = pm.width() as i32 - self.pad * 2;
        let x = wa.right - inner_w - (20.0 * s) as i32 + (dx * s) as i32 - self.pad;
        let y = wa.top + (20.0 * s) as i32 - self.pad;
        self.layer.present(pm, x, y, opacity);
        true
    }
}

pub(crate) const KEYBOARD: &str = "M19,10H17V8H19M19,13H17V11H19M16,10H14V8H16M16,13H14V11H16M16,17H8V15H16M7,10H5V8H7M7,13H5V11H7M8,11H10V13H8M8,8H10V10H8M11,11H13V13H11M11,8H13V10H11M20,5H4C2.89,5 2,5.89 2,7V17A2,2 0 0,0 4,19H20A2,2 0 0,0 22,17V7C22,5.89 21.1,5 20,5Z";
const WARN: &str = "M13,14H11V10H13M13,18H11V16H13M1,21H23L12,2L1,21Z";
const CHECK: &str = "M21,7L9,19L3.5,13.5L4.91,12.09L9,16.17L19.59,5.59L21,7Z";

/// Notices (`notice()`), stacked in the bottom corner, newest at the bottom.
struct Notices {
    shown: Vec<(Layer, Pixmap, Instant, f32)>,
}

impl Notices {
    fn render(n: &Notice, s: f32, look: Look) -> Option<Pixmap> {
        let face = face();
        let rtl = crate::i18n::is_arabic();
        let w = (340.0 * s).round();
        let pad = (18.0 * s).ceil();
        let tile = 40.0 * s;
        let inner = 16.0 * s;
        let text_w = (w - inner * 3.0 - tile) as i32;
        let title_px = (14.5 * s).round() as i32;
        let body_px = (12.5 * s).round() as i32;
        let title = text_mask_in(&n.title, title_px, 650, face);
        let lines: Vec<_> = wrap(&n.text, body_px, 400, face, text_w).into_iter().take(5).map(|l| text_mask_in(&l, body_px, 400, face)).collect();
        let line_h = body_px as f32 * 1.45;
        let text_h = title.1 as f32 + if lines.is_empty() { 0.0 } else { 3.0 * s + line_h * lines.len() as f32 };
        let h = (text_h.max(tile) + inner * 2.0).ceil();
        let mut pm = Pixmap::new((w + pad * 2.0) as u32, (h + pad * 2.0) as u32)?;
        let r = 14.0 * s;
        shadow(&mut pm, |g| rounded(pad - g * 0.5, pad - g * 0.5, w + g, h + g, r + g * 0.5), 3.0 * s, 16.0 * s, 0.5);
        if let Some(p) = rounded(pad, pad, w, h, r) {
            pm.fill_path(&p, &paint(rgba(look.panel, 0xF7)), FillRule::Winding, Transform::identity(), None);
        }
        if let Some(p) = rounded(pad + 0.5, pad + 0.5, w - 1.0, h - 1.0, r) {
            let st = Stroke { width: 1.0 * s, ..Default::default() };
            pm.stroke_path(&p, &paint(rgba(look.line, 0xFF)), &st, Transform::identity(), None);
        }
        let accent = if n.warn { (0xf6, 0xb9, 0x3b) } else { look.accent };
        // The tile: the color, or the app's sign.
        let tx = if rtl { pad + w - inner - tile } else { pad + inner };
        let ty = pad + inner;
        if let Some(c) = n.color {
            if let Some(p) = rounded(tx, ty, tile, tile, 11.0 * s) {
                pm.fill_path(&p, &paint(rgba(c, 0xFF)), FillRule::Winding, Transform::identity(), None);
                let st = Stroke { width: 1.0 * s, ..Default::default() };
                pm.stroke_path(&p, &paint(Color::from_rgba8(255, 255, 255, 0x40)), &st, Transform::identity(), None);
            }
            let light = c.0 as u32 * 3 + c.1 as u32 * 6 + c.2 as u32 > 1400;
            let isz = 20.0 * s;
            icon(&mut pm, CHECK, tx + (tile - isz) / 2.0, ty + (tile - isz) / 2.0, isz, if light { Color::from_rgba8(0, 0, 0, 0xB0) } else { Color::from_rgba8(255, 255, 255, 0xE0) });
        } else {
            if let Some(p) = rounded(tx, ty, tile, tile, 11.0 * s) {
                pm.fill_path(&p, &paint(rgba(accent, 0x2A)), FillRule::Winding, Transform::identity(), None);
            }
            let isz = 21.0 * s;
            icon(&mut pm, if n.warn { WARN } else { KEYBOARD }, tx + (tile - isz) / 2.0, ty + (tile - isz) / 2.0, isz, rgba(accent, 0xFF));
        }
        // The words.
        let left = if rtl { pad + inner } else { tx + tile + inner };
        let right = left + text_w as f32;
        let place_x = |mw: u32| if rtl { (right - mw as f32) as i32 } else { left as i32 };
        let mut y = pad + inner + ((tile - text_h).max(0.0)) / 2.0;
        blit_text_color(&mut pm, &title, place_x(title.0), y as i32, look.text);
        y += title.1 as f32 + 3.0 * s;
        for l in &lines {
            blit_text_color(&mut pm, l, place_x(l.0), (y + (line_h - l.1 as f32) / 2.0) as i32, look.muted);
            y += line_h;
        }
        Some(pm)
    }

    fn add(&mut self, n: &Notice) {
        let s = scale();
        if let Some(pm) = Self::render(n, s, look()) {
            let stay = if n.warn { 9000.0 } else if n.text.chars().count() > 60 { 5000.0 } else { 2600.0 };
            let layer = Layer::new();
            // Not in the video, when the screen is being recorded.
            if crate::recorder::sees_screen() {
                use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
                unsafe {
                    let _ = SetWindowDisplayAffinity(layer.hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
            }
            self.shown.push((layer, pm, Instant::now(), stay));
            while self.shown.len() > 3 {
                let (mut l, ..) = self.shown.remove(0);
                l.hide();
                unsafe {
                    let _ = DestroyWindow(l.hwnd);
                }
            }
        }
    }

    /// One frame; false when none is left.
    fn frame(&mut self) -> bool {
        let s = scale();
        let wa = work_area();
        let gap = 14.0 * s;
        let rtl = crate::i18n::is_arabic();
        // From the bottom up, newest lowest.
        let mut bottom = wa.bottom as f32 - gap;
        let mut keep = Vec::new();
        for (mut layer, pm, start, stay) in self.shown.drain(..).rev() {
            let t = start.elapsed().as_millis() as f32;
            if t > stay + 260.0 {
                layer.hide();
                unsafe {
                    let _ = DestroyWindow(layer.hwnd);
                }
                continue;
            }
            let pad = 18.0 * s;
            let (w, h) = (pm.width() as f32, pm.height() as f32);
            let ease = |k: f32| 1.0 - (1.0 - k.clamp(0.0, 1.0)).powi(3);
            let (opacity, dy) = if t < 260.0 {
                (ease(t / 200.0), 24.0 * s * (1.0 - ease(t / 260.0)))
            } else if t > stay {
                let k = (t - stay) / 260.0;
                (1.0 - k, 10.0 * s * k)
            } else {
                (1.0, 0.0)
            };
            let x = if rtl { wa.left as f32 + gap - pad } else { wa.right as f32 - gap - w + pad };
            let y = bottom - h + pad + dy;
            layer.present(&pm, x as i32, y as i32, opacity);
            bottom -= h - pad * 2.0 + 10.0 * s;
            keep.push((layer, pm, start, stay));
        }
        keep.reverse();
        self.shown = keep;
        !self.shown.is_empty()
    }
}

/// 1 px edges around every monitor.
struct Border {
    edges: Vec<HWND>,
    monitors: Vec<RECT>,
    shown: bool,
    display: f32,
}

pub(crate) fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> windows::core::BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<RECT>) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
            v.push(mi.rcMonitor);
        }
        true.into()
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

impl Border {
    fn ensure(&mut self) {
        let now = monitors();
        if now == self.monitors && !self.edges.is_empty() {
            return;
        }
        self.clear();
        for r in &now {
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            for (x, y, ew, eh) in [(r.left, r.top, w, 1), (r.left, r.bottom - 1, w, 1), (r.left, r.top, 1, h), (r.right - 1, r.top, 1, h)] {
                let hwnd = create(w!("InputForgeBorder"));
                unsafe {
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, ew, eh, SWP_NOACTIVATE);
                }
                self.edges.push(hwnd);
            }
        }
        self.monitors = now;
        self.shown = false;
    }

    fn update(&mut self, on: bool, live: crate::mic::Live) {
        if !on || live.muted {
            if self.shown {
                for h in &self.edges {
                    unsafe {
                        let _ = ShowWindow(*h, SW_HIDE);
                    }
                }
                self.shown = false;
            }
            self.display = 0.0;
            return;
        }
        self.ensure();
        let level = ((live.peak - 0.004).max(0.0) * 6.0).sqrt().min(1.0);
        self.display = if level > self.display { level } else { self.display * 0.78 + level * 0.22 };
        let alpha = ((0.2 + self.display * 0.65) * 255.0) as u8;
        for h in &self.edges {
            unsafe {
                let _ = SetLayeredWindowAttributes(*h, COLORREF(0), alpha, LWA_ALPHA);
                if !self.shown {
                    let _ = ShowWindow(*h, SW_SHOWNOACTIVATE);
                }
            }
        }
        self.shown = true;
    }

    fn top(&self) {
        if self.shown {
            for h in &self.edges {
                top(*h);
            }
        }
    }

    fn clear(&mut self) {
        for h in self.edges.drain(..) {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        self.shown = false;
    }
}

// ---------------------------------------------------------------- loop

fn run(rx: Receiver<Cmd>) {
    register();
    let mut cfg = Config::default();
    let mut mic = MicIndicator { layer: Layer::new(), display: 0.0 };
    let mut status = Layer::new();
    let mut toast = Toast { layer: Layer::new(), started: Instant::now(), pm: None, pad: 0 };
    let mut notices = Notices { shown: Vec::new() };
    let mut noticing = false;
    let mut spot = extra::Spot::new();
    let mut guide = extra::Guide::new();
    let mut spotting = false;
    let mut guiding = false;
    let mut border = Border { edges: Vec::new(), monitors: Vec::new(), shown: false, display: 0.0 };
    let mut last_status: Option<(bool, String)> = None;
    let mut watchdog = Instant::now();
    let mut animating = false;
    let mut listening = false;
    let mut pins: Vec<extra::Pin> = Vec::new();

    loop {
        let wait = if spotting { 1 } else if animating || noticing || guiding || !pins.is_empty() { 16 } else if cfg.mic || (cfg.border && border.shown) || listening { 33 } else { 500 };
        let first = rx.recv_timeout(Duration::from_millis(wait));
        let mut cmds: Vec<Cmd> = Vec::new();
        match first {
            Ok(c) => cmds.push(c),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(_) => {}
        }
        cmds.extend(rx.try_iter());
        for c in cmds {
            match c {
                Cmd::Refresh => {
                    cfg = config();
                    last_status = None;
                    mic.layer.set_movable(cfg.drag);
                    status.set_movable(cfg.drag);
                    let want = cfg.mic || cfg.border;
                    if want && !listening {
                        crate::mic::listen("overlay", |l| *LIVE.lock().unwrap() = l);
                    } else if !want && listening {
                        crate::mic::unlisten("overlay");
                    }
                    listening = want;
                    if !cfg.mic {
                        mic.layer.hide();
                    }
                    if !cfg.status {
                        status.hide();
                    }
                }
                Cmd::Toast(muted) => {
                    if cfg.toast {
                        toast.begin(muted);
                        animating = true;
                    }
                }
                Cmd::FindMouse => {
                    spot.begin();
                    spotting = true;
                }
                Cmd::Guide(true, auto) => {
                    guide.show(auto);
                    guiding = true;
                }
                Cmd::Guide(false, _) => guide.hide(),
                Cmd::Notice(n) => {
                    notices.add(&n);
                    noticing = true;
                }
                Cmd::TopMost(h, on, stay) => {
                    let had = pins.iter_mut().find(|p| p.target() == h);
                    match (had, on) {
                        (Some(p), true) => p.restart(stay),
                        (Some(p), false) => p.end(),
                        (None, true) => pins.push(extra::Pin::new(h, stay)),
                        (None, false) => {}
                    }
                }
                Cmd::Foreground => {
                    mic.layer.top();
                    status.top();
                    border.top();
                    for p in &pins {
                        p.top();
                    }
                }
            }
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // A badge was dragged: it stays there (until a spot is picked in Settings).
        if let Some((h, x, y)) = MOVED.lock().unwrap().take() {
            if h == mic.layer.hwnd.0 as isize {
                cfg.mic_at = Some((x, y));
                save_spot(MIC_AT, x, y);
            } else if h == status.hwnd.0 as isize {
                cfg.status_at = Some((x, y));
                last_status = None;
                save_spot(STATUS_AT, x, y);
            }
        }
        let live = *LIVE.lock().unwrap();
        let position = if cfg.position.is_empty() { "Top Right".to_string() } else { cfg.position.clone() };
        if cfg.mic {
            mic.draw(live, &position, cfg.mic_at);
        }
        if cfg.status {
            let paused = crate::engine::engine().is_paused();
            if last_status.as_ref() != Some(&(paused, position.clone())) {
                draw_status(&mut status, paused, &position, cfg.status_at);
                last_status = Some((paused, position.clone()));
            }
        }
        border.update(cfg.border && listening, live);
        if animating {
            animating = toast.frame();
        }
        if noticing {
            noticing = notices.frame();
        }
        if spotting {
            spotting = spot.frame();
            // In step with the screen's refresh, so it moves smoothly.
            unsafe {
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
        }
        if guiding {
            guiding = guide.frame();
        }
        pins.retain_mut(|p| p.frame());
        if watchdog.elapsed() >= Duration::from_secs(5) {
            watchdog = Instant::now();
            mic.layer.top();
            status.top();
            border.top();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the indicators as PNGs (over a mid-grey backdrop) for a look.
    /// `cargo test render_overlays -- --ignored`, output in INPUTFORGE_RENDER_DIR.
    #[test]
    #[ignore]
    fn render_overlays() {
        let dir = std::path::PathBuf::from(std::env::var("INPUTFORGE_RENDER_DIR").unwrap_or_else(|_| ".".into()));
        let save = |name: &str, pm: &Pixmap| {
            let mut bg = Pixmap::new(pm.width(), pm.height()).unwrap();
            bg.fill(Color::from_rgba8(0x3a, 0x45, 0x55, 255));
            bg.draw_pixmap(0, 0, pm.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None);
            let png = crate::sysinfo::encode_png(bg.width(), bg.height(), bg.data());
            std::fs::write(dir.join(name), png).unwrap();
        };
        let s = 3.0;
        let mut m = MicIndicator { layer: Layer { hwnd: HWND::default(), shown: false, offset: (0, 0) }, display: 0.0 };
        save("mic-muted.png", &m.render(crate::mic::Live { muted: true, peak: 0.0 }, s).unwrap().0);
        for p in [0.05, 0.2, 0.4, 0.3, 0.15, 0.35, 0.25] {
            m.render(crate::mic::Live { muted: false, peak: p }, s);
        }
        save("mic-on.png", &m.render(crate::mic::Live { muted: false, peak: 0.3 }, s).unwrap().0);
        save("status-running.png", &render_status(false, s).unwrap().0);
        save("status-paused.png", &render_status(true, s).unwrap().0);
        let mut t = Toast { layer: Layer { hwnd: HWND::default(), shown: false, offset: (0, 0) }, started: Instant::now(), pm: None, pad: 0 };
        t.begin(true);
        save("toast-muted.png", t.pm.as_ref().unwrap());
        t.begin(false);
        save("toast-on.png", t.pm.as_ref().unwrap());
        let n = Notice { title: "Color copied".into(), text: "#163A56".into(), color: Some((0x16, 0x3a, 0x56)), warn: false };
        save("notice-color.png", &Notices::render(&n, 2.0, HUB).unwrap());
        let n = Notice { title: "Game.exe runs as administrator".into(), text: "Windows keeps InputForge out of it, so your keys and macros don't work there. To fix it, turn on Settings › Run as administrator in InputForge.".into(), color: None, warn: true };
        save("notice-warn.png", &Notices::render(&n, 2.0, HUB).unwrap());
        let row = |k: &[&str], t: &str| extra::Row { keys: k.iter().map(|s| s.to_string()).collect(), target: t.into() };
        let secs = vec![
            ("chrome".to_string(), vec![row(&["Forward (X2)"], "Next Tab"), row(&["Back (X1)"], "Previous Tab"), row(&["Right click", "Middle click"], "Chrome Incognito"), row(&["F1"], "Copy")]),
            ("System".to_string(), vec![row(&["Alt", "`"], "Pick Color"), row(&["Back (X1)"], "Mute Mic"), row(&["Ctrl", "Shift", "V"], "Paste Plain Text")]),
        ];
        save("guide.png", &extra::render_guide(1.5, HUB, &secs, "InputForge · chrome").unwrap());
        // The glow around a window on top, put back together over a stand-in window.
        let (w, h) = (520, 300);
        let edges = extra::render_pin(w, h, 1.5, HUB.accent);
        let (o, _) = (24, 0);
        let mut pm = Pixmap::new((w + 2 * o) as u32, (h + 2 * o) as u32).unwrap();
        pm.fill_rect(tiny_skia::Rect::from_xywh(o as f32, o as f32, w as f32, h as f32).unwrap(), &paint(rgba((32, 36, 44), 255)), Transform::identity(), None);
        for (e, dx, dy) in &edges {
            pm.draw_pixmap(o + dx, o + dy, e.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None);
        }
        save("pin.png", &pm);
    }
}
