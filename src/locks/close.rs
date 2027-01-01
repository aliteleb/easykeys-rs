//! Getting a program to let go: asked nicely first (as its own close button
//! does, so it can offer to save), ended only when the user says so.

use super::{Holder, Kind};
use crate::i18n::tr;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR};

/// The windows a program shows (not the ones that belong to another window).
pub fn windows_of(pid: u32) -> Vec<HWND> {
    let mut out = Vec::new();
    super::each_window(|h| unsafe {
        let mut p = 0;
        GetWindowThreadProcessId(h, Some(&mut p));
        if p != pid || !IsWindowVisible(h).as_bool() || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return;
        }
        if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 || hidden(h) {
            return;
        }
        out.push(h);
    });
    out
}

/// Kept from sight by Windows (another desktop, a Store app that's put away).
fn hidden(h: HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut c = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as _, 4);
    }
    c != 0
}

pub fn title_of(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize]).trim().to_string()
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// The program's file name, also for one that can't be opened.
pub fn image_name(pid: u32) -> String {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = String::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if e.th32ProcessID == pid {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                out = String::from_utf16_lossy(&e.szExeFile[..n]);
                break;
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Windows stops with a blue screen when this one ends (some of its services
/// are such): never ended. None: Windows doesn't say.
pub fn vital(pid: u32) -> Option<bool> {
    use windows::Win32::System::Threading::{IsProcessCritical, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut yes = windows::core::BOOL(0);
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let r = IsProcessCritical(p, &mut yes);
        let _ = CloseHandle(p);
        r.ok()?;
    }
    Some(yes.as_bool())
}

/// Services that Windows, or signing in to it, can't go on without. By name
/// too: as an ordinary user `vital` isn't told about some of them.
pub fn vital_service(key: &str) -> bool {
    const THEM: [&str; 22] = [
        "DcomLaunch", "RpcSs", "RpcEptMapper", "BrokerInfrastructure", "SystemEventsBroker", "LSM", "Power", "PlugPlay", "SamSs", "KeyIso", "VaultSvc", "EventLog", "Schedule",
        "gpsvc", "ProfSvc", "UserManager", "CoreMessagingRegistrar", "StateRepository", "AppXSvc", "BFE", "mpssvc", "CryptSvc",
    ];
    THEM.iter().any(|t| t.eq_ignore_ascii_case(key))
}

/// The windows that closing it closes: Explorer's folders, never the desktop
/// and the taskbar.
fn closable(h: &Holder) -> Vec<HWND> {
    let all = windows_of(h.host);
    if h.kind == Kind::Explorer { all.into_iter().filter(|w| class_of(*w) == "CabinetWClass").collect() } else { all }
}

/// Whether it can be asked to close (it has a window, or it's a service).
pub fn can_ask(h: &Holder) -> bool {
    match h.kind {
        Kind::App | Kind::Explorer => !closable(h).is_empty(),
        Kind::Service => true,
        _ => false,
    }
}

/// Asks it to close, as its close button does.
pub fn ask(h: &Holder) -> Result<(), String> {
    if h.kind == Kind::Service {
        return stop_services(h);
    }
    let mut refused = false;
    for w in closable(h) {
        if let Err(e) = unsafe { PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)) } {
            refused |= e.code() == ERROR_ACCESS_DENIED.to_hresult();
        }
    }
    // It runs as administrator and InputForge doesn't.
    if refused { as_admin("taskkill.exe", &format!("/PID {}", h.host)) } else { Ok(()) }
}

/// Brings its window to the front: it may be asking about saving.
pub fn show(h: &Holder) {
    if let Some(w) = windows_of(h.host).first() {
        unsafe {
            if IsIconic(*w).as_bool() {
                let _ = ShowWindow(*w, SW_RESTORE);
            }
        }
        crate::ui::clips::bring_front(w.0 as isize);
    }
}

/// Ends it at once, with the process of its app that has the window.
pub fn force(h: &Holder) -> Result<(), String> {
    let r = end(h.kind, h.pid, h.born);
    let own = if h.host != h.pid && h.host != std::process::id() { end(h.kind, h.host, h.host_born) } else { Ok(()) };
    if r.is_ok() && h.kind == Kind::Explorer {
        desktop_back();
    }
    r.and(own)
}

/// Whether it's let to be ended at all.
pub fn may_end(kind: Kind, vital: Option<bool>) -> Result<(), String> {
    match (kind, vital) {
        (Kind::Windows | Kind::Ours, _) | (_, Some(true)) => Err(tr("Windows can't go on without it.")),
        // Not known: not worth a blue screen.
        (_, None) => Err(tr("Windows didn't let it be closed. It's protected.")),
        (_, Some(false)) => Ok(()),
    }
}

/// Only the very program that was found: its number may be another one's by now.
fn end(kind: Kind, pid: u32, born: u64) -> Result<(), String> {
    if born != 0 && crate::mixer::started(pid).is_some_and(|b| b != born) {
        return Ok(());
    }
    if !crate::mixer::processes().contains_key(&pid) {
        return Ok(());
    }
    may_end(kind, vital(pid))?;
    let r = unsafe {
        match OpenProcess(PROCESS_TERMINATE, false, pid) {
            Ok(p) => {
                // (1: Windows brings the desktop back by itself.)
                let r = TerminateProcess(p, 1);
                let _ = CloseHandle(p);
                r
            }
            Err(e) => Err(e),
        }
    };
    match r {
        Ok(()) => Ok(()),
        Err(_) if !crate::mixer::processes().contains_key(&pid) => Ok(()),
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() && !crate::startup::is_elevated() => as_admin("taskkill.exe", &format!("/F /PID {pid}")),
        Err(_) => Err(tr("Windows didn't let it be closed. It's protected.")),
    }
}

/// Windows starts the desktop and the taskbar again after they end; if it
/// didn't within a few seconds, they're started here.
fn desktop_back() {
    std::thread::spawn(|| {
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(500));
            if unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), PCWSTR::null()) }.is_ok_and(|w| !w.is_invalid()) {
                return;
            }
        }
        let _ = std::process::Command::new("explorer.exe").spawn();
    });
}

/// Runs one of Windows' own commands as administrator (Windows asks), and
/// waits for it.
fn as_admin(exe: &str, args: &str) -> Result<(), String> {
    use windows::Win32::System::Threading::WaitForSingleObject;
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    let (verb, file, args) = (HSTRING::from("runas"), HSTRING::from(exe), HSTRING::from(args));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut i).is_err() {
            return Err(tr("It runs as administrator, and Windows wasn't allowed to close it."));
        }
        if !i.hProcess.is_invalid() {
            WaitForSingleObject(i.hProcess, 8000);
            let _ = CloseHandle(i.hProcess);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- services

/// The services that run now, by the program they run in.
pub fn services() -> HashMap<u32, Vec<(String, String)>> {
    use windows::Win32::System::Services::*;
    let mut out: HashMap<u32, Vec<(String, String)>> = HashMap::new();
    unsafe {
        let Ok(m) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else { return out };
        let (mut need, mut n, mut from) = (0u32, 0u32, 0u32);
        // 256 KB: Windows refuses to fill any more at once.
        let mut buf = vec![0u64; 32 * 1024];
        loop {
            let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
            let r = EnumServicesStatusExW(m, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, Some(bytes), &mut need, &mut n, Some(&mut from), None);
            let list = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, n as usize);
            for s in list {
                let (key, name) = (s.lpServiceName.to_string().unwrap_or_default(), s.lpDisplayName.to_string().unwrap_or_default());
                if s.ServiceStatusProcess.dwProcessId != 0 {
                    out.entry(s.ServiceStatusProcess.dwProcessId).or_default().push((key, name));
                }
            }
            if r.is_ok() || n == 0 {
                break;
            }
        }
        let _ = CloseServiceHandle(m);
    }
    out
}

/// Stops its services the way Windows' own list does, and waits a little.
fn stop_services(h: &Holder) -> Result<(), String> {
    use windows::Win32::System::Services::*;
    let mut last = Ok(());
    unsafe {
        let Ok(m) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return Err(tr("Windows didn't let the service be stopped.")) };
        for (key, _) in &h.services {
            let s = match OpenServiceW(m, &HSTRING::from(key.as_str()), SERVICE_STOP | SERVICE_QUERY_STATUS) {
                Ok(s) => s,
                Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() && !crate::startup::is_elevated() => {
                    last = as_admin("net.exe", &format!("stop \"{}\" /y", key.replace('"', "")));
                    continue;
                }
                Err(_) => {
                    last = Err(tr("Windows didn't let the service be stopped."));
                    continue;
                }
            };
            let mut st = SERVICE_STATUS::default();
            if ControlService(s, SERVICE_CONTROL_STOP, &mut st).is_err() {
                last = Err(tr("Windows didn't let the service be stopped."));
            } else {
                let end = Instant::now() + Duration::from_secs(8);
                while Instant::now() < end && QueryServiceStatus(s, &mut st).is_ok() && st.dwCurrentState != SERVICE_STOPPED {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            let _ = CloseServiceHandle(s);
        }
        let _ = CloseServiceHandle(m);
    }
    last
}
