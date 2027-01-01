//! Installing, updating and removing InputForge, with its own window
//! (ui/setup.slint), the way NectarLink does it: no wizard pages.
//!
//! "InputForge Setup.exe" is this same program. Opened under a name with
//! "setup" in it (or with `--setup`) it installs itself: for the current
//! user, in %LOCALAPPDATA%\Programs\InputForge by default. Its data is kept
//! apart, in %LOCALAPPDATA%\InputForge, so every copy sees the same. The
//! installed copy, run with `--remove` (Windows Settings > Apps), removes
//! itself.

use crate::ui::SetupWindow;
use slint::ComponentHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXE: &str = "inputforge.exe";
const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\InputForge";
const NO_WINDOW: u32 = 0x0800_0000;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Install,
    Remove,
}

/// Whether this run is setup: `--setup`, `--remove`, or an exe named "…setup…".
pub fn mode(args: &[String]) -> Option<Mode> {
    if args.iter().any(|a| a == "--remove") {
        return Some(Mode::Remove);
    }
    let named = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .is_some_and(|s| s.contains("setup"));
    (named || args.iter().any(|a| a == "--setup")).then_some(Mode::Install)
}

// ---------------------------------------------------------------- registry (reg.exe)

fn reg_get(name: &str) -> Option<String> {
    let out = Command::new("reg.exe").args(["query", KEY, "/v", name]).creation_flags(NO_WINDOW).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.trim_start().starts_with(name))?;
    let mut parts = line.trim().splitn(3, "    ");
    parts.next();
    parts.next();
    Some(parts.next()?.trim().to_string())
}

fn reg_set(name: &str, kind: &str, value: &str) -> Result<(), String> {
    let out = Command::new("reg.exe").args(["add", KEY, "/v", name, "/t", kind, "/d", value, "/f"]).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

fn reg_delete() {
    let _ = Command::new("reg.exe").args(["delete", KEY, "/f"]).creation_flags(NO_WINDOW).output();
}

// ---------------------------------------------------------------- places

fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    base.join("Programs").join("InputForge")
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

fn start_menu_link() -> Option<PathBuf> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Programs).map(|d| d.join("InputForge.lnk"))
}

fn desktop_link() -> Option<PathBuf> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Desktop).map(|d| d.join("InputForge.lnk"))
}

fn shortcut(lnk: &Path, target: &Path) -> Result<(), String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.to_string())?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(|e| e.to_string())?;
        }
        link.SetDescription(&HSTRING::from("Remap keys and mouse buttons, run macros")).map_err(|e| e.to_string())?;
        let file: IPersistFile = link.cast().map_err(|e| e.to_string())?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(|e| e.to_string())
    }
}

/// Where InputForge is installed now, and which version.
fn installed() -> Option<(PathBuf, String)> {
    let dir = PathBuf::from(reg_get("InstallLocation")?);
    dir.join(EXE).exists().then(|| (dir, reg_get("DisplayVersion").unwrap_or_default()))
}

fn version_parts(v: &str) -> Vec<u32> {
    v.split(['.', '-']).map(|p| p.parse().unwrap_or(0)).collect()
}

/// Why a folder can't take InputForge, if it can't.
fn refuse_dir(dir: &Path) -> Option<String> {
    if std::fs::create_dir_all(dir).is_err() {
        return Some(crate::i18n::tr("InputForge can't create this folder. Pick another one."));
    }
    let probe = dir.join(".inputforge-write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            None
        }
        Err(_) => Some(crate::i18n::tr("InputForge keeps its settings next to itself, so it needs a folder you can write to.")),
    }
}

// ---------------------------------------------------------------- steps

/// Closes a running InputForge (not this process). Asks for administrator
/// rights when it runs as administrator.
fn close_running() -> Result<(), String> {
    close_exe(EXE)
}

fn close_exe(exe: &str) -> Result<(), String> {
    let me = std::process::id().to_string();
    let running = || {
        Command::new("tasklist.exe")
            .args(["/FI", &format!("IMAGENAME eq {exe}"), "/FI", &format!("PID ne {me}"), "/FO", "CSV", "/NH"])
            .creation_flags(NO_WINDOW)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(exe))
            .unwrap_or(false)
    };
    if !running() {
        return Ok(());
    }
    let filter = format!("PID ne {me}");
    let _ = Command::new("taskkill.exe").args(["/F", "/IM", exe, "/FI", &filter]).creation_flags(NO_WINDOW).output();
    std::thread::sleep(std::time::Duration::from_millis(400));
    if running() {
        // It runs as administrator: closing it needs the same. One string, with
        // the filter in quotes: Start-Process joins a list without any, and
        // taskkill refuses the filter in pieces.
        let _ = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &format!("Start-Process taskkill -ArgumentList '/F /IM \"{exe}\" /FI \"{filter}\"' -Verb RunAs -Wait -WindowStyle Hidden")])
            .creation_flags(NO_WINDOW)
            .output();
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    if running() { Err(crate::i18n::tr("InputForge is still running. Close it from the tray icon, then try again.")) } else { Ok(()) }
}

fn copy_retry(from: &Path, to: &Path) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..20 {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    Err(crate::trf!("Couldn't copy InputForge into place: {}", last))
}

fn install(dir: &Path, desktop: bool, report: &dyn Fn(f32, &str)) -> Result<(), String> {
    report(0.05, &crate::i18n::tr("Closing InputForge"));
    close_running()?;
    report(0.25, &crate::i18n::tr("Copying InputForge"));
    if let Some(problem) = refuse_dir(dir) {
        return Err(problem);
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = dir.join(EXE);
    if me != target {
        copy_retry(&me, &target)?;
    }
    remove_old_name();
    report(0.6, &crate::i18n::tr("Adding it to the Start menu"));
    if let Some(l) = start_menu_link() {
        shortcut(&l, &target)?;
    }
    if let Some(l) = desktop_link() {
        if desktop {
            let _ = shortcut(&l, &target);
        } else {
            let _ = std::fs::remove_file(l);
        }
    }
    report(0.8, &crate::i18n::tr("Registering with Windows"));
    let exe = target.to_string_lossy().to_string();
    let size_kb = std::fs::metadata(&target).map(|m| m.len() / 1024).unwrap_or(0);
    for (name, kind, value) in [
        ("DisplayName", "REG_SZ", "InputForge".to_string()),
        ("DisplayVersion", "REG_SZ", VERSION.to_string()),
        ("Publisher", "REG_SZ", "Ali Teleb".to_string()),
        ("DisplayIcon", "REG_SZ", exe.clone()),
        ("InstallLocation", "REG_SZ", dir.to_string_lossy().to_string()),
        ("UninstallString", "REG_SZ", format!("\"{exe}\" --remove")),
        ("NoModify", "REG_DWORD", "1".into()),
        ("NoRepair", "REG_DWORD", "1".into()),
        ("EstimatedSize", "REG_DWORD", size_kb.to_string()),
    ] {
        reg_set(name, kind, &value)?;
    }
    board_files(Some(&exe));
    report(1.0, &crate::i18n::tr("Done"));
    Ok(())
}

/// The whiteboard's files (.inkb) open with InputForge, and it's offered for
/// DWS Whiteboard's (.wboard). While InkForge is installed too, .inkb stays
/// its own, and InputForge is only offered. None takes it all back.
fn board_files(exe: Option<&str>) {
    let reg = |args: &[&str]| Command::new("reg.exe").args(args).creation_flags(NO_WINDOW).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    const PROG: &str = r"HKCU\Software\Classes\InputForge.Board";
    const INKB: &str = r"HKCU\Software\Classes\.inkb";
    const OLD: &str = r"HKCU\Software\Classes\InkForge.Board\shell\open\command";
    let opens = reg(&["query", INKB, "/ve"]).unwrap_or_default();
    match exe {
        Some(e) => {
            reg(&["add", PROG, "/ve", "/d", "InputForge whiteboard", "/f"]);
            reg(&["add", &format!(r"{PROG}\DefaultIcon"), "/ve", "/d", &format!("\"{e}\",0"), "/f"]);
            reg(&["add", &format!(r"{PROG}\shell\open\command"), "/ve", "/d", &format!("\"{e}\" \"%1\""), "/f"]);
            for ext in [".inkb", ".wboard"] {
                reg(&["add", &format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids"), "/v", "InputForge.Board", "/t", "REG_NONE", "/f"]);
            }
            let inkforge = opens.contains("InkForge.Board") && reg(&["query", OLD, "/ve"]).and_then(|t| quoted(&t)).is_some_and(|p| Path::new(&p).is_file());
            if !inkforge {
                reg(&["add", INKB, "/ve", "/d", "InputForge.Board", "/f"]);
            }
        }
        None => {
            reg(&["delete", PROG, "/f"]);
            for ext in [".inkb", ".wboard"] {
                reg(&["delete", &format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids"), "/v", "InputForge.Board", "/f"]);
            }
            if opens.contains("InputForge.Board") {
                reg(&["delete", INKB, "/ve", "/f"]);
            }
        }
    }
    unsafe {
        use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

/// The program of a command line as the registry gives it: `… "C:\…\x.exe" "%1"`.
fn quoted(text: &str) -> Option<String> {
    let rest = &text[text.find('"')? + 1..];
    Some(rest[..rest.find('"')?].to_string())
}

/// InputForge was called Easy Keys: that install (its program, shortcuts and
/// entry in Windows) goes. Its data moved to InputForge's folder already, or
/// will on the first start; a data.db left beside the old program stays.
fn remove_old_name() {
    let _ = close_exe("easykeys.exe");
    let old = crate::data::OLD_NAME;
    for d in [&windows::Win32::UI::Shell::FOLDERID_Programs, &windows::Win32::UI::Shell::FOLDERID_Desktop] {
        if let Some(l) = known_folder(d) {
            let _ = std::fs::remove_file(l.join(format!("{old}.lnk")));
        }
    }
    let _ = Command::new("reg.exe").args(["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\EasyKeys", "/f"]).creation_flags(NO_WINDOW).output();
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(base).join("Programs").join(old);
        let _ = std::fs::remove_file(dir.join("easykeys.exe"));
        let _ = std::fs::remove_file(dir.join("easykeys.log"));
        // Gone if nothing else is left in it.
        let _ = std::fs::remove_dir(&dir);
    }
}

fn remove(dir: &Path, data: bool, report: &dyn Fn(f32, &str)) -> Result<(), String> {
    report(0.1, &crate::i18n::tr("Closing InputForge"));
    close_running()?;
    report(0.35, &crate::i18n::tr("Turning off start with Windows"));
    let _ = crate::startup::sync(false, false);
    report(0.6, &crate::i18n::tr("Removing shortcuts"));
    for l in [start_menu_link(), desktop_link()].into_iter().flatten() {
        let _ = std::fs::remove_file(l);
    }
    report(0.8, &crate::i18n::tr("Removing InputForge from Windows"));
    reg_delete();
    board_files(None);
    crate::locks::explorer::menu(false);
    // This exe is in that folder: it goes once this window closes.
    let what = if data { format!("rmdir /s /q \"{}\"", dir.display()) } else { format!("del /f /q \"{}\" \"{}\"", dir.join(EXE).display(), dir.join("inputforge.log").display()) };
    let _ = Command::new("cmd.exe").args(["/c", &format!("ping 127.0.0.1 -n 3 >nul & {what}")]).creation_flags(NO_WINDOW | 0x0000_0008).spawn();
    report(1.0, &crate::i18n::tr("Done"));
    Ok(())
}

// ---------------------------------------------------------------- window

/// A folder picker. Runs on the UI thread (it's modal).
fn pick_folder(title: &str) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    use windows::core::HSTRING;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = d.GetOptions().ok()?;
        d.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = d.SetTitle(&HSTRING::from(title));
        d.Show(None).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

pub fn run(mode: Mode) {
    // `--auto` (an update started from InputForge): install right away, then
    // start the new version.
    let auto = matches!(mode, Mode::Install) && std::env::args().any(|a| a == "--auto");
    let Ok(w) = SetupWindow::new() else { return };
    if crate::i18n::system() == "ar" {
        crate::i18n::set("ar");
        // The Arabic font (the installer's layout stays as it is).
        w.global::<crate::ui::Theme>().set_rtl(true);
    }
    w.set_version(VERSION.into());
    let current = installed();
    let dir = current.as_ref().map(|(d, _)| d.clone()).unwrap_or_else(default_dir);
    w.set_install_dir(dir.to_string_lossy().to_string().into());
    match mode {
        Mode::Remove => {
            w.set_mode("remove".into());
            // Run from the installed copy: that's the folder to remove.
            let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
            if let Some(h) = here {
                w.set_install_dir(h.to_string_lossy().to_string().into());
            }
        }
        Mode::Install => {
            w.set_mode("install".into());
            let kind = match &current {
                None => "fresh",
                Some((_, v)) => {
                    w.set_installed_version(v.clone().into());
                    match version_parts(v).cmp(&version_parts(VERSION)) {
                        std::cmp::Ordering::Less => "update",
                        std::cmp::Ordering::Equal => "reinstall",
                        std::cmp::Ordering::Greater => "older",
                    }
                }
            };
            w.set_kind(kind.into());
            w.set_can_choose_dir(current.is_none());
            w.set_desktop_shortcut(current.is_none() || desktop_link().is_some_and(|l| l.exists()));
        }
    }

    let weak = w.as_weak();
    w.on_close_window(move || {
        if let Some(w) = weak.upgrade() {
            let _ = w.hide();
        }
        let _ = slint::quit_event_loop();
    });

    let weak = w.as_weak();
    w.on_change_dir(move || {
        let Some(w) = weak.upgrade() else { return };
        if let Some(p) = pick_folder(&crate::i18n::tr("Where should InputForge go?")) {
            let p = if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("InputForge")) { p } else { p.join("InputForge") };
            w.set_install_dir(p.to_string_lossy().to_string().into());
            match refuse_dir(&p) {
                Some(why) => {
                    w.set_dir_note(why.into());
                    w.set_dir_refused(true);
                }
                None => {
                    w.set_dir_note("".into());
                    w.set_dir_refused(false);
                }
            }
        }
    });

    let weak = w.as_weak();
    w.on_secondary(move || {
        if let Some(w) = weak.upgrade() {
            let _ = w.hide();
        }
        let _ = slint::quit_event_loop();
    });

    let weak = w.as_weak();
    w.on_primary(move || {
        let Some(w) = weak.upgrade() else { return };
        let phase = w.get_phase().to_string();
        let removing = w.get_mode() == "remove";
        if phase == "done" {
            if !removing {
                let exe = PathBuf::from(w.get_install_dir().to_string()).join(EXE);
                let _ = Command::new(&exe).current_dir(exe.parent().unwrap_or(Path::new("."))).spawn();
            }
            let _ = w.hide();
            let _ = slint::quit_event_loop();
            return;
        }
        if w.get_dir_refused() && !removing {
            return;
        }
        w.set_phase("working".into());
        w.set_progress(0.0);
        let dir = PathBuf::from(w.get_install_dir().to_string());
        let desktop = w.get_desktop_shortcut();
        let data = w.get_remove_data();
        let weak = w.as_weak();
        std::thread::spawn(move || {
            let report = |p: f32, step: &str| {
                let (weak, step) = (weak.clone(), step.to_string());
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.set_progress(p);
                        w.set_step(step.into());
                    }
                });
                // Long enough to read each step.
                std::thread::sleep(std::time::Duration::from_millis(220));
            };
            let r = if removing { remove(&dir, data, &report) } else { install(&dir, desktop, &report) };
            let _ = slint::invoke_from_event_loop(move || {
                let Some(w) = weak.upgrade() else { return };
                match r {
                    Ok(()) if auto => {
                        let exe = PathBuf::from(w.get_install_dir().to_string()).join(EXE);
                        let _ = Command::new(&exe).current_dir(exe.parent().unwrap_or(Path::new("."))).spawn();
                        let _ = w.hide();
                        let _ = slint::quit_event_loop();
                    }
                    Ok(()) => w.set_phase("done".into()),
                    Err(e) => {
                        w.set_message(e.into());
                        w.set_phase("failed".into());
                    }
                }
            });
        });
    });

    let _ = w.show();
    if auto {
        w.invoke_primary();
    }
    let _ = slint::run_event_loop();
}

#[cfg(test)]
mod tests {
    /// `cargo test closes_a_program_run_as_administrator -- --ignored`: Windows
    /// may ask for administrator rights, twice. Not from an administrator's
    /// shell, where closing it is never refused.
    #[test]
    #[ignore = "starts a program as administrator"]
    fn closes_a_program_run_as_administrator() {
        use super::{Command, CommandExt, NO_WINDOW};
        let exe = std::env::temp_dir().join("inputforge-admin-test.exe");
        let name = "inputforge-admin-test.exe";
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &exe).unwrap();
        let start = format!("Start-Process '{}' -ArgumentList '-n 60 127.0.0.1' -Verb RunAs -WindowStyle Hidden", exe.display());
        assert!(Command::new("powershell.exe").args(["-NoProfile", "-Command", &start]).creation_flags(NO_WINDOW).status().unwrap().success());
        let refused = !Command::new("taskkill.exe").args(["/F", "/IM", name]).creation_flags(NO_WINDOW).output().unwrap().status.success();
        assert!(refused, "it wasn't running as administrator");
        assert_eq!(super::close_exe(name), Ok(()));
        std::thread::sleep(std::time::Duration::from_millis(300));
        // Only possible once it's closed.
        std::fs::remove_file(&exe).unwrap();
    }
}

#[cfg(test)]
mod board_file_tests {
    #[test]
    fn the_program_of_a_command() {
        assert_eq!(super::quoted("    (Default)    REG_SZ    \"C:\\Apps\\x.exe\" \"%1\"\r\n").as_deref(), Some("C:\\Apps\\x.exe"));
        assert_eq!(super::quoted("nothing here"), None);
    }
}
