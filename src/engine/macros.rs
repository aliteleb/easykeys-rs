//! Running macros. Each bound macro gets its own worker thread, so a long or
//! looping macro never delays key remaps or other macros.

use crate::data::{Key, Macro, MacroKind, Step};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};

/// The held Advanced macro with "pressed while holding" buttons, if any:
/// those buttons go to it instead of to apps or their own bindings.
static HOLD: Mutex<Option<(u64, HashSet<Key>, Sender<Key>)>> = Mutex::new(None);
/// Buttons whose press went to a held macro: their release is held back too.
static TAKEN: Mutex<Option<HashSet<Key>>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// Toggle macros that are on, or still running the steps that turn them off.
static ON: AtomicUsize = AtomicUsize::new(0);

/// Waits (not for long) until the macros that were turned off have let go of
/// what they held. InputForge is closing.
pub fn settle() {
    let end = Instant::now() + Duration::from_millis(500);
    while ON.load(Ordering::Relaxed) > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether a held macro takes this button change (it then runs its steps).
pub fn take_key(key: &Key, down: bool) -> bool {
    let mut taken = TAKEN.lock().unwrap();
    let taken = taken.get_or_insert_with(HashSet::new);
    if !down {
        return taken.remove(key);
    }
    let hold = HOLD.lock().unwrap();
    match hold.as_ref() {
        Some((_, keys, tx)) if keys.contains(key) => {
            let _ = tx.send(key.clone());
            if !key.is_wheel() {
                taken.insert(key.clone());
            }
            true
        }
        _ => false,
    }
}
use std::time::{Duration, Instant};

pub struct Runner {
    kind: MacroKind,
    held: Arc<AtomicBool>,
    /// Toggle macros: whether it's on.
    looping: Arc<AtomicBool>,
    tx: Sender<()>,
    id: u64,
    /// Buttons pressed while held, and where they go.
    hold: Option<(HashSet<Key>, Sender<Key>)>,
}

impl Runner {
    pub fn start(m: Macro) -> Arc<Runner> {
        let (tx, rx) = channel::<()>();
        let held = Arc::new(AtomicBool::new(false));
        let looping = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let hold = if m.kind == MacroKind::Advanced && !m.hold_keys.is_empty() {
            let (htx, hrx) = channel::<Key>();
            let holds = m.hold_keys.clone();
            let keys = holds.iter().map(|(k, _)| k.clone()).collect();
            let stop = stop.clone();
            let _ = std::thread::Builder::new().name(format!("macro {} holds", m.name)).spawn(move || {
                crate::priority::first();
                for key in hrx {
                    if let Some((_, steps)) = holds.iter().find(|(k, _)| *k == key) {
                        run(steps, &stop);
                    }
                }
            });
            Some((keys, htx))
        } else {
            None
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let runner = Arc::new(Runner { kind: m.kind, held: held.clone(), looping: looping.clone(), tx, id, hold });
        let name = format!("macro {}", m.name);
        let _ = std::thread::Builder::new().name(name).spawn(move || {
            crate::priority::first();
            while let Ok(()) = rx.recv() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                match m.kind {
                    MacroKind::NoRepeat | MacroKind::RepeatTimes => run(&m.on_press, &stop),
                    MacroKind::Repeat => {
                        while held.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                            run_loop_body(&m.on_press, &stop);
                        }
                    }
                    // The press that turned it off sends word too, and may
                    // have been seen already.
                    MacroKind::Toggle if !looping.load(Ordering::Relaxed) => {}
                    MacroKind::Toggle => {
                        ON.fetch_add(1, Ordering::Relaxed);
                        run(&m.on_press, &stop);
                        while looping.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                            if !m.while_holding.is_empty() {
                                run(&m.while_holding, &stop);
                            } else if rx.recv_timeout(Duration::from_secs(1)) == Err(RecvTimeoutError::Disconnected) {
                                break;
                            }
                        }
                        run(&m.on_release, &stop);
                        ON.fetch_sub(1, Ordering::Relaxed);
                    }
                    MacroKind::Advanced => {
                        run(&m.on_press, &stop);
                        while held.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                            run_loop_body(&m.while_holding, &stop);
                        }
                        run(&m.on_release, &stop);
                    }
                }
            }
        });
        runner
    }

    /// The trigger went down (`repeat`: keyboard auto-repeat) or up.
    pub fn trigger(&self, down: bool, repeat: bool) {
        if repeat {
            return;
        }
        self.held.store(down, Ordering::Relaxed);
        if let Some((keys, tx)) = &self.hold {
            let mut slot = HOLD.lock().unwrap();
            if down {
                *slot = Some((self.id, keys.clone(), tx.clone()));
            } else if slot.as_ref().is_some_and(|(id, _, _)| *id == self.id) {
                *slot = None;
            }
        }
        if !down {
            return;
        }
        if self.kind == MacroKind::Toggle {
            self.looping.fetch_xor(true, Ordering::Relaxed);
        }
        let _ = self.tx.send(());
    }

    /// Turns a Toggle macro off, as its second press does.
    pub fn off(&self) {
        if self.looping.swap(false, Ordering::Relaxed) {
            let _ = self.tx.send(());
        }
    }

    /// A one-shot press and release (mouse wheel notches).
    pub fn tap(&self) {
        self.trigger(true, false);
        if self.kind != MacroKind::Advanced {
            self.trigger(false, false);
        } else {
            // Let the press steps start before releasing.
            std::thread::sleep(Duration::from_millis(15));
            self.trigger(false, false);
        }
    }

}

/// A runner that is no longer bound (profile change, reload) winds down the
/// way a release would: loops end, and Advanced and Toggle macros still run
/// their last steps, so nothing it pressed stays held. Its thread ends once the
/// work already queued is done.
impl Drop for Runner {
    fn drop(&mut self) {
        self.held.store(false, Ordering::Relaxed);
        self.looping.store(false, Ordering::Relaxed);
        let mut slot = HOLD.lock().unwrap();
        if slot.as_ref().is_some_and(|(id, _, _)| *id == self.id) {
            *slot = None;
        }
    }
}

/// A loop body that might be empty: avoid spinning the CPU.
fn run_loop_body(steps: &[Step], stop: &AtomicBool) {
    if steps.is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    } else {
        run(steps, stop);
    }
}

pub fn run(steps: &[Step], stop: &AtomicBool) {
    for step in steps {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Step::OnlyIn(apps) = step {
            let front = super::foreground::front_path().to_lowercase();
            let name = front.rsplit(['\\', '/']).next().unwrap_or("");
            if !apps.iter().any(|a| a == name) {
                return;
            }
            continue;
        }
        perform(step, stop);
    }
}

/// A number from `min` to `max`, different each time.
fn between(min: u64, max: u64) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(Instant::now().elapsed().as_nanos() ^ std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    min + h.finish() % (max - min + 1)
}

/// What the tests' macros did, instead of doing it.
#[cfg(test)]
pub static DONE: Mutex<Vec<Step>> = Mutex::new(Vec::new());

fn perform(step: &Step, stop: &AtomicBool) {
    #[cfg(test)]
    if !matches!(step, Step::Sleep(_) | Step::SleepBetween(..)) {
        DONE.lock().unwrap().push(step.clone());
        return;
    }
    match step {
        Step::SleepBetween(min, max) => sleep_unless_stopped(between(*min, *max), stop),
        Step::OnlyIn(_) => {}
        Step::Key { vk, down } => super::input::key(*vk, *down),
        Step::Mouse { button, down } => {
            super::input::mouse_button(button, *down);
        }
        Step::Move { relative, x, y } => super::input::move_mouse(*relative, *x, *y),
        Step::Sleep(ms) => sleep_unless_stopped(*ms, stop),
        Step::LaunchApp { path, args } => launch(path, args),
        Step::PickColor => crate::picker::open(),
        Step::Tool(name, arg) => crate::tools::run(name, arg),
        Step::MuteMic => {
            let muted = crate::mic::toggle_mute();
            crate::events::emit(crate::events::Event::MicMuted(muted));
        }
    }
}

fn sleep_unless_stopped(ms: u64, stop: &AtomicBool) {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        let now = Instant::now();
        if now >= end || stop.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep((end - now).min(Duration::from_millis(50)));
    }
}

pub fn launch(path: &str, args: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR};
    let file = HSTRING::from(path);
    let params = HSTRING::from(args);
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &file, if args.is_empty() { PCWSTR::null() } else { PCWSTR(params.as_ptr()) }, PCWSTR::null(), SW_SHOWNORMAL);
    }
}
