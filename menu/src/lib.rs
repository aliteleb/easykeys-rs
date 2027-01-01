//! "Who's using this?" in Windows 11's right-click menu. That menu only takes
//! lines that come from a package with a DLL like this one; the text and what
//! to start are what InputForge left in HKCU\Software\InputForge
//! (src/locks/win11.rs). Without them there's no line.

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, CloseHandle, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::core::*;

/// Also in the package's manifest (src/locks/win11.rs).
const ID: GUID = GUID::from_u128(0x3f0d7c52_8a41_4e0b_9b1e_6c5d2a94e7b3);

/// Objects out there: the DLL stays until they're let go of.
static USED: AtomicI32 = AtomicI32::new(0);

fn setting(name: &str) -> Option<String> {
    let mut buf = vec![0u16; 2048];
    let mut n = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Software\\InputForge"), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut n)) };
    if r.is_err() {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]);
    (!s.is_empty()).then_some(s)
}

#[implement(IExplorerCommand)]
struct Line;

impl Line {
    fn new() -> Line {
        USED.fetch_add(1, Ordering::SeqCst);
        Line
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        USED.fetch_sub(1, Ordering::SeqCst);
    }
}

impl IExplorerCommand_Impl for Line_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        unsafe { SHStrDupW(&HSTRING::from(setting("MenuText").unwrap_or_else(|| "InputForge".into()))) }
    }
    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        let exe = setting("MenuExe").ok_or(E_NOTIMPL)?;
        unsafe { SHStrDupW(&HSTRING::from(format!("{exe},0"))) }
    }
    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(ID)
    }
    fn GetState(&self, _: Ref<IShellItemArray>, _: BOOL) -> Result<u32> {
        let there = setting("MenuText").is_some() && setting("MenuExe").is_some_and(|e| std::path::Path::new(&e).is_file());
        Ok(if there { ECS_ENABLED } else { ECS_HIDDEN }.0 as u32)
    }
    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        let (Some(exe), Some(items)) = (setting("MenuExe"), items.as_ref()) else { return Ok(()) };
        let mut paths = Vec::new();
        unsafe {
            for i in 0..items.GetCount()? {
                let Ok(p) = items.GetItemAt(i).and_then(|x| x.GetDisplayName(SIGDN_FILESYSPATH)) else { continue };
                if let Ok(s) = p.to_string() {
                    paths.push(s);
                }
                CoTaskMemFree(Some(p.0 as _));
            }
        }
        for line in commands(&exe, &paths) {
            start(&line)?;
        }
        Ok(())
    }
    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

/// `"exe" --who "path" "path"…`, in as many as Windows' longest command asks for.
fn commands(exe: &str, paths: &[String]) -> Vec<String> {
    let head = format!("\"{exe}\" --who");
    let mut out: Vec<String> = Vec::new();
    for p in paths {
        // (A \ before the closing quote is written twice.)
        let end = p.len() - p.trim_end_matches('\\').len();
        let arg = format!(" \"{p}{}\"", "\\".repeat(end));
        match out.last_mut() {
            Some(l) if l.encode_utf16().count() + arg.encode_utf16().count() < 32_000 => l.push_str(&arg),
            _ => out.push(format!("{head}{arg}")),
        }
    }
    out
}

/// Starts it as a program of its own: one started from a package would be
/// given that package's private copy of %LOCALAPPDATA%.
fn start(line: &str) -> Result<()> {
    /// PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE
    const OUTSIDE: u32 = 4;
    unsafe {
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        let mut room = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr() as *mut c_void);
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
        UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY as usize, Some(&OUTSIDE as *const u32 as _), 4, None, None)?;
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = list;
        let mut pi = PROCESS_INFORMATION::default();
        let mut line: Vec<u16> = line.encode_utf16().chain(Some(0)).collect();
        let r = CreateProcessW(None, Some(PWSTR(line.as_mut_ptr())), None, None, false, EXTENDED_STARTUPINFO_PRESENT, None, None, &si.StartupInfo, &mut pi);
        DeleteProcThreadAttributeList(list);
        r?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let line: IUnknown = Line::new().into();
        unsafe { line.query(iid, out).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        USED.fetch_add(if lock.as_bool() { 1 } else { -1 }, Ordering::SeqCst);
        Ok(())
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if class.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = std::ptr::null_mut();
        if *class != ID {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let f: IUnknown = Factory.into();
        f.query(iid, out)
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if USED.load(Ordering::SeqCst) == 0 { S_OK } else { S_FALSE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let s = |v: &[&str]| commands(r"C:\a b\x.exe", &v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(s(&[r"D:\", r"D:\c d\e.txt"]), [r#""C:\a b\x.exe" --who "D:\\" "D:\c d\e.txt""#]);
        assert!(s(&[]).is_empty());
        let many: Vec<String> = (0..900).map(|i| format!(r"D:\{}\{i}.txt", "folder ".repeat(12))).collect();
        let all = commands("x.exe", &many);
        assert!(all.len() > 1 && all.iter().all(|l| l.len() < 32_767));
        assert_eq!(all.iter().map(|l| l.matches(".txt").count()).sum::<usize>(), 900);
    }
}
