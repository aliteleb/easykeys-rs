//! Low-level keyboard and mouse hooks, on their own thread with a message loop
//! so nothing else (UI, profile switching) can slow them down.

use super::{Verdict, engine, input::TAG};
use crate::data::Key;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::UI::WindowsAndMessaging::{HHOOK, KillTimer, PostThreadMessageW, SetTimer, UnhookWindowsHookEx, WM_APP, WM_TIMER};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP,
    LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

/// When the last key press the keyboard hook saw was made, on Windows' clock
/// (the one its messages have too).
static LAST_AT: AtomicU32 = AtomicU32::new(0);
/// Keys (and mouse buttons, by their key codes) that InputForge itself let go
/// of last. A macro may do that with a key that's still held, such as Ctrl
/// after a Ctrl+C of its own: Windows calls it up then, but it isn't.
static WE_LET_GO: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static THREAD: AtomicU32 = AtomicU32::new(0);
static REINSTALLED_AT: AtomicU64 = AtomicU64::new(0);
const REINSTALL: u32 = WM_APP + 1;

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn note(vk: u32, let_go: bool) {
    let (i, bit) = ((vk as usize >> 6) & 3, 1u64 << (vk & 63));
    if let_go {
        WE_LET_GO[i].fetch_or(bit, Ordering::Relaxed);
    } else if WE_LET_GO[i].load(Ordering::Relaxed) & bit != 0 {
        WE_LET_GO[i].fetch_and(!bit, Ordering::Relaxed);
    }
}

pub fn we_let_go(vk: u16) -> bool {
    WE_LET_GO[(vk as usize >> 6) & 3].load(Ordering::Relaxed) & (1 << (vk & 63)) != 0
}

/// Whether the keyboard hook saw the keys up to this moment. A window may
/// handle a key long after it was pressed (it's busy opening): what counts is
/// when it was pressed, not when it's handled.
pub fn saw(pressed_at: u32) -> bool {
    up_to(LAST_AT.load(Ordering::Relaxed), pressed_at)
}

/// (The clock starts from 0 again every 49 days.)
fn up_to(last: u32, at: u32) -> bool {
    (at.wrapping_sub(last) as i32) < 250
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
            // Windows lets a key through unseen when the hook isn't given the
            // processor in time, however busy the PC is.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            let module: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
            let install = || {
                let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(module), 0);
                let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(module), 0);
                LAST_AT.store(GetTickCount(), Ordering::Relaxed);
                if kb.is_err() || ms.is_err() {
                    crate::log::warn("installing the input hooks failed");
                }
                (kb.ok(), ms.ok())
            };
            let (mut kb, mut ms) = install();
            // The ones before, until they're let go of.
            let mut old: Vec<HHOOK> = Vec::new();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == REINSTALL {
                    // The new ones first, and the old ones a moment longer: a
                    // key on its way to a hook that goes is never seen. (Both
                    // seeing one is harmless: the second time it's a repeat.)
                    old.extend([kb.take(), ms.take()].into_iter().flatten());
                    (kb, ms) = install();
                    engine().heal();
                    SetTimer(None, 0, 50, None);
                    continue;
                }
                if msg.message == WM_TIMER {
                    let _ = KillTimer(None, msg.wParam.0);
                    for h in old.drain(..) {
                        let _ = UnhookWindowsHookEx(h);
                    }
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
        let down = (info.flags.0 & LLKHF_UP.0) == 0;
        // (InputForge's own too: its windows get those as any other key.)
        if down {
            LAST_AT.store(info.time, Ordering::Relaxed);
        }
        note(info.vkCode, ours && !down);
        if !ours {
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
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP => note(1, ours && msg == WM_LBUTTONUP),
            WM_RBUTTONDOWN | WM_RBUTTONUP => note(2, ours && msg == WM_RBUTTONUP),
            WM_MBUTTONDOWN | WM_MBUTTONUP => note(4, ours && msg == WM_MBUTTONUP),
            _ => {}
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_handled_late_was_seen() {
        // Pressed at 5000 and seen then; the window gets to it a second later.
        assert!(up_to(5000, 5000) && up_to(5000, 5015));
        // Another key was seen since.
        assert!(up_to(5900, 5000));
        // Pressed long after the last one the hook saw: it's gone.
        assert!(!up_to(5000, 9000));
        // Across the clock's restart.
        assert!(up_to(u32::MAX - 5, 3) && up_to(3, u32::MAX - 5) && !up_to(u32::MAX - 5, 4000));
    }

    #[test]
    fn remembers_what_a_macro_let_go_of() {
        note(162, true);
        assert!(we_let_go(162) && !we_let_go(163) && !we_let_go(98));
        // Pressed again by hand: Windows knows better.
        note(162, false);
        assert!(!we_let_go(162));
    }

    /// Real presses of F24 (a key no keyboard has; it never gets to an app)
    /// while the hooks are installed again and again: none is lost.
    #[test]
    #[ignore]
    fn no_key_is_lost_while_installing() {
        use crate::data::{Model, Step};
        use crate::engine::macros::DONE;
        use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY};
        let model = Model::from_doc(&serde_json::json!({
            "Macros": [{ "Name": "M", "Type": "Advanced", "OnPress": ["Keyboard; 86; Down;"], "WhileHolding": [], "OnRelease": ["Keyboard; 86; Up;"] }],
            "Profiles": [{ "Name": "P", "DetectionMethod": "None", "Configurations": [{ "Type": "KeysToMacro", "FromKeys": [{ "Device": "Keyboard", "Key": "135" }], "Macro": "M" }] }]
        }));
        engine().activate(&model, None, model.profiles.first(), true);
        start();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s = stop.clone();
        let again = std::thread::spawn(move || {
            let mut n = 0;
            while !s.load(Ordering::Relaxed) {
                unsafe {
                    let _ = PostThreadMessageW(THREAD.load(Ordering::Relaxed), REINSTALL, WPARAM(0), LPARAM(0));
                }
                n += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            n
        });
        let send = |up: bool| {
            let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(135), dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() };
            unsafe { SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }], size_of::<INPUT>() as i32) };
            std::thread::sleep(std::time::Duration::from_micros(700));
        };
        for _ in 0..1500 {
            send(false);
            send(true);
        }
        stop.store(true, Ordering::Relaxed);
        let times = again.join().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let done = std::mem::take(&mut *DONE.lock().unwrap());
        let downs = done.iter().filter(|s| matches!(s, Step::Key { down: true, .. })).count();
        println!("1500 presses, {downs} seen, {} let go, hooks installed {times} times", done.len() - downs);
        assert!(downs == 1500 && done.len() == 3000);
    }
}
