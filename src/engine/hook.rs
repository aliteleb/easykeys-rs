//! Low-level keyboard and mouse hooks, on their own thread with a message loop
//! so nothing else (UI, profile switching) can slow them down.

use super::{Verdict, engine, input::TAG};
use crate::data::Key;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP,
    LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

pub fn start() {
    std::thread::Builder::new()
        .name("input hooks".into())
        .spawn(|| unsafe {
            let module: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
            let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(module), 0);
            let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(module), 0);
            if kb.is_err() || ms.is_err() {
                crate::log::warn("installing the input hooks failed");
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("hook thread");
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let ours = (info.flags.0 & LLKHF_INJECTED.0) != 0 && info.dwExtraInfo == TAG;
        if !ours {
            let down = (info.flags.0 & LLKHF_UP.0) == 0;
            let _ = wparam;
            if engine().on_input(Key::Kb(info.vkCode as u16), down) == Verdict::Block {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code == HC_ACTION as i32 && msg != WM_MOUSEMOVE {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let ours = (info.flags & LLMHF_INJECTED) != 0 && info.dwExtraInfo == TAG;
        if !ours {
            let hi = (info.mouseData >> 16) as u16;
            let event = match msg {
                WM_LBUTTONDOWN => Some(("LButton", true)),
                WM_LBUTTONUP => Some(("LButton", false)),
                WM_RBUTTONDOWN => Some(("RButton", true)),
                WM_RBUTTONUP => Some(("RButton", false)),
                WM_MBUTTONDOWN => Some(("MButton", true)),
                WM_MBUTTONUP => Some(("MButton", false)),
                WM_XBUTTONDOWN | WM_XBUTTONUP => {
                    let name = if hi == 2 { "XButton2" } else { "XButton1" };
                    Some((name, msg == WM_XBUTTONDOWN))
                }
                WM_MOUSEWHEEL => match (hi as i16).signum() {
                    1 => Some(("WheelUp", true)),
                    -1 => Some(("WheelDown", true)),
                    _ => None,
                },
                WM_MOUSEHWHEEL => match (hi as i16).signum() {
                    1 => Some(("WheelRight", true)),
                    -1 => Some(("WheelLeft", true)),
                    _ => None,
                },
                _ => None,
            };
            // Side buttons that raw input drives per device are left to it.
            if let Some((name, _)) = event
                && name.starts_with("XButton")
            {
                let bit = if name == "XButton1" { 1 } else { 2 };
                if crate::hardware::raw::RAW_BUTTONS.load(std::sync::atomic::Ordering::Relaxed) & bit != 0 && !engine().is_paused() {
                    return LRESULT(1);
                }
            }
            if let Some((name, down)) = event
                && engine().on_input(Key::Mouse(name.to_string()), down) == Verdict::Block
            {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
