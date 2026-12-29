//! One InputForge at a time. A second start leaves the board file it was
//! given (if any) for the running one, asks it to show its window, then exits.

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::core::w;

pub struct Guard(#[allow(dead_code)] HANDLE);
unsafe impl Send for Guard {}

/// Whether another copy was running, and was asked to show itself (or to open
/// the file). Before starting again as administrator, so a double-clicked
/// board doesn't ask for a permission that isn't needed.
pub fn hand_off(file: Option<&Path>) -> bool {
    let there = unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Local\\InputForge.Rust.Instance")) {
            Ok(m) => {
                let _ = windows::Win32::Foundation::CloseHandle(m);
                true
            }
            // It runs as administrator.
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    };
    if there {
        ask(file);
    }
    there
}

/// The one copy's mark; None: another one runs, and was asked instead.
pub fn acquire(file: Option<&Path>) -> Option<Guard> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\InputForge.Rust.Instance")).unwrap_or_default();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            ask(file);
            return None;
        }
        Some(Guard(mutex))
    }
}

fn ask(file: Option<&Path>) {
    if let Some(f) = file {
        let mut list = std::fs::read_to_string(pending()).unwrap_or_default();
        list.push_str(&f.to_string_lossy());
        list.push('\n');
        let _ = std::fs::create_dir_all(crate::board::store::dir());
        let _ = std::fs::write(pending(), list);
    }
    unsafe {
        if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\InputForge.Rust.Show")) {
            let _ = SetEvent(ev);
        }
    }
}

/// Calls `on_show` each time another start asks for the window.
pub fn listen(on_show: impl Fn() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        // Started as administrator, it still hears the user's own programs
        // (they may only set the event).
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let _ = ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x100002;;;IU)S:(ML;;NW;;;ME)"), SDDL_REVISION_1, &mut sd, None);
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let ev = CreateEventW((!sd.is_invalid()).then_some(&sa as *const _), false, false, w!("Local\\InputForge.Rust.Show"))
            .or_else(|_| CreateEventW(None, false, false, w!("Local\\InputForge.Rust.Show")));
        if !sd.is_invalid() {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        let Ok(ev) = ev else { return };
        loop {
            WaitForSingleObject(ev, INFINITE);
            on_show();
        }
    });
}

fn pending() -> PathBuf {
    crate::board::store::dir().join("open.txt")
}

/// Board files other starts asked to open.
pub fn take_files() -> Vec<PathBuf> {
    let list = std::fs::read_to_string(pending()).unwrap_or_default();
    let _ = std::fs::remove_file(pending());
    list.lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).collect()
}
