//! The input engine: decides, for every key and mouse button, whether it passes
//! through, becomes another key, or runs a macro.

pub mod foreground;
pub mod hook;
pub mod input;
pub mod macros;

use crate::data::{Config, Key, Model, Profile};
use crate::events::{Event, emit};
use macros::Runner;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// Insert pauses and resumes EasyKeys, as in the C# version.
pub const PAUSE_VK: u16 = 0x2D;

enum Action {
    Key(Key),
    Macro(Arc<Runner>),
}

struct Combo {
    keys: Vec<Key>,
    action: Action,
    active: bool,
}

#[derive(Default)]
struct Bindings {
    /// Single keys taken over by a binding (the original key never reaches apps).
    single: HashMap<Key, Action>,
    /// Several keys held together; the keys themselves still pass through.
    combos: Vec<Combo>,
}

struct State {
    paused: bool,
    pressed: HashSet<Key>,
    bindings: Bindings,
    /// Remap targets currently held down, released on a profile change.
    held_targets: HashSet<Key>,
    profile: String,
}

pub struct Engine {
    state: Mutex<State>,
    remap_tx: Sender<(Key, bool)>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

pub fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| {
        let (tx, rx) = channel::<(Key, bool)>();
        // One thread sends all remapped keys, in order.
        std::thread::Builder::new()
            .name("remaps".into())
            .spawn(move || {
                for (key, down) in rx {
                    input::press(&key, down);
                }
            })
            .expect("remap thread");
        Engine {
            state: Mutex::new(State {
                paused: false,
                pressed: HashSet::new(),
                bindings: Bindings::default(),
                held_targets: HashSet::new(),
                profile: String::new(),
            }),
            remap_tx: tx,
        }
    })
}

/// What the hook should do with an input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Pass,
    Block,
}

impl Engine {
    pub fn is_paused(&self) -> bool {
        self.state.lock().unwrap().paused
    }

    pub fn active_profile(&self) -> String {
        self.state.lock().unwrap().profile.clone()
    }

    pub fn set_paused(&self, paused: bool) {
        let mut st = self.state.lock().unwrap();
        if st.paused == paused {
            return;
        }
        st.paused = paused;
        if paused {
            release_all(&mut st, &self.remap_tx);
        }
        st.pressed.clear();
        drop(st);
        emit(Event::Paused(paused));
    }

    /// Makes `system` + `profile` the active bindings (the app profile wins
    /// where both bind the same key).
    pub fn activate(&self, model: &Model, system: Option<&Profile>, profile: Option<&Profile>) {
        let mut b = Bindings::default();
        for p in system.into_iter().chain(profile) {
            for c in &p.configs {
                add_binding(&mut b, model, c);
            }
        }
        let name = profile.or(system).map(|p| p.name.clone()).unwrap_or_default();
        let mut st = self.state.lock().unwrap();
        release_all(&mut st, &self.remap_tx);
        st.bindings = b; // old macro runners stop as they drop
        let changed = st.profile != name;
        st.profile = name.clone();
        drop(st);
        if changed {
            emit(Event::Profile(name));
        }
    }

    /// Called by the hooks for every key/button change. `down` is false for
    /// releases; wheel notches arrive as a single `down`.
    pub fn on_input(&self, key: Key, down: bool) -> Verdict {
        if key == Key::Kb(PAUSE_VK) {
            if down {
                let paused = !self.is_paused();
                self.set_paused(paused);
            }
            return Verdict::Block;
        }
        let mut st = self.state.lock().unwrap();
        if st.paused {
            return Verdict::Pass;
        }
        let wheel = key.is_wheel();
        let repeat = down && !wheel && !st.pressed.insert(key.clone());
        if !down {
            st.pressed.remove(&key);
        }

        let mut verdict = Verdict::Pass;
        let st = &mut *st;
        match st.bindings.single.get(&key) {
            Some(Action::Key(target)) => {
                if wheel {
                    let _ = self.remap_tx.send((target.clone(), true));
                    let _ = self.remap_tx.send((target.clone(), false));
                } else {
                    if down {
                        st.held_targets.insert(target.clone());
                    } else {
                        st.held_targets.remove(target);
                    }
                    let _ = self.remap_tx.send((target.clone(), down));
                }
                verdict = Verdict::Block;
            }
            Some(Action::Macro(runner)) => {
                if wheel {
                    let r = runner.clone();
                    std::thread::spawn(move || r.tap());
                } else {
                    runner.trigger(down, repeat);
                }
                verdict = Verdict::Block;
            }
            None => {}
        }

        // Combos see the key whether or not a single binding took it.
        if wheel {
            st.pressed.insert(key.clone());
        }
        for combo in &mut st.bindings.combos {
            let all = combo.keys.iter().all(|k| st.pressed.contains(k));
            if all && !combo.active {
                combo.active = true;
                match &combo.action {
                    Action::Key(t) => {
                        st.held_targets.insert(t.clone());
                        let _ = self.remap_tx.send((t.clone(), true));
                    }
                    Action::Macro(r) => r.trigger(true, false),
                }
            } else if !all && combo.active {
                combo.active = false;
                match &combo.action {
                    Action::Key(t) => {
                        st.held_targets.remove(t);
                        let _ = self.remap_tx.send((t.clone(), false));
                    }
                    Action::Macro(r) => r.trigger(false, false),
                }
            }
        }
        if wheel {
            st.pressed.remove(&key);
            for combo in &mut st.bindings.combos {
                if combo.active && combo.keys.contains(&key) {
                    combo.active = false;
                    match &combo.action {
                        Action::Key(t) => {
                            st.held_targets.remove(t);
                            let _ = self.remap_tx.send((t.clone(), false));
                        }
                        Action::Macro(r) => r.trigger(false, false),
                    }
                }
            }
        }
        verdict
    }
}

fn release_all(st: &mut State, tx: &Sender<(Key, bool)>) {
    for t in st.held_targets.drain() {
        let _ = tx.send((t, false));
    }
    for c in &mut st.bindings.combos {
        if c.active {
            c.active = false;
            if let Action::Macro(r) = &c.action {
                r.trigger(false, false);
            }
        }
    }
}

fn add_binding(b: &mut Bindings, model: &Model, c: &Config) {
    let (from, action) = match c {
        Config::KeysToKey { from, to } => (from, Action::Key(to.clone())),
        Config::KeysToMacro { from, macro_name } => match model.macro_named(macro_name) {
            Some(m) => (from, Action::Macro(Runner::start(m.clone()))),
            None => return,
        },
    };
    if from.len() == 1 {
        b.single.insert(from[0].clone(), action);
    } else {
        // A later profile's combo with the same keys replaces the earlier one.
        let mut keys = from.clone();
        keys.dedup();
        b.combos.retain(|existing| {
            let same = existing.keys.len() == keys.len() && existing.keys.iter().all(|k| keys.contains(k));
            !same
        });
        b.combos.push(Combo { keys, action, active: false });
    }
}
