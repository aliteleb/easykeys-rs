//! Starting with Windows (the "InputForge" scheduled task, like the C# app)
//! and running as administrator.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR};

const TASK: &str = "InputForge";
/// The task under the app's name before it was InputForge.
const OLD_TASK: &str = "Easy Keys";

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut _), size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok();
        let _ = CloseHandle(token);
        ok && e.TokenIsElevated != 0
    }
}

/// Does this process run as administrator? Its token can't even be read from
/// a normal process when it does.
pub fn process_elevated(pid: u32) -> bool {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(process);
        if !opened {
            return true;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut _), size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok();
        let _ = CloseHandle(token);
        ok && e.TokenIsElevated != 0
    }
}

/// Starts this exe again as administrator with the same arguments.
/// False when the user declined the prompt (or it failed).
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args().skip(1).map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a }).collect();
    let params = HSTRING::from(args.join(" "));
    let dir = exe.parent().map(|d| HSTRING::from(d.as_os_str())).unwrap_or_default();
    let r = unsafe { ShellExecuteW(None, &HSTRING::from("runas"), &HSTRING::from(exe.as_os_str()), &params, PCWSTR(dir.as_ptr()), SW_SHOWNORMAL) };
    r.0 as isize > 32
}

fn schtasks(args: &[&str]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("schtasks.exe")
        .args(args)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The app's logon task from before it was InputForge goes; ours takes its place.
pub fn replace_old(start_with_windows: bool, as_admin: bool) {
    if schtasks(&["/query", "/tn", OLD_TASK]).is_err() {
        return;
    }
    if sync(start_with_windows, as_admin).is_err() && as_admin {
        let _ = sync(start_with_windows, false);
    }
    crate::log::info("startup task moved to InputForge's name");
}

/// Creates or removes the logon task to match the settings.
pub fn sync(start_with_windows: bool, as_admin: bool) -> Result<(), String> {
    remove_legacy_shortcut();
    if schtasks(&["/query", "/tn", OLD_TASK]).is_ok() {
        let _ = schtasks(&["/delete", "/tn", OLD_TASK, "/f"]);
    }
    if !start_with_windows {
        if schtasks(&["/query", "/tn", TASK]).is_ok() {
            schtasks(&["/delete", "/tn", TASK, "/f"]).map_err(|e| format!("Couldn't remove the startup task: {e}"))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().map(|d| format!("{}\\", d.display())).unwrap_or_default();
    let user = std::env::var("USERDOMAIN").map(|d| format!("{d}\\")).unwrap_or_default() + &std::env::var("USERNAME").unwrap_or_default();
    let level = if as_admin { "HighestAvailable" } else { "LeastPrivilege" };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Start InputForge in the background when signing in.</Description></RegistrationInfo>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{level}</RunLevel></Principal></Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
  </Settings>
  <Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--startup</Arguments><WorkingDirectory>{dir}</WorkingDirectory></Exec></Actions>
</Task>"#,
        user = xml_escape(&user),
        exe = xml_escape(&exe.display().to_string()),
        dir = xml_escape(&dir),
    );
    // schtasks wants the file in UTF-16 with a BOM, matching the declaration.
    let path = std::env::temp_dir().join("inputforge-task.xml");
    let mut bytes = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let r = schtasks(&["/create", "/tn", TASK, "/xml", &path.display().to_string(), "/f"]);
    let _ = std::fs::remove_file(&path);
    r.map(|_| ()).map_err(|e| {
        if as_admin && !is_elevated() {
            "Starting as administrator needs InputForge to be running as administrator first.".to_string()
        } else {
            format!("Couldn't create the startup task: {e}")
        }
    })
}

/// The C# app once used a shortcut in the Startup folder (with a leading space).
fn remove_legacy_shortcut() {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let p = std::path::PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup\ Easy Keys.lnk");
        let _ = std::fs::remove_file(p);
    }
}
