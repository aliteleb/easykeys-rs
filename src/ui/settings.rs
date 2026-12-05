//! The Settings page.

use slint::ComponentHandle;
use super::{Api, Icons, SettingRow, Theme, Ui, spawn, truthy, with};
use serde_json::{Value, json};

/// The looks the app can take, by their saved names (index = Theme.style).
const THEMES: [&str; 2] = ["Hub", "Neon"];

const POSITIONS: [&str; 8] = ["Top Left", "Top Center", "Top Right", "Middle Left", "Middle Right", "Bottom Left", "Bottom Center", "Bottom Right"];

type Item = (&'static str, &'static str, &'static str, &'static str);

const GENERAL: [Item; 2] = [
    ("StartEasyKeysOnSystemStartup", "startup", "Start with Windows", "Starts Easy Keys in the tray when you sign in."),
    ("RunAsadministrator", "admin", "Run as administrator", "Needed for keys to work while an app that runs as administrator is in front."),
];
const MIC: [Item; 2] = [
    ("LockMicState", "lock", "Lock the microphone state", "Keeps the microphone muted or unmuted the way you set it, even if another app changes it."),
    ("MicRgbSync", "rgb", "Mic light on the motherboard", "Turns MSI Mystic Light red while muted and makes it pulse green with your voice."),
];
const INDICATORS: [Item; 6] = [
    ("ShowMicOverlay", "mic", "Microphone indicator", "A small badge on screen that shows when the microphone is muted, with a glow while you talk."),
    ("ShowMicScreenBorder", "border", "Screen border while talking", "A thin glow around the screen edges that follows your voice."),
    ("ShowMicToast", "bell", "Mute notification", "A short notice when the microphone is muted or unmuted."),
    ("ShowAppStatus", "shield", "Paused indicator", "A badge on screen while Easy Keys is paused."),
    ("DragIndicators", "move", "Move badges with the mouse", "Drag the microphone and paused badges anywhere on the screen. When off, clicks go through them."),
    ("ShowAppBorders", "monitor", "Window border for profiles", "Outlines the app in front when it has its own profile."),
];

pub fn wire(api: &Api) {
    api.on_setting(|key, on| {
        let key = key.to_string();
        with(move |u| {
            let old = &u.doc["settings"][&key];
            let value = if old.is_string() { json!(if on { "True" } else { "False" }) } else { json!(on) };
            set(u, key, value);
        })
    });
    api.on_position(|i| {
        with(move |u| {
            let p = POSITIONS[i.clamp(0, 7) as usize];
            set(u, "IndicatorPosition".into(), json!(p));
        })
    });
    api.on_theme(|i| {
        with(move |u| {
            let t = THEMES[i.clamp(0, 1) as usize];
            set(u, "UiTheme".into(), json!(t));
        })
    });
    api.on_open_data(|| {
        with(|u| {
            u.call("openDataFolder", Value::Null, "");
        })
    });
}

/// Shows the change right away, then saves it (startup changes run schtasks,
/// so this happens off the UI thread).
fn set(u: &mut Ui, key: String, value: Value) {
    u.doc["settings"][&key] = value.clone();
    u.render();
    spawn(
        move || crate::api::handle("setSetting", &json!({ "key": key, "value": value })),
        |u, r| {
            match r {
                Ok(d) => u.doc = d,
                Err(e) => {
                    u.toast(&e, 2);
                    u.reload_doc();
                }
            }
            u.render();
        },
    );
}

/// Applies the saved theme to every screen.
pub fn push_theme(u: &Ui) {
    let name = u.doc["settings"]["UiTheme"].as_str().unwrap_or("Hub");
    let i = THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32;
    let theme = u.win.global::<Theme>();
    if theme.get_style() != i {
        theme.set_style(i);
    }
}

pub fn render(u: &mut Ui) {
    let icons = u.win.global::<Icons>();
    let icon = |n: &str| match n {
        "startup" => icons.get_startup(),
        "admin" => icons.get_admin(),
        "sidebar" => icons.get_sidebar(),
        "lock" => icons.get_lock(),
        "rgb" => icons.get_rgb(),
        "mic" => icons.get_mic(),
        "border" => icons.get_border(),
        "bell" => icons.get_bell(),
        "shield" => icons.get_shield(),
        "move" => icons.get_move(),
        _ => icons.get_monitor(),
    };
    let st = &u.doc["settings"];
    let rows = |items: &[Item]| -> Vec<SettingRow> {
        items
            .iter()
            .map(|(k, i, t, d)| SettingRow { key: (*k).into(), title: (*t).into(), desc: (*d).into(), icon: icon(i), on: truthy(&st[*k]) })
            .collect()
    };
    let (g, m, ind) = (rows(&GENERAL), rows(&MIC), rows(&INDICATORS));
    let pos = st["IndicatorPosition"].as_str().and_then(|p| POSITIONS.iter().position(|x| *x == p)).unwrap_or(2) as i32;
    u.lists.set_general.set(g);
    u.lists.set_mic.set(m);
    u.lists.set_ind.set(ind);
    u.st().set_set_position(pos);
}
