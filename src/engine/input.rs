//! Sending keys and mouse input. Every event carries `TAG` in dwExtraInfo, so
//! the hooks recognise InputForge's own input and let it through untouched.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP,
    MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

/// "EKEY": marks input InputForge sent itself.
pub const TAG: usize = 0x454B_4559;

/// Keys that need the extended-key flag (right Ctrl/Alt, navigation block…).
fn is_extended(vk: u16) -> bool {
    matches!(
        vk,
        0xA3 | 0xA5 | 0x90 | 0x2C | 0x03 | 0x2D | 0x2E | 0x21..=0x28 | 0x5B | 0x5C | 0x5D | 0x6F
            | 0xAD..=0xB7
    )
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn key_input(vk: u16, down: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: TAG },
        },
    }
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, data: i32, dx: i32, dy: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: TAG },
        },
    }
}

pub fn key(vk: u16, down: bool) {
    send(&[key_input(vk, down)]);
}

/// Presses or releases a mouse button by its InputForge name. Wheel names send
/// one notch (on press only). Returns false for names it doesn't know.
pub fn mouse_button(name: &str, down: bool) -> bool {
    let (flags, data) = match (name, down) {
        ("LButton", true) => (MOUSEEVENTF_LEFTDOWN, 0),
        ("LButton", false) => (MOUSEEVENTF_LEFTUP, 0),
        ("RButton", true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        ("RButton", false) => (MOUSEEVENTF_RIGHTUP, 0),
        ("MButton", true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        ("MButton", false) => (MOUSEEVENTF_MIDDLEUP, 0),
        ("XButton1", true) => (MOUSEEVENTF_XDOWN, 1),
        ("XButton1", false) => (MOUSEEVENTF_XUP, 1),
        ("XButton2", true) => (MOUSEEVENTF_XDOWN, 2),
        ("XButton2", false) => (MOUSEEVENTF_XUP, 2),
        ("WheelUp", true) => (MOUSEEVENTF_WHEEL, 120),
        ("WheelDown", true) => (MOUSEEVENTF_WHEEL, -120),
        ("WheelRight", true) => (MOUSEEVENTF_HWHEEL, 120),
        ("WheelLeft", true) => (MOUSEEVENTF_HWHEEL, -120),
        ("WheelUp" | "WheelDown" | "WheelRight" | "WheelLeft", false) => return true,
        _ => return false,
    };
    send(&[mouse_input(flags, data, 0, 0)]);
    true
}

pub fn move_mouse(relative: bool, x: i32, y: i32) {
    if relative {
        send(&[mouse_input(MOUSEEVENTF_MOVE, 0, x, y)]);
    } else {
        unsafe {
            let _ = SetCursorPos(x, y);
        }
    }
}

/// Sends a key (keyboard or mouse) down or up.
pub fn press(key: &crate::data::Key, down: bool) {
    match key {
        crate::data::Key::Kb(vk) => self::key(*vk, down),
        crate::data::Key::Mouse(name) => {
            mouse_button(name, down);
        }
        // On InputForge's virtual controller.
        crate::data::Key::Pad(name) => crate::gamepad::press(name, down),
    }
}
