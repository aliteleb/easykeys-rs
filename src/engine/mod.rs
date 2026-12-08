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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Insert pauses and resumes InputForge, as in the C# version.
pub const PAUSE_VK: u16 = 0x2D;

#[derive(Clone)]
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
    /// A key tapped twice quickly (by its plain name: Ctrl, not left Ctrl).
    /// The taps themselves still pass through.
    doubles: HashMap<Key, Action>,
}

/// The longest a tap may be held, and the longest gap between the two taps.
const TAP_MS: u128 = 300;
const GAP_MS: u128 = 350;

/// Left and right Ctrl, Shift, Alt and Win count as one key for double taps.
pub fn plain_key(k: &Key) -> Key {
    match k {
        Key::Kb(160 | 161) => Key::Kb(16),
        Key::Kb(162 | 163) => Key::Kb(17),
        Key::Kb(164 | 165) => Key::Kb(18),
        Key::Kb(92) => Key::Kb(91),
        other => other.clone(),
    }
}

struct State {
    paused: bool,
    /// An editor is recording: inputs go to the page, not to bindings or apps.
    capture: bool,
    pressed: HashSet<Key>,
    bindings: Bindings,
    /// Single keys held right now, with the action they started. The release
    /// goes to that same action even if the profile changed in between (the
    /// Alt+Tab switcher coming to the front must not leave Alt held).
    held_actions: HashMap<Key, Action>,
    /// Combo remap targets currently held down.
    held_targets: HashSet<Key>,
    /// Keys that finished a shortcut: their press was kept from the app, so
    /// their repeats and their release are too.
    swallowed: HashSet<Key>,
    profile: String,
    /// A double-tap key pressed on its own, and when.
    tap_down: Option<(Key, Instant)>,
    /// The first tap of a possible double tap, and when it ended.
    last_tap: Option<(Key, Instant)>,
}

pub struct Engine {
    state: Mutex<State>,
    remap_tx: Sender<(Key, bool)>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// An unassigned key, sent between a shortcut and Win/Alt being let go so
/// Windows doesn't take that release as "Win alone" (Start) or "Alt alone".
const MASK_VK: u16 = 0xE8;

/// Set while a screen shows the mouse, so button presses are reported to it.
pub static WATCH_MOUSE: AtomicBool = AtomicBool::new(false);

/// Set while the Shortcut guide or a profile is shown: keys are reported to
/// the page, which lights the shortcuts they make.
pub static WATCH_KEYS: AtomicBool = AtomicBool::new(false);

/// The main window (or a dialog it owns) is in front. Not InputForge's
/// other windows: with the clipboard history in front, shortcuts such as the
/// screenshot tool still work, and keys typed there don't light the guide.
fn app_in_front() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor, GetForegroundWindow};
    let main = crate::ui::main_hwnd();
    if main.is_invalid() {
        return false;
    }
    let fg = unsafe { GetForegroundWindow() };
    fg == main || unsafe { GetAncestor(fg, GA_ROOTOWNER) } == main
}

/// Set while a profile or macro is open for editing. Bindings then don't fire
/// while InputForge itself is in front, so they can't upset what's being edited.
pub static EDITING: AtomicBool = AtomicBool::new(false);

fn editing_in_front() -> bool {
    EDITING.load(Ordering::Relaxed) && app_in_front()
}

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
                capture: false,
                pressed: HashSet::new(),
                bindings: Bindings::default(),
                held_actions: HashMap::new(),
                held_targets: HashSet::new(),
                swallowed: HashSet::new(),
                profile: String::new(),
                tap_down: None,
                last_tap: None,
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

    pub fn is_capturing(&self) -> bool {
        self.state.lock().unwrap().capture
    }

    /// Recording for the editors. Left click still works (to press Stop).
    pub fn set_capture(&self, on: bool) {
        let mut st = self.state.lock().unwrap();
        if on && !st.capture {
            release_all(&mut st, &self.remap_tx);
        }
        st.capture = on;
        st.pressed.clear();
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
    /// Unless `force`, re-activating the profile that is already active does
    /// nothing (window changes inside one profile keep everything as it is).
    pub fn activate(&self, model: &Model, system: Option<&Profile>, profile: Option<&Profile>, force: bool) {
        let name = profile.or(system).map(|p| p.name.clone()).unwrap_or_default();
        if !force && self.state.lock().unwrap().profile == name {
            return;
        }
        let mut b = Bindings::default();
        for p in system.into_iter().chain(profile) {
            for c in &p.configs {
                add_binding(&mut b, model, c);
            }
        }
        let mut st = self.state.lock().unwrap();
        // Held single keys keep their action until released; only combos reset.
        release_combos(&mut st, &self.remap_tx);
        st.bindings = b; // old macro runners finish (and run their release steps) as they drop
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
        if let Key::Mouse(name) = &key
            && !key.is_wheel()
            && WATCH_MOUSE.load(Ordering::Relaxed)
        {
            emit(Event::MouseButton { name: name.clone(), down });
        }
        // Releases always, so nothing stays lit after switching away.
        if WATCH_KEYS.load(Ordering::Relaxed) && (!down || app_in_front()) {
            emit(Event::Pressed { key: key.clone(), down });
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.capture {
                let repeat = down && !key.is_wheel() && !st.pressed.insert(key.clone());
                if !down {
                    st.pressed.remove(&key);
                }
                drop(st);
                if !repeat {
                    emit(Event::Captured { key: key.clone(), down });
                }
                return if key == Key::Mouse("LButton".into()) { Verdict::Pass } else { Verdict::Block };
            }
        }
        if key == Key::Kb(PAUSE_VK) {
            if down {
                let paused = !self.is_paused();
                self.set_paused(paused);
            }
            return Verdict::Block;
        }
        // A held macro takes the buttons it has "pressed while holding" steps for.
        // (Not the trigger's own key repeat: only buttons not already down.)
        let fresh = !down || !self.state.lock().unwrap().pressed.contains(&key);
        if fresh && !self.is_paused() && macros::take_key(&key, down) {
            return Verdict::Block;
        }
        // Only presses are skipped: a release still ends what its press started.
        if down && editing_in_front() {
            return Verdict::Pass;
        }
        let mut st = self.state.lock().unwrap();
        if st.paused {
            return Verdict::Pass;
        }
        let wheel = key.is_wheel();
        let repeat = down && !wheel && !st.pressed.insert(key.clone());
        if !down && !st.pressed.remove(&key) {
            // A release whose press we never saw (it went to an elevated window,
            // or came while paused): the app got the press, so it must get the
            // release too, or the key stays stuck down there.
            return Verdict::Pass;
        }

        let mut verdict = Verdict::Pass;
        let st = &mut *st;
        if !st.bindings.doubles.is_empty() {
            let now = Instant::now();
            let plain = plain_key(&key);
            if down && !repeat {
                // Only a key pressed on its own can start a tap.
                if st.bindings.doubles.contains_key(&plain) && st.pressed.len() == 1 {
                    st.tap_down = Some((plain, now));
                } else {
                    st.tap_down = None;
                    st.last_tap = None;
                }
            } else if !down {
                match st.tap_down.take() {
                    Some((k, t)) if k == plain && now.duration_since(t).as_millis() <= TAP_MS => {
                        let second = st.last_tap.take().is_some_and(|(lk, lt)| lk == plain && now.duration_since(lt).as_millis() <= GAP_MS);
                        if second {
                            match st.bindings.doubles.get(&plain).cloned() {
                                Some(Action::Key(t)) => {
                                    let _ = self.remap_tx.send((t.clone(), true));
                                    let _ = self.remap_tx.send((t, false));
                                }
                                Some(Action::Macro(r)) => {
                                    std::thread::spawn(move || r.tap());
                                }
                                None => {}
                            }
                        } else {
                            st.last_tap = Some((plain, now));
                        }
                    }
                    _ => st.last_tap = None,
                }
            }
        }
        // The action for this key: the current binding when it goes down, and
        // whatever it started with while it's held and when it comes up.
        let action = if wheel {
            st.bindings.single.get(&key).cloned()
        } else if down && !repeat {
            let a = st.bindings.single.get(&key).cloned();
            if let Some(a) = &a {
                st.held_actions.insert(key.clone(), a.clone());
            }
            a
        } else if down {
            st.held_actions.get(&key).cloned()
        } else {
            st.held_actions.remove(&key)
        };
        match action {
            Some(Action::Key(target)) => {
                if wheel {
                    let _ = self.remap_tx.send((target.clone(), true));
                    let _ = self.remap_tx.send((target, false));
                } else {
                    let _ = self.remap_tx.send((target, down));
                }
                verdict = Verdict::Block;
            }
            Some(Action::Macro(runner)) => {
                if wheel {
                    std::thread::spawn(move || runner.tap());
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
        // The key that completes a shortcut is the shortcut's, not the app's
        // (Ctrl+` opens the clipboard history, not the editor's terminal).
        if down && !repeat {
            st.swallowed.remove(&key);
        }
        if down && repeat && st.swallowed.contains(&key) {
            verdict = Verdict::Block;
        } else if !down && st.swallowed.remove(&key) {
            verdict = Verdict::Block;
        }
        let mut mask = false;
        for combo in &mut st.bindings.combos {
            let all = combo.keys.iter().all(|k| st.pressed.contains(k));
            if all && !combo.active {
                combo.active = true;
                if down && !wheel && combo.keys.contains(&key) {
                    verdict = Verdict::Block;
                    st.swallowed.insert(key.clone());
                    // Win or Alt let go alone right after would open Start
                    // or an app's menu bar: a key nobody uses in between.
                    mask |= combo.keys.iter().any(|k| matches!(k, Key::Kb(0x5B | 0x5C | 0x12 | 0xA4 | 0xA5)));
                } else if wheel {
                    mask |= combo.keys.iter().any(|k| matches!(k, Key::Kb(0x5B | 0x5C | 0x12 | 0xA4 | 0xA5)));
                }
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
        if mask {
            let _ = self.remap_tx.send((Key::Kb(MASK_VK), true));
            let _ = self.remap_tx.send((Key::Kb(MASK_VK), false));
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

/// Pausing: let go of everything InputForge is holding.
fn release_all(st: &mut State, tx: &Sender<(Key, bool)>) {
    st.swallowed.clear();
    for (_, action) in st.held_actions.drain() {
        match action {
            Action::Key(t) => {
                let _ = tx.send((t, false));
            }
            Action::Macro(r) => r.trigger(false, false),
        }
    }
    release_combos(st, tx);
}

fn release_combos(st: &mut State, tx: &Sender<(Key, bool)>) {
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
    let (from, action, double) = match c {
        Config::KeysToKey { from, to, double } => (from, Action::Key(to.clone()), *double),
        Config::KeysToMacro { from, macro_name, double } => match model.macro_named(macro_name) {
            Some(m) => (from, Action::Macro(Runner::start(m.clone())), *double),
            None => return,
        },
    };
    if double {
        b.doubles.insert(plain_key(&from[0]), action);
    } else if from.len() == 1 {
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
