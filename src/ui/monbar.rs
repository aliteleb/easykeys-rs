//! The monitor bar's window, drawn on a thread of its own (tiny-skia, with
//! GDI for the text) in a layered window, as the indicators are. Nothing of
//! it runs on the UI thread: a Slint window there, however idle, cost the
//! main window frames while it scrolled. src/ui/statsbar.rs says what it
//! shows and where; clicks and drags come back to it through `init`'s hooks.

use crate::overlay::{blit_text_color, icon, rgba, text_mask_in};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use tiny_skia::Pixmap;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetMessageW, GetWindowRect, HTCAPTION, HWND_TOPMOST, MA_NOACTIVATE, MSG, PostMessageW, RegisterClassW,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP,
    WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

/// One reading: its icon (24×24 path), its value, its colour.
#[derive(Clone, PartialEq, Debug)]
pub struct Reading {
    pub icon: String,
    pub value: String,
    pub tint: (u8, u8, u8),
    /// 0 fine, 1 high (amber), 2 very high (red).
    pub level: i32,
    /// Network speeds need the room ("12.3 MB/s").
    pub wide: bool,
}

/// What the bar shows and where (physical pixels).
#[derive(Clone, PartialEq, Debug)]
pub struct Look {
    pub readings: Vec<Reading>,
    /// The black behind the text, 0 (none) to 1.
    pub backing: f32,
    pub rtl: bool,
    pub x: i32,
    pub y: i32,
    pub scale: f32,
}

enum Cmd {
    Show(Look),
    Hide,
}

const WAKE: u32 = WM_APP + 7;

static QUEUE: Mutex<Vec<Cmd>> = Mutex::new(Vec::new());
static HWND_: AtomicIsize = AtomicIsize::new(0);
static DRAG: AtomicBool = AtomicBool::new(false);
/// Where it is now: (x, y, width, height), physical pixels; None while hidden.
static RECT_: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

struct Hooks {
    click: Box<dyn Fn() + Send + Sync>,
    moved: Box<dyn Fn(i32, i32) + Send + Sync>,
}
static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Starts its thread. `click`: it was clicked; `moved`: dragged to (x, y).
/// Both run on its thread: they should hand over to the UI thread.
pub fn init(click: impl Fn() + Send + Sync + 'static, moved: impl Fn(i32, i32) + Send + Sync + 'static) {
    if HOOKS.set(Hooks { click: Box::new(click), moved: Box::new(moved) }).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("monitor bar".into()).spawn(run);
}

/// Shows it with these readings, there (redrawn only when something changed).
pub fn show(look: Look) {
    send(Cmd::Show(look));
}

pub fn hide() {
    send(Cmd::Hide);
}

/// Whether the mouse may move it.
pub fn set_draggable(on: bool) {
    DRAG.store(on, Ordering::Relaxed);
}

/// Its window (0 before it exists).
pub fn hwnd() -> isize {
    HWND_.load(Ordering::Relaxed)
}

/// Where it is: (x, y, width, height), physical pixels; None while hidden.
pub fn rect() -> Option<(i32, i32, i32, i32)> {
    *RECT_.lock().unwrap()
}

/// Its size for these readings, logical pixels (as the Slint bar was:
/// 2 px each side, 4 px between, 63 px a reading, 91 for speeds).
pub fn size(readings: &[Reading]) -> (f32, f32) {
    let w: f32 = readings.iter().map(|r| if r.wide { 91.0 } else { 63.0 }).sum();
    (w + readings.len() as f32 * 4.0 + 4.0, BAR_H)
}

pub const BAR_H: f32 = 22.0;

fn send(c: Cmd) {
    let mut q = QUEUE.lock().unwrap();
    // Only the latest look matters.
    q.retain(|old| !matches!((old, &c), (Cmd::Show(_), Cmd::Show(_))));
    q.push(c);
    drop(q);
    let h = hwnd();
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

fn run() {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default().into();
        // The plain arrow over it (no cursor of its own would show "busy").
        let arrow = windows::Win32::UI::WindowsAndMessaging::LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("InputForgeMonitorBar"), hCursor: arrow, ..Default::default() };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            w!("InputForgeMonitorBar"),
            w!("InputForge monitor"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst),
            None,
        ) else {
            crate::log::warn("monitor bar: no window");
            return;
        };
        HWND_.store(hwnd.0 as isize, Ordering::Relaxed);
        // Anything asked before the window existed.
        let _ = PostMessageW(Some(hwnd), WAKE, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

thread_local! {
    static STATE: std::cell::RefCell<State> = std::cell::RefCell::new(State::default());
}

#[derive(Default)]
struct State {
    drawn: Option<Look>,
    shown: bool,
    /// The press, in screen pixels, until it becomes a click or a drag.
    press: Option<POINT>,
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WAKE => {
            let cmds = std::mem::take(&mut *QUEUE.lock().unwrap());
            for c in cmds {
                match c {
                    Cmd::Show(look) => STATE.with(|s| show_now(hwnd, &mut s.borrow_mut(), look)),
                    Cmd::Hide => STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if s.shown {
                            unsafe {
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                            s.shown = false;
                        }
                        *RECT_.lock().unwrap() = None;
                    }),
                }
            }
            return LRESULT(0);
        }
        // It never takes the focus from what's in front.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
                SetCapture(hwnd);
            }
            STATE.with(|s| s.borrow_mut().press = Some(p));
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let start = STATE.with(|s| s.borrow().press);
            if let Some(start) = start {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                if DRAG.load(Ordering::Relaxed) && ((p.x - start.x).abs() > 4 || (p.y - start.y).abs() > 4) {
                    STATE.with(|s| s.borrow_mut().press = None);
                    // Windows moves it from here (until the button is let go).
                    unsafe {
                        let _ = ReleaseCapture();
                        SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
                    }
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let was = STATE.with(|s| s.borrow_mut().press.take());
            unsafe {
                let _ = ReleaseCapture();
            }
            if was.is_some()
                && let Some(h) = HOOKS.get()
            {
                (h.click)();
            }
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            let mut r = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok() {
                *RECT_.lock().unwrap() = Some((r.left, r.top, r.right - r.left, r.bottom - r.top));
                STATE.with(|s| {
                    if let Some(l) = s.borrow_mut().drawn.as_mut() {
                        l.x = r.left;
                        l.y = r.top;
                    }
                });
                if let Some(h) = HOOKS.get() {
                    (h.moved)(r.left, r.top);
                }
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn show_now(hwnd: HWND, s: &mut State, look: Look) {
    if s.shown && s.drawn.as_ref() == Some(&look) {
        return;
    }
    let pm = picture(&look);
    present(hwnd, &pm, look.x, look.y);
    *RECT_.lock().unwrap() = Some((look.x, look.y, pm.width() as i32, pm.height() as i32));
    if !s.shown {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        s.shown = true;
    }
    // Above other always-on-top windows that came since (the taskbar's own).
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    s.drawn = Some(look);
}

/// The bar as a picture (premultiplied RGBA), as the Slint one looked: per
/// reading its icon in its colour and the value in white (amber, red when
/// high) with a dark edge, so it reads on any wallpaper.
pub fn picture(look: &Look) -> Pixmap {
    let k = look.scale;
    let (lw, lh) = size(&look.readings);
    let (w, h) = ((lw * k).round().max(1.0) as u32, (lh * k).round().max(1.0) as u32);
    let mut pm = Pixmap::new(w, h).unwrap_or_else(|| Pixmap::new(1, 1).unwrap());
    // Barely there where nothing is drawn: still catches the mouse (fully
    // clear pixels of a layered window let clicks through).
    let a = (look.backing.clamp(0.0, 1.0) * 255.0).round().max(1.0) as u8;
    pm.fill(rgba((0, 0, 0), a));
    let px = (12.0 * k).round() as i32;
    let mut x = 2.0 * k;
    for r in &look.readings {
        let rw = if r.wide { 91.0 } else { 63.0 } * k;
        let text_w = if r.wide { 60.0 } else { 32.0 } * k;
        let icon_s = 14.0 * k;
        // Left to right: pad, icon, gap, text, pad. Right to left, the whole
        // bar is mirrored (a box at a..a+n goes to W-a-n..W-a), the text
        // set against its box's right side.
        let mirror = |a: f32, n: f32| if look.rtl { w as f32 - a - n } else { a };
        let icon_x = mirror(x + 6.0 * k, icon_s);
        let text_x = mirror(x + 6.0 * k + icon_s + 5.0 * k, text_w);
        icon(&mut pm, &r.icon, icon_x, (h as f32 - icon_s) / 2.0, icon_s, rgba(r.tint, 255));
        let mask = text_mask_in(&r.value, px, 600, "Segoe UI Variable Text");
        let ty = ((h as i32 - mask.1 as i32) / 2).max(0);
        let tx = if look.rtl { (text_x + text_w) as i32 - mask.0 as i32 } else { text_x as i32 };
        let edge = outline(&mask, (2.0 * k).round().max(1.0) as i32);
        blit_alpha(&mut pm, &edge, tx - (2.0 * k).round().max(1.0) as i32, ty - (2.0 * k).round().max(1.0) as i32, 0xb0);
        let color = match r.level {
            2 => (0xff, 0x7a, 0x87),
            1 => (0xff, 0xc9, 0x5c),
            _ => (0xf4, 0xf5, 0xf7),
        };
        blit_text_color(&mut pm, &mask, tx, ty, color);
        x += rw + 4.0 * k;
    }
    pm
}

/// The text's coverage grown by `r` pixels all round (its dark edge).
fn outline(mask: &(u32, u32, Vec<u8>), r: i32) -> (u32, u32, Vec<u8>) {
    let (w, h, cov) = mask;
    let (w, h) = (*w as i32, *h as i32);
    let (ow, oh) = (w + 2 * r, h + 2 * r);
    let mut out = vec![0u8; (ow * oh) as usize];
    for y in 0..h {
        for x in 0..w {
            let a = cov[(y * w + x) as usize];
            if a == 0 {
                continue;
            }
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dy * dy > r * r + r {
                        continue;
                    }
                    let i = ((y + r + dy) * ow + (x + r + dx)) as usize;
                    out[i] = out[i].max(a);
                }
            }
        }
    }
    (ow as u32, oh as u32, out)
}

/// Black at `alpha` × the coverage, over what's there.
fn blit_alpha(pm: &mut Pixmap, mask: &(u32, u32, Vec<u8>), x: i32, y: i32, alpha: u8) {
    let (w, h, cov) = mask;
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    for ty in 0..*h as i32 {
        for tx in 0..*w as i32 {
            let (px, py) = (x + tx, y + ty);
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let a = cov[(ty * *w as i32 + tx) as usize] as u32 * alpha as u32 / 255;
            if a == 0 {
                continue;
            }
            let i = ((py * pw + px) * 4) as usize;
            for c in 0..3 {
                data[i + c] = (data[i + c] as u32 * (255 - a) / 255) as u8;
            }
            data[i + 3] = (a + data[i + 3] as u32 * (255 - a) / 255).min(255) as u8;
        }
    }
}

fn present(hwnd: HWND, pm: &Pixmap, x: i32, y: i32) {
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
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(hwnd, Some(screen), Some(&pos), Some(&size), Some(mem), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}
