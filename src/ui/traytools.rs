//! Tools with an icon of their own next to the clock: one click runs the tool
//! (a screenshot, the color picker…) without opening any menu. Which tools
//! have one is the "TrayTools" setting, a list of the ids below.

use super::{Icons, Ui};
use crate::i18n::tr;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::HashMap;
use tray_icon::{TrayIcon, TrayIconBuilder};

/// (id, the command's name for its shortcut, its label). The order is the
/// page's `tray` index.
pub const TOOLS: [(&str, &str, &str); 11] = [
    ("snip", "Screenshot", "Screenshot"),
    ("ocr", "Copy Text From Screen", "Copy text from screen"),
    ("pick", "Pick Color", "Pick color"),
    ("clips", "Clipboard History", "Clipboard history"),
    ("mouse", "Find My Mouse", "Find my mouse"),
    ("mic", "Mute Mic", "Mute mic"),
    ("awake", "Keep Awake", "Keep awake"),
    ("monitor", "System Monitor", "System monitor"),
    ("free", "Free Memory", "Free memory"),
    ("rec", "Start or Stop Recording", "Record"),
    ("last", "Save Last Minutes", "Save the last minutes"),
];

const PREFIX: &str = "tool:";

struct Shown {
    icon: TrayIcon,
    /// What it was last drawn as (taskbar theme, on/off, size), and its tooltip.
    look: String,
    tip: String,
}

thread_local! {
    static SHOWN: RefCell<HashMap<&'static str, Shown>> = RefCell::new(HashMap::new());
    static WATCH: slint::Timer = slint::Timer::default();
}

/// The ids turned on in the settings.
pub fn chosen(u: &Ui) -> Vec<String> {
    u.doc["settings"]["TrayTools"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

/// For the page: which of `TOOLS` are on.
pub fn flags(u: &Ui) -> Vec<bool> {
    let on = chosen(u);
    TOOLS.iter().map(|(id, _, _)| on.iter().any(|x| x == id)).collect()
}

/// Turns the tool at `index` on or off.
pub fn toggle(u: &mut Ui, index: usize) {
    let Some((id, _, _)) = TOOLS.get(index) else { return };
    let mut on = chosen(u);
    let adding = !on.iter().any(|x| x == id);
    if adding {
        on.push(id.to_string());
    } else {
        on.retain(|x| x != id);
    }
    on.sort_by_key(|x| TOOLS.iter().position(|t| t.0 == x));
    super::settings::set(u, "TrayTools".into(), serde_json::json!(on));
    if adding {
        u.toast(&tr("Added next to the clock. If you don't see it, it's under the arrow (^): drag it onto the taskbar."), 1);
    }
}

/// Makes the icons match the settings and the tools' state.
pub fn sync(u: &Ui) {
    let mut on = chosen(u);
    // While recording there's always an icon, red, that stops it.
    let recording = crate::recorder::state().recording;
    if recording && !on.iter().any(|x| x == "rec") {
        on.push("rec".into());
    }
    let light = light_taskbar();
    let size = icon_size();
    let ic = u.win.global::<Icons>();
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|id, _| on.iter().any(|x| x == id));
        for (id, name, label) in TOOLS {
            if !on.iter().any(|x| x == id) {
                continue;
            }
            let (path, tint, state) = match id {
                "snip" => (ic.get_screenshot(), None, None),
                "ocr" => (ic.get_ocr(), None, None),
                "pick" => (ic.get_eyedropper(), None, None),
                "clips" => (ic.get_clipboard(), None, None),
                "mouse" => (ic.get_mouse(), None, None),
                "mic" => {
                    let muted = u.mic.unwrap_or(false);
                    (if muted { ic.get_mic_off() } else { ic.get_mic() }, muted.then_some("#ff5a6a"), Some(!muted))
                }
                "awake" => {
                    let on = crate::tools::awake();
                    (ic.get_monitor(), on.then_some("#f2c14e"), Some(on))
                }
                "monitor" => {
                    let on = super::statsbar::cfg().on;
                    (ic.get_pulse(), on.then_some("#4ea1ff"), Some(on))
                }
                "rec" => (if recording { ic.get_record() } else { ic.get_wave() }, recording.then_some("#ff3b4e"), Some(recording)),
                "last" => {
                    let on = crate::recorder::state().keeping;
                    (ic.get_history(), on.then_some("#4ea1ff"), Some(on))
                }
                _ => (ic.get_broom(), None, None),
            };
            let color = tint.unwrap_or(if light { "#1c1c1c" } else { "#ffffff" });
            let look = format!("{color}|{size}|{path}");
            let keys = super::traymenu::keys_for(u, name);
            let mut tip = tr(label);
            if let Some(on) = state {
                tip = format!("{tip}: {}", if on { tr("On") } else { tr("Off") });
            }
            if !keys.is_empty() {
                tip = format!("{tip}  ({keys})");
            }
            let tip = format!("{tip}\nInputForge");
            match s.get_mut(id) {
                Some(sh) => {
                    if sh.look != look {
                        if let Some(icon) = draw(&path, color, size) {
                            let _ = sh.icon.set_icon(Some(icon));
                        }
                        sh.look = look;
                    }
                    if sh.tip != tip {
                        let _ = sh.icon.set_tooltip(Some(&tip));
                        sh.tip = tip;
                    }
                }
                None => {
                    let mut b = TrayIconBuilder::new().with_id(format!("{PREFIX}{id}")).with_tooltip(&tip).with_guid(guid(id));
                    if let Some(icon) = draw(&path, color, size) {
                        b = b.with_icon(icon);
                    }
                    match b.build() {
                        Ok(icon) => {
                            s.insert(id, Shown { icon, look, tip });
                        }
                        // Taken by an InputForge in another folder: without
                        // the fixed id Windows doesn't keep its place, but it works.
                        Err(_) => {
                            let mut b = TrayIconBuilder::new().with_id(format!("{PREFIX}{id}")).with_tooltip(&tip);
                            if let Some(icon) = draw(&path, color, size) {
                                b = b.with_icon(icon);
                            }
                            match b.build() {
                                Ok(icon) => {
                                    s.insert(id, Shown { icon, look, tip });
                                }
                                Err(e) => crate::log::warn(&format!("tray icon for {id} failed: {e}")),
                            }
                        }
                    }
                }
            }
        }
    });
    // Their state also changes from shortcuts and the taskbar's theme.
    let any = !on.is_empty();
    WATCH.with(|t| {
        if any && !t.running() {
            t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(1500), || super::when_idle("tray tools", || super::with(|u| sync(u))));
        } else if !any && t.running() {
            t.stop();
        }
    });
}

/// Removes them all (on exit).
pub fn clear() {
    WATCH.with(|t| t.stop());
    SHOWN.with(|s| s.borrow_mut().clear());
}

/// An icon was clicked: `id` is the tray icon's id. False when it isn't one of these.
pub fn clicked(id: &str) -> bool {
    let Some(tool) = id.strip_prefix(PREFIX) else { return false };
    let tool = tool.to_string();
    // Only a picture of the screen waits, for the hidden icons' panel to close.
    if matches!(tool.as_str(), "snip" | "ocr" | "pick") {
        slint::Timer::single_shot(std::time::Duration::from_millis(120), move || super::traymenu::run(&tool));
    } else {
        super::traymenu::run(&tool);
    }
    true
}

/// The same id every start for this tool and this copy of the program, so
/// Windows keeps it where the user put it.
fn guid(id: &str) -> u128 {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in format!("InputForge.tray.{id}|{exe}").bytes() {
        h ^= b as u128;
        h = h.wrapping_mul(0x0000000001000000000000000000013B);
    }
    h
}

fn draw(path: &str, color: &str, size: u32) -> Option<tray_icon::Icon> {
    use resvg::{tiny_skia, usvg};
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="{color}" d="{path}"/></svg>"#);
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let mut px = tiny_skia::Pixmap::new(size, size)?;
    let s = size as f32 / 24.0;
    resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut px.as_mut());
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for p in px.pixels() {
        let c = p.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    tray_icon::Icon::from_rgba(rgba, size, size).ok()
}

/// The small icon size at the screen's scale (16 at 100%).
fn icon_size() -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    let n = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    if n > 0 { n as u32 } else { 16 }
}

/// The taskbar is light (Windows' "system" mode), so the icons are dark.
fn light_taskbar() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;
    let mut v: u32 = 0;
    let mut n = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as _),
            Some(&mut n),
        )
    };
    ok.is_ok() && v == 1
}
