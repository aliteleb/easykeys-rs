//! The Tools page: the built-in tools (color picker, microphone) with their
//! options and the shortcuts they're on.

use super::{Api, BindingRow, GuideCard, Ui, truthy, with};
use slint::Model;
use serde_json::{Value, json};

/// The keys of the first shortcut for the command `name` ("Print Screen"), or "".
pub(super) fn first_use(u: &Ui, name: &str) -> String {
    for p in u.profiles() {
        for c in p["Configurations"].as_array().into_iter().flatten() {
            if c["Type"] != "KeysToKey" && c["Macro"].as_str() == Some(name) {
                return format!("\u{200E}{}\u{200E}", super::profiles::key_labels(c).join(" + "));
            }
        }
    }
    String::new()
}

/// Where the command `name` is bound: "System: Alt + `  ·  Desktop: Forward".
fn uses(u: &Ui, name: &str) -> String {
    let mut out = Vec::new();
    for p in u.profiles() {
        for c in p["Configurations"].as_array().into_iter().flatten() {
            if c["Type"] != "KeysToKey" && c["Macro"].as_str() == Some(name) {
                let keys = super::profiles::key_labels(c);
                let profile = p["Name"].as_str().unwrap_or("");
                let profile = if profile == "System" || profile == "Desktop" { crate::i18n::tr(profile) } else { profile.to_string() };
                out.push(format!("{profile}: \u{200E}{}\u{200E}", keys.join(" + ")));
            }
        }
    }
    out.join("   ·   ")
}

/// The bindings of the command `name`, for the chips on its card.
fn chips(u: &Ui, name: &str) -> Vec<super::ToolUse> {
    let mut out = Vec::new();
    for p in u.profiles() {
        let profile = p["Name"].as_str().unwrap_or("");
        for (i, c) in p["Configurations"].as_array().into_iter().flatten().enumerate() {
            if c["Type"] != "KeysToKey" && c["Macro"].as_str() == Some(name) {
                let shown = if profile == "System" || profile == "Desktop" { crate::i18n::tr(profile) } else { profile.to_string() };
                out.push(super::ToolUse {
                    profile: shown.into(),
                    name: profile.into(),
                    keys: format!("\u{200E}{}\u{200E}", super::profiles::key_labels(c).join(" + ")).into(),
                    idx: i as i32,
                });
            }
        }
    }
    out
}

fn history(u: &Ui) -> Vec<(u8, u8, u8)> {
    u.doc["settings"]["PickerHistory"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| crate::picker::parse_hex(v.as_str()?))
        .collect()
}

fn int(v: &Value, default: i64) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(default)
}

pub fn render(u: &mut Ui) {
    let st = u.doc["settings"].clone();
    let fmt = int(&st["PickerFormat"], 0).clamp(0, 9) as usize;
    let colors = history(u);
    u.lists.pk_history.set(colors.iter().map(|c| slint::Color::from_rgb_u8(c.0, c.1, c.2)).collect());
    u.lists.pk_history_text.set(colors.iter().map(|c| crate::picker::format(fmt, *c).into()).collect());
    let (mic, pick) = (uses(u, "Mute Mic"), uses(u, "Pick Color"));
    const NAMES: [&str; 18] = ["Pick Color", "Mute Mic", "Shortcut Guide", "Always On Top", "Keep Awake", "Find My Mouse", "Paste Plain Text", "Screenshot", "Copy Text From Screen", "Clipboard History", "Paste Previous Clip", "System Monitor", "Free Memory", "Start or Stop Recording", "Save Last Minutes", "Volume Mixer", "Whiteboard", "Who Uses This File"];
    let all: Vec<slint::SharedString> = NAMES.iter().map(|n| uses(u, n).into()).collect();
    u.lists.tool_uses.set(all);
    let chips: Vec<slint::ModelRc<super::ToolUse>> = NAMES.iter().map(|n| slint::ModelRc::new(slint::VecModel::from(chips(u, n)))).collect();
    let s = u.st();
    s.set_tool_chips(slint::ModelRc::new(slint::VecModel::from(chips)));
    super::board::keys(first_use(u, "Whiteboard"));
    s.set_pk_format(fmt as i32);
    s.set_pk_zoom(int(&st["PickerZoom"], 3).clamp(0, 6) as i32);
    s.set_pk_avg(int(&st["PickerAvg"], 0).clamp(0, 4) as i32);
    s.set_pk_notify(st["PickerNotify"].is_null() || truthy(&st["PickerNotify"]));
    s.set_tool_mic_uses(mic.into());
    s.set_awake_on(crate::tools::awake());
    s.set_guide_system(st["GuideSystem"].is_null() || truthy(&st["GuideSystem"]));
    s.set_awake_display(st["AwakeDisplay"].is_null() || truthy(&st["AwakeDisplay"]));
    s.set_tool_pick_uses(pick.into());
    s.set_clip_on(st["ClipOn"].is_null() || truthy(&st["ClipOn"]));
    s.set_clip_images(st["ClipImages"].is_null() || truthy(&st["ClipImages"]));
    s.set_clip_count(crate::clips::count() as i32);
    let days = crate::clips::keep_days();
    s.set_clip_days(crate::clips::KEEP_DAYS.iter().position(|d| *d == days).unwrap_or(2) as i32);
    s.set_clip_skip(st["ClipSkip"].as_str().unwrap_or("").into());
    s.set_topmost_border(st["TopMostBorder"].is_null() || truthy(&st["TopMostBorder"]));
    s.set_who_menu(st["WhoMenu"].is_null() || truthy(&st["WhoMenu"]));
    let m = super::statsbar::cfg();
    s.set_mon_on(m.on);
    s.set_tray_on(slint::ModelRc::new(slint::VecModel::from(super::traytools::flags(u))));
    s.set_mon_items(slint::ModelRc::new(slint::VecModel::from(super::statsbar::IDS.iter().map(|id| m.items.iter().any(|i| i == id)).collect::<Vec<_>>())));
    s.set_mon_place(if m.pos.is_some() { -1 } else { m.place as i32 });
    s.set_mon_rate(super::statsbar::RATES.iter().position(|r| *r == m.rate).unwrap_or(1) as i32);
    s.set_mon_hide_full(m.hide_full);
    s.set_mon_drag(m.drag);
    s.set_mon_backing(super::statsbar::BACKING.iter().position(|b| *b == m.backing).unwrap_or(0) as i32);
    s.set_mon_auto(super::statsbar::AUTO.iter().position(|a| *a == m.auto).unwrap_or(0) as i32);
    s.set_mon_battery(crate::monitor::latest().is_some_and(|x| x.battery >= 0) || m.items.iter().any(|i| i == "battery"));
    s.set_mix_level(int(&st["MixLevel"], 1).clamp(0, 2) as i32);
    super::settings::render(u);
    super::recorder::render(u);
}

/// Brings in Ditto's history, off the UI thread (a big one takes a while).
fn import_ditto() {
    let Some(found) = crate::clips::ditto::find() else {
        with(|u| u.toast(&crate::i18n::tr("Ditto's history wasn't found on this computer"), 2));
        return;
    };
    with(|u| u.toast(&crate::i18n::tr("Bringing in Ditto's history…"), 0));
    let keep = crate::clips::keep_days();
    super::spawn(
        move || crate::clips::ditto::import(&found, keep),
        |u, r| {
            match r {
                Ok(d) => {
                    if d.days != crate::clips::keep_days() {
                        super::settings::set(u, "ClipKeepDays".into(), json!(d.days));
                    }
                    let mut msg = crate::trf!("Brought in {} from Ditto", d.added);
                    if d.groups > 0 {
                        msg = format!("{msg} · {}", crate::trf!("{} groups", d.groups));
                    }
                    if d.had > 0 {
                        msg = format!("{msg} · {}", crate::trf!("{} were here already", d.had));
                    }
                    u.toast(&msg, 1);
                }
                Err(e) => u.toast(&format!("{}: {e}", crate::i18n::tr("Couldn't read Ditto's history")), 2),
            }
            render(u);
            super::clips::changed();
        },
    );
}

pub fn wire(api: &Api) {
    api.on_tool_run(|name| {
        match name.as_str() {
            "Pick Color" => crate::picker::open(),
            "Mute Mic" => {
                let muted = crate::mic::toggle_mute();
                crate::events::emit(crate::events::Event::MicMuted(muted));
            }
            "Shortcut Guide" => crate::overlay::guide(true, Some(5000)),
            "Clear Clipboard History" => {
                crate::clips::clear();
                with(|u| {
                    u.toast(&crate::i18n::tr("Clipboard history cleared"), 0);
                    render(u);
                });
            }
            "Import Ditto" => import_ditto(),
            other => {
                if let Some((step, _)) = crate::tools::TOOLS.iter().find(|(_, n)| *n == other) {
                    crate::tools::run(step, "");
                }
            }
        }
    });
    // A shortcut for it in System, so it works everywhere.
    api.on_tool_bind(|name| {
        let name = name.to_string();
        with(move |u| {
            u.arg = "System".into();
            super::profiles::open_binding(u, None, None);
            super::profiles::set_target(u, &name);
        })
    });
    api.on_tool_use_open(|profile, i| {
        let profile = profile.to_string();
        with(move |u| super::profiles::edit_binding(u, &profile, i as usize))
    });
    api.on_tool_use_remove(|profile, i| {
        let profile = profile.to_string();
        with(move |u| super::profiles::remove_binding(u, &profile, i as usize))
    });
    api.on_pk_set(|key, v| {
        if key == "tray" {
            with(move |u| super::traytools::toggle(u, v.max(0) as usize));
            return;
        }
        if key.starts_with("rec-") {
            let key = key.to_string();
            with(move |u| super::recorder::set(u, &key, v));
            return;
        }
        if key.starts_with("mon-") {
            let key = key.to_string();
            with(move |u| set_monitor(u, &key, v));
            return;
        }
        let (key, value) = match key.as_str() {
            "format" => ("PickerFormat", json!(v)),
            "zoom" => ("PickerZoom", json!(v)),
            "avg" => ("PickerAvg", json!(v)),
            "guide-system" => ("GuideSystem", json!(v != 0)),
            "clip-on" => ("ClipOn", json!(v != 0)),
            "clip-images" => ("ClipImages", json!(v != 0)),
            "clip-days" => ("ClipKeepDays", json!(crate::clips::KEEP_DAYS[(v.max(0) as usize).min(6)])),
            "mix-level" => ("MixLevel", json!(v.clamp(0, 2))),
            "topmost-border" => ("TopMostBorder", json!(v != 0)),
            "who-menu" => ("WhoMenu", json!(v != 0)),
            "awake-display" => ("AwakeDisplay", json!(v != 0)),
            _ => ("PickerNotify", json!(v != 0)),
        };
        with(move |u| {
            super::settings::set(u, key.into(), value);
            if key == "WhoMenu" {
                std::thread::spawn(super::locks::menu);
            }
        });
    });
    api.on_clip_skip(|t| {
        let t = t.to_string();
        with(move |u| super::settings::set(u, "ClipSkip".into(), json!(t)));
    });
    api.on_pk_copy(|i| {
        with(move |u| {
            let fmt = int(&u.doc["settings"]["PickerFormat"], 0).clamp(0, 9) as usize;
            if let Some(c) = history(u).get(i as usize) {
                let text = crate::picker::format(fmt, *c);
                crate::picker::copy_text(&text);
                u.toast(&crate::trf!("Copied {}", text), 0);
            }
        })
    });
    api.on_guide_search(|_| with(render_guide));
    api.on_guide_open(|name| {
        let name = name.to_string();
        with(move |u| u.go("profile", &name))
    });
    api.on_pk_clear(|| with(|u| super::settings::set(u, "PickerHistory".into(), json!([]))));
}

/// A system monitor option changed on the page.
fn set_monitor(u: &mut Ui, key: &str, v: i32) {
    use super::statsbar::{AUTO, IDS, RATES, cfg};
    let (name, value) = match key {
        "mon-item" => {
            let id = IDS[(v.max(0) as usize).min(IDS.len() - 1)];
            let mut items = cfg().items;
            if let Some(i) = items.iter().position(|x| x == id) {
                // Keep at least one.
                if items.len() > 1 {
                    items.remove(i);
                }
            } else {
                items.push(id.to_string());
            }
            // In the usual order whatever order they were picked in.
            items.sort_by_key(|x| IDS.iter().position(|i| i == x));
            ("MonItems", json!(items))
        }
        "mon-place" => {
            super::settings::set(u, "MonPos".into(), Value::Null);
            ("MonPlace", json!(v.clamp(0, 2)))
        }
        "mon-rate" => ("MonRate", json!(RATES[(v.max(0) as usize).min(2)])),
        "mon-hide-full" => ("MonHideFull", json!(v != 0)),
        "mon-drag" => ("MonDrag", json!(v != 0)),
        "mon-backing" => ("MonBacking", json!(super::statsbar::BACKING[(v.max(0) as usize).min(4)])),
        "mon-on" => ("MonOn", json!(v != 0)),
        "mon-auto" => ("MonAutoFree", json!(AUTO[(v.max(0) as usize).min(3)])),
        _ => return,
    };
    super::settings::set(u, name.into(), value);
}

/// The Shortcut guide page: every profile's shortcuts, System first, in two
/// columns of about the same height.
pub fn render_guide(u: &mut Ui) {
    let q = u.st().get_guide_query().trim().to_lowercase();
    let mut profiles = u.profiles();
    profiles.sort_by_key(|p| match p["Name"].as_str() {
        Some("System") => 0,
        Some("Desktop") => 1,
        _ => 2,
    });
    let active = crate::engine::engine().active_profile();
    // The lists on the page now, by profile: they're changed in place, so
    // drawing the page again (a letter typed in the search, an app's icon
    // arriving) keeps the rows and chips that stay instead of making them anew.
    let on_page: std::collections::HashMap<String, slint::ModelRc<BindingRow>> =
        [&u.lists.guide_a, &u.lists.guide_b].iter().flat_map(|l| l.model().iter().map(|c| (c.p.name.to_string(), c.rows)).collect::<Vec<_>>()).collect();
    let mut cards = Vec::new();
    let mut total = 0;
    u.lit.clear();
    for p in &profiles {
        let name = p["Name"].as_str().unwrap_or("");
        let shown = if name == "System" || name == "Desktop" { crate::i18n::tr(name) } else { name.to_string() };
        let confs = p["Configurations"].as_array().cloned().unwrap_or_default();
        let rows: Vec<_> = confs
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                if q.is_empty() || shown.to_lowercase().contains(&q) {
                    return true;
                }
                let mut text = super::profiles::key_labels(c);
                text.push(c["Macro"].as_str().unwrap_or("").to_string());
                text.push(crate::ui::keys::label(c["ToKey"]["Device"].as_str().unwrap_or(""), &match &c["ToKey"]["Key"] {
                    Value::String(s) => s.clone(),
                    o => o.to_string(),
                }, true));
                text.join(" ").to_lowercase().contains(&q)
            })
            .map(|(i, c)| super::profiles::binding_row(u, c, i as i32))
            .collect();
        if rows.is_empty() {
            continue;
        }
        total += rows.len();
        let mut row = u.profile_row(p);
        row.active = name == active;
        let count = rows.len() as i32;
        let keys: Vec<_> = rows.iter().map(|r| (super::profiles::from_keys(&confs[r.idx as usize]), super::profiles::is_double(&confs[r.idx as usize]))).collect();
        let model = match on_page.get(name) {
            Some(m) if update_rows(m, &rows) => m.clone(),
            _ => slint::ModelRc::new(slint::VecModel::from(rows)),
        };
        for (i, (k, d)) in keys.into_iter().enumerate() {
            u.lit.add(model.clone(), i, k, d, row.active);
        }
        cards.push(GuideCard { p: row, count, rows: model });
    }
    // Fill the shorter column each time.
    let (mut a, mut b, mut ha, mut hb) = (Vec::new(), Vec::new(), 0, 0);
    for c in cards {
        let h = c.count + 2;
        if ha <= hb {
            ha += h;
            a.push(c);
        } else {
            hb += h;
            b.push(c);
        }
    }
    u.lists.guide_a.set(a);
    u.lists.guide_b.set(b);
    let s = u.st();
    s.set_guide_total(total as i32);
    s.set_tool_uses_guide(uses(u, "Shortcut Guide").into());
    s.set_guide_system(u.doc["settings"]["GuideSystem"].is_null() || truthy(&u.doc["settings"]["GuideSystem"]));
    super::lit::show(u, false);
}

/// Puts `rows` in a card's list, changing only the rows that differ. A row
/// with the same keys keeps their list (so its chips stay), and how lit it
/// is (that's for `lit::show`). False when the list can't be changed.
fn update_rows(m: &slint::ModelRc<BindingRow>, rows: &[BindingRow]) -> bool {
    let Some(vm) = m.as_any().downcast_ref::<slint::VecModel<BindingRow>>() else { return false };
    while vm.row_count() > rows.len() {
        vm.remove(vm.row_count() - 1);
    }
    let have = vm.row_count();
    for (i, r) in rows.iter().enumerate() {
        let mut r = r.clone();
        match vm.row_data(i) {
            Some(old) if i < have => {
                if old.keys.iter().eq(r.keys.iter()) {
                    r.keys = old.keys.clone();
                }
                (r.held, r.done, r.focus) = (old.held, old.done, old.focus);
                if old != r {
                    vm.set_row_data(i, r);
                }
            }
            _ => vm.push(r),
        }
    }
    true
}
