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
    Def { name, cat: crate::i18n::mark("Apps"), desc, kind: "NoRepeat", press: vec![format!("LaunchApp; {path}; ;")], hold: vec![], release: vec![], holds: vec![] }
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
        held("Alt + Tab", crate::i18n::mark("Windows"), crate::i18n::mark("Switch between apps (hold to pick)"), &[ALT], 9),
        Def {
            name: "Alt + Tab (Wheel)",
            cat: crate::i18n::mark("Windows"),
            desc: crate::i18n::mark("Hold to open the app switcher, scroll to pick, let go to switch"),
            kind: "Advanced",
            press: vec![kd(ALT), kd(9), "Sleep; 25;".into(), ku(9)],
            hold: vec![],
            release: vec![ku(ALT)],
            holds: vec![("Mouse", "WheelUp", combo(&[SHIFT, 9])), ("Mouse", "WheelDown", combo(&[9]))],
        },
        Def { name: "Alt + Esc", cat: crate::i18n::mark("Windows"), desc: crate::i18n::mark("Cycle through apps"), kind: "Advanced", press: vec![kd(ALT), "Sleep; 25;".into(), kd(27)], hold: vec![], release: vec![ku(ALT), "Sleep; 25;".into(), ku(27)], holds: vec![] },
        simple("Start + Tab", crate::i18n::mark("Windows"), crate::i18n::mark("Open task view"), &[WIN, 9]),
        simple("Windows + D", crate::i18n::mark("Windows"), crate::i18n::mark("Show|Hide Desktop"), &[WIN, k('D')]),
        simple("Start Menu", crate::i18n::mark("Windows"), crate::i18n::mark("Open the Start menu"), &[WIN]),
        simple("Lock PC", crate::i18n::mark("Windows"), crate::i18n::mark("Lock the computer"), &[WIN, k('L')]),
        simple("File Explorer", crate::i18n::mark("Windows"), crate::i18n::mark("Open File Explorer"), &[WIN, k('E')]),
        simple("Run", crate::i18n::mark("Windows"), crate::i18n::mark("Open the Run box"), &[WIN, k('R')]),
        simple("Windows Settings", crate::i18n::mark("Windows"), crate::i18n::mark("Open Settings"), &[WIN, k('I')]),
        simple("Search", crate::i18n::mark("Windows"), crate::i18n::mark("Open Windows search"), &[WIN, k('S')]),
        simple("Notifications", crate::i18n::mark("Windows"), crate::i18n::mark("Open notifications and calendar"), &[WIN, k('N')]),
        simple("Quick Settings", crate::i18n::mark("Windows"), crate::i18n::mark("Wi-Fi, sound, Bluetooth"), &[WIN, k('A')]),
        simple("Clipboard History", crate::i18n::mark("Windows"), crate::i18n::mark("Open clipboard history"), &[WIN, k('V')]),
        simple("Emoji Panel", crate::i18n::mark("Windows"), crate::i18n::mark("Open emoji and symbols"), &[WIN, 190]),
        simple("Task Manager", crate::i18n::mark("Windows"), crate::i18n::mark("Open Task Manager"), &[CTRL, SHIFT, 27]),
        simple("Switch Language", crate::i18n::mark("Windows"), crate::i18n::mark("Next keyboard language"), &[WIN, 32]),
        simple("Project Screen", crate::i18n::mark("Windows"), crate::i18n::mark("Display mode for a second screen"), &[WIN, k('P')]),
        simple("Game Bar", crate::i18n::mark("Windows"), crate::i18n::mark("Open Xbox Game Bar"), &[WIN, k('G')]),
        simple("Screenshot", crate::i18n::mark("Windows"), "Print Screen", &[44]),
        simple("Snip Screen", crate::i18n::mark("Windows"), crate::i18n::mark("Snip part of the screen"), &[WIN, SHIFT, k('S')]),
        simple("Record Clip", crate::i18n::mark("Windows"), crate::i18n::mark("Record the last moments (Game Bar)"), &[WIN, ALT, k('G')]),
        simple("Magnifier Zoom In", crate::i18n::mark("Windows"), crate::i18n::mark("Zoom the screen in"), &[WIN, 187]),
        simple("Magnifier Zoom Out", crate::i18n::mark("Windows"), crate::i18n::mark("Zoom the screen out"), &[WIN, 189]),
        // Window
        simple("Close Window", crate::i18n::mark("Window"), "Alt + F4", &[ALT, 115]),
        simple("Minimize All", crate::i18n::mark("Window"), crate::i18n::mark("Minimize every window"), &[WIN, k('M')]),
        simple("Maximize Window", crate::i18n::mark("Window"), crate::i18n::mark("Maximize the window in front"), &[WIN, 38]),
        simple("Minimize Window", crate::i18n::mark("Window"), crate::i18n::mark("Minimize the window in front"), &[WIN, 40]),
        simple("Snap Left", crate::i18n::mark("Window"), crate::i18n::mark("Snap window to the left half"), &[WIN, 37]),
        simple("Snap Right", crate::i18n::mark("Window"), crate::i18n::mark("Snap window to the right half"), &[WIN, 39]),
        simple("Move To Next Monitor", crate::i18n::mark("Window"), crate::i18n::mark("Move window to the other screen"), &[WIN, SHIFT, 39]),
        simple("Full Screen", crate::i18n::mark("Window"), "F11", &[122]),
        // Virtual desktops
        simple("New Desktop", crate::i18n::mark("Desktops"), crate::i18n::mark("Add a virtual desktop"), &[WIN, CTRL, k('D')]),
        simple("Next Desktop", crate::i18n::mark("Desktops"), crate::i18n::mark("Go to the desktop on the right"), &[WIN, CTRL, 39]),
        simple("Previous Desktop", crate::i18n::mark("Desktops"), crate::i18n::mark("Go to the desktop on the left"), &[WIN, CTRL, 37]),
        simple("Close Desktop", crate::i18n::mark("Desktops"), crate::i18n::mark("Close this virtual desktop"), &[WIN, CTRL, 115]),
        // Editing
        simple("Copy", crate::i18n::mark("Editing"), "Ctrl + C", &[CTRL, k('C')]),
        simple("Cut", crate::i18n::mark("Editing"), "Ctrl + X", &[CTRL, k('X')]),
        simple("Paste", crate::i18n::mark("Editing"), "Ctrl + V", &[CTRL, k('V')]),
        simple("Undo", crate::i18n::mark("Editing"), "Ctrl + Z", &[CTRL, k('Z')]),
        simple("Redo", crate::i18n::mark("Editing"), "Ctrl + Y", &[CTRL, k('Y')]),
        simple("Select All", crate::i18n::mark("Editing"), "Ctrl + A", &[CTRL, k('A')]),
        simple("Save", crate::i18n::mark("Editing"), "Ctrl + S", &[CTRL, k('S')]),
        simple("Find", crate::i18n::mark("Editing"), "Ctrl + F", &[CTRL, k('F')]),
        simple("Print", crate::i18n::mark("Editing"), "Ctrl + P", &[CTRL, k('P')]),
        simple("Delete Word", crate::i18n::mark("Editing"), "Ctrl + Backspace", &[CTRL, 8]),
        simple("Rename", crate::i18n::mark("Editing"), "F2", &[113]),
        simple("Refresh", crate::i18n::mark("Editing"), "F5", &[116]),
        simple("Enter", crate::i18n::mark("Editing"), crate::i18n::mark("Press Enter"), &[13]),
        simple("Escape", crate::i18n::mark("Editing"), crate::i18n::mark("Press Esc"), &[27]),
        // Browser
        simple("New Tab", crate::i18n::mark("Browser"), "Ctrl + T", &[CTRL, k('T')]),
        simple("Close Tab", crate::i18n::mark("Browser"), "Ctrl + W", &[CTRL, k('W')]),
        simple("Reopen Closed Tab", crate::i18n::mark("Browser"), "Ctrl + Shift + T", &[CTRL, SHIFT, k('T')]),
        simple("Next Tab", crate::i18n::mark("Browser"), "Ctrl + Tab", &[CTRL, 9]),
        simple("Previous Tab", crate::i18n::mark("Browser"), "Ctrl + Shift + Tab", &[CTRL, SHIFT, 9]),
        simple("Back", crate::i18n::mark("Browser"), crate::i18n::mark("Go back"), &[166]),
        simple("Forward", crate::i18n::mark("Browser"), crate::i18n::mark("Go forward"), &[167]),
        simple("New Window", crate::i18n::mark("Browser"), "Ctrl + N", &[CTRL, k('N')]),
        simple("Incognito Window", crate::i18n::mark("Browser"), "Ctrl + Shift + N", &[CTRL, SHIFT, k('N')]),
        simple("Address Bar", crate::i18n::mark("Browser"), "Ctrl + L", &[CTRL, k('L')]),
        simple("Zoom In", crate::i18n::mark("Browser"), "Ctrl + Plus", &[CTRL, 187]),
        simple("Zoom Out", crate::i18n::mark("Browser"), "Ctrl + Minus", &[CTRL, 189]),
        simple("Reset Zoom", crate::i18n::mark("Browser"), "Ctrl + 0", &[CTRL, k('0')]),
        simple("Downloads", crate::i18n::mark("Browser"), "Ctrl + J", &[CTRL, k('J')]),
        simple("History", crate::i18n::mark("Browser"), "Ctrl + H", &[CTRL, k('H')]),
        // Audio
        Def { name: "Volume Up", cat: crate::i18n::mark("Audio"), desc: crate::i18n::mark("Raise the volume"), kind: "NoRepeat", press: [combo(&[175]), combo(&[175]), combo(&[175])].concat(), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Volume Down", cat: crate::i18n::mark("Audio"), desc: crate::i18n::mark("Lower the volume"), kind: "NoRepeat", press: [combo(&[174]), combo(&[174]), combo(&[174])].concat(), hold: vec![], release: vec![], holds: vec![] },
        simple("Mute Sound", crate::i18n::mark("Audio"), crate::i18n::mark("Mute or unmute the speakers"), &[173]),
        simple("Media Play/Pause", crate::i18n::mark("Audio"), crate::i18n::mark("Play or pause"), &[179]),
        simple("Next Track", crate::i18n::mark("Audio"), crate::i18n::mark("Skip to the next track"), &[176]),
        simple("Previous Track", crate::i18n::mark("Audio"), crate::i18n::mark("Back to the previous track"), &[177]),
        simple("Stop Media", crate::i18n::mark("Audio"), crate::i18n::mark("Stop playing"), &[178]),
        Def { name: "Mute Mic", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Mutes the system microphone."), kind: "NoRepeat", press: vec!["MuteMic;".into()], hold: vec![], release: vec![], holds: vec![] },
        // Tools
        Def { name: "Pick Color", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Copy any color on the screen"), kind: "NoRepeat", press: vec!["PickColor;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Shortcut Guide", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Hold to see the shortcuts of the app in front"), kind: "Advanced", press: vec!["Tool; Guide; Show;".into()], hold: vec![], release: vec!["Tool; Guide; Hide;".into()], holds: vec![] },
        Def { name: "Always On Top", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Keep the window in front above the others"), kind: "NoRepeat", press: vec!["Tool; TopMost;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Keep Awake", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Stop the PC from sleeping, until pressed again"), kind: "NoRepeat", press: vec!["Tool; Awake;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Find My Mouse", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("A spotlight on the pointer"), kind: "NoRepeat", press: vec!["Tool; FindMouse;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Paste Plain Text", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Paste without the formatting"), kind: "NoRepeat", press: vec!["Tool; PastePlain;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Screenshot", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Select an area, draw on it, copy or save"), kind: "NoRepeat", press: vec!["Tool; Snip;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Clipboard History", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Everything you copied, to paste again"), kind: "NoRepeat", press: vec!["Tool; Clips;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Paste Previous Clip", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Paste what you copied before the last one"), kind: "NoRepeat", press: vec!["Tool; ClipPrev;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "System Monitor", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Show or hide the system monitor bar"), kind: "NoRepeat", press: vec!["Tool; Monitor;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Free Memory", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Take back memory open programs aren't using"), kind: "NoRepeat", press: vec!["Tool; FreeMem;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Start or Stop Recording", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Record the sound, or the screen with it; press again to stop"), kind: "NoRepeat", press: vec!["Tool; Record;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Save Last Minutes", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Save the last minutes kept in memory"), kind: "NoRepeat", press: vec!["Tool; SaveLast;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Volume Mixer", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Open the volume of every app and device"), kind: "NoRepeat", press: vec!["Tool; Mixer;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Whiteboard", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("An endless board to draw and write on"), kind: "NoRepeat", press: vec!["Tool; Board;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Who Uses This File", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Find the programs that keep the selected file or folder in use"), kind: "NoRepeat", press: vec!["Tool; Who;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Copy Text From Screen", cat: crate::i18n::mark("Tools"), desc: crate::i18n::mark("Select text anywhere and copy it"), kind: "NoRepeat", press: vec!["Tool; Ocr;".into()], hold: vec![], release: vec![], holds: vec![] },
        // Mouse
        Def { name: "Double Click", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("Two left clicks"), kind: "NoRepeat", press: click("LButton", 2), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Triple Click", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("Select a whole line"), kind: "NoRepeat", press: click("LButton", 3), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Middle Click", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("Open links in a new tab"), kind: "NoRepeat", press: click("MButton", 1), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Right Click", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("Context menu"), kind: "NoRepeat", press: click("RButton", 1), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Auto Clicker", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("Clicks while held"), kind: "Repeat", press: [click("LButton", 1), vec!["Sleep; 30;".into()]].concat(), hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Hold Left Click", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("Holds the left button while this is held"), kind: "Advanced", press: vec!["Mouse; LButton; Down;".into()], hold: vec![], release: vec!["Mouse; LButton; Up;".into()], holds: vec![] },
        Def { name: "Scroll Up", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("One wheel notch up"), kind: "NoRepeat", press: vec!["Mouse; Wheel; Up;".into()], hold: vec![], release: vec![], holds: vec![] },
        Def { name: "Scroll Down", cat: crate::i18n::mark("Mouse"), desc: crate::i18n::mark("One wheel notch down"), kind: "NoRepeat", press: vec!["Mouse; Wheel; Down;".into()], hold: vec![], release: vec![], holds: vec![] },
        // Apps
        launch("Calculator", crate::i18n::mark("Open Calculator"), "calc.exe"),
        launch("Notepad", crate::i18n::mark("Open Notepad"), "notepad.exe"),
        launch("Command Prompt", crate::i18n::mark("Open Command Prompt"), "cmd.exe"),
        launch("PowerShell", crate::i18n::mark("Open PowerShell"), "powershell.exe"),
        launch("Paint", crate::i18n::mark("Open Paint"), "mspaint.exe"),
        launch("Control Panel", crate::i18n::mark("Open Control Panel"), "control.exe"),
        launch("Sound Settings", crate::i18n::mark("Open sound settings"), "ms-settings:sound"),
        launch("Display Settings", crate::i18n::mark("Open display settings"), "ms-settings:display"),
        launch("Bluetooth Settings", crate::i18n::mark("Open Bluetooth settings"), "ms-settings:bluetooth"),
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
