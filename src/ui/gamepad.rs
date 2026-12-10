//! The Gamepad page: shows the controller live, saves what its buttons do
//! and how its sticks behave (Settings › Gamepad), and turns the virtual
//! controller and the hiding of the real one on and off, and installs
//! their drivers. The work is in src/gamepad.

use super::{Api, GpSetup, ProfileRow, Ui, with};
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
    /// The setup shown and changed: a profile's own, or Global's ("").
    static SEL: RefCell<String> = const { RefCell::new(String::new()) };
}

fn sel() -> String {
    SEL.with(|s| s.borrow().clone())
}

/// Shows the setup of `profile` ("" Global) on the Gamepad page; with
/// `make`, gives the profile a setup of its own first (from scratch) if it
/// has none.
pub fn show_setup(u: &mut Ui, profile: &str, make: bool) {
    if make && !profile.is_empty() && gamepad::setup_of(profile).is_none() {
        make_setup(profile, false);
    }
    SEL.with(|s| *s.borrow_mut() = profile.to_string());
    if u.page == "gamepad" {
        stop_listening(u);
        render(u);
    } else if in_profile(u) && u.arg == profile {
        stop_listening(u);
        render_profile(u);
    } else {
        u.go("gamepad", "");
    }
}

/// The profile page is open on its Gamepad tab.
fn in_profile(u: &Ui) -> bool {
    u.page == "profile" && u.st().get_pe_tab() == 1 && !u.st().get_pe_system()
}

/// The page shows the controller: the Gamepad page, or a profile's Gamepad tab.
fn showing(u: &Ui) -> bool {
    u.page == "gamepad" || in_profile(u)
}

/// A profile's Gamepad tab: its own setup (or Global's, before it has one),
/// and the controller live while the tab is open.
pub fn render_profile(u: &mut Ui) {
    if !in_profile(u) {
        return;
    }
    SEL.with(|s| *s.borrow_mut() = u.arg.clone());
    check_drivers(u);
    render(u);
    if !TICK.with(|t| t.running()) {
        LAST.with(|l| *l.borrow_mut() = None);
        live(u);
        start_tick();
    }
}

/// Gives a profile a gamepad setup of its own: from scratch, or a copy of Global's layout.
fn make_setup(profile: &str, copy: bool) {
    let g = gamepad::setup_of("").unwrap_or_default();
    let mut v = json!({});
    if copy {
        for k in LAYOUT {
            if !g[k].is_null() {
                v[k] = g[k].clone();
            }
        }
    }
    let name = profile.to_string();
    let _ = crate::api::edit(move |doc| {
        let p = doc["Profiles"].as_array_mut().and_then(|a| a.iter_mut().find(|p| p["Name"].as_str() == Some(&name))).ok_or_else(|| tr("No such profile."))?;
        p["Gamepad"] = v;
        Ok(())
    });
}

/// The parts of a setup a profile has its own of. The rest (the virtual
/// controller, hiding, the light bar) is the controller's and stays in Global.
const LAYOUT: [&str; 5] = ["Map", "SwapSticks", "InvertLY", "InvertRY", "Deadzone"];

/// Controller button `from` does `job`'s job now (what games get when it's
/// pressed). The button that did it takes `from`'s old job, so every job
/// stays on some button. `job` "": `from` does nothing.
fn assign(from: usize, job: &str) {
    let Some((from, _)) = BUTTONS.get(from) else { return };
    let (job, from) = (job.to_string(), from.to_string());
    save(move |g| {
        let c = gamepad::Config::from_settings(g);
        let mut map: std::collections::HashMap<String, String> = BUTTONS.iter().map(|(n, _)| (n.to_string(), c.target(n).to_string())).collect();
        if job.is_empty() {
            map.insert(from, String::new());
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
    api.on_gp_pick(|name| with(move |u| show_setup(u, name.as_str(), false)));
    api.on_gp_make(|name, copy| {
        let name = name.to_string();
        with(move |u| {
            u.set_modal("");
            if gamepad::setup_of(&name).is_none() {
                make_setup(&name, copy);
            }
            show_setup(u, &name, false);
        })
    });
    api.on_gp_copy_global(|| {
        let name = sel();
        if name.is_empty() {
            return;
        }
        make_setup(&name, true);
        with(|u| {
            render(u);
            u.toast(&tr("Copied Global's setup"), 1);
        });
    });
    api.on_gp_drop(|| {
        let name = sel();
        if name.is_empty() {
            return;
        }
        with(move |u| {
            u.ask(&crate::trf!("Remove the gamepad setup of {}? It will use Global again.", name), &tr("Remove"), move |u| {
                let n = name.clone();
                let _ = crate::api::edit(move |doc| {
                    if let Some(p) = doc["Profiles"].as_array_mut().and_then(|a| a.iter_mut().find(|p| p["Name"].as_str() == Some(&n))) {
                        if let Some(o) = p.as_object_mut() {
                            o.remove("Gamepad");
                        }
                    }
                    Ok(())
                });
                if in_profile(u) { render_profile(u) } else { show_setup(u, "", false) }
            });
        })
    });
    api.on_gp_add_open(|on| with(move |u| u.set_modal(if on { "gp-add" } else { "" })));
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
        let apply = move |g: &mut serde_json::Value| {
            g[key] = value;
            // Hidden with no virtual controller in its place, games would see none.
            if key == "Virtual" && v == 0 {
                g["Hide"] = json!(false);
            }
        };
        if LAYOUT.contains(&key) { save(apply) } else { save_global(apply) }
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
    api.on_gp_assign(|from, job| {
        let job = job.to_string();
        with(move |u| stop_listening(u));
        assign(from.max(0) as usize, &job);
    });
    api.on_gp_reset(|| save(|g| g["Map"] = json!({})));
    api.on_gp_get(|what| with(move |u| install(u, what.as_str())));
}

/// Changes the setup shown (a profile's own, or Global's), then the reader
/// and the page follow.
fn save(f: impl FnOnce(&mut serde_json::Value) + 'static) {
    let name = sel();
    if name.is_empty() {
        return save_global(f);
    }
    let _ = crate::api::edit(move |doc| {
        let p = doc["Profiles"].as_array_mut().and_then(|a| a.iter_mut().find(|p| p["Name"].as_str() == Some(&name))).ok_or_else(|| tr("No such profile."))?;
        if !p["Gamepad"].is_object() {
            p["Gamepad"] = json!({});
        }
        f(&mut p["Gamepad"]);
        Ok(())
    });
    with(render);
}

/// Changes Settings › Gamepad: Global's setup and the controller's own settings.
fn save_global(f: impl FnOnce(&mut serde_json::Value) + 'static) {
    let _ = crate::api::edit(move |doc| {
        let g = &mut doc["Settings"]["Gamepad"];
        if !g.is_object() {
            *g = json!({});
        }
        f(g);
        Ok(())
    });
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
                    save_global(move |g| {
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
    // `--shot gamepad <png> [ar] setup:<profile>`: that profile's setup.
    if let Some(name) = u.arg.strip_prefix("setup:") {
        SEL.with(|s| *s.borrow_mut() = name.to_string());
        render(u);
    }
    if u.arg == "listen" {
        LISTEN.with(|l| *l.borrow_mut() = Some((0, u32::MAX)));
        u.st().set_gp_listen(0);
    }
    start_tick();
}

/// Follows the controller while it's on screen.
fn start_tick() {
    TICK.with(|t| {
        t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(33), || {
            with(|u| {
                if showing(u) && u.win.window().is_visible() {
                    live(u);
                } else {
                    stop_listening(u);
                    TICK.with(|t| t.stop());
                }
            })
        })
    });
}

/// The saved settings: what each button does, the sticks.
pub fn render(u: &mut Ui) {
    // A profile that's gone, or lost its setup: back to Global.
    let mut name = sel();
    let layout = match gamepad::setup_of(&name) {
        Some(v) => v,
        None => {
            name.clear();
            SEL.with(|s| s.borrow_mut().clear());
            gamepad::setup_of("").unwrap_or_default()
        }
    };
    let global = gamepad::setup_of("").unwrap_or_default();
    let mut c = gamepad::Config::from_settings(&global);
    let l = gamepad::Config::from_settings(&layout);
    (c.map, c.swap_sticks, c.invert_ly, c.invert_ry, c.deadzone) = (l.map, l.swap_sticks, l.invert_ly, l.invert_ry, l.deadzone);
    setups(u, &name);
    let s = u.st();
    // What games get from each controller button now ("" nothing).
    let mut targets = Vec::new();
    let mut moved = Vec::new();
    for (n, _) in BUTTONS {
        let t = c.target(n);
        moved.push(t != n);
        targets.push(SharedString::from(if t.is_empty() { String::new() } else { super::keys::pad_name(t, true) }));
    }
    s.set_gp_targets(ModelRc::new(VecModel::from(targets)));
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

/// The setup cards (Global, then the profiles with their own), the one
/// shown, and the profiles that could get one.
fn setups(u: &mut Ui, name: &str) {
    let on = gamepad::setup_on();
    let own = gamepad::profiles_with_setups();
    let profiles = u.profiles();
    let mut cards = vec![GpSetup { name: "".into(), live: on.is_empty(), ..Default::default() }];
    for n in &own {
        let Some(p) = profiles.iter().find(|p| p["Name"].as_str() == Some(n)) else { continue };
        let row = u.profile_row(p);
        cards.push(GpSetup { name: n.as_str().into(), live: *n == on, row });
    }
    let free: Vec<ProfileRow> = profiles
        .iter()
        .filter(|p| p["Name"] != "System" && !p["Gamepad"].is_object())
        .collect::<Vec<_>>()
        .into_iter()
        .map(|p| u.profile_row(p))
        .collect();
    let s = u.st();
    s.set_gp_setups(ModelRc::new(VecModel::from(cards)));
    s.set_gp_free(ModelRc::new(VecModel::from(free)));
    s.set_gp_setup(name.into());
    s.set_gp_setup_live(if name.is_empty() { on.is_empty() } else { on == name });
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
        let text = crate::trf!("{} now does the job of {}", super::keys::pad_name(BUTTONS[job].0, false), super::keys::pad_name(&from, false));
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
