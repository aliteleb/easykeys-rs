//! Ties the data, the engine and the foreground window together: which profile
//! is active, and pinning one by hand.

use crate::data::{Model, Store};
use crate::engine::{engine, foreground::Window};
use serde_json::{Value, json};
use std::sync::{Mutex, OnceLock};

pub struct App {
    pub store: Mutex<Store>,
    model: Mutex<Model>,
    window: Mutex<Window>,
}

static APP: OnceLock<App> = OnceLock::new();

pub fn app() -> &'static App {
    APP.get().expect("app::init first")
}

pub fn init(store: Store) {
    let model = Model::from_doc(&store.doc);
    let _ = APP.set(App { store: Mutex::new(store), model: Mutex::new(model), window: Mutex::new(Window::default()) });
}

impl App {
    /// The profile chosen by hand, when automatic switching is off
    /// (Settings.ProfileSwitching = true means "paused", as in the C# version).
    pub fn pinned(&self) -> Option<String> {
        let store = self.store.lock().unwrap();
        store.setting_bool("ProfileSwitching", false).then(|| store.setting_str("ActiveProfile"))
    }

    /// Any window without its own profile, InputForge's included, gets Desktop.
    pub fn on_window(&self, w: Window) {
        warn_if_admin(&w);
        crate::library::on_foreground(&w.path);
        *self.window.lock().unwrap() = w.clone();
        crate::overlay::foreground_changed();
        self.activate(false);
        fix_store_app_path(&w);
    }

    /// Re-activates the right profile, rebuilding its bindings.
    pub fn apply(&self) {
        self.activate(true);
    }

    /// Activates the right profile for the current state; unless `force`,
    /// staying in the same profile changes nothing.
    fn activate(&self, force: bool) {
        let model = self.model.lock().unwrap();
        let pinned = self.pinned();
        let w = self.window.lock().unwrap().clone();
        let profile = match &pinned {
            Some(name) => model.named(name).or(model.desktop()),
            None => model.match_app(&w.path, &w.title).or(model.desktop()),
        };
        crate::log::info(&format!(
            "window '{}' ({}) -> profile {}",
            w.title,
            w.path,
            profile.map(|p| p.name.as_str()).unwrap_or("(none)")
        ));
        crate::gamepad::use_profile(profile.map(|p| p.name.as_str()).unwrap_or(""));
        engine().activate(&model, model.system(), profile.filter(|p| p.name != "System"), force);
    }

    pub fn pin(&self, name: Option<String>) {
        {
            let mut store = self.store.lock().unwrap();
            store.set_setting("ProfileSwitching", json!(name.is_some()));
            if let Some(n) = &name {
                store.set_setting("ActiveProfile", Value::String(n.clone()));
            }
            store.save();
        }
        self.apply();
    }

    /// Re-reads profiles and macros after data.db changed.
    pub fn reload(&self) {
        let doc = self.store.lock().unwrap().doc.clone();
        *self.model.lock().unwrap() = Model::from_doc(&doc);
        crate::gamepad::load_settings();
        self.apply();
    }

    /// What the UI shows.
    pub fn status(&self) -> Value {
        let model = self.model.lock().unwrap();
        let profiles: Vec<Value> = model
            .profiles
            .iter()
            .filter(|p| p.name != "System")
            .map(|p| {
                json!({
                    "name": p.name, "color": p.color, "app": p.app_location,
                    "builtin": p.is_builtin(), "bindings": p.configs.len(),
                })
            })
            .collect();
        json!({
            "active": engine().active_profile(),
            "paused": engine().is_paused(),
            "pinned": self.pinned(),
            "profiles": profiles,
            "macros": model.macros.len(),
            "version": env!("CARGO_PKG_VERSION"),
        })
    }
}

/// An app that runs as administrator is in front while InputForge doesn't:
/// Windows keeps our keys out of it. Says so once per app (each run).
fn warn_if_admin(w: &Window) {
    use std::sync::atomic::{AtomicI8, Ordering};
    static SELF_ADMIN: AtomicI8 = AtomicI8::new(-1);
    static WARNED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    if SELF_ADMIN.load(Ordering::Relaxed) == -1 {
        SELF_ADMIN.store(crate::startup::is_elevated() as i8, Ordering::Relaxed);
    }
    if SELF_ADMIN.load(Ordering::Relaxed) == 1 || w.pid == 0 || w.path.is_empty() || engine().is_paused() {
        return;
    }
    let key = w.path.to_lowercase();
    if WARNED.lock().unwrap().contains(&key) || !crate::startup::process_elevated(w.pid) {
        return;
    }
    WARNED.lock().unwrap().push(key);
    let name = crate::ui::stem(&w.path);
    crate::log::info(&format!("{} runs as administrator: keys can't reach it", w.path));
    crate::notify::show(
        &crate::trf!("{} runs as administrator", name),
        &crate::i18n::tr("Windows keeps InputForge out of it, so your keys and macros don't work there. To fix it, turn on Settings › Run as administrator in InputForge."),
        true,
    );
}

/// Profiles made for a Store app (Media Player, Settings...) used to keep
/// ApplicationFrameHost.exe as their program, so they showed no icon. Once
/// the app is in front, its real program takes that place.
fn fix_store_app_path(w: &Window) {
    let host = |p: &str| p.to_ascii_lowercase().ends_with("\\applicationframehost.exe");
    if w.title.is_empty() || w.path.is_empty() || host(&w.path) {
        return;
    }
    let stale = |p: &serde_json::Value| {
        p["DetectionMethod"] == "Title" && p["AppName"].as_str() == Some(w.title.as_str()) && host(p["AppLocation"].as_str().unwrap_or(""))
    };
    let any = app().store.lock().unwrap().doc["Profiles"].as_array().is_some_and(|a| a.iter().any(stale));
    if !any {
        return;
    }
    let path = w.path.clone();
    let _ = crate::api::edit(|doc| {
        for p in doc["Profiles"].as_array_mut().into_iter().flatten() {
            if stale(p) {
                p["AppLocation"] = serde_json::json!(path);
            }
        }
        Ok(())
    });
    crate::log::info(&format!("profile for '{}' now points at {}", w.title, w.path));
}
