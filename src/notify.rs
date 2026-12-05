//! Windows notifications (a balloon from a short-lived tray icon of our own,
//! which Windows 10/11 shows as a normal notification).

use windows::Win32::UI::Shell::{NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, IMAGE_ICON, LR_DEFAULTSIZE, LoadImageW, WINDOW_EX_STYLE, WINDOW_STYLE};
use windows::core::{PCWSTR, w};

fn copy(dst: &mut [u16], s: &str) {
    for (i, c) in s.encode_utf16().take(dst.len() - 1).enumerate() {
        dst[i] = c;
    }
}

/// Shows a notification; `warn` picks the warning icon. Returns at once.
pub fn show(title: &str, text: &str, warn: bool) {
    // In InputForge's own look when it can.
    if crate::overlay::notice(crate::overlay::Notice { title: title.into(), text: text.into(), color: None, warn }) {
        return;
    }
    let (title, text) = (title.to_string(), text.to_string());
    std::thread::spawn(move || unsafe {
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("InputForge notice"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) else { return };
        let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok();
        let icon = LoadImageW(module.map(Into::into), PCWSTR(1 as _), IMAGE_ICON, 16, 16, LR_DEFAULTSIZE).ok();
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 0xE5,
            uFlags: NIF_INFO | NIF_TIP | if icon.is_some() { NIF_ICON } else { Default::default() },
            dwInfoFlags: if warn { NIIF_WARNING } else { NIIF_INFO },
            ..Default::default()
        };
        if let Some(i) = icon {
            nid.hIcon = windows::Win32::UI::WindowsAndMessaging::HICON(i.0);
        }
        copy(&mut nid.szTip, "InputForge");
        copy(&mut nid.szInfoTitle, &title);
        copy(&mut nid.szInfo, &text);
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            std::thread::sleep(std::time::Duration::from_secs(12));
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        let _ = DestroyWindow(hwnd);
    });
}
