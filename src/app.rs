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

    /// Any window without its own profile, EasyKeys' included, gets Desktop.
    pub fn on_window(&self, w: Window) {
        *self.window.lock().unwrap() = w;
        crate::overlay::foreground_changed();
        self.activate(false);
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
