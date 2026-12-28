//! Macros: the list, the new-macro dialog, the editor and the key picker.

use slint::ComponentHandle;
use super::{Api, MacroRow, SectionRow, StepRow, Ui, file_name, keys, model, spawn, stem, with};
use crate::engine::engine;
use serde_json::{Value, json};
use slint::{Model, SharedString};
use std::collections::HashSet;
use std::time::Instant;
use crate::i18n::tr;
use crate::trf;

const TYPES: [(&str, &str); 5] = [("NoRepeat", crate::i18n::mark("Once")), ("RepeatTimes", crate::i18n::mark("Times")), ("Repeat", crate::i18n::mark("Repeat")), ("Toggle", crate::i18n::mark("Toggle")), ("Advanced", crate::i18n::mark("Advanced"))];
const SECTIONS: [(&str, &str); 3] = [("OnPress", crate::i18n::mark("ON PRESS")), ("WhileHolding", crate::i18n::mark("WHILE HOLDING")), ("OnRelease", crate::i18n::mark("ON RELEASE"))];
/// A Toggle macro's steps. The repeated ones have always been its `OnPress`.
const TOGGLE: [(&str, &str); 3] = [("OnStart", crate::i18n::mark("FIRST PRESS")), ("OnPress", crate::i18n::mark("WHILE ON (REPEATED)")), ("OnStop", crate::i18n::mark("SECOND PRESS"))];
/// Draft keys of "a button pressed while holding" sections: `Hold|Mouse|WheelUp`.
/// Saved as `WhileHoldingKeys: [{Device, Key, Steps}]`.
const HOLD: &str = "Hold|";

fn hold_keys(d: &Value) -> Vec<String> {
    d.as_object().map(|o| o.keys().filter(|k| k.starts_with(HOLD)).cloned().collect()).unwrap_or_default()
}

fn hold_parts(k: &str) -> Option<(&str, &str)> {
    k.strip_prefix(HOLD)?.split_once('|')
}

fn hold_title(k: &str) -> String {
    let (d, key) = hold_parts(k).unwrap_or(("", ""));
    trf!("WHILE HOLDING · {}", keys::label(d, key, false).to_uppercase())
}

/// The sections a draft shows, in order: key and title.
fn sections_of(d: &Value) -> Vec<(String, String)> {
    let t = d["Type"].as_str().unwrap_or("Repeat");
    if t == "Toggle" {
        // A built-in one can't be edited: only what it has.
        let all = d["Group"] != "BuiltIn";
        return TOGGLE.iter().filter(|(k, _)| all || *k == "OnPress" || !lines(d, k).is_empty()).map(|(k, t)| (k.to_string(), tr(t))).collect();
    }
    if t != "Advanced" {
        return vec![("OnPress".into(), if t == "Repeat" { tr("STEPS (REPEATED)") } else { tr("STEPS") })];
    }
    let mut v: Vec<(String, String)> = SECTIONS[..2].iter().map(|(k, t)| (k.to_string(), tr(t))).collect();
    v.extend(hold_keys(d).into_iter().map(|k| {
        let t = hold_title(&k);
        (k, t)
    }));
    v.push((SECTIONS[2].0.into(), tr(SECTIONS[2].1)));
    v
}

/// The section new steps go to when none was picked.
fn first_section(d: &Value) -> &'static str {
    if d["Type"] == "Toggle" && lines(d, "OnPress").is_empty() { "OnStart" } else { "OnPress" }
}

/// Empties a Toggle macro's two presses, where there are any (they aren't
/// added to every macro).
fn no_presses(d: &mut Value) {
    for k in ["OnStart", "OnStop"] {
        if d.get(k).is_some() {
            d[k] = json!([]);
        }
    }
}

/// Changes a draft's type, with its steps in the new type's sections.
fn retype(d: &mut Value, to: &str) {
    let was = d["Type"].as_str().unwrap_or("").to_string();
    if was == to {
        return;
    }
    let [start, on, stop] = ["OnStart", "OnPress", "OnStop"].map(|k| lines(d, k));
    match (was.as_str(), to) {
        // The same three parts: held, or on.
        ("Toggle", "Advanced") => {
            d["OnPress"] = json!(start);
            d["WhileHolding"] = json!(on);
            d["OnRelease"] = json!(stop);
        }
        ("Advanced", "Toggle") => {
            d["OnStart"] = json!(on);
            d["OnPress"] = json!(lines(d, "WhileHolding"));
            d["OnStop"] = json!(lines(d, "OnRelease"));
        }
        // One after the other: a key held between the presses becomes a press.
        ("Toggle", _) => {
            let parts: Vec<Vec<String>> = [start, on, stop].into_iter().filter(|p| !p.is_empty()).collect();
            d["OnPress"] = json!(parts.join(&Step::Sleep(25, 0).line()));
        }
        _ => {}
    }
    if to != "Toggle" {
        no_presses(d);
    }
    if to != "Advanced" {
        d["WhileHolding"] = json!([]);
        d["OnRelease"] = json!([]);
        for k in hold_keys(d) {
            if let Some(o) = d.as_object_mut() {
                o.remove(&k);
            }
        }
    }
    d["Type"] = json!(to);
    if to == "RepeatTimes" && d["RepeatTimes"].as_i64().unwrap_or(1) < 2 {
        d["RepeatTimes"] = json!(2);
    }
}

/// Holds a key between the two presses: down at the end of the first one's
/// steps, up before the second one's. `gap`: the delay between steps.
fn keep_down(d: &mut Value, device: &str, key: &str, gap: u64) {
    let step = |down| Step::Key { device: device.into(), key: key.into(), down }.line();
    let sleep = Step::Sleep(gap, 0).line();
    let (mut start, mut stop) = (lines(d, "OnStart"), lines(d, "OnStop"));
    if start.contains(&step(true)) && stop.contains(&step(false)) {
        return;
    }
    if !start.is_empty() {
        start.push(sleep.clone());
    }
    start.push(step(true));
    if !stop.is_empty() {
        stop.insert(0, sleep);
    }
    stop.insert(0, step(false));
    d["OnStart"] = json!(start);
    d["OnStop"] = json!(stop);
}

/// Saved form → editor form.
fn unpack_holds(d: &mut Value) {
    let mut add: Vec<(String, Value)> = Vec::new();
    for h in d["WhileHoldingKeys"].as_array().cloned().unwrap_or_default() {
        let key = h["Key"].as_str().map(str::to_string).unwrap_or_else(|| h["Key"].to_string());
        add.push((format!("{HOLD}{}|{key}", h["Device"].as_str().unwrap_or("Keyboard")), h["Steps"].clone()));
    }
    // A short-lived earlier form.
    for (old, key) in [("OnWheelUp", "WheelUp"), ("OnWheelDown", "WheelDown")] {
        if !lines(d, old).is_empty() {
            add.push((format!("{HOLD}Mouse|{key}"), d[old].clone()));
        }
    }
    if let Some(o) = d.as_object_mut() {
        for k in ["WhileHoldingKeys", "OnWheelUp", "OnWheelDown"] {
            o.remove(k);
        }
        for (k, v) in add {
            o.insert(k, if v.is_array() { v } else { json!([]) });
        }
    }
}

/// Editor form → saved form.
fn pack_holds(d: &mut Value) {
    let advanced = d["Type"] == "Advanced";
    let mut list = Vec::new();
    for k in hold_keys(d) {
        if advanced && let Some((dev, key)) = hold_parts(&k) {
            list.push(json!({ "Device": dev, "Key": key, "Steps": d[&k].clone() }));
        }
        if let Some(o) = d.as_object_mut() {
            o.remove(&k);
        }
    }
    if let Some(o) = d.as_object_mut() {
        o.remove("WhileHoldingKeys");
        if !list.is_empty() {
            o.insert("WhileHoldingKeys".into(), json!(list));
        }
    }
}

/// The type's name as shown, in the current language.
pub fn type_name(t: &str) -> String {
    TYPES.iter().find(|x| x.0 == t).map(|x| tr(x.1)).unwrap_or_else(|| t.to_string())
}
fn type_index(t: &str) -> i32 {
    TYPES.iter().position(|x| x.0 == t).unwrap_or(2) as i32
}

#[derive(Default)]
pub struct State {
    query: String,
    show_commands: bool,
    nm_profile: String,
    pub ed: Option<Editor>,
    kp_query: String,
    /// The key picker is choosing a button for a while-holding section.
    kp_hold: bool,
    /// It's choosing a key that stays down between a Toggle macro's presses.
    kp_keep: bool,
    /// Steps copied with Ctrl+C / Ctrl+X (macro lines).
    clip: Vec<String>,
    /// Grid view: the width the chips flow in, and each section's chip places
    /// (x, y, width), for working out where a dragged chip lands.
    grid_w: f32,
    flow: std::collections::HashMap<String, Vec<(f32, f32, f32)>>,
    std: Option<(bool, i32)>,
    /// How steps show: (key down and up as separate steps, as a grid).
    view: Option<(bool, bool)>,
}

pub struct Editor {
    original: String,
    draft: Value,
    dirty: bool,
    sel: HashSet<String>,
    active: String,
    pub recording: bool,
    last: Option<Instant>,
    /// The selection when a box selection began.
    band_base: HashSet<String>,
    /// Where Shift+click selects from.
    anchor: Option<String>,
    /// Undo: earlier drafts, and the one shown now.
    history: Vec<Value>,
    at: usize,
}

pub fn wire(api: &Api) {
    api.on_macro_search(|q| {
        let q = q.to_string();
        with(move |u| {
            u.m.query = q;
            u.render();
        })
    });
    api.on_show_commands(|v| {
        with(move |u| {
            u.m.show_commands = v;
            u.render();
        })
    });
    api.on_macro_dup(|n| {
        let n = n.to_string();
        with(move |u| {
            if u.call("duplicateMacro", json!({ "name": n }), &tr("Macro duplicated")).is_some() {
                u.render();
            }
        })
    });
    api.on_macro_delete(|n| {
        let n = n.to_string();
        with(move |u| {
            if u.call("deleteMacro", json!({ "name": n }), &tr("Macro deleted")).is_some() {
                u.render();
            }
        })
    });
    api.on_new_macro(|p| {
        let p = p.to_string();
        with(move |u| open_new(u, &p))
    });
    api.on_nm_type(|i| with(move |u| u.st().set_nm_type(i)));
    api.on_nm_create(|| with(create));

    api.on_me_name_edited(|| {
        with(|u| {
            let name = u.st().get_me_name().to_string();
            if let Some(e) = u.m.ed.as_mut() {
                e.draft["Name"] = json!(name);
                e.dirty = true;
            }
            u.st().set_me_dirty(true);
        })
    });
    api.on_me_type(|i| {
        with(move |u| {
            let Some(e) = u.m.ed.as_ref() else { return };
            let t = TYPES[i.clamp(0, 4) as usize].0;
            let holds = !hold_keys(&e.draft).is_empty();
            let extra = !lines(&e.draft, "WhileHolding").is_empty() || !lines(&e.draft, "OnRelease").is_empty() || holds;
            let apply = move |u: &mut Ui| {
                if let Some(e) = u.m.ed.as_mut() {
                    retype(&mut e.draft, t);
                    e.active = first_section(&e.draft).into();
                    e.sel.clear();
                }
                changed(u);
            };
            if t == "Toggle" {
                if holds {
                    u.ask(&tr("The buttons pressed while holding aren't kept for this type."), &tr("Continue"), apply);
                } else {
                    apply(u);
                }
            } else if t != "Advanced" && extra {
                u.ask(&tr("Only the “On press” steps are kept for this type."), &tr("Continue"), apply);
            } else {
                apply(u);
            }
        })
    });
    api.on_me_times_edited(|| {
        with(|u| {
            let n = u.st().get_me_times().max(1);
            if let Some(e) = u.m.ed.as_mut() {
                e.draft["RepeatTimes"] = json!(n);
            }
            changed(u);
        })
    });
    api.on_me_std(|on| {
        with(move |u| {
            let ms = std_ms(u);
            set_std(u, on, ms);
            if let Some(e) = u.m.ed.as_mut() {
                e.sel.clear();
            }
            render_editor(u);
        })
    });
    api.on_me_std_ms_edited(|| {
        with(|u| {
            let ms = u.st().get_me_std_ms().max(0);
            let on = std_on(u);
            set_std(u, on, ms);
            changed(u);
        })
    });
    api.on_me_save(|| with(save));
    api.on_me_test(|| {
        with(|u| {
            let m = final_macro(u);
            if u.call("testMacro", json!({ "macro": m }), "").is_some() {
                u.toast(&tr("Running in a moment — switch to where it should type"), 0);
            }
        })
    });
    api.on_me_section(|k| {
        let k = k.to_string();
        with(move |u| {
            if let Some(e) = u.m.ed.as_mut()
                && e.active != k
            {
                e.active = k;
                e.sel.clear();
            }
            render_editor(u);
        })
    });
    // mode: 0 click, 1 Ctrl+click (add / remove), 2 Shift+click (a range), 3 Ctrl+Shift+click (add a range).
    api.on_me_step(|id, mode| {
        let id = id.to_string();
        with(move |u| {
            let (hide, merge) = grouping(u);
            let Some(e) = u.m.ed.as_mut() else { return };
            let sec = id.split(':').next().unwrap_or("").to_string();
            if e.active != sec {
                e.active = sec.clone();
                e.sel.clear();
                e.anchor = None;
            }
            if mode >= 2 {
                let ids: Vec<String> = tokens(&lines(&e.draft, &sec), hide, merge).iter().map(|t| token_id(&sec, t)).collect();
                let to = ids.iter().position(|x| *x == id);
                let from = e.anchor.as_ref().and_then(|a| ids.iter().position(|x| x == a)).or(to);
                if let (Some(a), Some(b)) = (from, to) {
                    if mode == 2 {
                        e.sel.clear();
                    }
                    e.sel.extend(ids[a.min(b)..=a.max(b)].iter().cloned());
                }
                render_editor(u);
                return;
            }
            e.anchor = Some(id.clone());
            if mode == 1 {
                if !e.sel.remove(&id) {
                    e.sel.insert(id);
                }
            } else {
                let only = e.sel.len() == 1 && e.sel.contains(&id);
                e.sel.clear();
                if !only {
                    e.sel.insert(id);
                }
            }
            render_editor(u);
        })
    });
    api.on_me_field(|id, field, value| {
        let (id, field, value) = (id.to_string(), field.to_string(), value.to_string());
        with(move |u| {
            let Some(e) = u.m.ed.as_mut() else { return };
            let Some((k, i)) = first_line(&id) else { return };
            let mut l = lines(&e.draft, &k);
            let Some(line) = l.get(i) else { return };
            let mut s = parse_step(line);
            match (&mut s, field.as_str()) {
                (Step::Sleep(ms, _) | Step::Pause(ms, _), "ms") => *ms = value.trim().parse().unwrap_or(0),
                (Step::Sleep(_, max) | Step::Pause(_, max), "max") => *max = value.trim().parse().unwrap_or(0),
                (Step::OnlyIn(apps), "apps") => *apps = value.split([',', '|']).map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect(),
                (Step::Move { x, .. }, "x") => *x = value.trim().parse().unwrap_or(0),
                (Step::Move { y, .. }, "y") => *y = value.trim().parse().unwrap_or(0),
                (Step::Launch { args, .. }, "args") => *args = value,
                _ => return,
            }
            l[i] = s.line();
            e.draft[&k] = json!(l);
            e.dirty = true;
            // The field already shows the new text; only the Save button changes.
            u.st().set_me_dirty(true);
        })
    });
    api.on_me_random(|| {
        with(|u| {
            let Some(e) = u.m.ed.as_mut() else { return };
            let mut hit = false;
            for id in e.sel.clone() {
                let Some((k, i)) = first_line(&id) else { continue };
                let mut l = lines(&e.draft, &k);
                let twice = |ms: u64, max: u64| if max > 0 { 0 } else { (ms * 2).max(ms + 50) };
                match l.get(i).map(|x| parse_step(x)) {
                    Some(Step::Sleep(ms, max)) => l[i] = Step::Sleep(ms, twice(ms, max)).line(),
                    Some(Step::Pause(ms, max)) => l[i] = Step::Pause(ms, twice(ms, max)).line(),
                    _ => continue,
                }
                hit = true;
                e.draft[&k] = json!(l);
            }
            if hit {
                changed(u);
            } else {
                u.toast(&tr("Select a delay first."), 0);
            }
        })
    });
    api.on_me_move_mode(|id| {
        let id = id.to_string();
        with(move |u| {
            let Some(e) = u.m.ed.as_mut() else { return };
            let Some((k, i)) = first_line(&id) else { return };
            let mut l = lines(&e.draft, &k);
            match l.get(i).map(|x| parse_step(x)) {
                Some(Step::Move { to, x, y }) => l[i] = Step::Move { to: !to, x, y }.line(),
                // Delays: random (up to twice as long) or exact.
                Some(Step::Sleep(ms, max)) => l[i] = Step::Sleep(ms, if max > 0 { 0 } else { (ms * 2).max(ms + 50) }).line(),
                Some(Step::Pause(ms, max)) => l[i] = Step::Pause(ms, if max > 0 { 0 } else { (ms * 2).max(ms + 50) }).line(),
                _ => return,
            }
            e.draft[&k] = json!(l);
            changed(u);
        })
    });
    api.on_me_add(|what| {
        let what = what.to_string();
        with(move |u| add_kind(u, &what))
    });
    // From the + after a section's last step: add there, at the end.
    api.on_me_add_at(|sec, what| {
        let (sec, what) = (sec.to_string(), what.to_string());
        with(move |u| {
            if let Some(e) = u.m.ed.as_mut() {
                e.active = sec;
                e.sel.clear();
            }
            // Stopping from the menu takes two clicks: the + and the item.
            if what == "record" {
                toggle_record(u, 2);
            } else {
                render_editor(u);
                add_kind(u, &what);
            }
        })
    });
    api.on_me_record(|| with(|u| toggle_record(u, 1)));
    // Right-click on a step: keep a selection that has it, else pick it alone.
    api.on_me_pick(|id| {
        let id = id.to_string();
        with(move |u| {
            let Some(e) = u.m.ed.as_mut() else { return };
            let sec = id.split(':').next().unwrap_or("").to_string();
            if e.active != sec || !e.sel.contains(&id) {
                e.active = sec;
                e.sel.clear();
                e.sel.insert(id);
            }
            render_editor(u);
        })
    });
    api.on_me_select_all(|sec| {
        let sec = sec.to_string();
        with(move |u| {
            let (hide, merge) = grouping(u);
            let Some(e) = u.m.ed.as_mut() else { return };
            e.active = sec.clone();
            e.sel = tokens(&lines(&e.draft, &sec), hide, merge).iter().map(|t| token_id(&sec, t)).collect();
            render_editor(u);
        })
    });
    // Selecting with a dragged box, as in File Explorer. Ctrl keeps what was
    // selected before.
    api.on_me_band_start(|sec, keep| {
        let sec = sec.to_string();
        with(move |u| {
            let Some(e) = u.m.ed.as_mut() else { return };
            if e.active != sec || !keep {
                e.sel.clear();
            }
            e.active = sec;
            e.band_base = e.sel.clone();
            render_editor(u);
        })
    });
    api.on_me_band_hit(|id, on| {
        let id = id.to_string();
        with(move |u| {
            let Some(e) = u.m.ed.as_mut() else { return };
            if !id.starts_with(&format!("{}:", e.active)) {
                return;
            }
            let was = e.sel.contains(&id);
            if on {
                e.sel.insert(id);
            } else if !e.band_base.contains(&id) {
                e.sel.remove(&id);
            }
            if was != on {
                render_editor(u);
            }
        })
    });
    api.on_me_delete(|| with(delete_selected));
    api.on_me_split(|v| {
        with(move |u| {
            let (_, grid) = load_view(u);
            set_view(u, v, grid);
            if let Some(e) = u.m.ed.as_mut() {
                e.sel.clear();
            }
            render_editor(u);
        })
    });
    api.on_me_grid(|v| {
        with(move |u| {
            let (split, _) = load_view(u);
            set_view(u, split, v);
            render_editor(u);
        })
    });
    api.on_me_move(|k, from, to| {
        let k = k.to_string();
        with(move |u| move_step(u, &k, from.max(0) as usize, to.max(0) as usize))
    });
    api.on_me_shift(|d| with(move |u| shift(u, d)));
    api.on_me_clear(|| {
        with(|u| {
            let Some(e) = u.m.ed.as_ref() else { return };
            if lines(&e.draft, &e.active).is_empty() {
                return;
            }
            u.ask(&tr("Remove every step in this section?"), &tr("Remove"), |u| {
                if let Some(e) = u.m.ed.as_mut() {
                    let k = e.active.clone();
                    e.draft[&k] = json!([]);
                }
                changed(u);
            });
        })
    });
    api.on_me_grid_width(|w| {
        with(move |u| {
            if (u.m.grid_w - w).abs() > 0.5 {
                u.m.grid_w = w;
                if u.m.ed.is_some() {
                    render_editor(u);
                }
            }
        })
    });
    api.on_me_drag_at(|sec, x, y| {
        let sec = sec.to_string();
        with(move |u| {
            let to = u.m.flow.get(&sec).map(|p| drop_index(p, x, y)).unwrap_or(-1);
            u.st().set_me_drag_to(to);
        })
    });
    api.on_me_key(|what| {
        let what = what.to_string();
        with(move |u| shortcut(u, &what))
    });
    api.on_me_hold_add(|| {
        with(|u| {
            u.m.kp_hold = true;
            u.m.kp_keep = false;
            u.m.kp_query.clear();
            u.st().set_kp_title(tr("Pick a button to use while holding").into());
            render_keys(u);
            u.set_modal("keys");
        })
    });
    api.on_me_keep_add(|| {
        with(|u| {
            u.m.kp_hold = false;
            u.m.kp_keep = true;
            u.m.kp_query.clear();
            u.st().set_kp_title(tr("Pick a key that stays down until the second press").into());
            render_keys(u);
            u.set_modal("keys");
        })
    });
    api.on_me_hold_remove(|k| {
        let k = k.to_string();
        with(move |u| {
            if let Some(e) = u.m.ed.as_mut() {
                if let Some(o) = e.draft.as_object_mut() {
                    o.remove(&k);
                }
                if e.active == k {
                    e.active = "WhileHolding".into();
                }
                e.sel.clear();
                e.dirty = true;
            }
            render_editor(u);
        })
    });
    api.on_kp_query(|q| {
        let q = q.to_string();
        with(move |u| {
            u.m.kp_query = q;
            render_keys(u);
        })
    });
    api.on_kp_pick(|id| {
        let id = id.to_string();
        with(move |u| {
            let Some(rest) = id.strip_prefix("k:") else { return };
            let Some((d, k)) = rest.split_once(':') else { return };
            let (d, k) = (d.to_string(), k.to_string());
            u.set_modal("");
            if std::mem::take(&mut u.m.kp_hold) {
                let key = format!("{HOLD}{d}|{k}");
                if let Some(e) = u.m.ed.as_mut() {
                    if !e.draft[&key].is_array() {
                        e.draft[&key] = json!([]);
                    }
                    e.active = key;
                    e.sel.clear();
                    e.dirty = true;
                }
                render_editor(u);
                return;
            }
            if std::mem::take(&mut u.m.kp_keep) {
                let gap = load_std(u);
                if let Some(e) = u.m.ed.as_mut() {
                    keep_down(&mut e.draft, &d, &k, if gap.0 { gap.1.max(0) as u64 } else { 25 });
                    e.active = "OnStart".into();
                    e.sel.clear();
                }
                changed(u);
                return;
            }
            let mut steps = vec![Step::Key { device: d.clone(), key: k.clone(), down: true }];
            if !std_on(u) {
                steps.push(Step::Sleep(25, 0));
            }
            steps.push(Step::Key { device: d, key: k, down: false });
            add(u, steps);
        })
    });
}

// ---------------------------------------------------------------- steps

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Key { device: String, key: String, down: bool },
    Wheel(String),
    /// A delay, and the most it may be when it's random (0: not random).
    Sleep(u64, u64),
    /// A delay of its own: kept as it is when standard delays are on.
    Pause(u64, u64),
    /// Goes on only while one of these programs is in front.
    OnlyIn(Vec<String>),
    Move { to: bool, x: i64, y: i64 },
    Launch { path: String, args: String },
    Mute,
    Pick,
    Tool(String, String),
    Bad(String),
}

/// One macro line, read the same way the engine reads it.
fn parse_step(line: &str) -> Step {
    let norm = line.replace("; ", ";").replace(", ", ",");
    let p: Vec<&str> = norm.split(';').map(str::trim).collect();
    let part = |i: usize| p.get(i).copied().unwrap_or("");
    match part(0) {
        "Keyboard" => Step::Key { device: "Keyboard".into(), key: part(1).into(), down: part(2) == "Down" },
        "Mouse" if part(1) == "Wheel" => Step::Wheel(part(2).into()),
        "Mouse" => Step::Key { device: "Mouse".into(), key: part(1).into(), down: part(2) == "Down" },
        "MouseMovement" => {
            let (x, y) = part(2).split_once(',').unwrap_or(("0", "0"));
            Step::Move { to: part(1) == "To", x: x.trim().parse().unwrap_or(0), y: y.trim().parse().unwrap_or(0) }
        }
        "Sleep" if part(2) == "Fixed" => Step::Pause(part(1).parse().unwrap_or(0), part(3).parse().unwrap_or(0)),
        "Sleep" => Step::Sleep(part(1).parse().unwrap_or(0), part(3).parse().unwrap_or(0)),
        "OnlyIn" => Step::OnlyIn(part(1).split('|').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect()),
        "LaunchApp" => Step::Launch { path: part(1).replace('*', ";"), args: part(2).into() },
        "MuteMic" => Step::Mute,
        "PickColor" => Step::Pick,
        "Tool" => Step::Tool(part(1).into(), part(2).into()),
        _ => Step::Bad(line.to_string()),
    }
}

impl Step {
    fn line(&self) -> String {
        match self {
            Step::Key { device, key, down } => format!("{device}; {key}; {};", if *down { "Down" } else { "Up" }),
            Step::Wheel(d) => format!("Mouse; Wheel; {d};"),
            Step::Sleep(ms, 0) => format!("Sleep; {ms};"),
            Step::Sleep(ms, max) => format!("Sleep; {ms}; ; {max};"),
            Step::Pause(ms, 0) => format!("Sleep; {ms}; Fixed;"),
            Step::Pause(ms, max) => format!("Sleep; {ms}; Fixed; {max};"),
            Step::OnlyIn(apps) => format!("OnlyIn; {};", apps.join("|").replace(';', "")),
            Step::Move { to, x, y } => format!("MouseMovement; {}; {x}, {y};", if *to { "To" } else { "By" }),
            Step::Launch { path, args } => format!("LaunchApp; {}; {args};", path.replace(';', "*")),
            Step::Mute => "MuteMic; ;".into(),
            Step::Pick => "PickColor;".into(),
            Step::Tool(n, a) => format!("Tool; {n}; {a};"),
            Step::Bad(l) => l.clone(),
        }
    }
}

/// A built-in tool's name, as its command is called.
fn tool_name(step: &str) -> String {
    crate::tools::TOOLS.iter().find(|(s, _)| *s == step).map(|(_, n)| n.to_string()).unwrap_or_else(|| step.to_string())
}

/// "Wheel up" / "Wheel down", as shown.
fn wheel_name(dir: &str) -> String {
    if dir.eq_ignore_ascii_case("up") { tr("Wheel up") } else if dir.eq_ignore_ascii_case("down") { tr("Wheel down") } else { format!("Wheel {}", dir.to_lowercase()) }
}

fn lines(draft: &Value, key: &str) -> Vec<String> {
    draft[key].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect()
}

/// What the editor shows: with standard delays on, delays hide and a key's
/// down and up merge into one tap.
struct Token {
    idx: Vec<usize>,
    step: Step,
    tap: bool,
    /// A shortcut: a key held while others are pressed, as "A + B" (the
    /// held key first, then the others in order).
    caps: Vec<String>,
}

/// A shortcut starting at `i` (a key or button going down): every line up to
/// its release, when in between there are only other keys pressed and
/// released (no delays of their own, moves, apps…). The held key may also
/// stay down to the end (released in another section, or still recording).
/// Returns the last line, the names of the keys, and whether it stays held.
fn shortcut_at(steps: &[Step], i: usize) -> Option<(usize, Vec<String>, bool)> {
    let Step::Key { device, key, down: true } = &steps[i] else { return None };
    let mut caps = vec![keys::label(device, key, false)];
    let mut open: Vec<(&str, &str)> = Vec::new();
    let mut last = i;
    for (j, s) in steps.iter().enumerate().skip(i + 1) {
        match s {
            Step::Sleep(..) => {}
            Step::Key { device: d, key: k, down: false } if d == device && k == key => {
                return (open.is_empty() && caps.len() > 1).then_some((j, caps, false));
            }
            Step::Key { device: d, key: k, down: true } => {
                if d == device && k == key {
                    return None;
                }
                open.push((d, k));
                last = j;
                let name = keys::label(d, k, false);
                if !caps.contains(&name) {
                    caps.push(name);
                }
            }
            Step::Key { device: d, key: k, down: false } => {
                let at = open.iter().position(|(od, ok)| od == d && ok == k)?;
                open.remove(at);
                last = j;
            }
            Step::Wheel(dir) => {
                caps.push(wheel_name(dir));
                last = j;
            }
            _ => return None,
        }
    }
    // Never let go here (keys still down at the end): a shortcut, held down.
    (caps.len() > 1).then_some((last, caps, true))
}

/// `hide` drops delays from view; `merge` shows a key's down and up as one press.
fn tokens(ls: &[String], hide: bool, merge: bool) -> Vec<Token> {
    let steps: Vec<Step> = ls.iter().map(|l| parse_step(l)).collect();
    let mut used = HashSet::new();
    let mut out = Vec::new();
    for i in 0..steps.len() {
        if used.contains(&i) {
            continue;
        }
        let s = &steps[i];
        if hide && matches!(s, Step::Sleep(..)) {
            continue;
        }
        if merge && let Some((end, caps, held)) = shortcut_at(&steps, i) {
            used.extend(i..=end);
            out.push(Token { idx: (i..=end).collect(), step: s.clone(), tap: !held, caps });
            continue;
        }
        if merge && let Step::Key { device, key, down: true } = s {
            let mut j = i + 1;
            while j < steps.len() && matches!(steps[j], Step::Sleep(..)) {
                j += 1;
            }
            if let Some(Step::Key { device: d2, key: k2, down: false }) = steps.get(j)
                && d2 == device
                && k2 == key
            {
                used.insert(j);
                out.push(Token { idx: vec![i, j], step: s.clone(), tap: true, caps: Vec::new() });
                continue;
            }
        }
        out.push(Token { idx: vec![i], step: s.clone(), tap: false, caps: Vec::new() });
    }
    out
}

fn token_id(k: &str, t: &Token) -> String {
    format!("{k}:{}", t.idx.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(","))
}

fn first_line(id: &str) -> Option<(String, usize)> {
    let (k, rest) = id.split_once(':')?;
    Some((k.to_string(), rest.split(',').next()?.parse().ok()?))
}

fn selected_lines(e: &Editor) -> HashSet<usize> {
    e.sel
        .iter()
        .filter(|s| s.starts_with(&format!("{}:", e.active)))
        .flat_map(|s| s.split_once(':').map(|(_, r)| r.split(',').filter_map(|x| x.parse().ok()).collect::<Vec<usize>>()).unwrap_or_default())
        .collect()
}

// ---------------------------------------------------------------- standard delays and view (per macro opened, not kept)

fn load_std(u: &mut Ui) -> (bool, i32) {
    if let Some(s) = u.m.std {
        return s;
    }
    // Each macro opens with standard delays on, at 25 ms (choices aren't kept).
    let s = (true, 25);
    u.m.std = Some(s);
    s
}
fn std_on(u: &mut Ui) -> bool {
    load_std(u).0
}
fn std_ms(u: &mut Ui) -> i32 {
    load_std(u).1
}
fn set_std(u: &mut Ui, on: bool, ms: i32) {
    u.m.std = Some((on, ms));
}

/// (show down and up apart, grid view).
fn load_view(u: &mut Ui) -> (bool, bool) {
    if let Some(v) = u.m.view {
        return v;
    }
    // Each macro opens as a grid, a key's down and up as one step.
    let view = (false, true);
    u.m.view = Some(view);
    view
}

fn set_view(u: &mut Ui, split: bool, grid: bool) {
    u.m.view = Some((split, grid));
}

/// How the steps are grouped on screen: (delays hidden, presses merged).
fn grouping(u: &mut Ui) -> (bool, bool) {
    let on = std_on(u);
    let (split, _) = load_view(u);
    (on, on && !split)
}

// ---------------------------------------------------------------- list

pub fn render_list(u: &mut Ui) {
    let q = u.m.query.trim().to_lowercase();
    let all = u.macros();
    let profiles = u.profiles();
    let icons = u.win.global::<super::Icons>();
    let type_icon = |t: &str| match t {
        "NoRepeat" => icons.get_once(),
        "RepeatTimes" => icons.get_times(),
        "Toggle" => icons.get_toggle(),
        "Advanced" => icons.get_advanced(),
        _ => icons.get_repeat(),
    };
    let visible: Vec<&Value> = all.iter().filter(|m| u.m.show_commands || (m["Group"] != "BuiltIn" && m["Profile"].as_str().unwrap_or("").is_empty())).collect();
    let name = |m: &&Value| m["Name"].as_str().unwrap_or("").to_lowercase();
    let list: Vec<&Value> = if q.is_empty() {
        visible
    } else {
        let mut v: Vec<&Value> = visible.iter().copied().filter(|m| name(m).starts_with(&q)).collect();
        v.extend(visible.iter().copied().filter(|m| !name(m).starts_with(&q) && name(m).contains(&q)));
        v
    };
    let rows: Vec<MacroRow> = list
        .into_iter()
        .map(|m| {
            let n = m["Name"].as_str().unwrap_or("");
            let builtin = m["Group"] == "BuiltIn";
            let profile = m["Profile"].as_str().unwrap_or("");
            let t = m["Type"].as_str().unwrap_or("");
            let bindings = profiles.iter().map(|p| p["Configurations"].as_array().into_iter().flatten().filter(|c| c["Macro"].as_str() == Some(n)).count()).sum::<usize>();
            let preview = if builtin {
                m["Desc"].as_str().filter(|d| !d.is_empty()).or(m["Category"].as_str().filter(|c| !c.is_empty())).map(tr).unwrap_or_else(|| tr("Built-in command"))
            } else {
                preview(m)
            };
            let times = if t == "RepeatTimes" { format!(" ×{}", m["RepeatTimes"].as_i64().or_else(|| m["RepeatTimes"].as_str().and_then(|s| s.parse().ok())).unwrap_or(1)) } else { String::new() };
            MacroRow {
                name: n.into(),
                preview: preview.into(),
                type_name: format!("{}{times}", type_name(t)).into(),
                type_icon: type_icon(t),
                builtin,
                command: builtin || !profile.is_empty(),
                profile: profile.into(),
                bindings: bindings as i32,
            }
        })
        .collect();
    u.lists.macros.set(rows);
    u.st().set_searching_macros(!q.is_empty());
    u.st().set_show_commands(u.m.show_commands);
}

fn preview(m: &Value) -> String {
    let mut out = Vec::new();
    for k in ["OnStart", "OnPress", "WhileHolding", "OnRelease", "OnStop"] {
        for l in lines(m, k) {
            match parse_step(&l) {
                Step::Key { device, key, down: true } => out.push(keys::label(&device, &key, true)),
                Step::Wheel(d) => out.push(wheel_name(&d)),
                Step::Move { .. } => out.push(tr("Move mouse")),
                Step::Launch { path, .. } => out.push(trf!("Open {}", stem(&path))),
                Step::Mute => out.push(tr("Mute mic")),
                Step::Pick => out.push(tr("Pick color")),
                Step::Tool(n, _) => out.push(tool_name(&n)),
                _ => {}
            }
            if out.len() > 8 {
                out.truncate(8);
                out.push("…".into());
                return out.join("  ›  ");
            }
        }
    }
    if out.is_empty() { tr("No steps") } else { out.join("  ›  ") }
}

// ---------------------------------------------------------------- new macro

pub fn open_new(u: &mut Ui, for_profile: &str) {
    u.m.nm_profile = for_profile.to_string();
    let s = u.st();
    s.set_nm_title(if for_profile.is_empty() { tr("New macro").into() } else { trf!("New command for {}", for_profile).into() });
    s.set_nm_name(SharedString::new());
    s.set_nm_type(2);
    s.set_nm_times(2);
    u.set_modal("new-macro");
}

fn create(u: &mut Ui) {
    let s = u.st();
    let name = s.get_nm_name().trim().to_string();
    let t = TYPES[s.get_nm_type().clamp(0, 4) as usize].0;
    let times = s.get_nm_times().max(1);
    let p = u.m.nm_profile.clone();
    let m = json!({
        "Name": name, "Type": t, "Group": "", "Category": if p.is_empty() { "" } else { crate::i18n::mark("Commands") }, "Desc": "", "Color": "",
        "Profile": p, "OnPress": [], "WhileHolding": [], "OnRelease": [], "RepeatTimes": if t == "RepeatTimes" { times } else { 1 },
    });
    if u.call("saveMacro", json!({ "macro": m }), &tr("Macro created")).is_some() {
        u.set_modal("");
        u.go("macro", &name);
    }
}

// ---------------------------------------------------------------- editor

pub fn open_editor(u: &mut Ui, name: &str) {
    let Some(m) = u.find_macro(name) else {
        u.m.ed = None;
        return;
    };
    let mut draft = m.clone();
    unpack_holds(&mut draft);
    // Back to the defaults: grid, standard delays at 25 ms, down and up together.
    u.m.std = None;
    u.m.view = None;
    for (k, _) in SECTIONS {
        if !draft[k].is_array() {
            draft[k] = json!([]);
        }
    }
    let s = u.st();
    s.set_me_name(name.into());
    s.set_me_times(draft["RepeatTimes"].as_i64().or_else(|| draft["RepeatTimes"].as_str().and_then(|x| x.parse().ok())).unwrap_or(1) as i32);
    let active = first_section(&draft).into();
    u.m.ed = Some(Editor {
        original: name.into(),
        history: vec![draft.clone()],
        at: 0,
        draft,
        dirty: false,
        sel: HashSet::new(),
        active,
        recording: false,
        last: None,
        band_base: HashSet::new(),
        anchor: None,
    });
    let ms = std_ms(u);
    u.st().set_me_std_ms(ms);
    u.leave_guard = Some(|u, go_on| {
        if u.m.ed.as_ref().is_some_and(|e| e.dirty) {
            u.ask(&tr("Leave without saving your changes?"), &tr("Leave"), move |u| {
                if let Some(e) = u.m.ed.as_mut() {
                    e.dirty = false;
                }
                u.leave_guard = None;
                go_on(u);
            });
            false
        } else {
            true
        }
    });
}

fn changed(u: &mut Ui) {
    if let Some(e) = u.m.ed.as_mut() {
        e.dirty = true;
        remember(e);
    }
    render_editor(u);
}

/// Keeps the draft for Ctrl+Z (a change after an undo drops the redo steps).
fn remember(e: &mut Editor) {
    if e.history.get(e.at) == Some(&e.draft) {
        return;
    }
    e.history.truncate(e.at + 1);
    e.history.push(e.draft.clone());
    if e.history.len() > 200 {
        e.history.remove(0);
    }
    e.at = e.history.len() - 1;
}

/// Keyboard shortcuts on the steps (ui/pages/macros.slint, MacroPage).
/// Whether the steps have keyboard focus (so Ctrl shortcuts go to them).
pub static KEYS_FOCUS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A Ctrl shortcut for the steps, by virtual-key code (any keyboard language).
pub fn ctrl_key(vk: u16, shift: bool) -> Option<&'static str> {
    Some(match vk {
        0x41 => "select-all",
        0x43 => "copy",
        0x58 => "cut",
        0x56 => "paste",
        0x44 => "duplicate",
        0x5A if shift => "redo",
        0x5A => "undo",
        0x59 => "redo",
        _ => return None,
    })
}

pub fn shortcut(u: &mut Ui, what: &str) {
    if let Some(f) = what.strip_prefix("focus:") {
        KEYS_FOCUS.store(f == "1", std::sync::atomic::Ordering::Relaxed);
        return;
    }
    let (hide, merge) = grouping(u);
    let Some(e) = u.m.ed.as_mut() else { return };
    if e.draft["Group"] == "BuiltIn" && what != "copy" && what != "select-all" && what != "clear" {
        return;
    }
    let k = e.active.clone();
    match what {
        "select-all" => {
            e.sel = tokens(&lines(&e.draft, &k), hide, merge).iter().map(|t| token_id(&k, t)).collect();
            render_editor(u);
        }
        "clear" => {
            e.sel.clear();
            render_editor(u);
        }
        "copy" | "cut" => {
            let l = lines(&e.draft, &k);
            let mut idx: Vec<usize> = selected_lines(e).into_iter().collect();
            idx.sort();
            if idx.is_empty() {
                return;
            }
            u.m.clip = idx.iter().filter_map(|i| l.get(*i).cloned()).collect();
            if what == "cut" {
                delete_selected(u);
            } else {
                let n = u.m.clip.len();
                u.toast(&if let Some(t) = crate::i18n::ar_count(n as usize, ["", "تم نسخ سطر واحد", "تم نسخ سطرين", "تم نسخ {} أسطر", "تم نسخ {} سطرًا"]) { t } else if n == 1 { tr("Copied 1 line") } else { trf!("Copied {} lines", n) }, 0);
            }
        }
        "paste" | "duplicate" => {
            let mut l = lines(&e.draft, &k);
            let sel = selected_lines(e);
            let new: Vec<String> = if what == "duplicate" {
                let mut idx: Vec<usize> = sel.iter().copied().collect();
                idx.sort();
                idx.iter().filter_map(|i| l.get(*i).cloned()).collect()
            } else {
                u.m.clip.clone()
            };
            if new.is_empty() {
                return;
            }
            let Some(e) = u.m.ed.as_mut() else { return };
            let at = sel.iter().max().map(|m| m + 1).unwrap_or(l.len()).min(l.len());
            let n = new.len();
            l.splice(at..at, new);
            e.draft[&k] = json!(l);
            // The pasted steps end up selected.
            let toks = tokens(&lines(&e.draft, &k), hide, merge);
            e.sel = toks.iter().filter(|t| t.idx.iter().all(|i| (at..at + n).contains(i))).map(|t| token_id(&k, t)).collect();
            e.dirty = true;
            remember(e);
            render_editor(u);
        }
        "undo" | "redo" => {
            let to = if what == "undo" { e.at.checked_sub(1) } else { (e.at + 1 < e.history.len()).then_some(e.at + 1) };
            let Some(to) = to else { return };
            e.at = to;
            e.draft = e.history[to].clone();
            e.sel.clear();
            e.dirty = true;
            if !sections_of(&e.draft).iter().any(|(s, _)| *s == e.active) {
                e.active = first_section(&e.draft).into();
            }
            if let Some(name) = e.draft["Name"].as_str().map(str::to_string) {
                u.st().set_me_name(name.into());
            }
            render_editor(u);
        }
        "delete" => delete_selected(u),
        _ => {}
    }
}

pub fn render_editor(u: &mut Ui) {
    let (on, _) = load_std(u);
    let (hide, merge) = grouping(u);
    let (split, grid) = load_view(u);
    let Some(e) = u.m.ed.as_ref() else {
        u.st().set_me_exists(false);
        return;
    };
    let builtin = e.draft["Group"] == "BuiltIn";
    let profile = e.draft["Profile"].as_str().unwrap_or("").to_string();
    let t = e.draft["Type"].as_str().unwrap_or("Repeat").to_string();
    let _ = &t;
    let secs = sections_of(&e.draft);
    let active = if secs.iter().any(|(k, _)| *k == e.active) { e.active.clone() } else { first_section(&e.draft).into() };
    let original = e.original.clone();
    let mut rows = Vec::new();
    let mut step_rows: Vec<Vec<StepRow>> = Vec::new();
    for (k, title) in &secs {
        let ls = lines(&e.draft, k);
        let toks = tokens(&ls, hide, merge);
        let mut sr = Vec::new();
        for tk in &toks {
            let id = token_id(k, tk);
            sr.push((id, tk.step.clone(), tk.tap, tk.caps.clone()));
        }
        step_rows.push(
            sr.iter()
                .map(|(id, s, tap, caps)| {
                    let mut r = step_row(id, s, *tap, e.sel.contains(id));
                    if !caps.is_empty() {
                        r.text = caps.join(" + ").into();
                        // Held to the end: its release comes later.
                        r.detail = if *tap { "shortcut".into() } else { "down".into() };
                        r.caps = model(caps.iter().map(|c| SharedString::from(c.as_str())).collect());
                    }
                    r
                })
                .collect(),
        );
        rows.push((k.to_string(), title.to_string(), ls.len() as i32));
    }
    let selected = e.sel.len() as i32;
    let dirty = e.dirty;
    let recording = e.recording;
    // App icons for launch steps.
    for list in step_rows.iter_mut() {
        for r in list.iter_mut().filter(|r| r.kind == 4) {
            let path = r.detail.to_string();
            if let Some(img) = u.icon(&path) {
                r.icon = img;
                r.has_icon = true;
            }
            r.detail = SharedString::new();
        }
    }
    let mut sections = Vec::new();
    let gw = if u.m.grid_w > 0.0 { u.m.grid_w } else { 800.0 };
    let mut flows = Vec::new();
    for list in step_rows.iter_mut() {
        flows.push(flow(list, gw));
    }
    u.m.flow = rows.iter().zip(&step_rows).map(|((k, _, _), l)| (k.clone(), l.iter().map(|r| (r.gx, r.gy, r.gw)).collect())).collect();
    while u.lists.me_steps.len() < rows.len() {
        u.lists.me_steps.push(super::List::new());
    }
    for (i, (k, title, n)) in rows.into_iter().enumerate() {
        u.lists.me_steps[i].set(std::mem::take(&mut step_rows[i]));
        let hold = k.starts_with(HOLD);
        let can_hold = k == "WhileHolding";
        let can_keep = k == "OnStart";
        let (gh, ax, ay) = flows[i];
        sections.push(SectionRow { key: k.into(), title: title.into(), lines: n, steps: u.lists.me_steps[i].rc(), hold, can_hold, can_keep, gh, ax, ay });
    }
    u.lists.me_sections.set(sections);
    let bindings = u.profiles().iter().map(|p| p["Configurations"].as_array().into_iter().flatten().filter(|c| c["Macro"].as_str() == Some(&original)).count()).sum::<usize>();
    let s = u.st();
    s.set_me_exists(true);
    s.set_me_ro(builtin);
    s.set_me_command(builtin || !profile.is_empty());
    s.set_me_dirty(dirty);
    s.set_me_type(type_index(&t));
    s.set_me_std(on);
    s.set_me_split(split);
    s.set_me_grid(grid);
    s.set_me_recording(recording);
    s.set_me_active(active.into());
    s.set_me_selected(selected);
    let kind = if builtin { tr("Built-in command · can't be edited") } else if !profile.is_empty() { trf!("Command for {}", profile) } else { tr("Macro") };
    let used = if let Some(t) = crate::i18n::ar_count(bindings, ["غير مستخدم في أي اختصار", "مستخدم في اختصار واحد", "مستخدم في اختصارين", "مستخدم في {} اختصارات", "مستخدم في {} اختصارًا"]) { t } else if bindings == 1 { tr("used by 1 binding") } else { trf!("used by {} bindings", bindings) };
    s.set_me_sub(format!("{kind} · {used}").into());
}

// ---------------------------------------------------------------- grid chips

/// About how wide text is in the app's font (semibold), in px.
fn text_w(t: &str, size: f32) -> f32 {
    let em: f32 = t
        .chars()
        .map(|c| match c {
            'm' | 'w' | 'M' | 'W' => 0.86,
            'i' | 'l' | 'j' | 'I' | '.' | ',' | '|' | '!' => 0.3,
            'f' | 't' | 'r' => 0.42,
            ' ' => 0.28,
            'A'..='Z' => 0.66,
            '0'..='9' => 0.58,
            _ => 0.56,
        })
        .sum();
    em * size * 1.06
}

/// How wide a chip is; matches StepTile in ui/pages/macros.slint.
fn chip_w(r: &StepRow) -> f32 {
    let base = 9.0 + 26.0 + 8.0 + 11.0;
    let content = match r.kind {
        2 if r.max.is_empty() => 52.0 + 48.0 + 8.0 + text_w("ms", 12.0),
        2 => 52.0 * 2.0 + 48.0 + 8.0 * 3.0 + text_w("–", 12.0) + text_w("ms", 12.0),
        7 => text_w(&r.text, 13.0) + 8.0 + text_w(&r.args, 12.0),
        // The mode button, then X and Y (62px fields, 4px apart).
        3 => text_w(&tr(if r.to { "to point" } else { "by" }), 11.0) + 14.0 + 8.0 + 62.0 * 2.0 + 4.0,
        _ if r.caps.row_count() > 0 => {
            let n = r.caps.row_count();
            r.caps.iter().map(|c| text_w(&c, 12.0) + 16.0).sum::<f32>() + (n - 1) as f32 * 17.0
        }
        _ => text_w(&r.text, 13.0),
    };
    (base + content + 6.0).max(56.0).ceil()
}

const CHIP_H: f32 = 44.0;
const CHIP_GAP: f32 = 8.0;
/// Between rows: room for the down / up arrows under and over chips.
const ROW_GAP: f32 = 36.0;
/// Above the first row and below the last: room for their arrows.
const PAD_Y: f32 = 24.0;
const GRID_PAD: f32 = 16.0;
const ADD_W: f32 = 116.0;

/// Places chips like words in a paragraph. Returns the height and where
/// "Add step" goes.
fn flow(rows: &mut [StepRow], width: f32) -> (f32, f32, f32) {
    let right = (width - GRID_PAD).max(GRID_PAD + 100.0);
    let (mut x, mut y) = (GRID_PAD, PAD_Y);
    let n = rows.len();
    for i in 0..n {
        let w = chip_w(&rows[i]).min(right - GRID_PAD);
        if x > GRID_PAD && x + w > right {
            rows[i - 1].row_end = true;
            x = GRID_PAD;
            y += CHIP_H + ROW_GAP;
        }
        rows[i].gx = x;
        rows[i].gy = y;
        rows[i].gw = w;
        x += w + CHIP_GAP;
    }
    if let Some(last) = rows.last_mut() {
        last.row_end = true;
    }
    if x > GRID_PAD && x + ADD_W > right {
        x = GRID_PAD;
        y += CHIP_H + ROW_GAP;
    }
    (y + CHIP_H + PAD_Y, x, y)
}

/// Where a chip dragged to (x, y) in a section's grid would land.
fn drop_index(places: &[(f32, f32, f32)], x: f32, y: f32) -> i32 {
    if places.is_empty() {
        return 0;
    }
    // The row under the pointer (or the nearest one).
    let mut rows: Vec<f32> = places.iter().map(|p| p.1).collect();
    rows.dedup();
    let row = rows.iter().copied().filter(|ry| y >= ry - ROW_GAP / 2.0).last().unwrap_or(rows[0]);
    let in_row: Vec<usize> = (0..places.len()).filter(|i| places[*i].1 == row).collect();
    for i in &in_row {
        let (gx, _, gw) = places[*i];
        if x < gx + gw / 2.0 {
            return *i as i32;
        }
    }
    in_row.last().map(|i| *i as i32 + 1).unwrap_or(places.len() as i32)
}

fn step_row(id: &str, s: &Step, tap: bool, selected: bool) -> StepRow {
    let mut r = StepRow { id: id.into(), selected, ..Default::default() };
    match s {
        Step::Key { device, key, down } => {
            r.kind = 0;
            r.mouse = device == "Mouse";
            r.text = keys::label(device, key, false).into();
            r.detail = if tap { "press".into() } else if *down { "down".into() } else { "up".into() };
        }
        Step::Wheel(d) => {
            r.kind = 1;
            r.text = wheel_name(d).into();
        }
        Step::Sleep(ms, max) | Step::Pause(ms, max) => {
            r.kind = 2;
            let own = matches!(s, Step::Pause(..));
            r.text = match (own, *max > 0) {
                (false, false) => tr("Delay"),
                (false, true) => tr("Random delay"),
                (true, false) => tr("Own delay"),
                (true, true) => tr("Own random delay"),
            }
            .into();
            r.ms = ms.to_string().into();
            if *max > 0 {
                r.max = max.to_string().into();
            }
        }
        Step::OnlyIn(apps) => {
            r.kind = 7;
            r.text = tr("Only in").into();
            r.args = apps.join(", ").into();
        }
        Step::Move { to, x, y } => {
            r.kind = 3;
            r.text = tr("Move mouse").into();
            r.to = *to;
            r.x = x.to_string().into();
            r.y = y.to_string().into();
        }
        Step::Launch { path, args } => {
            r.kind = 4;
            r.text = trf!("Open {}", stem(path)).into();
            r.args = args.into();
            r.detail = path.into(); // swapped for the icon in render_editor
        }
        Step::Mute => {
            r.kind = 5;
            r.text = tr("Mute microphone").into();
        }
        Step::Tool(n, a) => {
            r.kind = 9;
            r.text = if a.is_empty() { tool_name(n) } else { format!("{} · {a}", tool_name(n)) }.into();
        }
        Step::Pick => {
            r.kind = 8;
            r.text = tr("Pick a color on the screen").into();
        }
        Step::Bad(l) => {
            r.kind = 6;
            r.text = l.into();
        }
    }
    r
}

/// Adds steps after the selection in the active section, or at its end.
/// Adds one kind of step from the toolbar or the + menu.
fn add_kind(u: &mut Ui, what: &str) {
    match what {
        // With standard delays on, a delay added by hand is its own.
        "delay" => {
            let (on, ms) = load_std(u);
            add(u, vec![if on { Step::Pause(500, 0) } else { Step::Sleep(ms.max(25) as u64, 0) }]);
        }
        "move" => add(u, vec![Step::Move { to: false, x: 0, y: 0 }]),
        "mute" => add(u, vec![Step::Mute]),
        "pick" => add(u, vec![Step::Pick]),
        // The app in front when the step is added is the usual pick; the
        // dialog picks another.
        "only-in" => spawn(
            || crate::sysinfo::browse_file(&tr("Programs (*.exe)"), "*.exe"),
            |u, path| {
                if let Some(path) = path {
                    add(u, vec![Step::OnlyIn(vec![file_name(&path)])]);
                }
            },
        ),
        "wheel-up" => add(u, vec![Step::Wheel("Up".into())]),
        "wheel-down" => add(u, vec![Step::Wheel("Down".into())]),
        "launch" => spawn(
            || crate::sysinfo::browse_file(&tr("All files (*.*)"), "*.*"),
            |u, path| {
                if let Some(path) = path {
                    add(u, vec![Step::Launch { path, args: String::new() }]);
                }
            },
        ),
        "key" => open_key_picker(u),
        _ => {}
    }
}

/// `clicks`: how many clicks it took to stop (they were recorded too).
fn toggle_record(u: &mut Ui, clicks: usize) {
    if u.m.ed.as_ref().is_some_and(|e| e.recording) {
        if let Some(e) = u.m.ed.as_mut() {
            drop_stop_click(e, clicks);
        }
        u.stop_recording();
    } else if let Some(e) = u.m.ed.as_mut() {
        e.recording = true;
        e.last = None;
        e.sel.clear();
        engine().set_capture(true);
        render_editor(u);
    }
}

fn add(u: &mut Ui, steps: Vec<Step>) {
    let (on, ms) = load_std(u);
    let Some(e) = u.m.ed.as_mut() else { return };
    let k = e.active.clone();
    let mut l = lines(&e.draft, &k);
    let sel = selected_lines(e);
    let at = sel.iter().max().map(|m| m + 1).unwrap_or(l.len()).min(l.len());
    let mut new: Vec<String> = steps.iter().map(Step::line).collect();
    if on && !l.is_empty() && !matches!(steps.first(), Some(Step::Sleep(..) | Step::Pause(..))) {
        new.insert(0, Step::Sleep(ms.max(0) as u64, 0).line());
    }
    let n = new.len();
    l.splice(at..at, new);
    e.draft[&k] = json!(l);
    e.sel.clear();
    let _ = n;
    changed(u);
}

fn delete_selected(u: &mut Ui) {
    let on = std_on(u);
    let Some(e) = u.m.ed.as_mut() else { return };
    let k = e.active.clone();
    let l = lines(&e.draft, &k);
    let mut idx = selected_lines(e);
    // In the grouped view, the hidden delay after a removed step goes too.
    if on {
        for i in idx.clone() {
            if l.get(i + 1).is_some_and(|x| matches!(parse_step(x), Step::Sleep(..))) {
                idx.insert(i + 1);
            }
        }
    }
    let kept: Vec<String> = l.into_iter().enumerate().filter(|(i, _)| !idx.contains(i)).map(|(_, x)| x).collect();
    e.draft[&k] = json!(kept);
    e.sel.clear();
    changed(u);
}

fn shift(u: &mut Ui, dir: i32) {
    let (hide, merge) = grouping(u);
    let Some(e) = u.m.ed.as_mut() else { return };
    let k = e.active.clone();
    let toks = tokens(&lines(&e.draft, &k), hide, merge);
    let picked: Vec<usize> = toks.iter().enumerate().filter(|(_, t)| e.sel.contains(&token_id(&k, t))).map(|(i, _)| i).collect();
    if picked.len() != 1 {
        u.toast(&tr("Select one step to move it."), 0);
        return;
    }
    let i = picked[0];
    let j = i as i32 + dir;
    if j < 0 || j as usize >= toks.len() {
        return;
    }
    move_step(u, &k, i, if dir > 0 { j as usize + 1 } else { j as usize });
}

/// Moves the step shown at `from` so it sits before the one shown at `to`
/// (`to` may be the count, for the end). Hidden delays keep their places.
fn move_step(u: &mut Ui, k: &str, from: usize, to: usize) {
    let (hide, merge) = grouping(u);
    let Some(e) = u.m.ed.as_mut() else { return };
    let l = lines(&e.draft, k);
    let toks = tokens(&l, hide, merge);
    if from >= toks.len() || to > toks.len() || to == from || to == from + 1 {
        return;
    }
    let mut order: Vec<Vec<usize>> = toks.iter().map(|t| t.idx.clone()).collect();
    let g = order.remove(from);
    let at = if to > from { to - 1 } else { to };
    order.insert(at, g);
    let out: Vec<String> = if hide {
        // Hidden delays stay where they were, between the moved steps.
        let used: HashSet<usize> = order.iter().flatten().copied().collect();
        let mut rest: std::collections::VecDeque<usize> = (0..l.len()).filter(|n| !used.contains(n)).collect();
        let mut out = Vec::new();
        for g in &order {
            out.extend(g.iter().map(|n| l[*n].clone()));
            if let Some(z) = rest.pop_front() {
                out.push(l[z].clone());
            }
        }
        out.extend(rest.into_iter().map(|z| l[z].clone()));
        out
    } else {
        order.iter().flatten().map(|n| l[*n].clone()).collect()
    };
    e.draft[k] = json!(out);
    e.sel.clear();
    e.active = k.to_string();
    let nt = tokens(&lines(&e.draft, k), hide, merge);
    if let Some(t) = nt.get(at) {
        e.sel.insert(token_id(k, t));
    }
    changed(u);
}

/// Stopping a recording with a click records that click's press (and maybe
/// its release) first: they're not part of the macro, so they go.
fn drop_stop_click(e: &mut Editor, clicks: usize) {
    let k = e.active.clone();
    let mut l = lines(&e.draft, &k);
    let is = |x: &String, down: bool| matches!(parse_step(x), Step::Key { ref device, ref key, down: d } if device == "Mouse" && key == "LButton" && d == down);
    let pop_sleeps = |l: &mut Vec<String>| {
        while l.last().is_some_and(|x| matches!(parse_step(x), Step::Sleep(..))) {
            l.pop();
        }
    };
    pop_sleeps(&mut l);
    for _ in 0..clicks {
        if l.last().is_some_and(|x| is(x, false)) {
            l.pop();
            pop_sleeps(&mut l);
        }
        if l.last().is_some_and(|x| is(x, true)) {
            l.pop();
            pop_sleeps(&mut l);
        }
    }
    e.draft[&k] = json!(l);
}

/// Every standard delay set to `ms`. Where an own delay sits between two
/// steps, it takes the standard delay's place there.
fn standardize(l: &[String], ms: u64) -> Vec<String> {
    let steps: Vec<Step> = l.iter().map(|x| parse_step(x)).collect();
    let is_wait = |s: &Step| matches!(s, Step::Sleep(..) | Step::Pause(..));
    let mut out = Vec::new();
    let mut i = 0;
    while i < steps.len() {
        if !is_wait(&steps[i]) {
            out.push(l[i].clone());
            i += 1;
            continue;
        }
        let mut j = i;
        while j < steps.len() && is_wait(&steps[j]) {
            j += 1;
        }
        let own = steps[i..j].iter().any(|s| matches!(s, Step::Pause(..)));
        for s in &steps[i..j] {
            match s {
                Step::Sleep(..) if !own => out.push(Step::Sleep(ms, 0).line()),
                Step::Pause(..) => out.push(s.line()),
                _ => {}
            }
        }
        i = j;
    }
    out
}

/// The draft as it will be saved: standard delays applied when on.
fn final_macro(u: &mut Ui) -> Value {
    let (on, ms) = load_std(u);
    let Some(e) = u.m.ed.as_ref() else { return Value::Null };
    let mut d = e.draft.clone();
    d["Name"] = json!(d["Name"].as_str().unwrap_or("").trim());
    if on {
        let keys: Vec<String> = SECTIONS.iter().map(|(k, _)| k.to_string()).chain(hold_keys(&d)).chain(["OnStart", "OnStop"].iter().filter(|k| d.get(**k).is_some()).map(|k| k.to_string())).collect();
        for k in keys {
            d[&k] = json!(standardize(&lines(&d, &k), ms.max(0) as u64));
        }
    }
    if d["Type"] != "Advanced" {
        d["WhileHolding"] = json!([]);
        d["OnRelease"] = json!([]);
    }
    if d["Type"] != "Toggle" {
        no_presses(&mut d);
    }
    pack_holds(&mut d);
    if d["Type"] == "RepeatTimes" {
        let n = d["RepeatTimes"].as_i64().unwrap_or(1).max(1);
        d["RepeatTimes"] = json!(n);
    }
    d
}

fn save(u: &mut Ui) {
    let m = final_macro(u);
    let Some(e) = u.m.ed.as_ref() else { return };
    let original = e.original.clone();
    if u.call("saveMacro", json!({ "original": original, "macro": m }), &tr("Macro saved")).is_some() {
        let name = m["Name"].as_str().unwrap_or("").to_string();
        u.leave_guard = None;
        u.m.ed = None;
        u.go("macro", &name);
    }
}

/// An input while recording macro steps.
pub fn captured(u: &mut Ui, device: &str, key: &str, down: bool) {
    // Macros press keys and the mouse, not a controller.
    if device == "Gamepad" {
        return;
    }
    if device == "Mouse" && (key.starts_with("XButton") || !keys::is_std_mouse(key)) {
        return;
    }
    let (on, ms) = load_std(u);
    let Some(e) = u.m.ed.as_mut() else { return };
    let now = Instant::now();
    let mut steps = Vec::new();
    if let Some(last) = e.last {
        let gap = if on { ms.max(0) as u64 } else { now.duration_since(last).as_millis().min(60_000) as u64 };
        steps.push(Step::Sleep(gap, 0));
    }
    if key.starts_with("Wheel") {
        if key == "WheelUp" || key == "WheelDown" {
            steps.push(Step::Wheel(if key == "WheelUp" { "Up".into() } else { "Down".into() }));
        } else {
            return;
        }
    } else {
        steps.push(Step::Key { device: device.into(), key: key.into(), down });
    }
    e.last = Some(now);
    // Recorded steps go at the end of the active section.
    let k = e.active.clone();
    let mut l = lines(&e.draft, &k);
    l.extend(steps.iter().map(Step::line));
    e.draft[&k] = json!(l);
    // A left click shows a moment later: if it was the click on Stop
    // recording, it's taken out before it ever shows.
    if device == "Mouse" && key == "LButton" {
        e.dirty = true;
        slint::Timer::single_shot(std::time::Duration::from_millis(350), || {
            with(|u| {
                if u.m.ed.as_ref().is_some_and(|e| e.recording) {
                    changed(u);
                }
            })
        });
        return;
    }
    changed(u);
}

// ---------------------------------------------------------------- key picker

fn open_key_picker(u: &mut Ui) {
    u.m.kp_hold = false;
    u.m.kp_keep = false;
    u.st().set_kp_title(tr("Add a key").into());
    u.m.kp_query.clear();
    render_keys(u);
    u.set_modal("keys");
}

fn render_keys(u: &mut Ui) {
    let (items, rows) = super::profiles::key_items(&u.m.kp_query, 4, None, false, !u.m.kp_keep);
    u.lists.kp_items.set(items);
    u.st().set_kp_rows(rows);
}

#[allow(dead_code)]
fn unused(_: Vec<i32>) -> slint::ModelRc<i32> {
    model(Vec::new())
}

#[cfg(test)]
mod toggle_tests {
    use super::*;

    const DOWN: &str = "Keyboard; 86; Down;";
    const UP: &str = "Keyboard; 86; Up;";
    const GAP: &str = "Sleep; 25;";

    /// Lines as they're read back (spaces aside).
    fn same(d: &Value, key: &str, want: &[&str]) {
        let read = |l: &str| crate::data::Step::parse(l).unwrap();
        assert_eq!(lines(d, key).iter().map(|l| read(l)).collect::<Vec<_>>(), want.iter().map(|l| read(l)).collect::<Vec<_>>(), "{key}");
    }

    #[test]
    fn a_key_stays_down_between_the_presses() {
        let mut d = json!({ "Type": "Toggle", "OnPress": [] });
        assert_eq!(first_section(&d), "OnStart");
        keep_down(&mut d, "Keyboard", "86", 25);
        keep_down(&mut d, "Keyboard", "86", 25);
        same(&d, "OnStart", &[DOWN]);
        same(&d, "OnStop", &[UP]);
        keep_down(&mut d, "Mouse", "RButton", 25);
        same(&d, "OnStart", &[DOWN, GAP, "Mouse; RButton; Down;"]);
        same(&d, "OnStop", &["Mouse; RButton; Up;", GAP, UP]);
    }

    #[test]
    fn steps_follow_the_type() {
        let mut d = json!({ "Type": "Toggle", "OnStart": [DOWN], "OnPress": [], "OnStop": [UP] });
        retype(&mut d, "Advanced");
        same(&d, "OnPress", &[DOWN]);
        same(&d, "OnRelease", &[UP]);
        same(&d, "OnStart", &[]);
        retype(&mut d, "Toggle");
        same(&d, "OnStart", &[DOWN]);
        same(&d, "OnStop", &[UP]);
        same(&d, "OnRelease", &[]);
        // A key held between two presses is a press of it.
        retype(&mut d, "NoRepeat");
        same(&d, "OnPress", &[DOWN, GAP, UP]);
        same(&d, "OnStop", &[]);
        // Steps of a macro that ran once are repeated, as they always were.
        retype(&mut d, "Toggle");
        same(&d, "OnPress", &[DOWN, GAP, UP]);
        assert_eq!(first_section(&d), "OnPress");
        // A macro with nothing to do with it gets nothing new.
        let mut d = json!({ "Type": "Repeat", "OnPress": [DOWN] });
        retype(&mut d, "NoRepeat");
        assert!(d.get("OnStart").is_none());
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    fn caps(ls: &[&str]) -> Vec<(Vec<String>, bool)> {
        let ls: Vec<String> = ls.iter().map(|s| s.to_string()).collect();
        tokens(&ls, true, true).into_iter().map(|t| (t.caps, t.tap)).collect()
    }

    #[test]
    fn merges_while_recording() {
        let alt = "Keyboard; 164; Down;";
        let tab_d = "Keyboard; 9; Down;";
        let tab_u = "Keyboard; 9; Up;";
        let gap = "Sleep; 25;";
        // Alt held, Tab still down: one held shortcut.
        let t = caps(&[alt, gap, tab_d]);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].0.len(), 2);
        assert!(!t[0].1);
        // Alt held, Tab pressed and released.
        assert_eq!(caps(&[alt, gap, tab_d, gap, tab_u]).len(), 1);
        // Released too: a finished shortcut.
        let t = caps(&[alt, gap, tab_d, gap, tab_u, gap, "Keyboard; 164; Up;"]);
        assert_eq!(t.len(), 1);
        assert!(t[0].1);
        // Several keys down, none released yet.
        assert_eq!(caps(&["Keyboard; 162; Down;", gap, "Keyboard; 160; Down;", gap, "Keyboard; 84; Down;"]).len(), 1);
    }
}
