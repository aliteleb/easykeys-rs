//! Starting a game: a launcher's link (steam://…), a program, or an Xbox app.
//! Everything goes through the shell, so a game that needs administrator
//! rights gets Windows' usual prompt instead of failing.

use super::{Game, LaunchKind};
use crate::i18n::tr;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

/// The started program's process, when there is one (not for links).
pub struct Started(pub Option<HANDLE>);

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

// The handle is only waited on and closed, from whichever thread holds it.
unsafe impl Send for Started {}

/// Starts `g`. The error is for the user ("the file isn't there anymore").
pub fn start(g: &Game) -> Result<Started, String> {
    let l = &g.launch;
    if l.target.is_empty() {
        return Err(tr("There's nothing to start this game with."));
    }
    // An Xbox app goes through Explorer, the one way they start reliably.
    let (file, args, dir) = match l.kind {
        LaunchKind::Url if l.target.starts_with("shell:") => ("explorer.exe".to_string(), l.target.clone(), String::new()),
        LaunchKind::Url => (l.target.clone(), String::new(), String::new()),
        LaunchKind::File => {
            if !std::path::Path::new(&l.target).is_file() && !std::path::Path::new(&l.dir).join(&l.target).is_file() {
                return Err(tr("The game's file isn't there anymore. It may have been moved or uninstalled."));
            }
            let dir = if l.dir.is_empty() { std::path::Path::new(&l.target).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default() } else { l.dir.clone() };
            (l.target.clone(), l.args.clone(), dir)
        }
    };
    unsafe {
        // The shell wants COM on the calling thread (harmless when it's there).
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
    let (file, args, dir) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(dir));
    let pcw = |s: &HSTRING| if s.is_empty() { PCWSTR::null() } else { PCWSTR(s.as_ptr()) };
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: pcw(&file),
        lpParameters: pcw(&args),
        lpDirectory: pcw(&dir),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(Started((!info.hProcess.is_invalid()).then_some(info.hProcess))),
        Err(e) => Err(match l.kind {
            LaunchKind::Url => crate::trf!("{} didn't open. Is it installed?", g.source.name()) + &format!(" ({})", e.message()),
            LaunchKind::File => tr("The game didn't start.") + &format!(" ({})", e.message()),
        }),
    }
}
