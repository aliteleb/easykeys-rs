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
use std::time::{Duration, Instant};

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

impl Bindings {
    /// Turns off every Toggle macro that's on.
    fn toggles_off(&self) {
        for a in self.single.values().chain(self.doubles.values()).chain(self.combos.iter().map(|c| &c.action)) {
            if let Action::Macro(r) = a {
                r.off();
            }
        }
    }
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
    /// their repeats and their release are too. With when each was last seen.
    swallowed: HashMap<Key, Instant>,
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
                crate::priority::first();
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
                swallowed: HashMap::new(),
                profile: String::new(),
                tap_down: None,
                last_tap: None,
            }),
            remap_tx: tx,
        }
    })
}

/// Whether Windows says this key is down; `None` for buttons it can't tell.
/// It never hears of a press that was kept from the apps.
#[cfg(not(test))]
fn down_now(k: &Key) -> Option<bool> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    let ask = |k: &Key, vk: i32| {
        let ours = match k {
            Key::Mouse(n) if n == "LButton" => 1,
            Key::Mouse(n) if n == "RButton" => 2,
            _ => vk as u16,
        };
        (!hook::we_let_go(ours)).then(|| unsafe { GetAsyncKeyState(vk) } < 0)
    };
    let vk = match k {
        Key::Kb(vk) => *vk as i32,
        Key::Mouse(name) => {
            let left = match name.as_str() {
                "LButton" => true,
                "RButton" => false,
                "MButton" => return ask(k, 4),
                _ => return None,
            };
            // It answers for the buttons as they're built, not as they're set.
            if left != (unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0) { 1 } else { 2 }
        }
        _ => return None,
    };
    ask(k, vk)
}
/// In tests nothing is really pressed: only what's named here isn't down.
#[cfg(test)]
static LET_GO: Mutex<Vec<Key>> = Mutex::new(Vec::new());
#[cfg(test)]
fn down_now(k: &Key) -> Option<bool> {
    LET_GO.lock().unwrap().contains(k).then_some(false)
}

/// A held key repeats, unless another one was pressed after it: one that
/// finished a shortcut and wasn't seen for this long isn't held any more.
const REPEATS: Duration = Duration::from_millis(1500);

/// Whether a key counted as pressed was let go without the hooks seeing it (a
/// Windows prompt had the keyboard, or Windows dropped the hook for a while).
/// One like that would make half a shortcut out of nothing.
fn stale(k: &Key, held: &HashMap<Key, Action>, swallowed: &HashMap<Key, Instant>) -> bool {
    // (Ctrl, Shift, Alt and Win: held long while other keys come and go.)
    let modifier = matches!(k, Key::Kb(16..=18 | 91 | 92 | 160..=165));
    match swallowed.get(k) {
        Some(seen) => matches!(k, Key::Kb(_)) && !modifier && seen.elapsed() > REPEATS,
        None => !held.contains_key(k) && down_now(k) == Some(false),
    }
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

    /// The hooks were away for a while: keys let go of meanwhile come up now.
    /// One whose press was kept from the apps can't be asked about: it comes
    /// up too, and goes down again with its next repeat if it's still held.
    pub fn heal(&self) {
        let gone: Vec<Key> = {
            let mut st = self.state.lock().unwrap();
            st.tap_down = None;
            st.last_tap = None;
            let st = &*st;
            let kept = |k: &Key| st.swallowed.contains_key(k) || st.held_actions.contains_key(k);
            st.pressed.iter().filter(|k| matches!(k, Key::Kb(_)) && kept(k) || down_now(k) == Some(false)).cloned().collect()
        };
        for k in gone {
            self.on_input(k, false);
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
        if down && let Some(seen) = st.swallowed.get_mut(&key) {
            *seen = Instant::now();
            verdict = Verdict::Block;
        } else if !down && st.swallowed.remove(&key).is_some() {
            verdict = Verdict::Block;
        }
        let mut mask = false;
        let mut gone: Vec<Key> = Vec::new();
        for combo in &mut st.bindings.combos {
            let all = combo.keys.iter().all(|k| st.pressed.contains(k));
            if all && !combo.active {
                // Only the press of one of its own keys starts it. The keys
                // may be held from before the window (and with it the profile)
                // changed: another key, a click or a repeat isn't a new start.
                if !down || repeat || !combo.keys.contains(&key) {
                    continue;
                }
                let before = gone.len();
                gone.extend(combo.keys.iter().filter(|k| **k != key && stale(k, &st.held_actions, &st.swallowed)).cloned());
                if gone.len() > before {
                    continue;
                }
                combo.active = true;
                if !wheel {
                    verdict = Verdict::Block;
                    st.swallowed.insert(key.clone(), Instant::now());
                    // Win or Alt let go alone right after would open Start
                    // or an app's menu bar: a key nobody uses in between.
                    mask |= combo.keys.iter().any(|k| matches!(k, Key::Kb(0x5B | 0x5C | 0x12 | 0xA4 | 0xA5)));
                } else {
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
        if !gone.is_empty() {
            crate::log::info(&format!("{} counted as held but let go already", gone.len()));
            for k in gone {
                st.pressed.remove(&k);
                st.swallowed.remove(&k);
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
    st.bindings.toggles_off();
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

#[cfg(test)]
mod toggle_tests {
    use super::*;
    use crate::data::Step;
    use serde_json::json;

    const V_DOWN: Step = Step::Key { vk: 86, down: true };
    const V_UP: Step = Step::Key { vk: 86, down: false };

    /// What the macros did since the last look, once there's `n` of it.
    fn did(n: usize) -> Vec<Step> {
        let end = Instant::now() + Duration::from_secs(2);
        while macros::DONE.lock().unwrap().len() < n && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Nothing more comes after it.
        std::thread::sleep(Duration::from_millis(60));
        std::mem::take(&mut *macros::DONE.lock().unwrap())
    }

    fn click(key: &str) {
        let key = Key::Mouse(key.into());
        assert!(engine().on_input(key.clone(), true) == Verdict::Block);
        assert!(engine().on_input(key, false) == Verdict::Block);
    }

    /// One test for all of it: there's one engine.
    #[test]
    fn a_press_holds_the_key_and_the_next_lets_go() {
        let model = Model::from_doc(&json!({
            "Macros": [
                { "Name": "Mic", "Type": "Toggle", "OnPress": [], "OnStart": ["Keyboard; 86; Down;"], "OnStop": ["Keyboard; 86; Up;"] },
                { "Name": "Loop", "Type": "Toggle", "OnPress": ["Keyboard; 65; Down;", "Sleep; 5;", "Keyboard; 65; Up;", "Sleep; 5;"], "OnStop": ["Keyboard; 86; Up;"] }],
            "Profiles": [{ "Name": "Game", "DetectionMethod": "None", "Configurations": [
                { "Type": "KeysToMacro", "FromKeys": [{ "Device": "Mouse", "Key": "XButton1" }], "Macro": "Mic" },
                { "Type": "KeysToMacro", "FromKeys": [{ "Device": "Mouse", "Key": "XButton2" }], "Macro": "Loop" }] }]
        }));
        let game = model.profiles.first();
        let e = engine();
        e.activate(&model, None, game, true);
        for _ in 0..3 {
            click("XButton1");
            assert_eq!(did(1), [V_DOWN]);
            click("XButton1");
            assert_eq!(did(1), [V_UP]);
        }
        // Pausing lets go, and it's off after that.
        click("XButton1");
        assert_eq!(did(1), [V_DOWN]);
        e.set_paused(true);
        macros::settle();
        assert_eq!(did(1), [V_UP]);
        e.set_paused(false);
        click("XButton1");
        assert_eq!(did(1), [V_DOWN]);
        // So does leaving the game.
        e.activate(&model, None, None, true);
        assert_eq!(did(1), [V_UP]);
        e.activate(&model, None, game, true);
        // As fast as it gets: never twice down, never left down.
        for _ in 0..200 {
            click("XButton1");
        }
        let all = did(usize::MAX);
        assert!(all.chunks(2).all(|c| c == [V_DOWN, V_UP]), "{all:?}");
        // The repeated steps stop at the next press, and the last ones follow.
        click("XButton2");
        std::thread::sleep(Duration::from_millis(100));
        click("XButton2");
        let all = did(3);
        assert!(all.len() > 4 && all.len() % 2 == 1, "{all:?}");
        assert_eq!(all.iter().filter(|s| **s == V_UP).count(), 1);
        assert_eq!(all.last(), Some(&V_UP));
        e.activate(&model, None, None, true);
        shortcuts_start_with_their_own_keys();
    }

    /// Ctrl+` opens a window, so the profile changes while it's still held.
    fn shortcuts_start_with_their_own_keys() {
        let (ctrl, tick) = (Key::Kb(162), Key::Kb(192));
        let click = |e: &Engine| {
            assert!(e.on_input(Key::Mouse("LButton".into()), true) == Verdict::Pass);
            assert!(e.on_input(Key::Mouse("LButton".into()), false) == Verdict::Pass);
        };
        let model = Model::from_doc(&json!({
            "Macros": [{ "Name": "Open", "Type": "NoRepeat", "OnPress": ["Keyboard; 86; Down;"] }],
            "Profiles": [
                { "Name": "System", "DetectionMethod": "None", "Configurations": [{ "Type": "KeysToMacro", "FromKeys": [{ "Device": "Keyboard", "Key": "162" }, { "Device": "Keyboard", "Key": "192" }], "Macro": "Open" }] },
                { "Name": "Browser", "DetectionMethod": "None", "Configurations": [] }]
        }));
        let (system, browser) = (model.profiles.iter().find(|p| p.name == "System"), model.profiles.iter().find(|p| p.name == "Browser"));
        assert!(system.is_some() && browser.is_some());
        let e = engine();
        e.activate(&model, system, None, true);
        e.on_input(ctrl.clone(), true);
        assert!(e.on_input(tick.clone(), true) == Verdict::Block);
        assert_eq!(did(1), [V_DOWN]);
        // The window came to the front. The key still repeats, and the mouse is clicked.
        e.activate(&model, system, browser, true);
        assert!(e.on_input(tick.clone(), true) == Verdict::Block);
        click(e);
        e.activate(&model, system, None, true);
        click(e);
        assert_eq!(did(0), []);
        // Let go of and pressed again it works.
        e.on_input(tick.clone(), false);
        assert!(e.on_input(tick.clone(), true) == Verdict::Block);
        assert_eq!(did(1), [V_DOWN]);
        e.on_input(tick.clone(), false);
        e.on_input(ctrl.clone(), false);

        // Ctrl was let go of where the hooks don't see it: ` alone is `.
        e.on_input(ctrl.clone(), true);
        LET_GO.lock().unwrap().push(ctrl.clone());
        assert!(e.on_input(tick.clone(), true) == Verdict::Pass);
        assert!(e.on_input(tick.clone(), false) == Verdict::Pass);
        LET_GO.lock().unwrap().clear();
        // The same for `, which finished the shortcut: Ctrl alone is Ctrl.
        e.on_input(ctrl.clone(), true);
        e.on_input(tick.clone(), true);
        assert_eq!(did(1), [V_DOWN]);
        e.on_input(ctrl.clone(), false);
        *e.state.lock().unwrap().swallowed.get_mut(&tick).unwrap() -= REPEATS * 2;
        assert!(e.on_input(ctrl.clone(), true) == Verdict::Pass);
        assert_eq!(did(0), []);
        assert!(e.on_input(tick.clone(), true) == Verdict::Block);
        assert_eq!(did(1), [V_DOWN]);
        // The hooks were away: nothing's held after it.
        LET_GO.lock().unwrap().push(ctrl.clone());
        e.heal();
        LET_GO.lock().unwrap().clear();
        assert!(e.state.lock().unwrap().pressed.is_empty());
        assert_eq!(did(0), []);
        e.activate(&model, None, None, true);
    }
}
