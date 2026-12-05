//! Requests from the page: `{"id": n, "cmd": "...", ...}` in, a JSON result
//! (or `{"error": "..."}`) back. Everything that reads or changes data.db goes
//! through here, so the rules (built-in profiles, macro references…) live in
//! one place.

use crate::app::app;
use serde_json::{Value, json};

pub type Reply = Result<Value, String>;

pub fn handle(cmd: &str, msg: &Value) -> Reply {
    match cmd {
        "doc" => Ok(doc()),
        "setSetting" => set_setting(msg),
        "saveProfile" => save_profile(msg),
        "deleteProfile" => delete_profile(msg),
        "moveProfile" => move_profile(msg),
        "saveMacro" => save_macro(msg),
        "deleteMacro" => delete_macro(msg),
        "duplicateMacro" => duplicate_macro(msg),
        "windows" => Ok(crate::sysinfo::open_windows()),
        "browseExe" => Ok(crate::sysinfo::browse_file("Programs (*.exe)", "*.exe").map(Value::String).unwrap_or(Value::Null)),
        "browseFile" => Ok(crate::sysinfo::browse_file("All files (*.*)", "*.*").map(Value::String).unwrap_or(Value::Null)),
        "browseSound" => Ok(crate::sysinfo::browse_file("Sounds (*.wav)", "*.wav").map(Value::String).unwrap_or(Value::Null)),
        "appIcon" => Ok(msg["path"].as_str().and_then(crate::sysinfo::icon_data_url).map(Value::String).unwrap_or(Value::Null)),
        "record" => {
            crate::engine::engine().set_capture(msg["on"].as_bool().unwrap_or(false));
            Ok(Value::Null)
        }
        "testMacro" => test_macro(msg),
        "micState" => Ok(json!({ "muted": crate::mic::is_muted() })),
        "toggleMic" => {
            let muted = crate::mic::toggle_mute();
            crate::events::emit(crate::events::Event::MicMuted(muted));
            Ok(json!({ "muted": muted }))
        }
        "openDataFolder" => {
            crate::sysinfo::open_path(&crate::data::data_path().with_file_name(""));
            Ok(Value::Null)
        }
        _ => crate::hardware::api(cmd, msg).unwrap_or_else(|| Err(format!("unknown command {cmd}"))),
    }
}

/// The parts of data.db the page edits, as they are stored.
pub fn doc() -> Value {
    let store = app().store.lock().unwrap();
    let d = &store.doc;
    json!({
        "settings": d["Settings"],
        "profiles": d["Profiles"],
        "macros": d["Macros"],
        "hardwareMaps": d["HardwareMaps"],
        "dpi": d["HardwareDpiSettings"],
        "lighting": d["HardwareLightingSettings"],
    })
}

/// Changes the document, saves it and makes the engine use it.
pub fn edit(f: impl FnOnce(&mut Value) -> Result<(), String>) -> Reply {
    {
        let mut store = app().store.lock().unwrap();
        let mut doc = store.doc.clone();
        f(&mut doc)?;
        store.doc = doc;
        store.save();
    }
    app().reload();
    crate::events::emit(crate::events::Event::DataChanged);
    Ok(doc())
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn arr<'a>(doc: &'a mut Value, k: &str) -> &'a mut Vec<Value> {
    if !doc[k].is_array() {
        doc[k] = json!([]);
    }
    doc[k].as_array_mut().unwrap()
}

fn set_setting(msg: &Value) -> Reply {
    let key = str_of(msg, "key").to_string();
    if key.is_empty() {
        return Err("no setting".into());
    }
    let value = msg["value"].clone();
    edit(|doc| {
        doc["Settings"][&key] = value;
        Ok(())
    })?;
    match crate::settings_changed(&key) {
        Some(problem) => Err(problem),
        None => Ok(doc()),
    }
}

const RESERVED: [&str; 2] = ["System", "Desktop"];

/// `original` is the name before editing (absent for a new profile).
fn save_profile(msg: &Value) -> Reply {
    let original = msg["original"].as_str().map(str::to_string);
    let mut p = msg["profile"].clone();
    let name = str_of(&p, "Name").trim().to_string();
    if name.is_empty() {
        return Err("The profile needs a name.".into());
    }
    p["Name"] = json!(name);
    edit(|doc| {
        let profiles = arr(doc, "Profiles");
        let pos = original.as_ref().and_then(|o| profiles.iter().position(|x| x["Name"].as_str() == Some(o)));
        if profiles.iter().enumerate().any(|(i, x)| Some(i) != pos && x["Name"].as_str() == Some(&name)) {
            return Err(format!("A profile named \"{name}\" already exists."));
        }
        match pos {
            Some(i) => {
                let old = &profiles[i];
                if old["Group"] == "BuiltIn" {
                    // Built-in profiles keep their identity; only bindings and color change.
                    if old["Name"] != p["Name"] {
                        return Err("Built-in profiles can't be renamed.".into());
                    }
                    for k in ["Group", "Default", "DetectionMethod", "AppLocation", "AppName"] {
                        p[k] = old[k].clone();
                    }
                }
                // Keep fields the page doesn't know about.
                let mut merged = old.clone();
                if let (Some(m), Some(n)) = (merged.as_object_mut(), p.as_object()) {
                    for (k, v) in n {
                        m.insert(k.clone(), v.clone());
                    }
                }
                profiles[i] = merged;
            }
            None => {
                if RESERVED.contains(&name.as_str()) {
                    return Err(format!("\"{name}\" is reserved."));
                }
                let mut full = json!({
                    "Name": name, "Group": "", "Default": "False", "AppLocation": "", "AppName": "",
                    "Image": "", "Icon": "", "DetectionMethod": "Location", "Color": "#0099FF", "Configurations": []
                });
                if let (Some(m), Some(n)) = (full.as_object_mut(), p.as_object()) {
                    for (k, v) in n {
                        m.insert(k.clone(), v.clone());
                    }
                }
                profiles.push(full);
            }
        }
        // A renamed, pinned profile stays pinned.
        if let Some(o) = &original
            && o != &name
            && doc["Settings"]["ActiveProfile"].as_str() == Some(o)
        {
            doc["Settings"]["ActiveProfile"] = json!(name);
        }
        Ok(())
    })
}

fn delete_profile(msg: &Value) -> Reply {
    let name = str_of(msg, "name").to_string();
    edit(|doc| {
        let profiles = arr(doc, "Profiles");
        let Some(i) = profiles.iter().position(|x| x["Name"].as_str() == Some(&name)) else {
            return Err("No such profile.".into());
        };
        if profiles[i]["Group"] == "BuiltIn" {
            return Err("Built-in profiles can't be deleted.".into());
        }
        profiles.remove(i);
        if doc["Settings"]["ActiveProfile"].as_str() == Some(&name) {
            doc["Settings"]["ActiveProfile"] = json!("Desktop");
            doc["Settings"]["ProfileSwitching"] = json!(false);
        }
        Ok(())
    })
}

/// Reorders app profiles (order matters: the last match wins).
fn move_profile(msg: &Value) -> Reply {
    let name = str_of(msg, "name").to_string();
    let to = msg["to"].as_u64().unwrap_or(0) as usize;
    edit(|doc| {
        let profiles = arr(doc, "Profiles");
        let Some(i) = profiles.iter().position(|x| x["Name"].as_str() == Some(&name)) else {
            return Err("No such profile.".into());
        };
        let p = profiles.remove(i);
        let to = to.min(profiles.len());
        profiles.insert(to, p);
        Ok(())
    })
}

fn save_macro(msg: &Value) -> Reply {
    let original = msg["original"].as_str().map(str::to_string);
    let mut m = msg["macro"].clone();
    let name = str_of(&m, "Name").trim().to_string();
    if name.is_empty() {
        return Err("The macro needs a name.".into());
    }
    m["Name"] = json!(name);
    // Every line must parse, or the macro would silently do nothing.
    let holds: Vec<Value> = m["WhileHoldingKeys"].as_array().into_iter().flatten().map(|h| h["Steps"].clone()).collect();
    for part in ["OnPress", "WhileHolding", "OnRelease"].iter().map(|p| m[*p].clone()).chain(holds) {
        for line in part.as_array().cloned().unwrap_or_default() {
            let text = line.as_str().unwrap_or("");
            if crate::data::Step::parse(text).is_none() {
                return Err(format!("This step can't be read: {text}"));
            }
        }
    }
    edit(|doc| {
        let macros = arr(doc, "Macros");
        let pos = original.as_ref().and_then(|o| macros.iter().position(|x| x["Name"].as_str() == Some(o)));
        if macros.iter().enumerate().any(|(i, x)| Some(i) != pos && x["Name"].as_str() == Some(&name)) {
            return Err(format!("A macro named \"{name}\" already exists."));
        }
        match pos {
            Some(i) => {
                let mut merged = macros[i].clone();
                if let (Some(dst), Some(src)) = (merged.as_object_mut(), m.as_object()) {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                }
                macros[i] = merged;
            }
            None => {
                let mut full = json!({
                    "Name": name, "Type": "NoRepeat", "Group": "", "Category": "", "Desc": "", "Color": "",
                    "Profile": "", "OnPress": [], "WhileHolding": [], "OnRelease": []
                });
                if let (Some(dst), Some(src)) = (full.as_object_mut(), m.as_object()) {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                }
                macros.push(full);
            }
        }
        // Bindings follow a renamed macro.
        if let Some(o) = &original
            && o != &name
        {
            for p in arr(doc, "Profiles").iter_mut() {
                for c in p["Configurations"].as_array_mut().into_iter().flatten() {
                    if c["Macro"].as_str() == Some(o) {
                        c["Macro"] = json!(name);
                    }
                }
            }
        }
        Ok(())
    })
}

fn delete_macro(msg: &Value) -> Reply {
    let name = str_of(msg, "name").to_string();
    edit(|doc| {
        let macros = arr(doc, "Macros");
        let Some(i) = macros.iter().position(|x| x["Name"].as_str() == Some(&name)) else {
            return Err("No such macro.".into());
        };
        if macros[i]["Group"] == "BuiltIn" {
            return Err("Built-in macros can't be deleted.".into());
        }
        macros.remove(i);
        // Bindings to it would do nothing; remove them.
        for p in arr(doc, "Profiles").iter_mut() {
            if let Some(cs) = p["Configurations"].as_array_mut() {
                cs.retain(|c| c["Macro"].as_str() != Some(&name));
            }
        }
        Ok(())
    })
}

fn duplicate_macro(msg: &Value) -> Reply {
    let name = str_of(msg, "name").to_string();
    edit(|doc| {
        let macros = arr(doc, "Macros");
        let Some(src) = macros.iter().find(|x| x["Name"].as_str() == Some(&name)).cloned() else {
            return Err("No such macro.".into());
        };
        let mut n = 2;
        let new_name = loop {
            let candidate = format!("{name} {n}");
            if !macros.iter().any(|x| x["Name"].as_str() == Some(&candidate)) {
                break candidate;
            }
            n += 1;
        };
        let mut copy = src;
        copy["Name"] = json!(new_name);
        copy["Group"] = json!("");
        macros.push(copy);
        Ok(())
    })
}

/// Runs a macro's steps once (press, then release) from the editor.
fn test_macro(msg: &Value) -> Reply {
    let m = crate::data::Macro::from_json(&msg["macro"]).ok_or("This macro can't be read.")?;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        let stop = std::sync::atomic::AtomicBool::new(false);
        crate::engine::macros::run(&m.on_press, &stop);
        crate::engine::macros::run(&m.on_release, &stop);
    });
    Ok(Value::Null)
}
