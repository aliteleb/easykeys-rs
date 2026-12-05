//! Installing, updating and removing Easy Keys, with its own window
//! (ui/setup.slint), the way NectarLink does it: no wizard pages.
//!
//! "Easy Keys Setup.exe" is this same program. Opened under a name with
//! "setup" in it (or with `--setup`) it installs itself: for the current
//! user, in %LOCALAPPDATA%\Programs\Easy Keys by default, because Easy Keys
//! keeps data.db next to itself and must be able to write it there. The
//! installed copy, run with `--remove` (Windows Settings > Apps), removes
//! itself.

use crate::ui::SetupWindow;
use slint::ComponentHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXE: &str = "easykeys.exe";
const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\EasyKeys";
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
    base.join("Programs").join("Easy Keys")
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
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Programs).map(|d| d.join("Easy Keys.lnk"))
}

fn desktop_link() -> Option<PathBuf> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Desktop).map(|d| d.join("Easy Keys.lnk"))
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

/// Where Easy Keys is installed now, and which version.
fn installed() -> Option<(PathBuf, String)> {
    let dir = PathBuf::from(reg_get("InstallLocation")?);
    dir.join(EXE).exists().then(|| (dir, reg_get("DisplayVersion").unwrap_or_default()))
}

fn version_parts(v: &str) -> Vec<u32> {
    v.split(['.', '-']).map(|p| p.parse().unwrap_or(0)).collect()
}

/// Why a folder can't take Easy Keys, if it can't.
fn refuse_dir(dir: &Path) -> Option<String> {
    if std::fs::create_dir_all(dir).is_err() {
        return Some(crate::i18n::tr("Easy Keys can't create this folder. Pick another one."));
    }
    let probe = dir.join(".easykeys-write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            None
        }
        Err(_) => Some(crate::i18n::tr("Easy Keys keeps its settings next to itself, so it needs a folder you can write to.")),
    }
}

// ---------------------------------------------------------------- steps

/// Closes a running Easy Keys (not this process). Asks for administrator
/// rights when it runs as administrator.
fn close_running() -> Result<(), String> {
    let me = std::process::id().to_string();
    let running = || {
        Command::new("tasklist.exe")
            .args(["/FI", "IMAGENAME eq easykeys.exe", "/FI", &format!("PID ne {me}"), "/FO", "CSV", "/NH"])
            .creation_flags(NO_WINDOW)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("easykeys.exe"))
            .unwrap_or(false)
    };
    if !running() {
        return Ok(());
    }
    let filter = format!("PID ne {me}");
    let _ = Command::new("taskkill.exe").args(["/F", "/IM", EXE, "/FI", &filter]).creation_flags(NO_WINDOW).output();
    std::thread::sleep(std::time::Duration::from_millis(400));
    if running() {
        // It runs as administrator: closing it needs the same.
        let _ = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &format!("Start-Process taskkill -ArgumentList '/F','/IM','{EXE}','/FI','{filter}' -Verb RunAs -Wait -WindowStyle Hidden")])
            .creation_flags(NO_WINDOW)
            .output();
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    if running() { Err(crate::i18n::tr("Easy Keys is still running. Close it from the tray icon, then try again.")) } else { Ok(()) }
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
    Err(crate::trf!("Couldn't copy Easy Keys into place: {}", last))
}

fn install(dir: &Path, desktop: bool, report: &dyn Fn(f32, &str)) -> Result<(), String> {
    report(0.05, &crate::i18n::tr("Closing Easy Keys"));
    close_running()?;
    report(0.25, &crate::i18n::tr("Copying Easy Keys"));
    if let Some(problem) = refuse_dir(dir) {
        return Err(problem);
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = dir.join(EXE);
    if me != target {
        copy_retry(&me, &target)?;
    }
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
        ("DisplayName", "REG_SZ", "Easy Keys".to_string()),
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
    report(1.0, &crate::i18n::tr("Done"));
    Ok(())
}

fn remove(dir: &Path, data: bool, report: &dyn Fn(f32, &str)) -> Result<(), String> {
    report(0.1, &crate::i18n::tr("Closing Easy Keys"));
    close_running()?;
    report(0.35, &crate::i18n::tr("Turning off start with Windows"));
    let _ = crate::startup::sync(false, false);
    report(0.6, &crate::i18n::tr("Removing shortcuts"));
    for l in [start_menu_link(), desktop_link()].into_iter().flatten() {
        let _ = std::fs::remove_file(l);
    }
    report(0.8, &crate::i18n::tr("Removing Easy Keys from Windows"));
    reg_delete();
    // This exe is in that folder: it goes once this window closes.
    let what = if data { format!("rmdir /s /q \"{}\"", dir.display()) } else { format!("del /f /q \"{}\" \"{}\"", dir.join(EXE).display(), dir.join("easykeys.log").display()) };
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
    // `--auto` (an update started from Easy Keys): install right away, then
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
        if let Some(p) = pick_folder(&crate::i18n::tr("Where should Easy Keys go?")) {
            let p = if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Easy Keys")) { p } else { p.join("Easy Keys") };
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
