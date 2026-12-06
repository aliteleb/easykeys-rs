//! Getting the two drivers the Gamepad page needs, from their maker's GitHub
//! releases (Nefarius Software Solutions): ViGEmBus, for the virtual
//! controller (BSD-3), and HidHide, for hiding the real one (MIT).
//! Downloaded, checked to be properly signed, and installed quietly; Windows
//! asks once for permission.

use crate::i18n::tr;
use std::path::Path;
use windows::core::{HSTRING, PCWSTR};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Bus,
    Hide,
}

pub enum Done {
    Ready,
    /// Installed; works after Windows restarts.
    Restart,
}

impl Which {
    fn repo(self) -> &'static str {
        match self {
            Which::Bus => "ViGEmBus",
            Which::Hide => "HidHide",
        }
    }
    /// The last release known to work, if GitHub can't be asked.
    fn fallback(self) -> &'static str {
        match self {
            Which::Bus => "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe",
            Which::Hide => "https://github.com/nefarius/HidHide/releases/download/v1.5.230.0/HidHide_1.5.230_x64.exe",
        }
    }
}

/// The setup's address in the latest release (the 64-bit one).
fn setup_url(which: Which) -> String {
    let api = format!("https://api.github.com/repos/nefarius/{}/releases/latest", which.repo());
    let found = crate::update::get(&api).ok().and_then(|body| {
        let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
        v["assets"].as_array()?.iter().find_map(|a| {
            let name = a["name"].as_str()?.to_ascii_lowercase();
            let url = a["browser_download_url"].as_str()?;
            (name.ends_with(".exe") && name.contains("x64") && url.starts_with("https://github.com/nefarius/")).then(|| url.to_string())
        })
    });
    found.unwrap_or_else(|| which.fallback().to_string())
}

/// Downloads and installs it. Runs on a worker thread (it takes a while).
pub fn install(which: Which) -> Result<Done, String> {
    let url = setup_url(which);
    crate::log::info(&format!("getting {} from {url}", which.repo()));
    let data = crate::update::get(&url)?;
    if data.len() < 100_000 || &data[..2] != b"MZ" {
        return Err(tr("The download isn't a program. Try again later."));
    }
    let dir = std::env::temp_dir().join("InputForgeDrivers");
    let _ = std::fs::create_dir_all(&dir);
    let exe = dir.join(format!("{}Setup.exe", which.repo()));
    std::fs::write(&exe, &data).map_err(|e| crate::trf!("Saving the download failed: {}", e))?;
    if !signed(&exe) {
        let _ = std::fs::remove_file(&exe);
        return Err(tr("The download isn't signed by its maker, so it wasn't run."));
    }
    let code = run_elevated(&exe, "/quiet /norestart", true);
    let _ = std::fs::remove_file(&exe);
    let code = code?;
    crate::log::info(&format!("{} setup ended with {code}", which.repo()));
    match code {
        0 | 3010 | 1641 => {}
        1602 | 1223 => return Err(tr("The setup was cancelled.")),
        c => return Err(crate::trf!("The setup ended with code {}.", c)),
    }
    let ready = match which {
        Which::Bus => super::bus_ready(),
        Which::Hide => super::hidhide::state() == super::hidhide::State::Ready,
    };
    Ok(if ready { Done::Ready } else { Done::Restart })
}

/// Repairs a hiding driver that's installed but not working: InputForge runs
/// itself as administrator (`--fix-hidhide`) to start it and attach it to the
/// controllers. Not repairable (it isn't really installed): installs it again.
pub fn fix_hide() -> Result<Done, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::log::info(&format!("hiding driver before the fix: {}", super::hidhide::diagnose()));
    let code = run_elevated(&me, "--fix-hidhide", false)?;
    crate::log::info(&format!("hiding driver fix ended with {code}: {}", super::hidhide::diagnose()));
    match code {
        0 => {}
        // ERROR_SERVICE_DOES_NOT_EXIST, ERROR_FILE_NOT_FOUND
        1060 | 2 => return install(Which::Hide),
        c => {
            let why = windows::core::HRESULT::from_win32(c).message();
            return Err(crate::trf!("Windows didn't start the driver: {}", format!("{why} ({c})")));
        }
    }
    Ok(match super::hidhide::state() {
        super::hidhide::State::Ready => Done::Ready,
        _ => Done::Restart,
    })
}

/// Has a valid signature (Authenticode), so it is what its maker published.
fn signed(path: &Path) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE, WinVerifyTrust,
    };
    let wide = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO { cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32, pcwszFilePath: PCWSTR(wide.as_ptr()), ..Default::default() };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let r = WinVerifyTrust(HWND::default(), &mut action, &mut data as *mut _ as _);
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(HWND::default(), &mut action, &mut data as *mut _ as _);
        r == 0
    }
}

/// Runs a setup as administrator (Windows asks first) and waits for it.
fn run_elevated(exe: &Path, args: &str, visible: bool) -> Result<u32, String> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = HSTRING::from("runas");
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: crate::ui::main_hwnd(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: if visible { SW_SHOWNORMAL.0 } else { windows::Win32::UI::WindowsAndMessaging::SW_HIDE.0 },
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return Err(if e.code() == ERROR_CANCELLED.to_hresult() { tr("Windows didn't get permission, so nothing was installed.") } else { e.message() });
        }
        if info.hProcess.is_invalid() {
            return Err(tr("The setup didn't start."));
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Ok(code)
    }
}
