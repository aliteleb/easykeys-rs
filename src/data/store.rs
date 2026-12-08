//! The whole data.db document. Kept as a JSON `Value` (with key order preserved)
//! so fields this version doesn't know about survive a save, and the C# version
//! can still read the file.
//!
//! Saved as plain JSON (readable, and easy to fix by hand); an older
//! encrypted one is read, and saved plain the next time.

use super::crypto;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub struct Store {
    path: PathBuf,
    pub doc: Value,
}

impl Store {
    /// Loads `path`, or starts fresh when it's missing. A file that can't be read
    /// is copied aside as `data.db.invalid.<time>` before starting fresh.
    pub fn load(path: &Path) -> Store {
        // An older encrypted one is saved again as plain JSON right away.
        let encrypted = std::fs::read_to_string(path).is_ok_and(|t| {
            let t = t.trim_start_matches('\u{feff}').trim_start();
            !t.is_empty() && !t.starts_with('{') && crypto::decrypt(t).is_ok()
        });
        let mut doc = match std::fs::read_to_string(path) {
            Ok(text) if !text.trim().is_empty() => match crypto::open_text(&text)
                .and_then(|plain| serde_json::from_str::<Value>(&plain).map_err(|e| e.to_string()))
            {
                Ok(v) if v.is_object() => v,
                Ok(_) | Err(_) => {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let _ = std::fs::copy(path, path.with_extension(format!("db.invalid.{stamp}")));
                    crate::log::warn(&format!("{} could not be read; starting with defaults", path.display()));
                    json!({})
                }
            },
            _ => json!({}),
        };
        let changed = ensure_schema(&mut doc);
        let store = Store { path: path.to_path_buf(), doc };
        if changed || encrypted {
            store.save();
        }
        store
    }

    pub fn save(&self) {
        let text = serde_json::to_string_pretty(&self.doc).unwrap_or_default();
        // Write beside, then swap in, so a crash never leaves half a file.
        let tmp = self.path.with_extension("db.tmp");
        let result = std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &self.path));
        if let Err(e) = result {
            crate::log::warn(&format!("saving {} failed: {e}", self.path.display()));
            let _ = std::fs::write(&self.path, &text);
        }
    }

    pub fn settings(&self) -> &Map<String, Value> {
        self.doc["Settings"].as_object().expect("ensured")
    }

    pub fn setting_bool(&self, key: &str, default: bool) -> bool {
        match self.settings().get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
            _ => default,
        }
    }

    pub fn setting_str(&self, key: &str) -> String {
        match self.settings().get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        }
    }

    pub fn set_setting(&mut self, key: &str, value: Value) {
        self.doc["Settings"][key] = value;
    }
}

fn default_profile(name: &str, is_default: &str, color: &str) -> Value {
    json!({
        "Name": name, "Group": "BuiltIn", "Default": is_default, "AppLocation": "",
        "AppName": "", "Image": "", "Icon": "", "DetectionMethod": "", "Color": color,
        "Configurations": []
    })
}

/// Adds whatever the current version expects and is missing. Returns true when
/// something was added.
pub fn ensure_schema(doc: &mut Value) -> bool {
    let mut changed = false;
    if !doc.is_object() {
        *doc = json!({});
        changed = true;
    }
    let obj = doc.as_object_mut().unwrap();
    if !obj.get("Settings").is_some_and(Value::is_object) {
        obj.insert("Settings".into(), json!({}));
        changed = true;
    }
    let defaults: [(&str, Value); 20] = [
        ("AutoCheckUpdates", json!(true)),
        ("NightMode", json!(true)),
        ("AutoHideSideMenu", json!(false)),
        ("ShowAppBorders", json!(false)),
        ("ProfileSwitching", json!(false)),
        ("ActiveProfile", json!("Desktop")),
        ("StartEasyKeysOnSystemStartup", json!(false)),
        ("RunAsadministrator", json!(false)),
        ("ActiveAppDetectionSpeed", json!("Ultra Fast")),
        ("EnableAudioNotification", json!(true)),
        ("AudioFileLoc", json!("")),
        ("ShowMicOverlay", json!(false)),
        ("LockMicState", json!(true)),
        ("MicRgbSync", json!(false)),
        ("ShowMicScreenBorder", json!(false)),
        ("ShowMicToast", json!(true)),
        ("ShowAppStatus", json!(false)),
        ("DragIndicators", json!(false)),
        ("IndicatorPosition", json!("Top Right")),
        ("AskStoreToPlay", json!(true)),
    ];
    let settings = obj.get_mut("Settings").unwrap().as_object_mut().unwrap();
    for (k, v) in defaults {
        if !settings.contains_key(k) {
            settings.insert(k.into(), v);
            changed = true;
        }
    }

    if !obj.get("Profiles").is_some_and(Value::is_array) {
        obj.insert("Profiles".into(), json!([]));
        changed = true;
    }
    let profiles = obj.get_mut("Profiles").unwrap().as_array_mut().unwrap();
    let has = |ps: &Vec<Value>, n: &str| ps.iter().any(|p| p["Name"].as_str() == Some(n));
    if !has(profiles, "System") {
        profiles.insert(0, default_profile("System", "False", "#0099FF"));
        changed = true;
    }
    if !has(profiles, "Desktop") {
        profiles.push(default_profile("Desktop", "True", "#99ccdd"));
        changed = true;
    }
    for key in ["Macros", "HardwareMaps", "HardwareDpiSettings"] {
        if !obj.get(key).is_some_and(Value::is_array) {
            obj.insert(key.into(), json!([]));
            changed = true;
        }
    }
    if super::builtin::ensure(obj.get_mut("Macros").unwrap().as_array_mut().unwrap()) {
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_doc_gets_builtin_profiles() {
        let mut doc = json!({});
        assert!(ensure_schema(&mut doc));
        let names: Vec<_> = doc["Profiles"].as_array().unwrap().iter().map(|p| p["Name"].as_str().unwrap()).collect();
        assert_eq!(names, ["System", "Desktop"]);
        assert!(!ensure_schema(&mut doc));
        let macros = doc["Macros"].as_array().unwrap();
        assert!(macros.iter().any(|m| m["Name"] == "Alt + Tab"));
        assert!(macros.iter().all(|m| crate::data::model::Macro::from_json(m).is_some_and(|x| !x.on_press.is_empty() || !x.on_release.is_empty())));
    }

    #[test]
    fn unknown_fields_survive() {
        let mut doc = json!({"Settings": {"Custom": 5}, "Extra": [1, 2]});
        ensure_schema(&mut doc);
        assert_eq!(doc["Extra"], json!([1, 2]));
        assert_eq!(doc["Settings"]["Custom"], json!(5));
    }
}

