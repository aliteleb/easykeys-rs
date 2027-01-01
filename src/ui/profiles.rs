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
    /// Bindings changed in the editor but not saved yet: the profile, and its list.
    draft: Option<(String, Vec<Value>)>,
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
    /// Scroll the list to the chosen action on the next draw.
    scroll_to: bool,
    /// Tapped twice instead of pressed: recorded by pressing it twice
    /// quickly (Ctrl, Shift and Alt alone always are).
    double: bool,
    /// One key was pressed and let go: waiting a moment for a second press.
    waiting: Option<Instant>,
    /// The second press came: the release finishes.
    second: bool,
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
            || crate::sysinfo::browse_file(&crate::i18n::tr("Programs (*.exe)"), "*.exe"),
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

    api.on_pe_tab(|i| {
        with(move |u| {
            u.st().set_pe_tab(i);
            u.render();
        })
    });
    api.on_pe_pin(|| {
        with(|u| {
            let name = u.arg.clone();
            let pinned = app().pinned().as_deref() == Some(name.as_str());
            lock(u, if pinned { "" } else { &name });
        })
    });
    api.on_pe_delete(|| {
        with(|u| {
            let name = u.arg.clone();
            if u.call("deleteProfile", json!({ "name": name }), &crate::i18n::tr("Profile deleted")).is_some() {
                u.p.draft = None;
                u.leave_guard = None;
                u.go("profiles", "");
            }
        })
    });
    api.on_pe_details(|| with(open_details));
    api.on_pe_add(|| with(|u| open_binding(u, None, None)));
    api.on_pe_search(|_| with(render_editor));
    api.on_pe_edit(|i| {
        with(move |u| {
            let Some(p) = editing(u, &u.arg.clone()) else { return };
            let c = &p["Configurations"][i as usize];
            let from = from_keys(c);
            open_binding(u, Some(from), Some(i as usize));
        })
    });
    api.on_pe_remove(|i| {
        with(move |u| {
            let Some(p) = editing(u, &u.arg.clone()) else { return };
            let mut confs = p["Configurations"].as_array().cloned().unwrap_or_default();
            if (i as usize) < confs.len() {
                confs.remove(i as usize);
                save_configs(u, &p, confs, &crate::i18n::tr("Binding removed"));
            }
        })
    });
    // A button dragged from the list: onto a binding it becomes that binding's
    // trigger (the dialog opens to confirm); anywhere else it starts a new one.
    api.on_pe_drop(|key, i| {
        let key = key.to_string();
        with(move |u| {
            let Some(p) = editing(u, &u.arg.clone()) else { return };
            let n = p["Configurations"].as_array().map(|a| a.len()).unwrap_or(0);
            let existing = if i >= 0 && (i as usize) < n { Some(i as usize) } else { single_of(&p, &key) };
            open_binding(u, Some(vec![("Mouse".into(), key)]), existing);
        })
    });
    api.on_pe_save(|| with(save_draft));
    api.on_pe_cmd_search(|q| {
        with(move |u| {
            u.st().set_pe_cmd_query(q);
            render_cmds(u);
        })
    });
    api.on_pe_cmd_pick(|name| {
        let name = name.to_string();
        with(move |u| {
            open_binding(u, None, None);
            set_target(u, &name);
        })
    });
    api.on_pe_cmd_drop(|name, key, i| {
        let (name, key) = (name.to_string(), key.to_string());
        with(move |u| {
            let Some(p) = editing(u, &u.arg.clone()) else { return };
            let confs = p["Configurations"].as_array().cloned().unwrap_or_default();
            if !key.is_empty() {
                let existing = single_of(&p, &key);
                open_binding(u, Some(vec![("Mouse".into(), key)]), existing);
            } else if i >= 0 && (i as usize) < confs.len() {
                open_binding(u, Some(from_keys(&confs[i as usize])), Some(i as usize));
            } else {
                open_binding(u, None, None);
                set_target(u, &name);
                return;
            }
            set_target(u, &name);
            apply_binding(u);
        })
    });
    api.on_pe_bind(|key| {
        let key = key.to_string();
        with(move |u| {
            let Some(p) = editing(u, &u.arg.clone()) else { return };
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
            || crate::sysinfo::browse_file(&crate::i18n::tr("Programs (*.exe)"), "*.exe"),
            |u, path| {
                if let Some(path) = path {
                    u.st().set_pd_path(path.into());
                }
            },
        )
    });
    api.on_pd_save(|| with(save_details));

    api.on_bd_record(|| with(start_recording));
    api.on_bd_set_double(|on| {
        with(move |u| {
            if let Some(b) = u.p.bd.as_mut() {
                b.double = on;
            }
            render_binding(u);
        })
    });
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
                !p.contains("\\systemapps\\") && !p.contains("\\systemsettings\\") && !p.contains("inputforge")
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
    s.set_np_sub(if np.detect == 1 { crate::i18n::tr("Window title").into() } else { file_name(&picked_path).into() });
    s.set_np_color(np.color.unwrap_or_default());
    s.set_np_has_icon(icon.is_some());
    s.set_np_icon(icon.unwrap_or_default());
    s.set_np_error(np.error.clone().into());
}

fn create(u: &mut Ui) {
    let Some(pick) = u.p.np.pick.clone() else {
        u.p.np.error = crate::i18n::tr("Choose an app first.");
        return render_new(u);
    };
    let name = u.st().get_np_name().trim().to_string();
    if name.is_empty() {
        u.p.np.error = crate::i18n::tr("The profile needs a name.");
        return render_new(u);
    }
    let path = pick["path"].as_str().unwrap_or("").to_string();
    let dup = u.profiles().iter().any(|p| {
        p["Name"].as_str().unwrap_or("").eq_ignore_ascii_case(&name) && p["AppLocation"].as_str().unwrap_or("").eq_ignore_ascii_case(&path)
    });
    if dup {
        u.p.np.error = crate::i18n::tr("This profile already exists.");
        return render_new(u);
    }
    let detect = if u.p.np.detect == 1 { "Title" } else { "Location" };
    let profile = json!({
        "Name": name, "Group": "", "Default": "False", "AppLocation": path,
        "AppName": if detect == "Title" { pick["title"].clone() } else { json!(name) },
        "Image": "", "Icon": "", "DetectionMethod": detect,
        "Color": color_hex(u.p.np.color.unwrap_or_default()), "Configurations": [],
    });
    if u.call("saveProfile", json!({ "profile": profile }), &crate::i18n::tr("Profile created")).is_some() {
        u.set_modal("");
        u.go("profile", &name);
    }
}

// ---------------------------------------------------------------- editor

const MOUSE_BUTTONS: [(&str, &str); 5] =
    [
        ("LButton", crate::i18n::mark("Left click")),
        ("RButton", crate::i18n::mark("Right click")),
        ("MButton", crate::i18n::mark("Middle click")),
        ("XButton2", crate::i18n::mark("Forward")),
        ("XButton1", crate::i18n::mark("Back")),
    ];

/// A mouse button went down or up while the profile screen is open.
pub fn mouse_pressed(u: &mut Ui, name: &str, down: bool) {
    let changed = if down { u.p.mouse_down.insert(name.to_string()) } else { u.p.mouse_down.remove(name) };
    if changed && u.page == "profile" {
        u.render();
    }
}

pub(crate) fn from_keys(c: &Value) -> Vec<(String, String)> {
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
        f.len() == 1 && f[0].0 == "Mouse" && f[0].1 == key && !is_double(c)
    })
}

/// The built-in tools (microphone, color picker): a tab and a page of their own.
pub fn is_tool(m: &Value) -> bool {
    m["Group"] == "BuiltIn" && m["Category"] == "Tools"
}

/// The icon a built-in tool shows.
pub fn tool_icon(icons: &super::Icons<'_>, name: &str) -> SharedString {
    match name {
        "Pick Color" => icons.get_eyedropper(),
        "Shortcut Guide" => icons.get_keyboard(),
        "Always On Top" => icons.get_pin(),
        "Keep Awake" => icons.get_monitor(),
        "Find My Mouse" => icons.get_mouse(),
        "Paste Plain Text" => icons.get_copy(),
        "Screenshot" => icons.get_screenshot(),
        "Copy Text From Screen" => icons.get_ocr(),
        "Clipboard History" | "Paste Previous Clip" => icons.get_clipboard(),
        "System Monitor" => icons.get_pulse(),
        "Free Memory" => icons.get_broom(),
        "Start or Stop Recording" => icons.get_wave(),
        "Save Last Minutes" => icons.get_history(),
        "Volume Mixer" => icons.get_volume(),
        "Whiteboard" => icons.get_draw(),
        "Who Uses This File" => icons.get_lock(),
        _ => icons.get_mic_off(),
    }
}

/// What a binding runs, for its chip's look: 1 a macro, 2 a built-in command, 3 a tool.
fn target_kind(m: Option<&Value>) -> i32 {
    match m {
        Some(m) if is_tool(m) => 3,
        Some(m) if is_command(m) => 2,
        _ => 1,
    }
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

/// The binding dialog's action: the command `name`.
pub fn set_target(u: &mut Ui, name: &str) {
    let m = u.find_macro(name);
    if let Some(b) = u.p.bd.as_mut() {
        b.target = Some(Target::Macro(name.to_string()));
        b.tab = if m.as_ref().is_some_and(is_tool) { 3 } else { 2 };
        b.scroll_to = true;
    }
    render_binding(u);
}

/// The commands column: built-in commands by category, tools first.
pub fn render_cmds(u: &mut Ui) {
    let q = u.st().get_pe_cmd_query().trim().to_lowercase();
    let icons = u.win.global::<super::Icons>();
    let all = u.macros();
    let builtin: Vec<&Value> = all.iter().filter(|m| m["Group"] == "BuiltIn").collect();
    let cat_of = |m: &Value| m["Category"].as_str().filter(|c| !c.is_empty()).unwrap_or("General").to_string();
    let mut cats: Vec<String> = vec!["Tools".into()];
    for m in &builtin {
        let c = cat_of(m);
        if !cats.contains(&c) {
            cats.push(c);
        }
    }
    let mut items = Vec::new();
    for cat in cats {
        let tool = cat == "Tools";
        let list: Vec<&&Value> = builtin
            .iter()
            .filter(|m| cat_of(m) == cat)
            .filter(|m| {
                q.is_empty()
                    || m["Name"].as_str().unwrap_or("").to_lowercase().contains(&q)
                    || crate::i18n::tr(m["Desc"].as_str().unwrap_or("")).to_lowercase().contains(&q)
            })
            .collect();
        if list.is_empty() {
            continue;
        }
        items.push(PickItem { text: crate::i18n::tr(&cat).to_uppercase().into(), header: true, kind: if tool { 3 } else { 2 }, ..Default::default() });
        for m in list {
            let n = m["Name"].as_str().unwrap_or("");
            items.push(PickItem {
                id: n.into(),
                text: n.into(),
                tag: crate::i18n::tr(m["Desc"].as_str().unwrap_or("")).into(),
                icon: if tool { tool_icon(&icons, n) } else { icons.get_command() },
                kind: if tool { 3 } else { 2 },
                ..Default::default()
            });
        }
    }
    u.lists.pe_cmds.set(items);
}

/// One binding as the lists show it: its keys, then what it does.
/// Locks InputForge on profile `name` ("" unlocks). Locking asks first: it
/// stops following the app in front.
pub(crate) fn lock(u: &mut Ui, name: &str) {
    if name.is_empty() {
        app().pin(None);
        u.render();
        return;
    }
    let name = name.to_string();
    let shown = if name == "System" || name == "Desktop" { crate::i18n::tr(&name) } else { name.clone() };
    let title = crate::trf!("Lock {}?", shown);
    let text = crate::i18n::tr("InputForge will keep using it in every app and won't switch profiles by itself until you unlock it.");
    let icon = u.win.global::<super::Icons>().get_lock().to_string();
    u.ask_with(&title, &icon, 1, &text, &crate::i18n::tr("Lock"), move |u| {
        app().pin(Some(name));
        u.render();
    });
}

pub(crate) fn binding_row(u: &Ui, c: &Value, idx: i32) -> BindingRow {
    let chips: Vec<Chip> = chips_of(&from_keys(c), is_double(c));
    if c["Type"] == "KeysToKey" {
        BindingRow {
            keys: super::model(chips),
            target: SharedString::new(),
            target_chip: keys::chip(c["ToKey"]["Device"].as_str().unwrap_or(""), &key_str(&c["ToKey"]["Key"])),
            kind: 0,
            missing: false,
            idx,
            ..Default::default()
        }
    } else {
        let mname = c["Macro"].as_str().unwrap_or("");
        let m = u.find_macro(mname);
        BindingRow {
            keys: super::model(chips),
            target: mname.into(),
            target_chip: Chip::default(),
            kind: target_kind(m.as_ref()),
            missing: m.is_none(),
            idx,
            ..Default::default()
        }
    }
}

pub fn render_editor(u: &mut Ui) {
    render_cmds(u);
    let name = u.arg.clone();
    if u.p.draft.as_ref().is_some_and(|(n, _)| *n != name) {
        u.p.draft = None;
    }
    let Some(p) = editing(u, &name) else {
        u.st().set_pe_exists(false);
        return;
    };
    let row = u.profile_row(&p);
    let builtin = p["Group"] == "BuiltIn";
    let confs = p["Configurations"].as_array().cloned().unwrap_or_default();
    let q = u.st().get_pe_query().trim().to_lowercase();
    let total = confs.len() as i32;
    let bindings: Vec<BindingRow> = confs
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            if q.is_empty() {
                return true;
            }
            let mut text: Vec<String> = key_labels(c);
            text.push(target_text(u, c));
            text.join(" ").to_lowercase().contains(&q)
        })
        .map(|(idx, c)| binding_row(u, c, idx as i32))
        .collect();
    let shown_keys: Vec<(Vec<(String, String)>, bool)> = bindings.iter().map(|b| (from_keys(&confs[b.idx as usize]), is_double(&confs[b.idx as usize]))).collect();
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
    let buttons: Vec<ButtonRow> = MOUSE_BUTTONS.iter().map(|(k, l)| line(u, k, &crate::i18n::tr(l), false)).collect();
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
    u.lit.clear();
    let model = u.lists.pe_bindings.rc();
    for (i, (keys, double)) in shown_keys.into_iter().enumerate() {
        u.lit.add(model.clone(), i, keys, double, true);
    }
    super::lit::show(u, false);
    u.st().set_pe_total(total);
    u.lists.pe_buttons.set(buttons);
    u.lists.pe_hw.set(hw);
    u.lists.pe_mouse.set(bound);
    let where_text = if name == "System" {
        crate::i18n::tr("These bindings work everywhere, under every other profile.")
    } else if builtin {
        crate::i18n::tr("Used whenever the app in front has no profile of its own.")
    } else if p["DetectionMethod"] == "Title" {
        crate::trf!("Used when a window titled “{}” is in front.", p["AppName"].as_str().unwrap_or(""))
    } else {
        crate::trf!("Used when {} is in front.", file_name(p["AppLocation"].as_str().unwrap_or("")))
    };
    let s = u.st();
    s.set_pe_exists(true);
    s.set_pe_dirty(u.p.draft.is_some());
    s.set_pe_system(name == "System");
    s.set_pe_path(if builtin { row.sub.clone() } else { p["AppLocation"].as_str().unwrap_or("").into() });
    s.set_pe_where(where_text.into());
    s.set_pe(row);
}

/// The profile as it is in the editor: with its unsaved bindings, if any.
fn editing(u: &Ui, name: &str) -> Option<Value> {
    let mut p = u.find_profile(name)?;
    if let Some((n, confs)) = &u.p.draft
        && n == name
    {
        p["Configurations"] = Value::Array(confs.clone());
    }
    Some(p)
}

/// In the editor the new list waits for Save; leaving first asks.
fn save_configs(u: &mut Ui, p: &Value, confs: Vec<Value>, ok: &str) -> bool {
    let name = p["Name"].as_str().unwrap_or("").to_string();
    // Outside the editor (a tool's shortcut from the Tools page) it's saved right away.
    if u.page != "profile" {
        let mut profile = p.clone();
        profile["Configurations"] = Value::Array(confs);
        let done = u.call("saveProfile", json!({ "original": name, "profile": profile }), ok).is_some();
        if done {
            u.render();
        }
        return done;
    }
    let saved = u.find_profile(&name).map(|p| p["Configurations"].clone()).unwrap_or(Value::Null);
    u.p.draft = if saved == Value::Array(confs.clone()) { None } else { Some((name, confs)) };
    guard(u);
    u.render();
    true
}

fn guard(u: &mut Ui) {
    if u.p.draft.is_none() {
        u.leave_guard = None;
        return;
    }
    u.leave_guard = Some(|u, go_on| {
        if u.p.draft.is_none() {
            return true;
        }
        u.ask(&crate::i18n::tr("Leave without saving your changes?"), &crate::i18n::tr("Leave"), move |u| {
            u.p.draft = None;
            u.leave_guard = None;
            go_on(u);
        });
        false
    });
}

/// Saves the editor's bindings.
fn save_draft(u: &mut Ui) {
    let name = u.arg.clone();
    let Some((n, confs)) = u.p.draft.clone().filter(|(n, _)| *n == name) else {
        u.toast(&crate::i18n::tr("No changes to save"), 1);
        return;
    };
    let Some(p) = u.find_profile(&n) else { return };
    let mut profile = p.clone();
    profile["Configurations"] = Value::Array(confs);
    if u.call("saveProfile", json!({ "original": n, "profile": profile }), &crate::i18n::tr("Profile saved")).is_some() {
        u.p.draft = None;
        u.leave_guard = None;
        u.render();
    }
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
    if u.call("saveProfile", json!({ "original": u.p.pd_original, "profile": profile }), &crate::i18n::tr("Profile saved")).is_some() {
        // A rename keeps the unsaved bindings with it.
        if let Some((n, _)) = u.p.draft.as_mut()
            && *n == u.p.pd_original
        {
            *n = name.clone();
        }
        u.set_modal("");
        u.arg = name;
        u.render();
    }
}

/// Opens a profile's binding to change it (from a tool's card).
pub(crate) fn edit_binding(u: &mut Ui, profile: &str, i: usize) {
    u.go("profile", profile);
    if u.page != "profile" || u.arg != profile {
        return;
    }
    let Some(p) = editing(u, profile) else { return };
    let c = &p["Configurations"][i];
    if c.is_null() {
        return;
    }
    let from = from_keys(c);
    open_binding(u, Some(from), Some(i));
}

/// Removes a profile's binding right away (from a tool's card).
pub(crate) fn remove_binding(u: &mut Ui, profile: &str, i: usize) {
    let Some(p) = u.find_profile(profile) else { return };
    let mut confs = p["Configurations"].as_array().cloned().unwrap_or_default();
    if i < confs.len() {
        confs.remove(i);
        save_configs(u, &p, confs, &crate::i18n::tr("Binding removed"));
    }
}

/// Puts the command `name` on keyboard keys in System, unless it has a
/// shortcut already or some profile uses those keys. True when it was added.
pub(super) fn bind_if_free(u: &mut Ui, name: &str, keys: &[u16]) -> bool {
    let from: Vec<(String, String)> = keys.iter().map(|k| ("Keyboard".to_string(), k.to_string())).collect();
    let taken = u.profiles().iter().flat_map(|p| p["Configurations"].as_array().cloned().unwrap_or_default()).any(|c| {
        same_trigger(&c, &from, false) || (c["Type"] != "KeysToKey" && c["Macro"].as_str() == Some(name))
    });
    let Some(p) = u.find_profile("System").filter(|_| !taken) else { return false };
    let mut confs = p["Configurations"].as_array().cloned().unwrap_or_default();
    let from: Vec<Value> = from.iter().map(|(d, k)| json!({ "Device": d, "Key": k })).collect();
    confs.push(json!({ "Type": "KeysToMacro", "FromKeys": from, "Macro": name }));
    save_configs(u, &p, confs, "")
}

// ---------------------------------------------------------------- binding dialog

pub(crate) fn open_binding(u: &mut Ui, fixed: Option<Vec<(String, String)>>, existing: Option<usize>) {
    let profile = u.arg.clone();
    let Some(p) = editing(u, &profile) else { return };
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
        scroll_to: existing.is_some(),
        double: false,
        waiting: None,
        second: false,
    };
    if let Some(i) = existing {
        let c = &p["Configurations"][i];
        b.double = is_double(c);
        if c["Type"] == "KeysToKey" {
            b.target = Some(Target::Key(c["ToKey"]["Device"].as_str().unwrap_or("").into(), key_str(&c["ToKey"]["Key"])));
            b.tab = 1;
        } else {
            let name = c["Macro"].as_str().unwrap_or("").to_string();
            let m = u.find_macro(&name);
            b.tab = if m.as_ref().is_some_and(is_tool) { 3 } else if m.as_ref().is_some_and(is_command) { 2 } else { 0 };
            b.target = Some(Target::Macro(name));
        }
    }
    u.p.bd = Some(b);
    u.st().set_bd_title(if existing.is_some() { crate::i18n::tr("Change binding").into() } else { crate::i18n::tr("New binding").into() });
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
        b.double = false;
        b.waiting = None;
        b.second = false;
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
    if down && let Some(t) = b.waiting {
        b.waiting = None;
        if b.from.len() == 1 && b.from[0].0 == device && b.from[0].1 == key && now.duration_since(t).as_millis() <= DOUBLE_GAP_MS {
            // Pressed again: a double press.
            b.double = true;
            b.second = true;
            b.held.insert(id);
            render_binding(u);
        } else {
            // Another key: the first one stays as it was.
            u.stop_recording();
            render_binding(u);
        }
        return;
    }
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
            if !b.second && can_double(&b.from) && !must_double(&b.from) {
                // A second press soon makes it a double press.
                b.waiting = Some(now);
                slint::Timer::single_shot(std::time::Duration::from_millis(DOUBLE_GAP_MS as u64 + 20), move || {
                    with(move |u| {
                        if u.p.bd.as_ref().is_some_and(|b| b.waiting == Some(now)) {
                            if let Some(b) = u.p.bd.as_mut() {
                                b.waiting = None;
                            }
                            u.stop_recording();
                            render_binding(u);
                        }
                    })
                });
            } else {
                finish = true;
            }
        }
    }
    if finish {
        // Ctrl, Shift or Alt alone would take the key from every shortcut: a double tap instead.
        if let Some(b) = u.p.bd.as_mut() {
            b.double = b.second || must_double(&b.from);
        }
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
/// `pads`: gamepad buttons too (bindings; macros can't press them).
/// `wheel`: with the mouse wheel's notches (they can't be held).
pub fn key_items(query: &str, cols: i32, selected: Option<(&str, &str)>, pads: bool, wheel: bool) -> (Vec<PickItem>, i32) {
    let q = query.trim().to_lowercase();
    let mut out = Vec::new();
    let mut row = 0;
    let mut groups = keys::groups();
    if pads {
        groups.insert(1, keys::pad_group());
    }
    for (title, list) in groups {
        let ks: Vec<_> = list.into_iter().filter(|(_, k)| wheel || !k.starts_with("Wheel")).filter(|(d, k)| q.is_empty() || keys::label(d, k, false).to_lowercase().contains(&q)).collect();
        if ks.is_empty() {
            continue;
        }
        out.push(header(&crate::i18n::tr(title), row));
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
    let scroll = u.p.bd.as_mut().map(|b| std::mem::take(&mut b.scroll_to)).unwrap_or(false);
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
            items.push(item("new".into(), crate::i18n::tr("New macro…"), "", plus.clone(), 0, false, rows, 0));
            rows += 1;
        }
        1 => {
            let sel = match &b.target {
                Some(Target::Key(d, k)) => Some((d.as_str(), k.as_str())),
                _ => None,
            };
            let (list, r) = key_items(&b.query, 4, sel, true, true);
            items = list;
            rows = r;
        }
        3 => {
            for m in u.macros().iter().filter(|m| is_tool(m)) {
                let n = m["Name"].as_str().unwrap_or("");
                let desc = crate::i18n::tr(m["Desc"].as_str().unwrap_or(""));
                if matches(n) || matches(&desc) {
                    items.push(item(format!("m:{n}"), n.into(), &desc, tool_icon(&icons, n), 2, sel_macro.as_deref() == Some(n), rows, 0));
                    rows += 1;
                }
            }
        }
        _ => {
            let all = u.macros();
            let own: Vec<&Value> = all.iter().filter(|m| m["Profile"].as_str() == Some(&b.profile) && m["Group"] != "BuiltIn").collect();
            let builtin: Vec<&Value> = all.iter().filter(|m| m["Group"] == "BuiltIn" && !is_tool(m)).collect();
            for (title, list) in [(crate::trf!("FOR {}", b.profile.to_uppercase()), own), (crate::i18n::tr("BUILT-IN"), builtin)] {
                let mut cats: Vec<String> = Vec::new();
                for m in &list {
                    let c = m["Category"].as_str().filter(|c| !c.is_empty()).unwrap_or(crate::i18n::mark("General")).to_string();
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
                    items.push(header(&format!("{title} · {}", crate::i18n::tr(&cat).to_uppercase()), rows));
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
                items.push(item("newcmd".into(), crate::trf!("New command for {}…", b.profile), "", plus.clone(), 0, false, rows, 0));
                rows += 1;
            }
        }
    }
    let double_ok = can_double(&b.from);
    let double = b.double && double_ok;
    let chips: Vec<Chip> = chips_of(&b.from, double);
    let target = match &b.target {
        Some(Target::Key(d, k)) => keys::label(d, k, false),
        Some(Target::Macro(n)) => n.clone(),
        None => String::new(),
    };
    let can = !b.from.is_empty() && b.target.is_some() && !b.recording;
    let (kind, chip) = match &b.target {
        Some(Target::Key(d, k)) => (0, keys::chip(d, k)),
        Some(Target::Macro(n)) => (target_kind(u.find_macro(n).as_ref()), Chip::default()),
        None => (0, Chip::default()),
    };
    let sel_row = items.iter().find(|i| i.selected).map(|i| i.row);
    let (tab, recording) = (b.tab, b.recording);
    u.lists.bd_keys.set(chips);
    u.lists.bd_items.set(items);
    let s = u.st();
    s.set_bd_rows(rows);
    s.set_bd_tab(tab);
    s.set_bd_recording(recording);
    s.set_bd_target(target.into());
    s.set_bd_can_apply(can);
    s.set_bd_error(SharedString::new());
    s.set_bd_target_kind(kind);
    s.set_bd_target_chip(chip);
    if scroll && let Some(r) = sel_row {
        s.set_bd_scroll_row(r);
        s.set_bd_scroll_tick(s.get_bd_scroll_tick() + 1);
    }
    s.set_bd_double(double);
    s.set_bd_double_ok(double_ok);
}

/// How long after the first press a second one makes a double press.
const DOUBLE_GAP_MS: u128 = 350;

/// Whether these keys can be a double press: one key or mouse button (not
/// the left button or the wheel).
pub(crate) fn can_double(from: &[(String, String)]) -> bool {
    from.len() == 1 && !(from[0].0 == "Mouse" && (from[0].1 == "LButton" || from[0].1.starts_with("Wheel")))
}

/// Ctrl, Shift or Alt on its own: only ever a double tap.
pub(crate) fn must_double(from: &[(String, String)]) -> bool {
    from.len() == 1 && from[0].0 == "Keyboard" && matches!(from[0].1.as_str(), "16" | "17" | "18" | "160" | "161" | "162" | "163" | "164" | "165")
}

pub(crate) fn is_double(c: &Value) -> bool {
    c["Double"].as_bool().unwrap_or(false)
}

/// The key chips of a binding; a double tap reads "Ctrl ×2".
pub(crate) fn chips_of(from: &[(String, String)], double: bool) -> Vec<Chip> {
    from.iter()
        .map(|(d, k)| {
            let mut c = keys::chip(d, k);
            if double {
                c.text = format!("{} ×2", plain_label(d, k)).into();
            }
            c
        })
        .collect()
}

/// "Ctrl" for left or right Ctrl (a double tap takes either).
fn plain_label(d: &str, k: &str) -> String {
    let plain = match k {
        "160" | "161" => "16",
        "162" | "163" => "17",
        "164" | "165" => "18",
        other => other,
    };
    keys::label(d, plain, true)
}

/// The keys of a binding as text: "Ctrl + C", or "Ctrl ×2".
pub(crate) fn key_labels(c: &Value) -> Vec<String> {
    chips_of(&from_keys(c), is_double(c)).into_iter().map(|c| c.text.to_string()).collect()
}

/// Whether `c` is bound to the same trigger.
fn same_trigger(c: &Value, from: &[(String, String)], double: bool) -> bool {
    same_set(&from_keys(c), from) && is_double(c) == double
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

pub(crate) fn apply_binding(u: &mut Ui) {
    let Some(b) = u.p.bd.as_ref() else { return };
    let (from, target, profile_name, existing) = (b.from.clone(), b.target.clone(), b.profile.clone(), b.existing);
    let double = b.double && can_double(&from);
    let Some(target) = target else { return };
    let profiles = u.profiles();
    if profile_name != "System"
        && let Some(sys) = profiles.iter().find(|p| p["Name"] == "System")
        && sys["Configurations"].as_array().into_iter().flatten().any(|c| same_trigger(c, &from, double))
    {
        u.st().set_bd_error(crate::i18n::tr("These keys are already bound in the System profile.").into());
        return;
    }
    if profile_name == "System"
        && let Some(other) = profiles.iter().find(|p| p["Name"] != "System" && p["Configurations"].as_array().into_iter().flatten().any(|c| same_trigger(c, &from, double)))
    {
        u.st().set_bd_error(crate::trf!("These keys are already bound in {}. Remove that binding first, or pick other keys.", other["Name"].as_str().unwrap_or("")).into());
        return;
    }
    if let Target::Key(d, k) = &target
        && !double
        && from.len() == 1
        && from[0].0 == *d
        && from[0].1 == *k
    {
        u.st().set_bd_error(crate::i18n::tr("A key can't be bound to itself.").into());
        return;
    }
    let from_json: Vec<Value> = from.iter().map(|(d, k)| json!({ "Device": d, "Key": k })).collect();
    let mut conf = match &target {
        Target::Key(d, k) => json!({ "Type": "KeysToKey", "FromKeys": from_json, "ToKey": { "Device": d, "Key": k } }),
        Target::Macro(n) => json!({ "Type": "KeysToMacro", "FromKeys": from_json, "Macro": n }),
    };
    if double {
        conf["Double"] = json!(true);
    }
    let Some(p) = editing(u, &profile_name) else { return };
    let mut confs: Vec<Value> = p["Configurations"].as_array().cloned().unwrap_or_default();
    // Editing keeps the binding's place in the list.
    let at = existing.filter(|i| *i < confs.len());
    if let Some(i) = at {
        confs.remove(i);
    }
    let pos = confs.iter().position(|c| same_trigger(c, &from, double));
    if let Some(i) = pos {
        confs.remove(i);
    }
    match at.or(pos) {
        Some(i) if i <= confs.len() => confs.insert(i, conf),
        _ => confs.push(conf),
    }
    if save_configs(u, &p, confs, &if existing.is_some() { crate::i18n::tr("Binding updated") } else { crate::i18n::tr("Binding added") }) {
        u.close_modal();
        u.render();
    }
}
