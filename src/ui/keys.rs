//! Names for keys and mouse buttons, as the page shows them.

use super::Chip;

pub fn vk_name(vk: u16) -> String {
    let fixed = match vk {
        3 => "Break", 8 => "Backspace", 9 => "Tab", 12 => "Clear", 13 => "Enter", 16 => "Shift", 17 => "Ctrl", 18 => "Alt",
        19 => "Pause", 20 => "Caps Lock", 27 => "Esc", 32 => "Space", 33 => "Page Up", 34 => "Page Down", 35 => "End",
        36 => "Home", 37 => "Left", 38 => "Up", 39 => "Right", 40 => "Down", 41 => "Select", 42 => "Print", 43 => "Execute",
        44 => "Print Screen", 45 => "Insert", 46 => "Delete", 47 => "Help", 91 => "Win", 92 => "Right Win", 93 => "Menu",
        95 => "Sleep", 106 => "Num *", 107 => "Num +", 108 => "Num Sep", 109 => "Num -", 110 => "Num .", 111 => "Num /",
        144 => "Num Lock", 145 => "Scroll Lock", 160 => "Left Shift", 161 => "Right Shift", 162 => "Left Ctrl",
        163 => "Right Ctrl", 164 => "Left Alt", 165 => "Right Alt", 166 => "Browser Back", 167 => "Browser Forward",
        168 => "Browser Refresh", 169 => "Browser Stop", 170 => "Browser Search", 171 => "Browser Favorites",
        172 => "Browser Home", 173 => "Volume Mute", 174 => "Volume Down", 175 => "Volume Up", 176 => "Next Track",
        177 => "Previous Track", 178 => "Media Stop", 179 => "Play / Pause", 180 => "Mail", 181 => "Media Select",
        182 => "App 1", 183 => "App 2", 186 => ";", 187 => "=", 188 => ",", 189 => "-", 190 => ".", 191 => "/", 192 => "`",
        219 => "[", 220 => "\\", 221 => "]", 222 => "'", 226 => r"\ (ISO)", 250 => "Play", 251 => "Zoom",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    match vk {
        48..=57 => ((b'0' + (vk - 48) as u8) as char).to_string(),
        65..=90 => ((b'A' + (vk - 65) as u8) as char).to_string(),
        96..=105 => format!("Num {}", vk - 96),
        112..=135 => format!("F{}", vk - 111),
        _ => format!("Key {vk}"),
    }
}

fn short_name(vk: u16) -> Option<&'static str> {
    Some(match vk {
        160 => "Shift",
        161 => "R Shift",
        162 => "Ctrl",
        163 => "R Ctrl",
        164 => "Alt",
        165 => "R Alt",
        91 => "Win",
        92 => "R Win",
        _ => return None,
    })
}

pub const STD_MOUSE: [&str; 10] =
    ["LButton", "RButton", "MButton", "XButton1", "XButton2", "WheelUp", "WheelDown", "WheelLeft", "WheelRight", "Wheel"];

pub fn is_std_mouse(key: &str) -> bool {
    STD_MOUSE.contains(&key)
}

fn mouse_name(key: &str) -> Option<&'static str> {
    Some(match key {
        "LButton" => "Left Click",
        "RButton" => "Right Click",
        "MButton" => "Middle Click",
        "XButton1" => "Back (X1)",
        "XButton2" => "Forward (X2)",
        "WheelUp" => "Wheel Up",
        "WheelDown" => "Wheel Down",
        "WheelLeft" => "Wheel Left",
        "WheelRight" => "Wheel Right",
        "Wheel" => "Wheel",
        _ => return None,
    })
}

/// A gamepad button's name (Xbox names), full or short.
pub fn pad_name(key: &str, short: bool) -> String {
    // A PlayStation controller connected: its own names.
    if crate::gamepad::live().playstation
        && let Some((full, small)) = ps_name(key)
    {
        return crate::i18n::tr(if short { small } else { full });
    }
    let (full, small) = match key {
        "Back" => (crate::i18n::mark("View"), crate::i18n::mark("View")),
        "Start" => (crate::i18n::mark("Menu"), crate::i18n::mark("Menu")),
        "Guide" => (crate::i18n::mark("Xbox button"), crate::i18n::mark("Xbox")),
        "LS" => (crate::i18n::mark("Left stick click"), crate::i18n::mark("LS")),
        "RS" => (crate::i18n::mark("Right stick click"), crate::i18n::mark("RS")),
        "Up" => (crate::i18n::mark("D-pad Up"), crate::i18n::mark("D-pad ↑")),
        "Down" => (crate::i18n::mark("D-pad Down"), crate::i18n::mark("D-pad ↓")),
        "Left" => (crate::i18n::mark("D-pad Left"), crate::i18n::mark("D-pad ←")),
        "Right" => (crate::i18n::mark("D-pad Right"), crate::i18n::mark("D-pad →")),
        "LT" => (crate::i18n::mark("Left trigger (LT)"), crate::i18n::mark("LT")),
        "RT" => (crate::i18n::mark("Right trigger (RT)"), crate::i18n::mark("RT")),
        "LB" => (crate::i18n::mark("Left bumper (LB)"), crate::i18n::mark("LB")),
        "RB" => (crate::i18n::mark("Right bumper (RB)"), crate::i18n::mark("RB")),
        "Touch" => (crate::i18n::mark("Touchpad click"), crate::i18n::mark("Touchpad")),
        k => (k, k),
    };
    crate::i18n::tr(if short { small } else { full })
}

/// A PlayStation controller's names for the buttons that differ.
fn ps_name(key: &str) -> Option<(&'static str, &'static str)> {
    use crate::i18n::mark;
    Some(match key {
        "A" => (mark("Cross ×"), "×"),
        "B" => (mark("Circle ○"), "○"),
        "X" => (mark("Square □"), "□"),
        "Y" => (mark("Triangle △"), "△"),
        "LB" => ("L1", "L1"),
        "RB" => ("R1", "R1"),
        "LT" => ("L2", "L2"),
        "RT" => ("R2", "R2"),
        "LS" => (mark("Left stick click (L3)"), "L3"),
        "RS" => (mark("Right stick click (R3)"), "R3"),
        "Back" => (mark("Share / Create"), mark("Share")),
        "Start" => ("Options", "Options"),
        "Guide" => (mark("PS button"), "PS"),
        _ => return None,
    })
}

pub fn label(device: &str, key: &str, short: bool) -> String {
    if device == "Gamepad" {
        return pad_name(key, short);
    }
    if device == "Keyboard" {
        let vk: u16 = key.parse().unwrap_or(0);
        if short && let Some(s) = short_name(vk) {
            return s.into();
        }
        return vk_name(vk);
    }
    mouse_name(key).map(str::to_string).unwrap_or_else(|| key.to_string())
}

pub fn chip(device: &str, key: &str) -> Chip {
    let kind = if device == "Keyboard" {
        0
    } else if device == "Gamepad" {
        4
    } else if key.starts_with("Wheel") {
        2
    } else if is_std_mouse(key) {
        1
    } else {
        3
    };
    Chip { text: label(device, key, true).into(), kind }
}

/// Gamepad buttons, for pickers (in bindings, not macros).
pub fn pad_group() -> (&'static str, Vec<(&'static str, String)>) {
    (crate::i18n::mark("GAMEPAD"), crate::gamepad::BUTTONS.iter().filter(|(n, _)| *n != "Touch" || crate::gamepad::live().playstation).map(|(n, _)| ("Gamepad", n.to_string())).collect())
}

/// Key groups for pickers: (title, [(device, key)]); show titles with `tr`.
pub fn groups() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let kb = |v: &[u16]| v.iter().map(|k| ("Keyboard", k.to_string())).collect::<Vec<_>>();
    let range = |a: u16, b: u16| (a..=b).map(|k| ("Keyboard", k.to_string())).collect::<Vec<_>>();
    vec![
        (crate::i18n::mark("MOUSE"), ["LButton", "RButton", "MButton", "XButton1", "XButton2", "WheelUp", "WheelDown", "WheelLeft", "WheelRight"].iter().map(|k| ("Mouse", k.to_string())).collect()),
        (crate::i18n::mark("LETTERS"), range(65, 90)),
        (crate::i18n::mark("NUMBERS"), range(48, 57)),
        (crate::i18n::mark("FUNCTION"), range(112, 135)),
        (crate::i18n::mark("MODIFIERS"), kb(&[160, 161, 162, 163, 164, 165, 91, 92, 93, 20])),
        (crate::i18n::mark("NAVIGATION & EDITING"), kb(&[27, 9, 13, 32, 8, 45, 46, 36, 35, 33, 34, 37, 38, 39, 40, 44, 145, 19])),
        (crate::i18n::mark("NUMPAD"), kb(&[96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 109, 110, 111, 144])),
        (crate::i18n::mark("MEDIA & BROWSER"), range(166, 183)),
        (crate::i18n::mark("SYMBOLS"), kb(&[186, 187, 188, 189, 190, 191, 192, 219, 220, 221, 222, 226])),
    ]
}
