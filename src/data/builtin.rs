//! Built-in commands every install has: Windows shortcuts, editing, browser,
//! media, microphone, mouse and apps. Same data.db format as user macros, with
//! Group "BuiltIn" (they can't be edited or deleted).

use serde_json::{Value, json};

// Virtual-key codes.
const WIN: u16 = 91;
const CTRL: u16 = 162;
const SHIFT: u16 = 160;
const ALT: u16 = 164;

fn kd(vk: u16) -> String {
    format!("Keyboard; {vk}; Down;")
}
fn ku(vk: u16) -> String {
    format!("Keyboard; {vk}; Up;")
}

/// Press a shortcut: keys down in order, then up in reverse.
fn combo(keys: &[u16]) -> Vec<String> {
    let mut v: Vec<String> = keys.iter().map(|k| kd(*k)).collect();
    v.extend(keys.iter().rev().map(|k| ku(*k)));
    v
}

struct Def {
    name: &'static str,
    cat: &'static str,
    desc: &'static str,
    kind: &'static str,
    press: Vec<String>,
    hold: Vec<String>,
    release: Vec<String>,
    /// Buttons pressed while holding: (device, key, steps).
    holds: Vec<(&'static str, &'static str, Vec<String>)>,
}

fn simple(name: &'static str, cat: &'static str, desc: &'static str, keys: &[u16]) -> Def {
    Def { name, cat, desc, kind: "NoRepeat", press: combo(keys), hold: vec![], release: vec![], holds: vec![] }
}

/// Keeps `held` down while the trigger is held, tapping `tap` on each press
/// (Alt + Tab style: hold to keep the switcher open).
fn held(name: &'static str, cat: &'static str, desc: &'static str, held: &[u16], tap: u16) -> Def {
    let mut press: Vec<String> = held.iter().map(|k| kd(*k)).collect();
    press.extend([kd(tap), "Sleep; 25;".into(), ku(tap)]);
    let release = held.iter().rev().map(|k| ku(*k)).collect();
    Def { name, cat, desc, kind: "Advanced", press, hold: vec![], release, holds: vec![] }
}

fn launch(name: &'static str, desc: &'static str, path: &str) -> Def {
    Def { name, cat: "Apps", desc, kind: "NoRepeat", press: vec![format!("LaunchApp; {path}; ;")], hold: vec![], release: vec![], holds: vec![] }
}

fn click(button: &str, times: usize) -> Vec<String> {
    let mut v = Vec::new();
    for i in 0..times {
        if i > 0 {
            v.push("Sleep; 40;".into());
        }
        v.push(format!("Mouse; {button}; Down;"));
        v.push(format!("Mouse; {button}; Up;"));
    }
    v
}

fn defs() -> Vec<Def> {
    let k = |c: char| c as u16;
    vec![
        // Windows
        held("Alt + Tab", "Windows", "Switch between apps (hold to pick)", &[ALT], 9),
        Def {
            name: "Alt + Tab (Wheel)",
            cat: "Windows",
            desc: "Hold to open the app switcher, scroll to pick, let go to switch",
            kind: "Advanced",
            press: vec![kd(ALT), kd(9), "Sleep; 25;".into(), ku(9)],
            hold: vec![],
            release: vec![ku(ALT)],
            holds: vec![("Mouse", "WheelUp", combo(&[SHIFT, 9])), ("Mouse", "WheelDown", combo(&[9]))],
        },
        Def { name: "Alt + Esc", cat: "Windows", desc: "Cycle through apps", kind: "Advanced", press: vec![kd(ALT), "Sleep; 25;".into(), kd(27)], hold: vec![], release: vec![ku(ALT), "Sleep; 25;".into(), ku(27)], holds: vec![] },
        simple("Start + Tab", "Windows", "Open task view", &[WIN, 9]),
        simple("Windows + D", "Windows", "Show|Hide Desktop", &[WIN, k('D')]),
        simple("Start Menu", "Windows", "Open the Start menu", &[WIN]),
        simple("Lock PC", "Windows", "Lock the computer", &[WIN, k('L')]),
        simple("File Explorer", "Windows", "Open File Explorer", &[WIN, k('E')]),
        simple("Run", "Windows", "Open the Run box", &[WIN, k('R')]),
        simple("Windows Settings", "Windows", "Open Settings", &[WIN, k('I')]),
        simple("Search", "Windows", "Open Windows search", &[WIN, k('S')]),
        simple("Notifications", "Windows", "Open notifications and calendar", &[WIN, k('N')]),
        simple("Quick Settings", "Windows", "Wi-Fi, sound, Bluetooth", &[WIN, k('A')]),
        simple("Clipboard History", "Windows", "Open clipboard history", &[WIN, k('V')]),
        simple("Emoji Panel", "Windows", "Open emoji and symbols", &[WIN, 190]),
        simple("Task Manager", "Windows", "Open Task Manager", &[CTRL, SHIFT, 27]),
        simple("Switch Language", "Windows", "Next keyboard language", &[WIN, 32]),
        simple("Project Screen", "Windows", "Display mode for a second screen", &[WIN, k('P')]),
        simple("Game Bar", "Windows", "Open Xbox Game Bar", &[WIN, k('G')]),
        simple("Screenshot", "Windows", "Print Screen", &[44]),
        simple("Snip Screen", "Windows", "Snip part of the screen", &[WIN, SHIFT, k('S')]),
        simple("Record Clip", "Windows", "Record the last moments (Game Bar)", &[WIN, ALT, k('G')]),
        simple("Magnifier Zoom In", "Windows", "Zoom the screen in", &[WIN, 187]),
        simple("Magnifier Zoom Out", "Windows", "Zoom the screen out", &[WIN, 189]),
        // Window
        simple("Close Window", "Window", "Alt + F4", &[ALT, 115]),
        simple("Minimize All", "Window", "Minimize every window", &[WIN, k('M')]),
        simple("Maximize Window", "Window", "Maximize the window in front", &[WIN, 38]),
        simple("Minimize Window", "Window", "Minimize the window in front", &[WIN, 40]),
        simple("Snap Left", "Window", "Snap window to the left half", &[WIN, 37]),
        simple("Snap Right", "Window", "Snap window to the right half", &[WIN, 39]),
        simple("Move To Next Monitor", "Window", "Move window to the other screen", &[WIN, SHIFT, 39]),
        simple("Full Screen", "Window", "F11", &[122]),
        // Virtual desktops
        simple("New Desktop", "Desktops", "Add a virtual desktop", &[WIN, CTRL, k('D')]),
        simple("Next Desktop", "Desktops", "Go to the desktop on the right", &[WIN, CTRL, 39]),
        simple("Previous Desktop", "Desktops", "Go to the desktop on the left", &[WIN, CTRL, 37]),
        simple("Close Desktop", "Desktops", "Close this virtual desktop", &[WIN, CTRL, 115]),
        // Editing
        simple("Copy", "Editing", "Ctrl + C", &[CTRL, k('C')]),
        simple("Cut", "Editing", "Ctrl + X", &[CTRL, k('X')]),
        simple("Paste", "Editing", "Ctrl + V", &[CTRL, k('V')]),
        simple("Paste Plain Text", "Editing", "Ctrl + Shift + V", &[CTRL, SHIFT, k('V')]),
        simple("Undo", "Editing", "Ctrl + Z", &[CTRL, k('Z')]),
        simple("Redo", "Editing", "Ctrl + Y", &[CTRL, k('Y')]),
        simple("Select All", "Editing", "Ctrl + A", &[CTRL, k('A')]),
        simple("Save", "Editing", "Ctrl + S", &[CTRL, k('S')]),
        simple("Find", "Editing", "Ctrl + F", &[CTRL, k('F')]),
        simple("Print", "Editing", "Ctrl + P", &[CTRL, k('P')]),
        simple("Delete Word", "Editing", "Ctrl + Backspace", &[CTRL, 8]),
        simple("Rename", "Editing", "F2", &[113]),
        simple("Refresh", "Editing", "F5", &[116]),
        simple("Enter", "Editing", "Press Enter", &[13]),
        simple("Escape", "Editing", "Press Esc", &[27]),
        // Browser
        simple("New Tab", "Browser", "Ctrl + T", &[CTRL, k('T')]),
        simple("Close Tab", "Browser", "Ctrl + W", &[CTRL, k('W')]),
        simple("Reopen Closed Tab", "Browser", "Ctrl + Shift + T", &[CTRL, SHIFT, k('T')]),
        simple("Next Tab", "Browser", "Ctrl + Tab", &[CTRL, 9]),
        simple("Previous Tab", "Browser", "Ctrl + Shift + Tab", &[CTRL, SHIFT, 9]),
        simple("Back", "Browser", "Go back", &[166]),
        simple("Forward", "Browser", "Go forward", &[167]),
        simple("New Window", "Browser", "Ctrl + N", &[CTRL, k('N')]),
        simple("Incognito Window", "Browser", "Ctrl + Shift + N", &[CTRL, SHIFT, k('N')]),
        simple("Address Bar", "Browser", "Ctrl + L", &[CTRL, k('L')]),
        simple("Zoom In", "Browser", "Ctrl + Plus", &[CTRL, 187]),
        simple("Zoom Out", "Browser", "Ctrl + Minus", &[CTRL, 189]),
        simple("Reset Zoom", "Browser", "Ctrl + 0", &[CTRL, k('0')]),
        simple("Downloads", "Browser", "Ctrl + J", &[CTRL, k('J')]),
        simple("History", "Browser", "Ctrl + H", &[CTRL, k('H')]),
        // Audio
        Def { name: "Volume Up", cat: "Audio", desc: "Raise the volume", kind: "NoRepeat", press: [combo(&[175]), combo(&[175]), combo(&[175])].concat(), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Volume Down", cat: "Audio", desc: "Lower the volume", kind: "NoRepeat", press: [combo(&[174]), combo(&[174]), combo(&[174])].concat(), hold: vec![], release: vec![], holds: vec![] },
        simple("Mute Sound", "Audio", "Mute or unmute the speakers", &[173]),
        simple("Media Play/Pause", "Audio", "Play or pause", &[179]),
        simple("Next Track", "Audio", "Skip to the next track", &[176]),
        simple("Previous Track", "Audio", "Back to the previous track", &[177]),
        simple("Stop Media", "Audio", "Stop playing", &[178]),
        // Microphone
        Def { name: "Mute Mic", cat: "Microphone", desc: "Mutes the system microphone.", kind: "NoRepeat", press: vec!["MuteMic;".into()], hold: vec![], release: vec![], holds: vec![] },
        // Mouse
        Def { name: "Double Click", cat: "Mouse", desc: "Two left clicks", kind: "NoRepeat", press: click("LButton", 2), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Triple Click", cat: "Mouse", desc: "Select a whole line", kind: "NoRepeat", press: click("LButton", 3), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Middle Click", cat: "Mouse", desc: "Open links in a new tab", kind: "NoRepeat", press: click("MButton", 1), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Right Click", cat: "Mouse", desc: "Context menu", kind: "NoRepeat", press: click("RButton", 1), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Auto Clicker", cat: "Mouse", desc: "Clicks while held", kind: "Repeat", press: [click("LButton", 1), vec!["Sleep; 30;".into()]].concat(), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Hold Left Click", cat: "Mouse", desc: "Holds the left button while this is held", kind: "Advanced", press: vec!["Mouse; LButton; Down;".into()], hold: vec![], release: vec!["Mouse; LButton; Up;".into()], holds: vec![] },
        Def { name: "Scroll Up", cat: "Mouse", desc: "One wheel notch up", kind: "NoRepeat", press: vec!["Mouse; Wheel; Up;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Scroll Down", cat: "Mouse", desc: "One wheel notch down", kind: "NoRepeat", press: vec!["Mouse; Wheel; Down;".into()], hold: vec![], release: vec![], holds: vec![] },
        // Apps
        launch("Calculator", "Open Calculator", "calc.exe"),
        launch("Notepad", "Open Notepad", "notepad.exe"),
        launch("Command Prompt", "Open Command Prompt", "cmd.exe"),
        launch("PowerShell", "Open PowerShell", "powershell.exe"),
        launch("Paint", "Open Paint", "mspaint.exe"),
        launch("Control Panel", "Open Control Panel", "control.exe"),
        launch("Sound Settings", "Open sound settings", "ms-settings:sound"),
        launch("Display Settings", "Open display settings", "ms-settings:display"),
        launch("Bluetooth Settings", "Open Bluetooth settings", "ms-settings:bluetooth"),
    ]
}

/// Adds missing built-in commands, brings existing ones up to date, and keeps them in catalog order after the user's macros.
/// Returns true when something changed.
pub fn ensure(macros: &mut Vec<Value>) -> bool {
    let catalog = defs();
    let before = macros.clone();
    for d in &catalog {
        let mut fresh = json!({
            "Name": d.name, "Type": d.kind, "Group": "BuiltIn", "Category": d.cat, "Desc": d.desc,
            "Color": "", "Profile": "", "OnPress": d.press, "WhileHolding": d.hold, "OnRelease": d.release,
        });
        if !d.holds.is_empty() {
            fresh["WhileHoldingKeys"] = json!(d.holds.iter().map(|(dev, key, steps)| json!({ "Device": dev, "Key": key, "Steps": steps })).collect::<Vec<_>>());
        }
        // Built-ins can't be edited: they always match this catalog.
        if let Some(m) = macros.iter_mut().find(|m| m["Group"] == "BuiltIn" && m["Name"].as_str() == Some(d.name)) {
            *m = fresh;
        } else if !macros.iter().any(|m| m["Name"].as_str() == Some(d.name)) {
            macros.push(fresh);
        }
    }
    let rank = |m: &Value| {
        if m["Group"] != "BuiltIn" {
            return 0;
        }
        1 + catalog.iter().position(|d| m["Name"].as_str() == Some(d.name)).unwrap_or(catalog.len())
    };
    macros.sort_by_key(rank);
    *macros != before
}
