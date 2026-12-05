//! Watches which window is in front and reports its program path and title,
//! debounced, so profiles can follow the app in use.

use std::sync::mpsc::{Sender, channel};
use std::sync::OnceLock;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, MSG, TranslateMessage, WINEVENT_OUTOFCONTEXT,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub path: String,
    pub title: String,
    pub pid: u32,
}

static NOTIFY: OnceLock<Sender<()>> = OnceLock::new();

/// Calls `on_change` (on a background thread) whenever the foreground window
/// settles on a different window, and once at start.
pub fn start(on_change: impl Fn(Window) + Send + 'static) {
    let (tx, rx) = channel::<()>();
    let _ = NOTIFY.set(tx.clone());

    std::thread::Builder::new()
        .name("foreground switcher".into())
        .spawn(move || {
            let mut last: Option<Window> = None;
            let mut first = true;
            while rx.recv().is_ok() {
                if !first {
                    // Debounce: wait for the switching to settle (Alt+Tab passes several windows).
                    std::thread::sleep(Duration::from_millis(80));
                    while rx.try_recv().is_ok() {}
                }
                first = false;
                let Some(w) = current() else { continue };
                if last.as_ref() != Some(&w) {
                    last = Some(w.clone());
                    on_change(w);
                }
            }
        })
        .expect("switcher thread");

    std::thread::Builder::new()
        .name("foreground hook".into())
        .spawn(|| unsafe {
            let _hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("foreground hook thread");

    let _ = tx.send(());
}

/// Asks for the current window to be checked again (e.g. after resuming).
pub fn refresh() {
    if let Some(tx) = NOTIFY.get() {
        let _ = tx.send(());
    }
}

unsafe extern "system" fn win_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    refresh();
}

/// The foreground window, once it has stayed the same for a moment.
fn current() -> Option<Window> {
    let mut hwnd = unsafe { GetForegroundWindow() };
    for _ in 0..2 {
        std::thread::sleep(Duration::from_millis(25));
        let next = unsafe { GetForegroundWindow() };
        if next == hwnd {
            break;
        }
        hwnd = next;
    }
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let title = window_title(hwnd);
    let path = process_path(pid).unwrap_or_default();
    if title.is_empty() && path.is_empty() {
        return None;
    }
    Some(Window { path, title, pid })
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// The program in front now (its full path), read on the spot.
pub fn front_path() -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        process_path(pid).unwrap_or_default()
    }
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut size);
        let _ = CloseHandle(handle);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    }
}
