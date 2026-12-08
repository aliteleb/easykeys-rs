//! The home page: a summary. What runs now, the games last played, a few
//! quick tools, the profiles last used, suggestions and how busy the PC is.

use super::{Api, ProfileRow, Ui, with};
use crate::engine::engine;
use serde_json::{Value, json};
use std::cell::RefCell;

/// Profiles shown on the home page (the rest are on the Profiles page).
const SHOWN_PROFILES: usize = 3;

pub fn wire(api: &Api) {
    api.on_home_tool(|name| {
        let name = name.to_string();
        with(move |u| {
            match name.as_str() {
                "mic" => {
                    let muted = crate::mic::toggle_mute();
                    crate::events::emit(crate::events::Event::MicMuted(muted));
                }
                "monitor" => {
                    let on = !super::statsbar::cfg().on;
                    super::settings::set(u, "MonOn".into(), json!(on));
                }
                other => {
                    if let Some((step, _)) = crate::tools::TOOLS.iter().find(|(_, n)| *n == other) {
                        crate::tools::run(step, "");
                    }
                }
            }
            // Keep awake and the monitor change on their own: show it a moment later.
            slint::Timer::single_shot(std::time::Duration::from_millis(250), || with(|u| u.render()));
            let _ = u;
        })
    });
    api.on_home_make_profiles(|| with(super::games::make_profiles));
}

thread_local! {
    /// The profile last seen in front, to note when each one was used.
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
    /// Redraws the PC's readings while the home page is open.
    static TICK: slint::Timer = slint::Timer::default();
}

/// Notes when the profile in front changed, for "Recently used" (kept in the
/// settings as `ProfileUsed`: name → time).
pub fn note_profile(u: &mut Ui) {
    let active = engine().active_profile();
    if active.is_empty() || active == "System" || LAST.with(|l| *l.borrow() == active) {
        return;
    }
    LAST.with(|l| *l.borrow_mut() = active.clone());
    let mut used = u.doc["settings"]["ProfileUsed"].as_object().cloned().unwrap_or_default();
    used.insert(active, json!(crate::library::now()));
    // Only the last few are needed.
    if used.len() > 20 {
        let mut by: Vec<(String, i64)> = used.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0))).collect();
        by.sort_by(|a, b| b.1.cmp(&a.1));
        used = by.into_iter().take(20).map(|(k, v)| (k, json!(v))).collect();
    }
    let value = Value::Object(used);
    u.doc["settings"]["ProfileUsed"] = value.clone();
    super::spawn(move || crate::api::handle("setSetting", &json!({ "key": "ProfileUsed", "value": value })), |_, _| {});
}

pub fn render(u: &mut Ui) {
    let profiles = u.profiles();
    let active = engine().active_profile();
    let cur = profiles.iter().find(|p| p["Name"].as_str() == Some(&active)).cloned().unwrap_or_else(|| json!({ "Name": active, "Group": "BuiltIn" }));
    let row = u.profile_row(&cur);
    u.st().set_current(row);

    // Recently used: the one in front, then by when they were last in front.
    let used = u.doc["settings"]["ProfileUsed"].clone();
    let when = |name: &str| used[name].as_i64().unwrap_or(0);
    let mut recent: Vec<&Value> = profiles.iter().filter(|p| p["Name"] != "System").collect();
    recent.sort_by(|a, b| {
        let (an, bn) = (a["Name"].as_str().unwrap_or(""), b["Name"].as_str().unwrap_or(""));
        (bn == active).cmp(&(an == active)).then(when(bn).cmp(&when(an)))
    });
    let rows: Vec<ProfileRow> = recent
        .into_iter()
        .take(SHOWN_PROFILES)
        .map(|p| {
            let name = p["Name"].as_str().unwrap_or("").to_string();
            let mut r = u.profile_row(p);
            let t = when(&name);
            if name != active && t > 0 {
                r.sub = super::games::ago(t).into();
            }
            r
        })
        .collect();
    u.lists.home_profiles.set(rows);

    let no_buttons = u.doc["hardwareMaps"].as_array().is_none_or(|a| a.is_empty());
    let s = u.st();
    s.set_hm_more_profiles(profiles.iter().filter(|p| p["Name"] != "System").count() as i32);
    s.set_hm_no_buttons(no_buttons);
    s.set_mon_on(super::statsbar::cfg().on);
    s.set_awake_on(crate::tools::awake());
    s.set_hm_shot_keys(super::tools::first_use(u, "Screenshot").into());
    s.set_hm_clip_keys(super::tools::first_use(u, "Clipboard History").into());
    readings(u);
    super::games::home(u);
    TICK.with(|t| {
        if !t.running() {
            t.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(2), || {
                with(|u| {
                    if u.page == "home" {
                        readings(u);
                    } else {
                        TICK.with(|t| t.stop());
                    }
                })
            });
        }
    });
}

/// The PC's readings: processor, graphics and memory (while the monitor reads).
fn readings(u: &mut Ui) {
    let s = u.st();
    let Some(m) = crate::monitor::latest() else {
        s.set_hm_has_mon(false);
        return;
    };
    s.set_hm_has_mon(true);
    s.set_hm_cpu(m.cpu.clamp(0.0, 100.0) / 100.0);
    s.set_hm_gpu(if m.gpu < 0.0 { -1.0 } else { m.gpu.clamp(0.0, 100.0) / 100.0 });
    s.set_hm_ram(m.ram().clamp(0.0, 100.0) / 100.0);
    let gb = |b: u64| b as f64 / 1_073_741_824.0;
    s.set_hm_ram_text(crate::trf!("{} of {} GB free", format!("{:.1}", gb(m.ram_total.saturating_sub(m.ram_used))), format!("{:.0}", gb(m.ram_total))).into());
}
