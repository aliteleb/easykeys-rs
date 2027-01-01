#![windows_subsystem = "windows"]
//! InputForge: keyboard and mouse remapping, macros and per-app profiles.

mod api;
mod app;
mod backup;
mod board;
mod data;
mod engine;
mod events;
mod gamepad;
mod hardware;
mod i18n;
mod library;
mod locks;
mod log;
mod mic;
mod mixer;
mod monitor;
mod notify;
mod overlay;
mod picker;
mod priority;
mod ram;
mod recorder;
mod tools;
mod snip;
mod clips;
mod setup;
mod single_instance;
mod startup;
mod sysinfo;
mod ui;
mod update;

/// Ends InputForge at once: what it has to write is written before this.
pub fn end() -> ! {
    log::flush();
    // Not through `exit`: Windows ends the other threads first and then lets
    // go of the windows, and a graphics driver (AMD's OpenGL) waits for ever
    // for a thread of its own that's gone, on a full core. (A development
    // build's thread that watches its pages can't be waited for either.)
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);

    // `--fix-hidhide`: as administrator, start the hiding driver (drivers.rs).
    if has("--fix-hidhide") {
        std::process::exit(gamepad::hidhide::fix() as i32);
    }

    // "InputForge Setup.exe", `--setup` or `--remove`: install or remove.
    if let Some(mode) = setup::mode(&args) {
        setup::run(mode);
        return;
    }

    // `--fake-pad [seconds]`: a controller that plays by itself (ViGEm), for
    // trying the Gamepad page without a real one.
    if let Some(i) = args.iter().position(|a| a == "--fake-pad") {
        gamepad::fake_pad(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(60));
        return;
    }

    // `--pad-run [seconds]`: only the gamepad part, with the saved settings
    // (diagnostics: the virtual controller without the window).
    if let Some(i) = args.iter().position(|a| a == "--pad-run") {
        app::init(data::Store::load(&data::data_path()));
        gamepad::load_settings();
        gamepad::start();
        std::thread::sleep(std::time::Duration::from_secs(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(10)));
        return;
    }

    // `--pad-probe [seconds]`: print what every XInput slot holds (diagnostics).
    if let Some(i) = args.iter().position(|a| a == "--pad-probe") {
        gamepad::probe(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(5));
        return;
    }

    // `--games`: find the installed games and print them (diagnostics).
    if has("--games") {
        library::print_scan();
        return;
    }

    // `--backup <file>` / `--restore <file>`: a full backup, or putting one in
    // place, without the window (diagnostics; point LOCALAPPDATA at a copy).
    if let Some(i) = args.iter().position(|a| a == "--backup") {
        app::init(data::Store::load(&data::data_path()));
        match backup::export(std::path::Path::new(args.get(i + 1).map_or("backup.zip", |s| s.as_str())), backup::Parts { profiles: true, library: true, boards: true, clipboard: has("--clips") }) {
            Ok(v) => println!("{v}"),
            Err(e) => println!("failed: {e}"),
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--restore") {
        let p = std::path::PathBuf::from(args.get(i + 1).map_or("backup.zip", |s| s.as_str()));
        match backup::stage(&p) {
            Ok(()) => {
                backup::apply_pending();
                println!("restored");
            }
            Err(e) => println!("failed: {e}"),
        }
        return;
    }

    // `--game-art`: fetch the games' pictures and descriptions now (diagnostics).
    if has("--game-art") {
        library::print_art();
        return;
    }

    // `--fake-games [n]`: time the library with n made-up games (diagnostics).
    if let Some(i) = args.iter().position(|a| a == "--fake-games") {
        library::bench(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(2000));
        return;
    }

    // `--add-game <exe>`: add a game by hand (diagnostics, until the page has a button).
    if let Some(i) = args.iter().position(|a| a == "--add-game") {
        match library::add_file(args.get(i + 1).map(String::as_str).unwrap_or("")) {
            Ok(id) => println!("added {id}: {:?}", library::get(&id).map(|g| g.name)),
            Err(e) => println!("can't add: {e}"),
        }
        return;
    }

    // `--play <id or name>`: start a game and wait until it closes (diagnostics).
    if let Some(i) = args.iter().position(|a| a == "--play") {
        let want = args.get(i + 1).cloned().unwrap_or_default().to_lowercase();
        let all = library::games();
        let Some(g) = all.iter().find(|g| g.id == want).or_else(|| all.iter().find(|g| g.sort.contains(&want))) else {
            println!("no game matches {want:?}");
            return;
        };
        let before = (g.plays, g.playtime);
        match library::play_and_wait(&g.id, true) {
            Ok(()) => {
                let after = library::get(&g.id).map(|g| (g.plays, g.playtime)).unwrap_or(before);
                println!("{}: plays {} -> {}, play time {} s -> {} s", g.name, before.0, after.0, before.1, after.1);
            }
            Err(e) => println!("can't start: {e}"),
        }
        return;
    }

    // `--hid`: list HID collections (diagnostics).
    // Beside a running InputForge that plays apps itself: puts their volumes
    // back if it crashes (src/mixer/mod.rs).
    if let Some(pid) = args.iter().position(|a| a == "--sound-guard").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()) {
        mixer::stand_guard(pid);
        return;
    }

    if has("--hid") {
        for i in hardware::hid::list() {
            println!("{:04X}:{:04X} page {:04X} usage {:04X} in {} out {} feat {}  {}", i.vid, i.pid, i.usage_page, i.usage, i.input_len, i.output_len, i.feature_len, hardware::hid::product(&i.path));
        }
        return;
    }

    // `--decrypt <file>`: print a data.db as plain JSON (diagnostics).
    if let Some(i) = args.iter().position(|a| a == "--decrypt") {
        let path = args.get(i + 1).map(std::path::PathBuf::from).unwrap_or_else(data::data_path);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        match data::crypto::open_text(&text) {
            Ok(plain) => println!("{plain}"),
            Err(e) => println!("cannot read {}: {e}", path.display()),
        }
        return;
    }

    // `--check-data <file>`: read a data.db and print what it holds (diagnostics).
    if let Some(i) = args.iter().position(|a| a == "--check-data") {
        let path = args.get(i + 1).map(std::path::PathBuf::from).unwrap_or_else(data::data_path);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        match data::crypto::open_text(&text) {
            Ok(plain) => {
                let doc: serde_json::Value = serde_json::from_str(&plain).unwrap_or_default();
                let model = data::Model::from_doc(&doc);
                println!("profiles: {}", model.profiles.len());
                for p in &model.profiles {
                    println!("  {} ({:?}) bindings={}", p.name, p.detection, p.configs.len());
                    if has("--verbose") {
                        for c in &p.configs {
                            println!("      {c:?}");
                        }
                    }
                }
                println!("macros: {}", model.macros.len());
                for m in &model.macros {
                    println!("  {} {:?} press={} hold={} release={}", m.name, m.kind, m.on_press.len(), m.while_holding.len(), m.on_release.len());
                    if has("--verbose") {
                        println!("      press: {:?}\n      hold: {:?}\n      release: {:?}", m.on_press, m.while_holding, m.on_release);
                    }
                }
            }
            Err(e) => println!("cannot read {}: {e}", path.display()),
        }
        return;
    }

    // `--import-ditto`: bring in Ditto's history (with InputForge closed; the
    // button in Tools > Clipboard does the same while it runs).
    if has("--import-ditto") {
        app::init(data::Store::load(&data::data_path()));
        let Some(found) = clips::ditto::find() else {
            println!("Ditto's history wasn't found");
            return;
        };
        println!("reading {}", found.db.display());
        match clips::ditto::import(&found, clips::keep_days()) {
            Ok(d) => {
                let mut store = app::app().store.lock().unwrap();
                store.set_setting("ClipKeepDays", serde_json::json!(d.days));
                store.save();
                println!("added {}, already here {}, new groups {}, kept for {} days (0: for good)", d.added, d.had, d.groups, d.days);
            }
            Err(e) => println!("failed: {e}"),
        }
        return;
    }

    // `--shot <page> <out.png> [ar] [arg]`: draw one page to a PNG and quit
    // (development: checking layouts without clicking through the app).
    if let Some(i) = args.iter().position(|a| a == "--shot") {
        let get = |n: usize| args.get(i + n).cloned().unwrap_or_default();
        app::init(data::Store::load(&data::data_path()));
        if get(1) == "gamepad" || get(1) == "profile" {
            gamepad::load_settings();
            gamepad::start();
        }
        // INPUTFORGE_START=hook,fg,settings,library,gamepad: also what the
        // real app starts (timing a page with them running).
        let start = std::env::var("INPUTFORGE_START").unwrap_or_default();
        let on = |k: &str| start.split(',').any(|s| s == k || s == "all");
        if on("hook") {
            engine::hook::start();
        }
        if on("fg") {
            engine::foreground::start(|w| app::app().on_window(w));
        }
        if on("settings") {
            apply_startup_settings();
        }
        if on("library") {
            library::start();
        }
        if on("gamepad") {
            gamepad::load_settings();
            gamepad::start();
        }
        ui::shot(&get(1), &get(4), &get(2), get(3) == "ar");
        return;
    }

    // Started again after restoring a backup: once the old copy has closed,
    // the backup goes in place before anything is read.
    if let Some(pid) = args.iter().position(|a| a == "--wait-pid").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()) {
        backup::wait_for(pid);
    }
    backup::apply_pending();

    // Development: INPUTFORGE_SECOND runs beside another copy (to compare two builds).
    let second = cfg!(debug_assertions) && std::env::var_os("INPUTFORGE_SECOND").is_some();
    // A board opened from its folder.
    let board = args.iter().map(std::path::PathBuf::from).find(|p| board::store::is_board_file(p)).map(|p| std::path::absolute(&p).unwrap_or(p));
    // "Who's using this?" in a folder's right-click menu: left for the copy
    // that runs, or for this one once it does.
    if let Some(i) = args.iter().position(|a| a == locks::explorer::WHO) {
        let paths: Vec<_> = args[i + 1..].iter().map(|p| locks::explorer::clean(p)).collect();
        locks::explorer::leave(&paths);
    }
    if !second && single_instance::hand_off(board.as_deref()) {
        return;
    }

    // "Run as administrator": start again elevated (unless declined).
    let path = data::data_path();
    let store = data::Store::load(&path);
    if store.setting_bool("RunAsadministrator", false) && !startup::is_elevated() && !has("--no-elevate") && startup::relaunch_elevated() {
        return;
    }

    let _guard = if second {
        None
    } else {
        match single_instance::acquire(board.as_deref()) {
            Some(g) => Some(g),
            None => return,
        }
    };

    log::catch_crashes();

    log::info(&format!("starting, data at {}{}", path.display(), if startup::is_elevated() { " (administrator)" } else { "" }));
    app::init(store);

    engine::hook::start();
    engine::foreground::start(|w| app::app().on_window(w));
    apply_startup_settings();
    library::start();
    gamepad::load_settings();
    gamepad::start();
    // The startup task from when it was called Easy Keys: one for InputForge instead.
    std::thread::spawn(|| startup::replace_old(setting("StartEasyKeysOnSystemStartup", false), setting("RunAsadministrator", false)));

    ui::run(has("--startup"), board);
}

fn setting(key: &str, default: bool) -> bool {
    app::app().store.lock().unwrap().setting_bool(key, default)
}

/// What the saved settings turn on at start.
/// Runs on its own thread: the audio code sets up COM for many threads, and
/// the main thread must stay free for the window's single-threaded COM.
fn apply_startup_settings() {
    // The mixer's icon next to the clock is on from its first start.
    if !setting("MixTraySeen", false) {
        let _ = api::edit(|doc| {
            doc["Settings"]["MixTraySeen"] = serde_json::json!(true);
            let on = &mut doc["Settings"]["TrayTools"];
            if !on.is_array() {
                *on = serde_json::json!([]);
            }
            if let Some(a) = on.as_array_mut()
                && !a.iter().any(|x| x == "mixer")
            {
                a.push(serde_json::json!("mixer"));
            }
            Ok(())
        });
    }
    priority::set(setting("HighPriority", true));
    ram::start();
    ram::set(setting("KeepInRam", true));
    std::thread::spawn(|| {
        mic::set_lock(setting("LockMicState", true));
        if setting("MicRgbSync", false) && !hardware::rgb::set_enabled(true) {
            log::warn("Mic RGB sync is on but no MSI Mystic Light controller was found");
        }
        overlay::start();
        clips::start();
        recorder::sync();
        recorder::keep_clean();
        mixer::sync();
        hardware::start();
    });
}

/// A setting changed from the page: apply what it affects right away.
/// Returns a message for the user when it couldn't be applied.
pub fn settings_changed(key: &str) -> Option<String> {
    match key {
        "ProfileSwitching" | "ActiveProfile" => app::app().apply(),
        "LockMicState" => mic::set_lock(setting(key, true)),
        "KeepInRam" => ram::set(setting(key, true)),
        "HighPriority" => priority::set(setting(key, true)),
        "RecKeep" | "RecMinutes" | "RecWhat" | "RecKeepScreen" | "RecKeepCalm" | "RecVidSize" | "RecVidFps" | "RecVidQuality" | "RecVidPointer" => recorder::sync(),
        "MixLevel" | "TrayTools" => mixer::sync(),
        "MicRgbSync" => {
            let on = setting(key, false);
            if !hardware::rgb::set_enabled(on) {
                let _ = api::edit(|doc| {
                    doc["Settings"]["MicRgbSync"] = serde_json::json!(false);
                    Ok(())
                });
                return Some("No MSI Mystic Light RGB controller was found.".into());
            }
        }
        "StartEasyKeysOnSystemStartup" | "RunAsadministrator" => {
            let (start, admin) = (setting("StartEasyKeysOnSystemStartup", false), setting("RunAsadministrator", false));
            if let Err(problem) = startup::sync(start, admin) {
                let _ = api::edit(|doc| {
                    doc["Settings"][key] = serde_json::json!(!setting(key, false));
                    Ok(())
                });
                return Some(problem);
            }
        }
        // Picking a spot in Settings brings dragged badges back to it.
        "IndicatorPosition" => {
            let _ = api::edit(|doc| {
                if let Some(m) = doc["Settings"].as_object_mut() {
                    m.remove(overlay::MIC_AT);
                    m.remove(overlay::STATUS_AT);
                }
                Ok(())
            });
            overlay::refresh();
        }
        "ShowMicOverlay" | "ShowAppStatus" | "ShowMicToast" | "ShowMicScreenBorder" | "DragIndicators" => overlay::refresh(),
        _ => {}
    }
    None
}
