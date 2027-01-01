//! Small built-in tools run by the `Tool; <name>; <arg>;` macro step:
//! always on top, keep awake, find my mouse, paste as plain text and the
//! shortcut guide.

use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The tools, as (step name, built-in command name).
pub const TOOLS: [(&str, &str); 16] = [
    ("Guide", "Shortcut Guide"),
    ("TopMost", "Always On Top"),
    ("Awake", "Keep Awake"),
    ("FindMouse", "Find My Mouse"),
    ("PastePlain", "Paste Plain Text"),
    ("Snip", "Screenshot"),
    ("Ocr", "Copy Text From Screen"),
    ("Clips", "Clipboard History"),
    ("ClipPrev", "Paste Previous Clip"),
    ("Monitor", "System Monitor"),
    ("FreeMem", "Free Memory"),
    ("Record", "Start or Stop Recording"),
    ("SaveLast", "Save Last Minutes"),
    ("Mixer", "Volume Mixer"),
    ("Board", "Whiteboard"),
    ("Who", "Who Uses This File"),
];

pub fn run(name: &str, arg: &str) {
    match name {
        "TopMost" => top_most(),
        "Awake" => {
            let on = !awake();
            set_awake(on);
        }
        "FindMouse" => crate::overlay::find_mouse(),
        "PastePlain" => paste_plain(),
        "Snip" => crate::snip::open(false),
        "Ocr" => crate::snip::open(true),
        "Clips" => crate::ui::clips::open(),
        "ClipPrev" => paste_previous(),
        "Guide" => crate::overlay::guide(arg != "Hide", None),
        "Monitor" => crate::ui::statsbar::toggle(),
        "FreeMem" => crate::ui::statsbar::free(false),
        "Record" => crate::recorder::toggle(),
        "SaveLast" => crate::recorder::save_last(),
        "Mixer" => crate::ui::mixer::toggle(),
        "Board" => crate::ui::board::toggle(),
        "Who" => crate::ui::locks::toggle(),
        _ => crate::log::warn(&format!("unknown tool {name}")),
    }
}

fn notice(title: String, text: String) {
    crate::overlay::notice(crate::overlay::Notice { title, text, color: None, warn: false });
}

fn title_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

// ---------------------------------------------------------------- always on top

/// Keeps the window in front above the others, or stops.
fn top_most() {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let on = ex & WS_EX_TOPMOST.0 == 0;
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let stay = crate::app::app().store.lock().unwrap().setting_bool("TopMostBorder", true);
        crate::overlay::top_most(hwnd.0 as isize, on, stay);
        let title = if on { crate::i18n::tr("Always on top") } else { crate::i18n::tr("No longer on top") };
        notice(title, title_of(hwnd));
    }
}

// ---------------------------------------------------------------- keep awake

static AWAKE: AtomicBool = AtomicBool::new(false);

pub fn awake() -> bool {
    AWAKE.load(Ordering::SeqCst)
}

/// Keeps the PC (and, if set, the screen) from sleeping until turned off.
pub fn set_awake(on: bool) {
    if AWAKE.swap(on, Ordering::SeqCst) == on {
        return;
    }
    if on {
        std::thread::spawn(|| {
            while AWAKE.load(Ordering::SeqCst) {
                let screen = crate::app::app().store.lock().unwrap().setting_bool("AwakeDisplay", true);
                let flags = ES_CONTINUOUS | ES_SYSTEM_REQUIRED | if screen { ES_DISPLAY_REQUIRED } else { Default::default() };
                unsafe {
                    SetThreadExecutionState(flags);
                }
                std::thread::sleep(std::time::Duration::from_millis(1000));
            }
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        });
        notice(crate::i18n::tr("Keeping the PC awake"), crate::i18n::tr("It won't sleep until you press the shortcut again."));
    } else {
        notice(crate::i18n::tr("Sleep is back to normal"), String::new());
    }
    crate::events::emit(crate::events::Event::DataChanged);
}

// ---------------------------------------------------------------- paste plain

/// Leaves only the text on the clipboard, then pastes it.
/// Pastes what was copied before the last copy (the second newest in the history).
fn paste_previous() {
    let Some(c) = crate::clips::newest().into_iter().nth(1) else { return };
    let target = unsafe { GetForegroundWindow() }.0 as isize;
    std::thread::spawn(move || crate::clips::paste(&c, false, HWND(target as _)));
}

fn paste_plain() {
    let text = unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let mut text = None;
        if let Ok(h) = GetClipboardData(13) {
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                text = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        text
    };
    let Some(text) = text else { return };
    crate::picker::copy_text(&text);
    send_paste();
}

/// Ctrl + V to the app in front, with no other modifier still held.
pub fn send_paste() {
    use crate::engine::input::key;
    // Let go of keys still held from the shortcut, so it's a plain Ctrl + V.
    for vk in [16u16, 160, 161, 18, 164, 165, 91, 92] {
        if unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) } < 0 {
            key(vk, false);
        }
    }
    key(162, true);
    key(86, true);
    key(86, false);
    key(162, false);
}
