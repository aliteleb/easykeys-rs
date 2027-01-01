//! Windows' folders: what's selected there, the line in their right-click
//! menu, and deleting or moving once a file is free.

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDispatch, IServiceProvider,
};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowExW, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible};
use windows::core::{HSTRING, Interface, PCWSTR, w};

fn class(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// The window that was in front, for `selection`: asked before ours opens.
pub fn front() -> isize {
    unsafe { GetForegroundWindow() }.0 as isize
}

/// What's selected in the folder in front (or on the desktop). Also with
/// Windows' own "file in use" message or the taskbar in front: the folder
/// behind it. On a thread of its own (Explorer may not answer).
pub fn selection(front: isize) -> Vec<PathBuf> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let out = selected(HWND(front as _)).unwrap_or_default();
        if com {
            CoUninitialize();
        }
        out
    }
}

/// `selection`, given up after a moment.
pub fn selection_soon(front: isize) -> Vec<PathBuf> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(selection(front));
    });
    rx.recv_timeout(std::time::Duration::from_millis(1500)).unwrap_or_default()
}

unsafe fn selected(front: HWND) -> Option<Vec<PathBuf>> {
    unsafe {
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let c = class(front);
        let browser: IShellBrowser = if c == "Progman" || c == "WorkerW" {
            let (at, none, mut h) = (VARIANT::from(0i32), VARIANT::default(), 0i32);
            browser_of(&all.FindWindowSW(&at, &none, SWC_DESKTOP, &mut h, SWFO_NEEDDISPATCH).ok()?)?
        } else {
            let folder = if c == "CabinetWClass" { front } else { behind(front)? };
            // Its tabs are all in the list, under the same window: the one
            // that shows is the first of its children.
            let tab = FindWindowExW(Some(folder), None, w!("ShellTabWindowClass"), PCWSTR::null()).unwrap_or_default();
            let mut one = None;
            for i in 0..all.Count().ok()? {
                let Ok(d) = all.Item(&VARIANT::from(i)) else { continue };
                if d.cast::<IWebBrowserApp>().ok().and_then(|w| w.HWND().ok()).is_none_or(|h| h.0 as isize != folder.0 as isize) {
                    continue;
                }
                let Some(b) = browser_of(&d) else { continue };
                let shows = tab.is_invalid() || b.GetWindow().is_ok_and(|h| h == tab);
                if shows || one.is_none() {
                    one = Some(b);
                }
                if shows {
                    break;
                }
            }
            one?
        };
        let view: IFolderView = browser.QueryActiveShellView().ok()?.cast().ok()?;
        let items: IShellItemArray = view.Items(SVGIO_SELECTION).ok()?;
        let n = items.GetCount().ok()?;
        Some((0..n).filter_map(|i| items.GetItemAt(i).ok()).filter_map(|i| path_of(&i)).collect())
    }
}

unsafe fn browser_of(d: &IDispatch) -> Option<IShellBrowser> {
    unsafe { d.cast::<IServiceProvider>().ok()?.QueryService(&SID_STopLevelBrowser).ok() }
}

/// The folder window behind another of Explorer's (a message, the taskbar).
fn behind(front: HWND) -> Option<HWND> {
    unsafe extern "system" fn one(h: HWND, l: LPARAM) -> windows::core::BOOL {
        unsafe {
            if class(h) == "CabinetWClass" && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                *(l.0 as *mut HWND) = h;
                return false.into();
            }
        }
        true.into()
    }
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(front, Some(&mut pid));
        if !crate::engine::foreground::process_path(pid)?.to_lowercase().ends_with("\\explorer.exe") {
            return None;
        }
        let mut found = HWND::default();
        let _ = EnumWindows(Some(one), LPARAM(&mut found as *mut _ as isize));
        (!found.is_invalid()).then_some(found)
    }
}

fn path_of(i: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

// ---------------------------------------------------------------- deleting and moving

/// To the Recycle Bin (Windows asks first when something can't go there).
/// Err: Windows' number, or nothing when the user said no.
pub fn recycle(paths: &[PathBuf], owner: isize) -> Result<(), Option<u32>> {
    act(paths, None, owner)
}

/// Into another folder. Windows shows how far it is, and asks about names
/// that are there already.
pub fn move_to(paths: &[PathBuf], to: &Path, owner: isize) -> Result<(), Option<u32>> {
    act(paths, Some(to), owner)
}

fn act(paths: &[PathBuf], to: Option<&Path>, owner: isize) -> Result<(), Option<u32>> {
    let run = || unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        let keep = FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOF_NOERRORUI;
        op.SetOperationFlags(if to.is_some() { keep } else { keep | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING })?;
        if owner != 0 {
            let _ = op.SetOwnerWindow(HWND(owner as _));
        }
        let item = |p: &Path| SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(p.as_os_str()), None);
        let folder = to.map(item).transpose()?;
        for p in paths {
            match &folder {
                Some(f) => op.MoveItem(&item(p)?, f, PCWSTR::null(), None)?,
                None => op.DeleteItem(&item(p)?, None)?,
            }
        }
        op.PerformOperations()?;
        Ok::<bool, windows::core::Error>(op.GetAnyOperationsAborted()?.as_bool())
    };
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let r = run();
        if com {
            CoUninitialize();
        }
        // (With no messages of its own, one that failed counts as called off.)
        let left = || paths.iter().any(|p| p.exists());
        match r {
            Ok(false) => Ok(()),
            Ok(true) if !left() => Ok(()),
            Ok(true) => Err(if super::free(paths) { None } else { Some(32) }),
            Err(e) => Err(Some((e.code().0 & 0xFFFF) as u32)),
        }
    }
}

/// Windows' own dialog for choosing files, or a folder. On a thread of its own.
pub fn choose(folder: bool, title: &str, owner: isize) -> Vec<PathBuf> {
    let ask = || unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        // (Share-aware: else it refuses a file that's in use, the very ones
        // that are looked for.)
        let more = if folder { FOS_PICKFOLDERS } else { FOS_ALLOWMULTISELECT | FOS_SHAREAWARE | FOS_FILEMUSTEXIST };
        d.SetOptions(d.GetOptions()? | FOS_FORCEFILESYSTEM | more)?;
        d.SetTitle(&HSTRING::from(title))?;
        d.Show((owner != 0).then_some(HWND(owner as _)))?;
        let all = d.GetResults()?;
        Ok::<_, windows::core::Error>((0..all.GetCount()?).filter_map(|i| all.GetItemAt(i).ok()).filter_map(|i| path_of(&i)).collect::<Vec<_>>())
    };
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let r = ask().unwrap_or_default();
        if com {
            CoUninitialize();
        }
        r
    }
}

// ---------------------------------------------------------------- the right-click menu

const PLACES: [&str; 3] = [r"Software\Classes\*\shell\InputForge.Who", r"Software\Classes\Directory\shell\InputForge.Who", r"Software\Classes\Drive\shell\InputForge.Who"];

/// The word before the path in the menu's command (src/main.rs).
pub const WHO: &str = "--who";

/// The line "Who's using this?" in the right-click menu of files, folders and
/// disks: there, in the app's language and for this copy of it, or gone.
/// Whether it's in Windows 11's own menu (else it's under "Show more options").
pub fn menu(on: bool) -> bool {
    // One at a time: at the start, for the setting and for the language.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.display().to_string();
    let command = format!("\"{exe}\" {WHO} \"%1\"");
    let text = crate::i18n::tr("Who's using this?");
    let top = super::win11::set(on, &text, &exe);
    for p in PLACES {
        let inner = format!("{p}\\command");
        // (What's in the new menu shows in the old one by itself. A disk's
        // line can't be in the new one.)
        if !on || (top && !p.contains("Drive")) {
            if read(p, "MUIVerb").is_some() {
                unsafe {
                    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(p));
                }
            }
            continue;
        }
        let same = |k: &str, v: &str, want: &str| read(k, v).as_deref() == Some(want);
        if same(p, "MUIVerb", &text) && same(&inner, "", &command) {
            continue;
        }
        write(p, "MUIVerb", &text);
        write(p, "Icon", &format!("\"{exe}\",0"));
        // Also with several selected.
        write(p, "MultiSelectModel", "Player");
        write(&inner, "", &command);
    }
    top
}

fn read(key: &str, value: &str) -> Option<String> {
    read_in(HKEY_CURRENT_USER, key, value)
}

pub fn read_in(root: HKEY, key: &str, value: &str) -> Option<String> {
    let mut buf = vec![0u16; 2048];
    let mut n = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(root, &HSTRING::from(key), &HSTRING::from(value), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut n)) };
    r.is_ok().then(|| String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]))
}

pub fn write(key: &str, value: &str, text: &str) {
    unsafe {
        let mut k = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut k, None).is_ok() {
            let data: Vec<u8> = text.encode_utf16().chain(Some(0)).flat_map(|c| c.to_le_bytes()).collect();
            let _ = RegSetValueExW(k, &HSTRING::from(value), None, REG_SZ, Some(&data));
            let _ = RegCloseKey(k);
        }
    }
}

// ---------------------------------------------------------------- from the menu to the running copy

fn left() -> PathBuf {
    crate::data::data_dir().join("who")
}

/// Another start was given paths from the menu: left for the copy that runs.
/// Explorer may start one for each of the files selected, all at once, so
/// each leaves a file of its own.
pub fn leave(paths: &[PathBuf]) {
    let text: Vec<String> = paths.iter().map(|p| p.to_string_lossy().to_string()).collect();
    let d = left();
    let _ = std::fs::create_dir_all(&d);
    let me = std::process::id();
    let tmp = d.join(format!("{me}.tmp"));
    if std::fs::write(&tmp, text.join("\n")).is_ok() {
        let _ = std::fs::rename(&tmp, d.join(format!("{me}.txt")));
    }
}

/// The paths other starts left (just now: not one that never came through).
pub fn take() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for f in std::fs::read_dir(left()).into_iter().flatten().flatten() {
        let p = f.path();
        if p.extension().is_some_and(|e| e == "txt") {
            let new = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < 300));
            if let Ok(t) = std::fs::read_to_string(&p)
                && new
            {
                out.extend(t.lines().filter(|l| !l.is_empty()).map(PathBuf::from));
            }
            let _ = std::fs::remove_file(&p);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A path as the menu gives it: a disk comes as `C:"` (its last \ makes the
/// quote after it a part of the text).
pub fn clean(p: &str) -> PathBuf {
    let p = p.trim().trim_end_matches('"');
    if p.len() == 2 && p.ends_with(':') { format!("{p}\\") } else { p.to_string() }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_from_the_menu() {
        assert_eq!(clean("D:\""), PathBuf::from("D:\\"));
        assert_eq!(clean(r"D:\a b\c.txt"), PathBuf::from(r"D:\a b\c.txt"));
    }

    /// With a folder window open: how many are selected in it (no names).
    #[test]
    #[ignore = "needs a folder window that's open"]
    fn reads_what_is_selected() {
        let mut all = Vec::new();
        super::super::each_window(|h| {
            if class(h) == "CabinetWClass" {
                all.push(h.0 as isize);
            }
        });
        println!("{} folder windows", all.len());
        for h in all {
            let t = std::time::Instant::now();
            let n = std::thread::spawn(move || selection(h)).join().unwrap().len();
            println!("{n} selected, read in {} ms", t.elapsed().as_millis());
        }
        // The desktop, and a window that isn't a folder's.
        let desk = unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("Progman"), PCWSTR::null()) }.unwrap();
        println!("desktop: {:?}", std::thread::spawn({ let d = desk.0 as isize; move || selection(d) }).join().unwrap().len());
        assert!(selection(0).is_empty());
    }

    #[test]
    fn moves_and_says_why_not() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = std::env::temp_dir().join(format!("inputforge-move-{}", std::process::id()));
        std::fs::create_dir_all(d.join("to")).unwrap();
        let (a, b) = (d.join("a.txt"), d.join("b.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        // (On a thread of its own, as the app does.)
        let go = |p: PathBuf| {
            let to = d.join("to");
            std::thread::spawn(move || move_to(&[p], &to, 0)).join().unwrap()
        };
        assert_eq!(go(a.clone()), Ok(()));
        assert!(!a.exists() && d.join("to").join("a.txt").exists());
        let keep = std::fs::OpenOptions::new().read(true).share_mode(0).open(&b).unwrap();
        assert!(matches!(go(b.clone()), Err(Some(_))));
        assert!(b.exists());
        drop(keep);
        assert_eq!(go(b.clone()), Ok(()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// For real, with files of its own: one that's held stays where it is, and
    /// says so; once it's let go it moves, and then goes to the Recycle Bin.
    #[test]
    #[ignore = "leaves two tiny files in the Recycle Bin"]
    fn held_then_moved_then_deleted() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = std::env::temp_dir().join(format!("inputforge-who-{}", std::process::id()));
        let to = d.join("to");
        std::fs::create_dir_all(&to).unwrap();
        let all: Vec<PathBuf> = ["\u{645}\u{644}\u{641} one.txt", "two.txt"].iter().map(|n| d.join(n)).collect();
        for p in &all {
            std::fs::write(p, "try").unwrap();
        }
        // Shared for reading only, as many programs keep theirs.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&all[0]).unwrap();
        let one = &all[..1];
        println!("free while held: {}", crate::locks::free(one));
        assert!(!crate::locks::free(one));
        let (del, mov) = (recycle(one, 0), move_to(one, &to, 0));
        println!("held: delete {del:?}, move {mov:?}");
        assert!(del.is_err() && mov.is_err() && all[0].exists());
        drop(held);
        assert!(crate::locks::free(one));
        move_to(&all, &to, 0).unwrap();
        let there: Vec<PathBuf> = all.iter().map(|p| to.join(p.file_name().unwrap())).collect();
        assert!(all.iter().all(|p| !p.exists()) && there.iter().all(|p| p.exists()));
        recycle(&there, 0).unwrap();
        assert!(there.iter().all(|p| !p.exists()));
        println!("moved, then deleted");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
