//! A pen's pressure and its eraser end, read from Windows' pointer messages
//! (the UI toolkit only sees a mouse). The window is subclassed; messages go
//! on as before. Files dropped on the window come here too.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::Pointer::{GetPointerPenInfo, GetPointerType, POINTER_PEN_INFO};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW, PT_PEN, WM_COPYDATA, WM_DROPFILES, WM_POINTERDOWN, WM_POINTERLEAVE, WM_POINTERUP, WM_POINTERUPDATE};

/// Pressure 0..1 as f32 bits.
static PRESSURE: AtomicU32 = AtomicU32::new(0x3f00_0000);
static PEN: AtomicBool = AtomicBool::new(false);
static ERASER: AtomicBool = AtomicBool::new(false);

/// What a drop's file names come in (no name in the headers).
const WM_COPYGLOBALDATA: u32 = 0x0049;
const PEN_FLAG_ERASER: u32 = 0x4;
const PEN_FLAG_INVERTED: u32 = 0x2;
const PEN_MASK_PRESSURE: u32 = 0x1;

pub fn install(hwnd: isize) {
    unsafe {
        let h = HWND(hwnd as _);
        let _ = SetWindowSubclass(h, Some(proc_), 0x9E7, 0);
        take_drops(h);
    }
}

/// Files can be dropped on the window, the old way (WM_DROPFILES): InputForge
/// often runs as administrator, and only so can Explorer still give it files.
pub fn take_drops(h: HWND) {
    unsafe {
        let _ = windows::Win32::System::Ole::RevokeDragDrop(h);
        for m in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
            let _ = ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, None);
        }
        windows::Win32::UI::Shell::DragAcceptFiles(h, true);
    }
}

/// What a WM_DROPFILES brought, and where on the window.
pub fn dropped(wp: WPARAM) -> (Vec<std::path::PathBuf>, windows::Win32::Foundation::POINT) {
    use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, DragQueryPoint, HDROP};
    let drop = HDROP(wp.0 as _);
    let mut paths = Vec::new();
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let n = DragQueryFileW(drop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(drop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(drop, i, Some(&mut buf));
            paths.push(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len])));
        }
        let _ = DragQueryPoint(drop, &mut pt);
        DragFinish(drop);
    }
    (paths, pt)
}

/// The pen is on the screen (the last pointer was a pen).
pub fn is_pen() -> bool {
    PEN.load(Ordering::Relaxed)
}

/// Its pressure, 0..1 (0.5 when unknown).
pub fn pressure() -> f32 {
    f32::from_bits(PRESSURE.load(Ordering::Relaxed))
}

/// The eraser end (or button) is used.
pub fn eraser() -> bool {
    ERASER.load(Ordering::Relaxed)
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
            let id = (wp.0 & 0xFFFF) as u32;
            let mut kind = Default::default();
            if unsafe { GetPointerType(id, &mut kind) }.is_ok() {
                if kind == PT_PEN {
                    let mut info = POINTER_PEN_INFO::default();
                    if unsafe { GetPointerPenInfo(id, &mut info) }.is_ok() {
                        PEN.store(true, Ordering::Relaxed);
                        let p = if info.penMask & PEN_MASK_PRESSURE != 0 { info.pressure as f32 / 1024.0 } else { 0.5 };
                        PRESSURE.store(p.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                        ERASER.store(info.penFlags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED) != 0, Ordering::Relaxed);
                    }
                } else {
                    PEN.store(false, Ordering::Relaxed);
                    ERASER.store(false, Ordering::Relaxed);
                    PRESSURE.store(0.5f32.to_bits(), Ordering::Relaxed);
                }
            }
        }
        WM_POINTERLEAVE => ERASER.store(false, Ordering::Relaxed),
        WM_DROPFILES => {
            let (paths, pt) = dropped(wp);
            crate::ui::board::files_dropped(paths, pt.x as f32, pt.y as f32);
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}
