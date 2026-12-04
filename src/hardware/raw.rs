//! Raw Input for the mouse side buttons, so a side button can be told apart
//! by the mouse it came from (a "RawMouse" hardware map). Only runs while such
//! a map exists; the low-level hook then leaves those XButtons to this path.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
    RIDI_DEVICENAME, RID_INPUT, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, RegisterClassW,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WNDCLASSW,
};
use windows::core::w;

/// Bit 0: XButton1 (button 4), bit 1: XButton2 (button 5) are driven by raw input.
pub static RAW_BUTTONS: AtomicU8 = AtomicU8::new(0);

type Handler = Box<dyn Fn(u16, u16, u8, bool) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();
static IDS: Mutex<Option<HashMap<isize, (u16, u16)>>> = Mutex::new(None);

/// Starts listening (once); `on_button(vid, pid, 4|5, down)`.
pub fn start(on_button: impl Fn(u16, u16, u8, bool) + Send + Sync + 'static) {
    if HANDLER.set(Box::new(on_button)).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("raw mouse".into()).spawn(|| unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("EasyKeysRawMouse"), ..Default::default() };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EasyKeysRawMouse"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst), None) else {
            return;
        };
        let dev = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd };
        if RegisterRawInputDevices(&[dev], std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_err() {
            crate::log::warn("raw mouse input could not be registered");
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

fn ids(device: HANDLE) -> Option<(u16, u16)> {
    let mut cache = IDS.lock().unwrap();
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(v) = cache.get(&(device.0 as isize)) {
        return Some(*v);
    }
    let mut len = 0u32;
    unsafe {
        GetRawInputDeviceInfoW(Some(device), RIDI_DEVICENAME, None, &mut len);
        let mut buf = vec![0u16; len as usize + 1];
        GetRawInputDeviceInfoW(Some(device), RIDI_DEVICENAME, Some(buf.as_mut_ptr() as _), &mut len);
        let name = String::from_utf16_lossy(&buf).to_ascii_uppercase();
        let hex = |tag: &str| -> Option<u16> {
            let i = name.find(tag)? + tag.len();
            u16::from_str_radix(name.get(i..i + 4)?, 16).ok()
        };
        let v = (hex("VID_")?, hex("PID_")?);
        cache.insert(device.0 as isize, v);
        Some(v)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_INPUT {
        let mut raw = RAWINPUT::default();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let got = unsafe {
            GetRawInputData(HRAWINPUT(lp.0 as _), RID_INPUT, Some(&mut raw as *mut _ as _), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32)
        };
        if got != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE.0 && !raw.header.hDevice.is_invalid() {
            let flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags };
            let events = [(0x0040u16, 4u8, true), (0x0080, 4, false), (0x0100, 5, true), (0x0200, 5, false)];
            for (bit, button, down) in events {
                if flags & bit != 0
                    && let Some((vid, pid)) = ids(raw.header.hDevice)
                    && let Some(h) = HANDLER.get()
                {
                    h(vid, pid, button, down);
                }
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub fn set_raw_buttons(mask: u8) {
    RAW_BUTTONS.store(mask, Ordering::Relaxed);
}
