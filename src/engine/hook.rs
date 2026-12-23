//! Low-level keyboard and mouse hooks, on their own thread with a message loop
//! so nothing else (UI, profile switching) can slow them down.

use super::{Verdict, engine, input::TAG};
use crate::data::Key;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, UnhookWindowsHookEx, WM_APP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP,
    LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

/// The last key the keyboard hook saw, and when (ms since start).
static LAST_VK: AtomicU32 = AtomicU32::new(0);
static LAST_AT: AtomicU64 = AtomicU64::new(0);
static THREAD: AtomicU32 = AtomicU32::new(0);
static REINSTALLED_AT: AtomicU64 = AtomicU64::new(0);
const REINSTALL: u32 = WM_APP + 1;

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Whether the keyboard hook just saw this key go down.
pub fn saw(vk: u16) -> bool {
    LAST_VK.load(Ordering::Relaxed) == vk as u32 && now_ms().saturating_sub(LAST_AT.load(Ordering::Relaxed)) < 500
}

/// Windows silently drops a hook that once answered too slowly. When a key
/// reaches a window without passing the hook, put the hooks back (at most
/// every few seconds).
pub fn missed(vk: u16) {
    let now = now_ms();
    if now.saturating_sub(REINSTALLED_AT.load(Ordering::Relaxed)) < 3000 {
        return;
    }
    REINSTALLED_AT.store(now, Ordering::Relaxed);
    crate::log::warn(&format!("keyboard hook missed key {vk}; installing the hooks again"));
    let t = THREAD.load(Ordering::Relaxed);
    if t != 0 {
        unsafe {
            let _ = PostThreadMessageW(t, REINSTALL, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn start() {
    std::thread::Builder::new()
        .name("input hooks".into())
        .spawn(|| unsafe {
            THREAD.store(GetCurrentThreadId(), Ordering::Relaxed);
            let module: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
            let install = || {
                let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(module), 0);
                let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(module), 0);
                if kb.is_err() || ms.is_err() {
                    crate::log::warn("installing the input hooks failed");
                }
                (kb.ok(), ms.ok())
            };
            let (mut kb, mut ms) = install();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == REINSTALL {
                    for h in [kb.take(), ms.take()].into_iter().flatten() {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    (kb, ms) = install();
                    continue;
                }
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
            if down {
                LAST_VK.store(info.vkCode, Ordering::Relaxed);
                LAST_AT.store(now_ms(), Ordering::Relaxed);
            }
            let _ = wparam;
            // A key a learned mouse button sends: it acts as that button.
            if let Some(blocked) = crate::hardware::key_button(info.vkCode as u16, down) {
                if blocked {
                    return LRESULT(1);
                }
                return unsafe { CallNextHookEx(None, code, wparam, lparam) };
            }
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
            // Over the mixer's icon next to the clock it's the volume.
            if msg == WM_MOUSEWHEEL && crate::ui::wheel_here(info.pt.x, info.pt.y) {
                static TURNED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
                let all = TURNED.load(Ordering::Relaxed) + (hi as i16) as i32;
                TURNED.store(all % 120, Ordering::Relaxed);
                if all / 120 != 0 {
                    crate::mixer::wheel(all / 120);
                }
                return LRESULT(1);
            }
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
            // Side buttons and wheel tilt that raw input drives per device are
            // left to it (it sends them back for mice they weren't learned on).
            if let Some((name, _)) = event {
                let button = match name {
                    "XButton1" => 4,
                    "XButton2" => 5,
                    "WheelLeft" => 6,
                    "WheelRight" => 7,
                    _ => 0,
                };
                let bit = crate::hardware::raw::bit(button);
                if bit != 0 && crate::hardware::raw::RAW_BUTTONS.load(std::sync::atomic::Ordering::Relaxed) & bit != 0 && !engine().is_paused() {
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
