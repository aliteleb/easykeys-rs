//! Raw Input, so a button can be told apart by the mouse it came from:
//! side buttons 4 and 5 and wheel tilt ("RawMouse" hardware maps), and while
//! learning, keys sent by a mouse (Redragon and many unbranded mice send
//! keyboard keys from their extra buttons).
//!
//! The mouse part only runs while a RawMouse map exists or while learning;
//! the low-level hook then leaves those buttons to this path. Raw keyboard
//! input is only asked for while learning: while it's on, Windows skips our
//! own keyboard hook when our window is in front.

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RIDI_DEVICENAME, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, PostMessageW, RegisterClassW,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WNDCLASSW,
};
use windows::core::w;

/// Which mouse buttons raw input drives (the hook blocks them):
/// bit 0 XButton1 (button 4), bit 1 XButton2 (5), bit 2 tilt left (6), bit 3 tilt right (7).
pub static RAW_BUTTONS: AtomicU8 = AtomicU8::new(0);

/// The bit in RAW_BUTTONS for a raw button number.
pub fn bit(button: u8) -> u8 {
    match button {
        4 => 1,
        5 => 2,
        6 => 4,
        7 => 8,
        _ => 0,
    }
}

/// The InputForge name of a raw button number.
pub fn generic_name(button: u8) -> &'static str {
    match button {
        4 => "XButton1",
        5 => "XButton2",
        6 => "WheelLeft",
        _ => "WheelRight",
    }
}

pub enum RawEvent {
    /// A mouse button: 4, 5, or 6/7 for a wheel tilt (one event per notch, down only).
    Button { vid: u16, pid: u16, button: u8, down: bool },
    /// A key, with the device it came from (only while learning).
    Key { vid: u16, pid: u16, vk: u16, down: bool },
}

type Handler = Box<dyn Fn(RawEvent) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();
static IDS: Mutex<Option<HashMap<isize, (u16, u16)>>> = Mutex::new(None);
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
const KEYS_ON: u32 = WM_APP + 1;
const KEYS_OFF: u32 = WM_APP + 2;

/// Starts listening (once).
pub fn start(on_event: impl Fn(RawEvent) + Send + Sync + 'static) {
    if HANDLER.set(Box::new(on_event)).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("raw input".into()).spawn(|| unsafe {
        crate::priority::first();
        let inst = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("InputForgeRawMouse"), ..Default::default() };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("InputForgeRawMouse"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst), None) else {
            return;
        };
        HWND_RAW.store(hwnd.0 as isize, Ordering::Relaxed);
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

/// Keys with their device on (while learning) or off.
pub fn listen_keys(on: bool) {
    // The window may still be starting.
    for _ in 0..20 {
        let h = HWND_RAW.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), if on { KEYS_ON } else { KEYS_OFF }, WPARAM(0), LPARAM(0));
            }
            return;
        }
        if !on {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// VID and PID from a device path: USB ("VID_046D&PID_C53F") or Bluetooth
/// ("VID&0002046d_PID&b023").
pub fn path_ids(path: &str) -> Option<(u16, u16)> {
    let name = path.to_ascii_uppercase();
    let hex_at = |i: usize| u16::from_str_radix(name.get(i..i + 4)?, 16).ok();
    let find = |tag: &str| -> Option<u16> {
        if let Some(i) = name.find(&format!("{tag}_")) {
            return hex_at(i + tag.len() + 1);
        }
        let i = name.find(&format!("{tag}&"))? + tag.len() + 1;
        // Bluetooth: the VID has a 4-digit source prefix.
        if tag == "VID" { hex_at(i + 4) } else { hex_at(i) }
    };
    Some((find("VID")?, find("PID")?))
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
        let v = path_ids(&String::from_utf16_lossy(&buf))?;
        cache.insert(device.0 as isize, v);
        Some(v)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        KEYS_ON | KEYS_OFF => {
            let dev = if msg == KEYS_ON {
                RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd }
            } else {
                RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_REMOVE, hwndTarget: HWND::default() }
            };
            unsafe {
                let _ = RegisterRawInputDevices(&[dev], std::mem::size_of::<RAWINPUTDEVICE>() as u32);
            }
            return LRESULT(0);
        }
        WM_INPUT => {
            let mut raw = RAWINPUT::default();
            let mut size = std::mem::size_of::<RAWINPUT>() as u32;
            let got = unsafe {
                GetRawInputData(HRAWINPUT(lp.0 as _), RID_INPUT, Some(&mut raw as *mut _ as _), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32)
            };
            let Some(h) = HANDLER.get() else { return LRESULT(0) };
            if got == u32::MAX || raw.header.hDevice.is_invalid() {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            if raw.header.dwType == RIM_TYPEMOUSE.0 {
                let (flags, data) = unsafe { (raw.data.mouse.Anonymous.Anonymous.usButtonFlags, raw.data.mouse.Anonymous.Anonymous.usButtonData) };
                let events = [(0x0040u16, 4u8, true), (0x0080, 4, false), (0x0100, 5, true), (0x0200, 5, false)];
                for (bit, button, down) in events {
                    if flags & bit != 0
                        && let Some((vid, pid)) = ids(raw.header.hDevice)
                    {
                        h(RawEvent::Button { vid, pid, button, down });
                    }
                }
                // Wheel tilt (RI_MOUSE_HWHEEL): one event per notch.
                if flags & 0x0800 != 0
                    && let Some((vid, pid)) = ids(raw.header.hDevice)
                {
                    let button = if (data as i16) < 0 { 6 } else { 7 };
                    h(RawEvent::Button { vid, pid, button, down: true });
                }
            } else if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
                let k = unsafe { raw.data.keyboard };
                if k.VKey != 0 && k.VKey != 0xFF
                    && let Some((vid, pid)) = ids(raw.header.hDevice)
                {
                    h(RawEvent::Key { vid, pid, vk: k.VKey, down: k.Flags & 1 == 0 });
                }
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub fn set_raw_buttons(mask: u8) {
    RAW_BUTTONS.store(mask, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_from_paths() {
        assert_eq!(super::path_ids(r"\\?\HID#VID_046D&PID_C53F&MI_02#9&abc"), Some((0x046D, 0xC53F)));
        assert_eq!(super::path_ids(r"\\?\HID#{00001124-0000-1000-8000-00805f9b34fb}_VID&0002046d_PID&b023&Col01#8&1"), Some((0x046D, 0xB023)));
    }
}
