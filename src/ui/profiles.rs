//! Profiles: the list, the new-profile dialog, the editor and the binding dialog.

use slint::ComponentHandle;
use super::{Api, BindingRow, ButtonRow, Chip, PickItem, Ui, WinRow, color_hex, file_name, keys, parse_color, spawn, stem, with};
use crate::app::app;
use crate::engine::engine;
use serde_json::{Value, json};
use slint::SharedString;
use std::collections::HashSet;
use std::time::Instant;

#[derive(Default)]
pub struct State {
    pub query: String,
    np: NewProfile,
    pd_original: String,
    pd_detect: i32,
    pd_color: Option<slint::Color>,
    pub bd: Option<Binding>,
    /// Mouse buttons held right now, lit on the mouse picture.
    pub mouse_down: HashSet<String>,
}

#[derive(Default)]
struct NewProfile {
    source: i32,
    detect: i32,
    loading: bool,
    windows: Vec<Value>,
    pick: Option<Value>,
    color: Option<slint::Color>,
    error: String,
}

pub struct Binding {
    profile: String,
    from: Vec<(String, String)>,
    existing: Option<usize>,
    pub recording: bool,
    held: HashSet<String>,
    last_x: Option<Instant>,
    last_hw: Option<Instant>,
    tab: i32,
    query: String,
    target: Option<Target>,
}

#[derive(Clone, PartialEq)]
enum Target {
    Key(String, String),
    Macro(String),
}

pub fn wire(api: &Api) {
    api.on_profile_search(|q| {
        let q = q.to_string();
        with(move |u| {
            u.p.query = q;
            u.render();
        })
    });
    api.on_new_profile(|| with(open_new));
    api.on_np_source(|i| {
        with(move |u| {
            u.p.np.source = i;
            u.p.np.pick = None;
            if i == 1 {
                u.p.np.detect = 0;
            }
            render_new(u);
        })
    });
    api.on_np_detect(|i| {
        with(move |u| {
            u.p.np.detect = i;
            u.p.np.pick = None;
            render_new(u);
        })
    });
    api.on_np_pick(|i| {
        with(move |u| {
            if let Some(w) = u.p.np.windows.get(i as usize).cloned() {
                let name = if u.p.np.detect == 1 { &w["title"] } else { &w["name"] };
                u.st().set_np_name(name.as_str().unwrap_or("").into());
                u.p.np.pick = Some(w);
                render_new(u);
            }
        })
    });
    api.on_np_browse(|| {
        spawn(
            || crate::sysinfo::browse_file("Programs (*.exe)", "*.exe"),
            |u, path| {
                if let Some(path) = path {
                    u.st().set_np_name(stem(&path).into());
                    u.p.np.pick = Some(json!({ "path": path, "name": stem(&path), "title": "" }));
                    render_new(u);
                }
            },
        )
    });
    api.on_np_color(|c| {
        with(move |u| {
            u.p.np.color = Some(c);
            render_new(u);
        })
    });
    api.on_np_create(|| with(create));

    api.on_pe_pin(|| {
        with(|u| {
            let name = u.arg.clone();
            let pinned = app().pinned().as_deref() == Some(name.as_str());
            app().pin(if pinned { None } else { Some(name) });
            u.render();
        })
    });
    api.on_pe_delete(|| {
        with(|u| {
            let name = u.arg.clone();
            if u.call("deleteProfile", json!({ "name": name }), "Profile deleted").is_some() {
                u.go("profiles", "");
            }
        })
    });
    api.on_pe_details(|| with(open_details));
    api.on_pe_add(|| with(|u| open_binding(u, None, None)));
    api.on_pe_edit(|i| {
        with(move |u| {
            let Some(p) = u.find_profile(&u.arg.clone()) else { return };
            let c = &p["Configurations"][i as usize];
            let from = from_keys(c);
            open_binding(u, Some(from), Some(i as usize));
        })
    });
    api.on_pe_remove(|i| {
        with(move |u| {
            let Some(p) = u.find_profile(&u.arg.clone()) else { return };
            let mut confs = p["Configurations"].as_array().cloned().unwrap_or_default();
            if (i as usize) < confs.len() {
                confs.remove(i as usize);
                save_configs(u, &p, confs, "Binding removed");
            }
        })
    });
    // A button dragged from the list: onto a binding it becomes that binding's
    // trigger (the dialog opens to confirm); anywhere else it starts a new one.
    api.on_pe_drop(|key, i| {
        let key = key.to_string();
        with(move |u| {
            let Some(p) = u.find_profile(&u.arg.clone()) else { return };
            let n = p["Configurations"].as_array().map(|a| a.len()).unwrap_or(0);
            let existing = if i >= 0 && (i as usize) < n { Some(i as usize) } else { single_of(&p, &key) };
            open_binding(u, Some(vec![("Mouse".into(), key)]), existing);
        })
    });
    api.on_pe_bind(|key| {
        let key = key.to_string();
        with(move |u| {
            let Some(p) = u.find_profile(&u.arg.clone()) else { return };
            let existing = single_of(&p, &key);
            open_binding(u, Some(vec![("Mouse".into(), key)]), existing);
        })
    });
    api.on_pd_detect(|i| {
        with(move |u| {
            u.p.pd_detect = i;
            u.st().set_pd_detect(i);
        })
    });
    api.on_pd_color(|c| {
        with(move |u| {
            u.p.pd_color = Some(c);
            u.st().set_pd_color(c);
        })
    });
    api.on_pd_browse(|| {
        spawn(
            || crate::sysinfo::browse_file("Programs (*.exe)", "*.exe"),
            |u, path| {
                if let Some(path) = path {
                    u.st().set_pd_path(path.into());
                }
            },
        )
    });
    api.on_pd_save(|| with(save_details));

    api.on_bd_record(|| with(start_recording));
    api.on_bd_stop(|| with(|u| u.stop_recording()));
    api.on_bd_tab(|i| {
        with(move |u| {
            if let Some(b) = u.p.bd.as_mut() {
                b.tab = i;
            }
            render_binding(u);
        })
    });
    api.on_bd_query(|q| {
        let q = q.to_string();
        with(move |u| {
            if let Some(b) = u.p.bd.as_mut() {
                b.query = q;
            }
            render_binding(u);
        })
    });
    api.on_bd_pick(|id| {
        let id = id.to_string();
        with(move |u| pick_target(u, &id))
    });
    api.on_bd_apply(|| with(apply_binding));
}

// ---------------------------------------------------------------- list

pub fn render_list(u: &mut Ui) {
    let q = u.p.query.trim().to_lowercase();
    let all = u.profiles();
    let mut ordered: Vec<&Value> = all.iter().filter(|p| p["Name"] == "System").collect();
    ordered.extend(all.iter().filter(|p| p["Group"] == "BuiltIn" && p["Name"] != "System"));
    ordered.extend(all.iter().filter(|p| p["Group"] != "BuiltIn"));
    let name = |p: &&Value| p["Name"].as_str().unwrap_or("").to_lowercase();
    let list: Vec<&Value> = if q.is_empty() {
        ordered
    } else {
        let mut v: Vec<&Value> = ordered.iter().copied().filter(|p| name(p).starts_with(&q)).collect();
        v.extend(ordered.iter().copied().filter(|p| !name(p).starts_with(&q) && name(p).contains(&q)));
        v
    };
    let rows = list.into_iter().map(|p| u.profile_row(p)).collect();
    u.lists.profiles.set(rows);
    u.st().set_searching_profiles(!q.is_empty());
}

// ---------------------------------------------------------------- new profile

fn open_new(u: &mut Ui) {
    u.p.np = NewProfile { loading: true, color: Some(parse_color("#00CC00")), ..Default::default() };
    u.st().set_np_name(SharedString::new());
    u.set_modal("new-profile");
    render_new(u);
    spawn(crate::sysinfo::open_windows, |u, all| {
        u.p.np.loading = false;
        u.p.np.windows = all
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|w| {
                let p = w["path"].as_str().unwrap_or("").to_lowercase();
                !p.contains("\\systemapps\\") && !p.contains("\\systemsettings\\") && !p.contains("easykeys")
            })
            .collect();
        render_new(u);
    });
}

pub fn render_new(u: &mut Ui) {
    let np = &u.p.np;
    let detect = np.detect;
    let windows = np.windows.clone();
    let pick = np.pick.clone();
    let rows: Vec<WinRow> = windows
        .iter()
        .map(|w| {
            let path = w["path"].as_str().unwrap_or("");
            let (title, sub) = if detect == 1 { (&w["title"], &w["name"]) } else { (&w["name"], &w["title"]) };
            let selected = pick.as_ref().is_some_and(|p| p["path"] == w["path"] && (detect == 0 || p["title"] == w["title"]));
            let icon = u.icon(path);
            WinRow {
                title: title.as_str().unwrap_or("").into(),
                sub: sub.as_str().unwrap_or("").into(),
                letter: w["name"].as_str().unwrap_or("?").chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                selected,
            }
        })
        .collect();
    u.lists.np_windows.set(rows);
    let picked_path = pick.as_ref().and_then(|p| p["path"].as_str()).unwrap_or("").to_string();
    let icon = u.icon(&picked_path);
    let s = u.st();
    let np = &u.p.np;
    s.set_np_source(np.source);
    s.set_np_detect(np.detect);
    s.set_np_loading(np.loading);
    s.set_np_picked(pick.is_some());
    s.set_np_path(picked_path.clone().into());
    s.set_np_sub(if np.detect == 1 { "Window title".into() } else { file_name(&picked_path).into() });
    s.set_np_color(np.color.unwrap_or_default());
    s.set_np_has_icon(icon.is_some());
    s.set_np_icon(icon.unwrap_or_default());
    s.set_np_error(np.error.clone().into());
}

fn create(u: &mut Ui) {
    let Some(pick) = u.p.np.pick.clone() else {
        u.p.np.error = "Choose an app first.".into();
        return render_new(u);
    };
    let name = u.st().get_np_name().trim().to_string();
    if name.is_empty() {
        u.p.np.error = "The profile needs a name.".into();
        return render_new(u);
    }
    let path = pick["path"].as_str().unwrap_or("").to_string();
    let dup = u.profiles().iter().any(|p| {
        p["Name"].as_str().unwrap_or("").eq_ignore_ascii_case(&name) && p["AppLocation"].as_str().unwrap_or("").eq_ignore_ascii_case(&path)
    });
    if dup {
        u.p.np.error = "This profile already exists.".into();
        return render_new(u);
    }
    let detect = if u.p.np.detect == 1 { "Title" } else { "Location" };
    let profile = json!({
        "Name": name, "Group": "", "Default": "False", "AppLocation": path,
        "AppName": if detect == "Title" { pick["title"].clone() } else { json!(name) },
        "Image": "", "Icon": "", "DetectionMethod": detect,
        "Color": color_hex(u.p.np.color.unwrap_or_default()), "Configurations": [],
    });
    if u.call("saveProfile", json!({ "profile": profile }), "Profile created").is_some() {
        u.set_modal("");
        u.go("profile", &name);
    }
}

// ---------------------------------------------------------------- editor

const MOUSE_BUTTONS: [(&str, &str); 5] =
    [("LButton", "Left click"), ("RButton", "Right click"), ("MButton", "Middle click"), ("XButton2", "Forward"), ("XButton1", "Back")];

/// A mouse button went down or up while the profile screen is open.
pub fn mouse_pressed(u: &mut Ui, name: &str, down: bool) {
    let changed = if down { u.p.mouse_down.insert(name.to_string()) } else { u.p.mouse_down.remove(name) };
    if changed && u.page == "profile" {
        u.render();
    }
}

fn from_keys(c: &Value) -> Vec<(String, String)> {
    c["FromKeys"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|k| (k["Device"].as_str().unwrap_or("").to_string(), key_str(&k["Key"])))
        .collect()
}

fn key_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The binding of a single mouse/hardware button, if any.
fn single_of(p: &Value, key: &str) -> Option<usize> {
    p["Configurations"].as_array()?.iter().position(|c| {
        let f = from_keys(c);
        f.len() == 1 && f[0].0 == "Mouse" && f[0].1 == key
    })
}

fn is_command(m: &Value) -> bool {
    m["Group"] == "BuiltIn" || !m["Profile"].as_str().unwrap_or("").is_empty()
}

fn target_text(u: &Ui, c: &Value) -> String {
    if c["Type"] == "KeysToKey" {
        keys::label(c["ToKey"]["Device"].as_str().unwrap_or(""), &key_str(&c["ToKey"]["Key"]), true)
    } else {
        let _ = u;
        c["Macro"].as_str().unwrap_or("").to_string()
    }
}

pub fn render_editor(u: &mut Ui) {
    let name = u.arg.clone();
    let Some(p) = u.find_profile(&name) else {
        u.st().set_pe_exists(false);
        return;
    };
    let row = u.profile_row(&p);
    let builtin = p["Group"] == "BuiltIn";
    let confs = p["Configurations"].as_array().cloned().unwrap_or_default();
    let bindings: Vec<BindingRow> = confs
        .iter()
        .map(|c| {
            let from = from_keys(c);
            let chips: Vec<Chip> = from.iter().map(|(d, k)| keys::chip(d, k)).collect();
            if c["Type"] == "KeysToKey" {
                BindingRow {
                    keys: super::model(chips),
                    target: SharedString::new(),
                    target_chip: keys::chip(c["ToKey"]["Device"].as_str().unwrap_or(""), &key_str(&c["ToKey"]["Key"])),
                    kind: 0,
                    missing: false,
                }
            } else {
                let mname = c["Macro"].as_str().unwrap_or("");
                let m = u.find_macro(mname);
                BindingRow {
                    keys: super::model(chips),
                    target: mname.into(),
                    target_chip: Chip::default(),
                    kind: if m.as_ref().is_some_and(is_command) { 2 } else { 1 },
                    missing: m.is_none(),
                }
            }
        })
        .collect();
    let line = |u: &Ui, key: &str, label: &str, hw: bool| {
        let c = single_of(&p, key).map(|i| &confs[i]);
        ButtonRow {
            key: key.into(),
            label: label.into(),
            target: c.map(|c| target_text(u, c)).unwrap_or_default().into(),
            bound: c.is_some(),
            hw,
            down: if hw { u.hw.down.contains(key) } else { u.p.mouse_down.contains(key) },
        }
    };
    let buttons: Vec<ButtonRow> = MOUSE_BUTTONS.iter().map(|(k, l)| line(u, k, l, false)).collect();
    let hw: Vec<ButtonRow> = u.doc["hardwareMaps"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m["KeyName"].as_str().map(str::to_string))
        .map(|k| line(u, &k, &k, true))
        .collect();
    let bound: Vec<bool> = buttons.iter().map(|b| b.bound).collect();
    let held: Vec<bool> = buttons.iter().map(|b| b.down).collect();
    u.lists.pe_mouse_down.set(held);
    u.lists.pe_bindings.set(bindings);
    u.lists.pe_buttons.set(buttons);
    u.lists.pe_hw.set(hw);
    u.lists.pe_mouse.set(bound);
    let where_text = if name == "System" {
        "These bindings work everywhere, under every other profile.".to_string()
    } else if builtin {
        "Used whenever the app in front has no profile of its own.".to_string()
    } else if p["DetectionMethod"] == "Title" {
        format!("Used when a window titled “{}” is in front.", p["AppName"].as_str().unwrap_or(""))
    } else {
        format!("Used when {} is in front.", file_name(p["AppLocation"].as_str().unwrap_or("")))
    };
    let s = u.st();
    s.set_pe_exists(true);
    s.set_pe_system(name == "System");
    s.set_pe_path(if builtin { row.sub.clone() } else { p["AppLocation"].as_str().unwrap_or("").into() });
    s.set_pe_where(where_text.into());
    s.set_pe(row);
}

fn save_configs(u: &mut Ui, p: &Value, confs: Vec<Value>, ok: &str) -> bool {
    let mut profile = p.clone();
    profile["Configurations"] = Value::Array(confs);
    let original = p["Name"].clone();
    let done = u.call("saveProfile", json!({ "original": original, "profile": profile }), ok).is_some();
    if done {
        u.render();
    }
    done
}

fn open_details(u: &mut Ui) {
    let Some(p) = u.find_profile(&u.arg.clone()) else { return };
    let s = u.st();
    s.set_pd_name(p["Name"].as_str().unwrap_or("").into());
    s.set_pd_path(p["AppLocation"].as_str().unwrap_or("").into());
    s.set_pd_title(p["AppName"].as_str().unwrap_or("").into());
    let detect = if p["DetectionMethod"] == "Title" { 1 } else { 0 };
    let color = parse_color(p["Color"].as_str().unwrap_or("#00CC00"));
    s.set_pd_detect(detect);
    s.set_pd_color(color);
    u.p.pd_detect = detect;
    u.p.pd_color = Some(color);
    u.p.pd_original = p["Name"].as_str().unwrap_or("").to_string();
    u.set_modal("details");
}

fn save_details(u: &mut Ui) {
    let Some(p) = u.find_profile(&u.p.pd_original.clone()) else { return };
    let s = u.st();
    let name = s.get_pd_name().trim().to_string();
    let title = s.get_pd_title().to_string();
    let path = s.get_pd_path().to_string();
    let mut profile = p.clone();
    profile["Name"] = json!(name);
    profile["Color"] = json!(color_hex(u.p.pd_color.unwrap_or_default()));
    profile["DetectionMethod"] = json!(if u.p.pd_detect == 1 { "Title" } else { "Location" });
    profile["AppLocation"] = json!(path);
    profile["AppName"] = json!(if u.p.pd_detect == 1 { title } else { name.clone() });
    if u.call("saveProfile", json!({ "original": u.p.pd_original, "profile": profile }), "Profile saved").is_some() {
        u.set_modal("");
        u.arg = name;
        u.render();
    }
}

// ---------------------------------------------------------------- binding dialog

fn open_binding(u: &mut Ui, fixed: Option<Vec<(String, String)>>, existing: Option<usize>) {
    let profile = u.arg.clone();
    let Some(p) = u.find_profile(&profile) else { return };
    let mut b = Binding {
        profile,
        recording: false,
        from: fixed.clone().unwrap_or_default(),
        existing,
        held: HashSet::new(),
        last_x: None,
        last_hw: None,
        tab: 0,
        query: String::new(),
        target: None,
    };
    if let Some(i) = existing {
        let c = &p["Configurations"][i];
        if c["Type"] == "KeysToKey" {
            b.target = Some(Target::Key(c["ToKey"]["Device"].as_str().unwrap_or("").into(), key_str(&c["ToKey"]["Key"])));
            b.tab = 1;
        } else {
            let name = c["Macro"].as_str().unwrap_or("").to_string();
            b.tab = if u.find_macro(&name).as_ref().is_some_and(is_command) { 2 } else { 0 };
            b.target = Some(Target::Macro(name));
        }
    }
    u.p.bd = Some(b);
    u.st().set_bd_title(if existing.is_some() { "Change binding".into() } else { "New binding".into() });
    u.set_modal("binding");
    if fixed.is_none() {
        start_recording(u);
    }
    render_binding(u);
}

fn start_recording(u: &mut Ui) {
    if let Some(b) = u.p.bd.as_mut() {
        b.from.clear();
        b.held.clear();
        b.recording = true;
        engine().set_capture(true);
    }
    render_binding(u);
}

/// An input while recording the keys of a binding.
pub fn captured(u: &mut Ui, device: &str, key: &str, down: bool) {
    let Some(b) = u.p.bd.as_mut() else { return };
    let id = format!("{device}:{key}");
    let is_x = device == "Mouse" && (key == "XButton1" || key == "XButton2");
    let is_hw = device == "Mouse" && !keys::is_std_mouse(key);
    let now = Instant::now();
    let recent = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t).as_millis() < 200);
    let mut finish = false;
    if down {
        // A side button that also reported as a learned button counts once.
        if is_x && recent(b.last_hw) {
            return;
        }
        if is_hw {
            if recent(b.last_x) {
                b.from.retain(|(_, k)| k != "XButton1" && k != "XButton2");
            }
            b.last_hw = Some(now);
        }
        if is_x {
            b.last_x = Some(now);
        }
        if !b.from.iter().any(|(d, k)| d == device && k == key) && b.from.len() < 4 {
            b.from.push((device.to_string(), key.to_string()));
        }
        b.held.insert(id);
        if key.starts_with("Wheel") || b.from.len() >= 4 {
            finish = true;
        }
    } else {
        b.held.remove(&id);
        if b.held.is_empty() && !b.from.is_empty() {
            finish = true;
        }
    }
    if finish {
        u.stop_recording();
    }
    render_binding(u);
}

fn item(id: String, text: String, tag: &str, icon: SharedString, kind: i32, selected: bool, row: i32, col: i32) -> PickItem {
    PickItem { id: id.into(), text: text.into(), tag: tag.into(), icon, kind, selected, header: false, row, col }
}

fn header(text: &str, row: i32) -> PickItem {
    PickItem { text: text.into(), header: true, row, ..Default::default() }
}

/// Key items laid out in `cols` columns under their group headers.
pub fn key_items(query: &str, cols: i32, selected: Option<(&str, &str)>) -> (Vec<PickItem>, i32) {
    let q = query.trim().to_lowercase();
    let mut out = Vec::new();
    let mut row = 0;
    for (title, list) in keys::groups() {
        let ks: Vec<_> = list.into_iter().filter(|(d, k)| q.is_empty() || keys::label(d, k, false).to_lowercase().contains(&q)).collect();
        if ks.is_empty() {
            continue;
        }
        out.push(header(title, row));
        row += 1;
        for (i, (d, k)) in ks.iter().enumerate() {
            let on = selected.is_some_and(|(sd, sk)| sd == *d && sk == k);
            out.push(item(format!("k:{d}:{k}"), keys::label(d, k, false), "", SharedString::new(), 0, on, row + i as i32 / cols, i as i32 % cols));
        }
        row += (ks.len() as i32 + cols - 1) / cols;
    }
    (out, row)
}

pub fn render_binding(u: &mut Ui) {
    let Some(b) = u.p.bd.as_ref() else { return };
    let icons = u.win.global::<super::Icons>();
    let (macro_icon, cmd_icon, plus) = (icons.get_macro(), icons.get_command(), icons.get_plus());
    let q = b.query.trim().to_lowercase();
    let matches = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
    let sel_macro = match &b.target {
        Some(Target::Macro(n)) => Some(n.clone()),
        _ => None,
    };
    let mut items = Vec::new();
    let mut rows = 0;
    let type_name = |t: &str| super::macros::type_name(t).to_string();
    match b.tab {
        0 => {
            for m in u.macros().iter().filter(|m| !is_command(m)) {
                let n = m["Name"].as_str().unwrap_or("");
                if matches(n) {
                    items.push(item(format!("m:{n}"), n.into(), &type_name(m["Type"].as_str().unwrap_or("")), macro_icon.clone(), 1, sel_macro.as_deref() == Some(n), rows, 0));
                    rows += 1;
                }
            }
            items.push(item("new".into(), "New macro…".into(), "", plus.clone(), 0, false, rows, 0));
            rows += 1;
        }
        1 => {
            let sel = match &b.target {
                Some(Target::Key(d, k)) => Some((d.as_str(), k.as_str())),
                _ => None,
            };
            let (list, r) = key_items(&b.query, 4, sel);
            items = list;
            rows = r;
        }
        _ => {
            let all = u.macros();
            let own: Vec<&Value> = all.iter().filter(|m| m["Profile"].as_str() == Some(&b.profile) && m["Group"] != "BuiltIn").collect();
            let builtin: Vec<&Value> = all.iter().filter(|m| m["Group"] == "BuiltIn").collect();
            for (title, list) in [(format!("FOR {}", b.profile.to_uppercase()), own), ("BUILT-IN".to_string(), builtin)] {
                let mut cats: Vec<String> = Vec::new();
                for m in &list {
                    let c = m["Category"].as_str().filter(|c| !c.is_empty()).unwrap_or("General").to_string();
                    if !cats.contains(&c) {
                        cats.push(c);
                    }
                }
                for cat in cats {
                    let ys: Vec<&&Value> = list
                        .iter()
                        .filter(|m| m["Category"].as_str().filter(|c| !c.is_empty()).unwrap_or("General") == cat && matches(m["Name"].as_str().unwrap_or("")))
                        .collect();
                    if ys.is_empty() {
                        continue;
                    }
                    items.push(header(&format!("{title} · {}", cat.to_uppercase()), rows));
                    rows += 1;
                    for m in ys {
                        let n = m["Name"].as_str().unwrap_or("");
                        items.push(item(format!("m:{n}"), n.into(), &type_name(m["Type"].as_str().unwrap_or("")), cmd_icon.clone(), 2, sel_macro.as_deref() == Some(n), rows, 0));
                        rows += 1;
                    }
                }
            }
            let builtin_profile = u.find_profile(&b.profile).is_some_and(|p| p["Group"] == "BuiltIn");
            if !builtin_profile {
                items.push(item("newcmd".into(), format!("New command for {}…", b.profile), "", plus.clone(), 0, false, rows, 0));
                rows += 1;
            }
        }
    }
    let chips: Vec<Chip> = b.from.iter().map(|(d, k)| keys::chip(d, k)).collect();
    let target = match &b.target {
        Some(Target::Key(d, k)) => keys::label(d, k, false),
        Some(Target::Macro(n)) => n.clone(),
        None => String::new(),
    };
    let can = !b.from.is_empty() && b.target.is_some() && !b.recording;
    let (tab, recording) = (b.tab, b.recording);
    u.lists.bd_keys.set(chips);
    u.lists.bd_items.set(items);
    let s = u.st();
    s.set_bd_rows(rows);
    s.set_bd_tab(tab);
    s.set_bd_recording(recording);
    s.set_bd_target(target.into());
    s.set_bd_can_apply(can);
}

fn pick_target(u: &mut Ui, id: &str) {
    if id == "new" || id == "newcmd" {
        let for_profile = if id == "newcmd" { u.p.bd.as_ref().map(|b| b.profile.clone()).unwrap_or_default() } else { String::new() };
        u.close_modal();
        super::macros::open_new(u, &for_profile);
        return;
    }
    let Some(b) = u.p.bd.as_mut() else { return };
    if let Some(n) = id.strip_prefix("m:") {
        b.target = Some(Target::Macro(n.to_string()));
    } else if let Some(rest) = id.strip_prefix("k:")
        && let Some((d, k)) = rest.split_once(':')
    {
        b.target = Some(Target::Key(d.to_string(), k.to_string()));
    }
    render_binding(u);
}

fn same_set(a: &[(String, String)], b: &[(String, String)]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.contains(x))
}

fn apply_binding(u: &mut Ui) {
    let Some(b) = u.p.bd.as_ref() else { return };
    let (from, target, profile_name, existing) = (b.from.clone(), b.target.clone(), b.profile.clone(), b.existing);
    let Some(target) = target else { return };
    let profiles = u.profiles();
    if profile_name != "System"
        && let Some(sys) = profiles.iter().find(|p| p["Name"] == "System")
        && sys["Configurations"].as_array().into_iter().flatten().any(|c| same_set(&from_keys(c), &from))
    {
        u.toast("These keys are already bound in the System profile.", 2);
        return;
    }
    if profile_name == "System"
        && let Some(other) = profiles.iter().find(|p| p["Name"] != "System" && p["Configurations"].as_array().into_iter().flatten().any(|c| same_set(&from_keys(c), &from)))
    {
        u.toast(&format!("These keys are already bound in {}.", other["Name"].as_str().unwrap_or("")), 2);
        return;
    }
    if let Target::Key(d, k) = &target
        && from.len() == 1
        && from[0].0 == *d
        && from[0].1 == *k
    {
        u.toast("A key can't be bound to itself.", 2);
        return;
    }
    let from_json: Vec<Value> = from.iter().map(|(d, k)| json!({ "Device": d, "Key": k })).collect();
    let conf = match &target {
        Target::Key(d, k) => json!({ "Type": "KeysToKey", "FromKeys": from_json, "ToKey": { "Device": d, "Key": k } }),
        Target::Macro(n) => json!({ "Type": "KeysToMacro", "FromKeys": from_json, "Macro": n }),
    };
    let Some(p) = u.find_profile(&profile_name) else { return };
    let mut confs: Vec<Value> = p["Configurations"].as_array().cloned().unwrap_or_default();
    // Editing keeps the binding's place in the list.
    let at = existing.filter(|i| *i < confs.len());
    if let Some(i) = at {
        confs.remove(i);
    }
    let pos = confs.iter().position(|c| same_set(&from_keys(c), &from));
    if let Some(i) = pos {
        confs.remove(i);
    }
    match at.or(pos) {
        Some(i) if i <= confs.len() => confs.insert(i, conf),
        _ => confs.push(conf),
    }
    if save_configs(u, &p, confs, if existing.is_some() { "Binding updated" } else { "Binding added" }) {
        u.close_modal();
        u.render();
    }
}
