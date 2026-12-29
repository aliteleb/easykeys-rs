//! Windows' open and save boxes (on the UI thread: they're modal).

use std::path::PathBuf;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem, SIGDN_FILESYSPATH};
use windows::core::{HSTRING, PCWSTR};

/// The window the boxes belong to.
static OWNER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn set_owner(hwnd: isize) {
    OWNER.store(hwnd, std::sync::atomic::Ordering::Relaxed);
}

fn owner() -> Option<HWND> {
    let h = OWNER.load(std::sync::atomic::Ordering::Relaxed);
    (h != 0).then_some(HWND(h as _))
}

fn path_of(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

/// (name, "*.png;*.jpg") pairs.
fn filters(list: &[(String, &str)]) -> (Vec<HSTRING>, Vec<HSTRING>) {
    (list.iter().map(|(n, _)| HSTRING::from(n.as_str())).collect(), list.iter().map(|(_, p)| HSTRING::from(*p)).collect())
}

pub fn open(title: &str, list: &[(String, &str)], multi: bool) -> Vec<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(d) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return Vec::new() };
        let (names, pats) = filters(list);
        let specs: Vec<COMDLG_FILTERSPEC> = names.iter().zip(&pats).map(|(n, p)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(p.as_ptr()) }).collect();
        let _ = d.SetFileTypes(&specs);
        let _ = d.SetTitle(&HSTRING::from(title));
        if let Ok(o) = d.GetOptions() {
            let _ = d.SetOptions(o | FOS_FORCEFILESYSTEM | if multi { FOS_ALLOWMULTISELECT } else { Default::default() });
        }
        if d.Show(owner()).is_err() {
            return Vec::new();
        }
        let Ok(items) = d.GetResults() else { return Vec::new() };
        let n = items.GetCount().unwrap_or(0);
        (0..n).filter_map(|i| items.GetItemAt(i).ok()).filter_map(|it| path_of(&it)).collect()
    }
}

/// A place to save to, with `name` suggested and `ext` (without the dot) added.
pub fn save(title: &str, name: &str, list: &[(String, &str)], ext: &str) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let (names, pats) = filters(list);
        let specs: Vec<COMDLG_FILTERSPEC> = names.iter().zip(&pats).map(|(n, p)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(p.as_ptr()) }).collect();
        let _ = d.SetFileTypes(&specs);
        let _ = d.SetTitle(&HSTRING::from(title));
        let _ = d.SetFileName(&HSTRING::from(clean_name(name)));
        let _ = d.SetDefaultExtension(&HSTRING::from(ext));
        if let Ok(o) = d.GetOptions() {
            let _ = d.SetOptions(o | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT);
        }
        d.Show(owner()).ok()?;
        path_of(&d.GetResult().ok()?)
    }
}

/// A file name without characters Windows refuses.
pub fn clean_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c }).collect();
    let t = t.trim().trim_end_matches('.').to_string();
    if t.is_empty() { "board".into() } else { t }
}

/// Opens a folder in Explorer.
pub fn reveal(p: &std::path::Path) {
    let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
}
