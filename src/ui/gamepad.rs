//! The Gamepad page: shows the controller live, saves what its buttons do
//! and how its sticks behave (Settings › Gamepad), and turns the virtual
//! controller and the hiding of the real one on and off, and installs
//! their drivers. The work is in src/gamepad.

use super::{Api, Ui, with};
use crate::gamepad::drivers::{self, Done, Which};
use crate::gamepad::hidhide::State;
use crate::gamepad::{self, BUTTONS, DEADZONES};
use crate::i18n::tr;
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    /// Refreshes the live parts while the page is open.
    static TICK: slint::Timer = slint::Timer::default();
    static LAST: RefCell<Option<gamepad::Live>> = const { RefCell::new(None) };
    static HELD: Rc<VecModel<bool>> = Rc::new(VecModel::from(vec![false; BUTTONS.len()]));
    /// Waiting for a controller button to do button `.0`'s job; `.1` what
    /// was already held when asked (it has to be let go and pressed again).
    static LISTEN: RefCell<Option<(usize, u32)>> = const { RefCell::new(None) };
}

/// Controller button `from` does `job`'s job now. The button that did it
/// takes `from`'s old job, so every job stays on some button.
/// `from` "": no button does `job`.
fn assign(job: usize, from: &str) {
    let Some((job, _)) = BUTTONS.get(job) else { return };
    let (job, from) = (job.to_string(), from.to_string());
    save(move |g| {
        let c = gamepad::Config::from_settings(g);
        let mut map: std::collections::HashMap<String, String> = BUTTONS.iter().map(|(n, _)| (n.to_string(), c.target(n).to_string())).collect();
        if from.is_empty() {
            for t in map.values_mut().filter(|t| **t == job) {
                t.clear();
            }
        } else {
            let old = map.get(&from).cloned().unwrap_or_default();
            if old != job {
                for (k, t) in map.iter_mut() {
                    if *t == job && *k != from {
                        *t = old.clone();
                    }
                }
                map.insert(from, job);
            }
        }
        let out: serde_json::Map<String, serde_json::Value> = map.into_iter().filter(|(k, t)| k != t).map(|(k, t)| (k, json!(t))).collect();
        g["Map"] = serde_json::Value::Object(out);
    });
}

fn stop_listening(u: &mut Ui) {
    LISTEN.with(|l| *l.borrow_mut() = None);
    u.st().set_gp_listen(-1);
}

pub fn wire(api: &Api) {
    api.on_gp_set(|key, v| {
        let (key, value) = match key.as_str() {
            "virtual" => ("Virtual", json!(v != 0)),
            "hide" => ("Hide", json!(v != 0)),
            "swap" => ("SwapSticks", json!(v != 0)),
            "invert-ly" => ("InvertLY", json!(v != 0)),
            "invert-ry" => ("InvertRY", json!(v != 0)),
            "deadzone" => ("Deadzone", json!(DEADZONES[(v.max(0) as usize).min(DEADZONES.len() - 1)])),
            // -1: the controller's own colour.
            "light" => ("Light", if v < 0 { serde_json::Value::Null } else { json!(v.min(gamepad::LIGHTS.len() as i32 - 1)) }),
            "light-level" => ("LightLevel", json!(gamepad::LIGHT_LEVELS[(v.max(0) as usize).min(gamepad::LIGHT_LEVELS.len() - 1)])),
            _ => return,
        };
        // Steam opened the real controller before it was hidden and keeps it until it restarts.
        if key == "Hide" && v != 0 && steam_running() {
            with(|u| u.toast(&tr("Hidden. Steam is open: close it fully (right-click its icon by the clock › Exit) and open it again, so it uses the virtual controller."), 1));
        }
        save(move |g| {
            g[key] = value;
            // Hidden with no virtual controller in its place, games would see none.
            if key == "Virtual" && v == 0 {
                g["Hide"] = json!(false);
            }
        });
    });
    api.on_gp_listen(|i| {
        with(move |u| {
            if i < 0 || i as usize >= BUTTONS.len() {
                stop_listening(u);
                return;
            }
            LISTEN.with(|l| *l.borrow_mut() = Some((i as usize, gamepad::live().mask)));
            u.st().set_gp_listen(i);
        })
    });
    api.on_gp_assign(|job, from| {
        let from = from.to_string();
        with(move |u| stop_listening(u));
        assign(job.max(0) as usize, &from);
    });
    api.on_gp_reset(|| save(|g| g["Map"] = json!({})));
    api.on_gp_get(|what| with(move |u| install(u, what.as_str())));
}

/// Changes Settings › Gamepad, then the reader and the page follow.
fn save(f: impl FnOnce(&mut serde_json::Value) + 'static) {
    let _ = crate::api::edit(move |doc| {
        let g = &mut doc["Settings"]["Gamepad"];
        if !g.is_object() {
            *g = json!({});
        }
        f(g);
        Ok(())
    });
    gamepad::load_settings();
    with(render);
}

/// Sets up a driver: "vigem" (the virtual controller) or "hidhide" (hiding
/// the real one). Downloads and installs it; Windows asks for permission.
fn install(u: &mut Ui, what: &str) {
    if !u.st().get_gp_busy().is_empty() {
        return;
    }
    let fix = what == "hidhide-fix";
    let which = if what.starts_with("hidhide") { Which::Hide } else { Which::Bus };
    u.st().set_gp_busy(if fix { "hidhide".into() } else { what.into() });
    super::spawn(
        move || if fix { drivers::fix_hide() } else { drivers::install(which) },
        move |u, r| {
            u.st().set_gp_busy("".into());
            check_drivers(u);
            match r {
                Ok(Done::Ready) => {
                    // Controllers plugged in before it ran aren't covered yet.
                    u.toast(&tr(if fix { "The driver runs now. Unplug the controller and plug it in again." } else { "Ready" }), 1);
                    // Turn on what it's for.
                    save(move |g| {
                        g["Virtual"] = json!(true);
                        if which == Which::Hide {
                            g["Hide"] = json!(true);
                        }
                    });
                }
                Ok(Done::Restart) if fix => u.toast(&tr("The driver runs now. Unplug the controller and plug it in again."), 1),
                Ok(Done::Restart) => u.toast(&tr("Installed. Restart Windows to finish."), 1),
                Err(e) => u.toast(&e, 2),
            }
        },
    );
}

/// Whether the two drivers are there.
fn check_drivers(u: &mut Ui) {
    let s = u.st();
    let st = gamepad::hidhide::state();
    s.set_gp_hidhide(match st {
        State::Missing => 0,
        State::NeedsRestart => 1,
        State::Ready => 2,
        State::Broken => 3,
    });
    if st == State::Broken {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| crate::log::warn(&format!("hiding driver not working: {}", gamepad::hidhide::diagnose())));
    }
    s.set_gp_bus(if gamepad::bus_ready() { 1 } else { 0 });
}

pub fn open(u: &mut Ui) {
    LAST.with(|l| *l.borrow_mut() = None);
    stop_listening(u);
    check_drivers(u);
    render(u);
    live(u);
    // `--shot gamepad <png> [ar] listen`: with the question up.
    // `--shot gamepad <png> [ar] ps`: how a PlayStation controller looks.
    if u.arg == "ps" {
        u.st().set_gp_ps(true);
        u.st().set_gp_connected(true);
        u.st().set_gp_model("DualSense".into());
    }
    if u.arg == "listen" {
        LISTEN.with(|l| *l.borrow_mut() = Some((0, u32::MAX)));
        u.st().set_gp_listen(0);
    }
    TICK.with(|t| {
        t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(33), || {
            with(|u| {
                if u.page == "gamepad" && u.win.window().is_visible() {
                    live(u);
                } else {
                    TICK.with(|t| t.stop());
                }
            })
        })
    });
}

/// The saved settings: what each button does, the sticks.
pub fn render(u: &mut Ui) {
    let c = gamepad::config();
    let s = u.st();
    // Which controller buttons do each job now.
    let mut sources = Vec::new();
    let mut moved = Vec::new();
    for (job, _) in BUTTONS {
        let from: Vec<&str> = BUTTONS.iter().map(|(n, _)| *n).filter(|n| c.target(n) == job).collect();
        moved.push(from != [job]);
        sources.push(SharedString::from(from.iter().map(|n| super::keys::pad_name(n, true)).collect::<Vec<_>>().join(" + ")));
    }
    s.set_gp_sources(ModelRc::new(VecModel::from(sources)));
    s.set_gp_moved(ModelRc::new(VecModel::from(moved)));
    // The buttons to pick from (the touchpad only on a PlayStation controller).
    let ps = gamepad::live().playstation;
    let shown = || BUTTONS.iter().filter(move |(n, _)| ps || *n != "Touch");
    s.set_gp_names(ModelRc::new(VecModel::from(shown().map(|(n, _)| SharedString::from(*n)).collect::<Vec<_>>())));
    s.set_gp_labels(ModelRc::new(VecModel::from(shown().map(|(n, _)| super::keys::pad_name(n, true).into()).collect::<Vec<SharedString>>())));
    s.set_gp_full(ModelRc::new(VecModel::from(BUTTONS.iter().map(|(n, _)| super::keys::pad_name(n, false).into()).collect::<Vec<SharedString>>())));
    s.set_gp_changes(BUTTONS.iter().filter(|(n, _)| c.target(n) != *n).count() as i32);
    s.set_gp_virtual(c.virtual_pad);
    s.set_gp_hide(c.hide);
    s.set_gp_swap(c.swap_sticks);
    s.set_gp_inv_ly(c.invert_ly);
    s.set_gp_inv_ry(c.invert_ry);
    let dz = (c.deadzone * 100.0).round() as i64;
    s.set_gp_dz(DEADZONES.iter().position(|d| *d == dz).unwrap_or(0) as i32);
    s.set_gp_held(HELD.with(|h| ModelRc::from(h.clone())));
    s.set_gp_light(c.light_pick.map_or(-1, |i| i as i32));
    s.set_gp_light_level(gamepad::LIGHT_LEVELS.iter().position(|l| *l == c.light_level).unwrap_or(gamepad::LIGHT_LEVELS.len() - 1) as i32);
}

/// The controller now: what's held, the sticks, the triggers.
fn live(u: &mut Ui) {
    let l = gamepad::live();
    // Waiting for a button: the first one pressed now (not held from before) does the job.
    let heard = LISTEN.with(|w| {
        let mut w = w.borrow_mut();
        let (job, before) = (*w)?;
        let fresh = l.mask & !before;
        *w = Some((job, before & l.mask));
        let (name, _) = BUTTONS.iter().find(|(_, b)| fresh & b != 0)?;
        Some((job, name.to_string()))
    });
    if let Some((job, from)) = heard {
        stop_listening(u);
        let text = crate::trf!("{} now does the job of {}", super::keys::pad_name(&from, false), super::keys::pad_name(BUTTONS[job].0, false));
        u.toast(&text, 1);
        assign(job, &from);
    }
    let same = LAST.with(|p| {
        p.borrow().as_ref().is_some_and(|o| {
            o.connected == l.connected && o.model == l.model && o.mask == l.mask && o.lt == l.lt && o.rt == l.rt && o.lx == l.lx && o.ly == l.ly && o.rx == l.rx && o.ry == l.ry && o.battery == l.battery && o.virtual_on == l.virtual_on && o.problem == l.problem && o.bus == l.bus && o.replug == l.replug
        })
    });
    if same {
        return;
    }
    // Another kind of controller: the names change.
    let kind_changed = LAST.with(|p| p.borrow().as_ref().is_none_or(|o| o.playstation != l.playstation));
    let s = u.st();
    s.set_gp_connected(l.connected);
    s.set_gp_ps(l.playstation);
    s.set_gp_model(match l.model.as_str() {
        "Xbox controller" => tr("Xbox controller"),
        "PS4 controller" => tr("PS4 controller"),
        m => m.to_string(),
    }
    .into());
    s.set_gp_virtual_on(l.virtual_on);
    s.set_gp_replug(l.replug);
    if l.bus != 0 {
        s.set_gp_bus(1);
    }
    s.set_gp_problem(match l.problem.strip_prefix("Hiding: ") {
        Some(e) => crate::trf!("Hiding the controller didn't work: {}", e),
        None => l.problem.clone(),
    }
    .into());
    s.set_gp_battery_text(
        match l.battery {
            4 => tr("Wired"),
            0 => tr("Battery empty"),
            1 => tr("Battery low"),
            2 => tr("Battery half full"),
            3 => tr("Battery full"),
            _ => tr("Connected"),
        }
        .into(),
    );
    HELD.with(|h| {
        for (i, (_, b)) in BUTTONS.iter().enumerate() {
            let on = l.mask & b != 0;
            if h.row_data(i) != Some(on) {
                h.set_row_data(i, on);
            }
        }
    });
    let f = |v: i16| (v as f32 / 32767.0).clamp(-1.0, 1.0);
    s.set_gp_lt(l.lt as f32 / 255.0);
    s.set_gp_rt(l.rt as f32 / 255.0);
    s.set_gp_lx(f(l.lx));
    s.set_gp_ly(f(l.ly));
    s.set_gp_rx(f(l.rx));
    s.set_gp_ry(f(l.ry));
    LAST.with(|p| *p.borrow_mut() = Some(l));
    if kind_changed {
        render(u);
    }
}

/// Steam is running (it reads controllers on its own).
fn steam_running() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::EnumProcesses;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let mut pids = vec![0u32; 4096];
    let mut got = 0u32;
    if unsafe { EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut got) }.is_err() {
        return false;
    }
    pids.truncate(got as usize / 4);
    pids.into_iter().any(|pid| unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok && String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase().ends_with("\\steam.exe")
    })
}
