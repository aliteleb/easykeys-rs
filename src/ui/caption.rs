//! The title bar's maximize button, as Windows sees it. Telling Windows the
//! button is there (HTMAXBUTTON) is what makes it show Snap Layouts on hover.
//! Clicks on it come as non-client messages, so they're handled here.
//! The window's resize edges are answered here too, so they can leave out the
//! caption buttons: the close button reaches the very corner of the window.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    IsZoomed, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE,
    WM_NCMOUSEMOVE,
};

/// Logical sizes from app.slint: the bar's height and the buttons' width.
const BAR_HEIGHT: f64 = 44.0;
const BUTTON_WIDTH: f64 = 46.0;
/// How far in from the edge the window can be resized.
const BORDER: f64 = 6.0;

/// `board`: the whiteboard's window, whose small buttons are its own (only the
/// edges are answered for it); else the main one.
pub fn install(hwnd: isize, board: bool) {
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as _), Some(proc_), 0xEA51, board as usize);
    }
}

/// Whether a screen point is over the maximize button (second from the right).
fn over_max(h: HWND, lp: LPARAM) -> bool {
    let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
    let mut rc = RECT::default();
    unsafe {
        if !ScreenToClient(h, &mut pt).as_bool() || GetClientRect(h, &mut rc).is_err() {
            return false;
        }
        let scale = GetDpiForWindow(h).max(96) as f64 / 96.0;
        let right = rc.right as f64 - BUTTON_WIDTH * scale;
        let left = right - BUTTON_WIDTH * scale;
        // Right to left: the buttons are mirrored to the left side.
        let x = if crate::i18n::is_arabic() { (rc.right - pt.x) as f64 } else { pt.x as f64 };
        pt.y >= 0 && (pt.y as f64) < BAR_HEIGHT * scale && x >= left && x < right
    }
}

/// The resize edge under a screen point, if any. None over the caption
/// buttons (minimize, maximize, close) and while maximized.
fn edge(h: HWND, lp: LPARAM, board: bool) -> Option<u32> {
    let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
    let mut rc = RECT::default();
    unsafe {
        if IsZoomed(h).as_bool() || !ScreenToClient(h, &mut pt).as_bool() || GetClientRect(h, &mut rc).is_err() {
            return None;
        }
        let scale = GetDpiForWindow(h).max(96) as f64 / 96.0;
        let (x, y) = (pt.x as f64, pt.y as f64);
        let (w, hgt) = (rc.right as f64, rc.bottom as f64);
        let bx = if crate::i18n::is_arabic() { w - x } else { x };
        if !board && bx >= w - 3.0 * BUTTON_WIDTH * scale && y < BAR_HEIGHT * scale {
            return None;
        }
        let b = BORDER * scale;
        let (l, r, t, btm) = (x < b, x >= w - b, y < b, y >= hgt - b);
        Some(match (l, r, t, btm) {
            (true, _, true, _) => HTTOPLEFT,
            (_, true, true, _) => HTTOPRIGHT,
            (true, _, _, true) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            (true, ..) => HTLEFT,
            (_, true, ..) => HTRIGHT,
            (_, _, true, _) => HTTOP,
            (.., true) => HTBOTTOM,
            _ => return None,
        })
    }
}

fn set(hover: bool, pressed: bool) {
    super::with(move |u| {
        let s = u.st();
        s.set_max_hover(hover);
        s.set_max_pressed(pressed);
    });
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, data: usize) -> LRESULT {
    let board = data == 1;
    match msg {
        WM_NCHITTEST if !board && over_max(h, lp) => return LRESULT(HTMAXBUTTON as isize),
        WM_NCHITTEST => {
            if let Some(e) = edge(h, lp, board) {
                return LRESULT(e as isize);
            }
        }
        WM_NCMOUSEMOVE if wp.0 == HTMAXBUTTON as usize => {
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: h, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut t);
            }
            set(true, false);
            return LRESULT(0);
        }
        WM_NCMOUSEMOVE | WM_NCMOUSELEAVE => set(false, false),
        // Handled here so Windows doesn't run its own (invisible) button.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wp.0 == HTMAXBUTTON as usize => {
            set(true, true);
            return LRESULT(0);
        }
        WM_NCLBUTTONUP if wp.0 == HTMAXBUTTON as usize => {
            set(true, false);
            super::with(|u| u.toggle_maximized());
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}
