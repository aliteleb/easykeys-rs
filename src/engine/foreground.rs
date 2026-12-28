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
            crate::priority::first();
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
            crate::priority::first();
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
    let pid = window_pid(hwnd);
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
    process_path(window_pid(unsafe { GetForegroundWindow() })).unwrap_or_default()
}

/// The process behind a window. Store apps (Media Player, Settings...) show in
/// a frame window that ApplicationFrameHost owns; the app itself owns the
/// CoreWindow inside it, or, while minimized, a hidden top-level CoreWindow
/// with the same title.
pub fn window_pid(hwnd: HWND) -> u32 {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, EnumWindows, GetClassNameW};
    use windows::core::BOOL;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    fn class_of(h: HWND) -> String {
        let mut buf = [0u16; 64];
        let n = unsafe { GetClassNameW(h, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
    if pid == 0 || class_of(hwnd) != "ApplicationFrameWindow" {
        return pid;
    }
    struct Find {
        host: u32,
        title: String,
        found: u32,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let f = unsafe { &mut *(l.0 as *mut Find) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid != f.host && pid != 0 && class_of(h) == "Windows.UI.Core.CoreWindow" && (f.title.is_empty() || window_title(h) == f.title) {
            f.found = pid;
            return false.into();
        }
        true.into()
    }
    let mut f = Find { host: pid, title: String::new(), found: 0 };
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(each), LPARAM(&mut f as *mut _ as isize));
    }
    if f.found == 0 {
        f.title = window_title(hwnd);
        if !f.title.is_empty() {
            unsafe {
                let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize));
            }
        }
    }
    if f.found != 0 { f.found } else { pid }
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
