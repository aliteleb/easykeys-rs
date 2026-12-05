//! One InputForge at a time. A second start asks the running one to show its
//! window, then exits.

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::core::w;

pub struct Guard(#[allow(dead_code)] HANDLE);
unsafe impl Send for Guard {}

pub enum Role {
    Primary(Guard),
    HandedOff,
}

pub fn acquire() -> Role {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\InputForge.Rust.Instance")).unwrap_or_default();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\InputForge.Rust.Show")) {
                let _ = SetEvent(ev);
            }
            return Role::HandedOff;
        }
        Role::Primary(Guard(mutex))
    }
}

/// Calls `on_show` each time another start asks for the window.
pub fn listen(on_show: impl Fn() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let Ok(ev) = CreateEventW(None, false, false, w!("Local\\InputForge.Rust.Show")) else { return };
        loop {
            WaitForSingleObject(ev, INFINITE);
            on_show();
        }
    });
}
