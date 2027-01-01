//! The Settings page.

use slint::ComponentHandle;
use super::{Api, Icons, SettingRow, Theme, Ui, spawn, truthy, with};
use serde_json::{Value, json};

/// The looks the app can take, by their saved names (index = Theme.style).
pub(crate) const THEMES: [&str; 2] = ["Hub", "Neon"];

const POSITIONS: [&str; 8] = ["Top Left", "Top Center", "Top Right", "Middle Left", "Middle Right", "Bottom Left", "Bottom Center", "Bottom Right"];

type Item = (&'static str, &'static str, &'static str, &'static str);

const GENERAL: [Item; 6] = [
    ("StartEasyKeysOnSystemStartup", "startup", crate::i18n::mark("Start with Windows"), crate::i18n::mark("Starts InputForge in the tray when you sign in.")),
    ("RunAsadministrator", "admin", crate::i18n::mark("Run as administrator"), crate::i18n::mark("Needed for keys to work while an app that runs as administrator is in front.")),
    ("TrayOnTaskbar", "pin", crate::i18n::mark("Show the icons on the taskbar"), crate::i18n::mark("InputForge's icons stay next to the clock, not under the arrow (^).")),
    ("KeepInRam", "ram", crate::i18n::mark("Keep InputForge in RAM"), crate::i18n::mark("Shortcuts open at once, even after hours in a game. When off, Windows may move it to the disk.")),
    ("HighPriority", "speed", crate::i18n::mark("Ahead of other programs"), crate::i18n::mark("Shortcuts and windows stay quick on a busy processor. If a game stutters, turn it off.")),
    ("AskStoreToPlay", "gamepad", crate::i18n::mark("Ask which store to play from"), crate::i18n::mark("For a game you own on more than one store, Play asks which copy to open, with the best one suggested. When off, the best one opens.")),
];
const MIC: [Item; 2] = [
    ("LockMicState", "lock", crate::i18n::mark("Lock the microphone state"), crate::i18n::mark("Keeps the microphone muted or unmuted the way you set it, even if another app changes it.")),
    ("MicRgbSync", "rgb", crate::i18n::mark("Mic light on the motherboard"), crate::i18n::mark("Turns MSI Mystic Light green while the mic is on, and off while it's muted.")),
];
/// On the Tools page, under the microphone.
const MIC_IND: [Item; 3] = [
    ("ShowMicOverlay", "mic", crate::i18n::mark("Microphone indicator"), crate::i18n::mark("A small badge on screen that shows when the microphone is muted, with a glow while you talk.")),
    ("ShowMicScreenBorder", "border", crate::i18n::mark("Screen border while talking"), crate::i18n::mark("A thin glow around the screen edges that follows your voice.")),
    ("ShowMicToast", "bell", crate::i18n::mark("Mute notification"), crate::i18n::mark("A short notice when the microphone is muted or unmuted.")),
];
const INDICATORS: [Item; 3] = [
    ("ShowAppStatus", "shield", crate::i18n::mark("Paused indicator"), crate::i18n::mark("A badge on screen while InputForge is paused.")),
    ("DragIndicators", "move", crate::i18n::mark("Move badges with the mouse"), crate::i18n::mark("Drag the microphone and paused badges anywhere on the screen. When off, clicks go through them.")),
    ("ShowAppBorders", "monitor", crate::i18n::mark("Window border for profiles"), crate::i18n::mark("Outlines the app in front when it has its own profile.")),
];

pub fn wire(api: &Api) {
    api.on_setting(|key, on| {
        let key = key.to_string();
        with(move |u| {
            let old = &u.doc["settings"][&key];
            let value = if old.is_string() { json!(if on { "True" } else { "False" }) } else { json!(on) };
            if key == "TrayOnTaskbar" {
                super::traytools::move_all(on);
            }
            set(u, key, value);
        })
    });
    api.on_position(|i| {
        with(move |u| {
            let p = POSITIONS[i.clamp(0, 7) as usize];
            set(u, "IndicatorPosition".into(), json!(p));
        })
    });
    api.on_theme(|i| {
        with(move |u| {
            let t = THEMES[i.clamp(0, 1) as usize];
            set(u, "UiTheme".into(), json!(t));
        })
    });
    api.on_language(|i| {
        with(move |u| {
            let (name, code) = crate::i18n::LANGUAGES[i.clamp(0, 1) as usize];
            crate::i18n::set(code);
            u.build_tray();
            set(u, "UiLanguage".into(), json!(name));
            std::thread::spawn(super::locks::menu);
        })
    });
    api.on_upd_check(|| with(|u| check_now(u, true)));
    api.on_upd_install(|| with(install_update));
    api.on_upd_notes(|| crate::sysinfo::open_path(std::path::Path::new(crate::update::RELEASES)));
    api.on_set_igdb(|id, secret| {
        let (id, secret) = (id.trim().to_string(), secret.trim().to_string());
        with(move |u| {
            set(u, "IgdbId".into(), json!(id));
            set(u, "IgdbSecret".into(), json!(secret));
        })
    });
    api.on_set_henrik(|key| {
        let key = crate::library::valorant::clean_key(&key);
        with(move |u| {
            if u.doc["settings"][super::account::KEY].as_str().unwrap_or("") != key {
                super::account::set_key(u, key);
            }
        })
    });
    api.on_clear_library(|| {
        with(|u| {
            let text = crate::i18n::tr("Clear your game library? Every game, its play time and its pictures go, and InputForge won't look for games until you ask it to. A copy of the library is kept in the data folder (library-previous).");
            u.ask(&text, &crate::i18n::tr("Clear library"), |u| {
                crate::library::clear();
                super::games::forget(u);
                u.toast(&crate::i18n::tr("Library cleared."), 1);
                u.render();
            });
        })
    });
    api.on_open_log(|| {
        let _ = crate::api::handle("openLog", &Value::Null);
    });
    // Back up: everything, in one .zip (see crate::backup).
    api.on_export_data(|| {
        with(|u| {
            let s = u.st();
            let parts = crate::backup::Parts { profiles: s.get_backup_profiles(), library: s.get_backup_library(), boards: s.get_backup_boards(), clipboard: s.get_backup_clips() };
            if !parts.profiles && !parts.library && !parts.boards && !parts.clipboard {
                u.toast(&crate::i18n::tr("Pick at least one part to back up."), 2);
                return;
            }
            // An open board, as it is now.
            super::board::settled();
            spawn(
                move || {
                    let name = format!("InputForge backup {}.zip", today());
                    let path = crate::sysinfo::save_file(&crate::i18n::tr("InputForge backup (*.zip)"), "*.zip", "zip", &name)?;
                    Some(crate::backup::export(std::path::Path::new(&path), parts))
                },
                |u, r| match r {
                    Some(Ok(v)) => {
                        let mb = v["bytes"].as_u64().unwrap_or(0) as f64 / 1_048_576.0;
                        u.toast(&crate::trf!("Backup saved: {} ({} MB)", what_inside(&v), format!("{mb:.0}")), 1);
                    }
                    Some(Err(e)) => u.toast(&e, 2),
                    None => {}
                },
            );
        })
    });
    // Restore: a full backup replaces everything (and InputForge starts
    // again); an older .json export only adds its profiles and macros.
    api.on_import_data(|| {
        with(|u| {
            let _ = u;
            spawn(
                || {
                    let path = crate::sysinfo::browse_file(&crate::i18n::tr("InputForge backup (*.zip;*.json)"), "*.zip;*.json")?;
                    let full = path.to_ascii_lowercase().ends_with(".zip");
                    let r = if full { crate::backup::inspect(std::path::Path::new(&path)) } else { crate::api::handle("importData", &json!({ "path": path })) };
                    Some((path, full, r))
                },
                |u, r| match r {
                    Some((path, true, Ok(v))) => {
                        let when = v["Made"].as_i64().map(super::games::ago).unwrap_or_default();
                        let text = crate::trf!(
                            "Restore this backup ({})? It has: {}. These parts in InputForge now are replaced, and InputForge starts again. What's there now is kept in the data folder (before-restore).",
                            when, what_inside(&v)
                        );
                        u.ask(&text, &crate::i18n::tr("Restore"), move |u| {
                            u.toast(&crate::i18n::tr("Restoring…"), 0);
                            spawn(
                                move || crate::backup::stage(std::path::Path::new(&path)),
                                |u, r: Result<(), String>| match r {
                                    Ok(()) if crate::backup::restart_after_exit() => u.quit(),
                                    Ok(()) => u.toast(&crate::i18n::tr("Restored. Close InputForge and open it again to finish."), 1),
                                    Err(e) => u.toast(&e, 2),
                                },
                            );
                        });
                    }
                    Some((path, false, Ok(v))) => {
                        let text = crate::trf!(
                            "Add {} profiles, {} macros and {} mouse buttons from this file? Ones with the same name are replaced. A copy of your current data is kept (data.db.before-import).",
                            v["profiles"], v["macros"], v["maps"]
                        );
                        u.ask(&text, &crate::i18n::tr("Import"), move |u| {
                            if u.call("importData", json!({ "path": path, "apply": true }), &crate::i18n::tr("Imported")).is_some() {
                                u.render();
                            }
                        });
                    }
                    Some((_, _, Err(e))) => u.toast(&e, 2),
                    None => {}
                },
            );
        })
    });
    api.on_open_data(|| {
        with(|u| {
            u.call("openDataFolder", Value::Null, "");
        })
    });
}

/// Shows the change right away, then saves it (startup changes run schtasks,
/// so this happens off the UI thread).
pub(crate) fn set(u: &mut Ui, key: String, value: Value) {
    u.doc["settings"][&key] = value.clone();
    u.render();
    spawn(
        move || crate::api::handle("setSetting", &json!({ "key": key, "value": value })),
        |u, r| {
            match r {
                Ok(d) => u.doc = d,
                Err(e) => {
                    u.toast(&e, 2);
                    u.reload_doc();
                }
            }
            u.render();
            super::statsbar::sync();
        },
    );
}

/// Applies the saved theme to every screen.
pub fn push_theme(u: &Ui) {
    let name = u.doc["settings"]["UiTheme"].as_str().unwrap_or("Hub");
    let i = THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32;
    let theme = u.win.global::<Theme>();
    if theme.get_rtl() != crate::i18n::is_arabic() || theme.get_style() != i {
        theme.set_rtl(crate::i18n::is_arabic());
        theme.set_style(i);
        super::board::restyle(i);
    }
}

pub fn render(u: &mut Ui) {
    // `--shot settings <png> [ar] update|downloading`: the update window.
    if (u.arg == "update" || u.arg == "downloading") && u.st().get_modal().is_empty() {
        let s = u.st();
        s.set_upd_version("0.2.2".into());
        // Long enough to scroll.
        s.set_upd_text((1..=9).map(|i| format!("• Change number {i}: a line long enough to wrap onto a second line in the update window.")).collect::<Vec<_>>().join("\n").into());
        s.set_upd_state(if u.arg == "update" { 3 } else { 4 });
        s.set_upd_progress(0.42);
        s.set_upd_size("11.2 / 26.6 MB".into());
        u.set_modal("update");
    }
    let icons = u.win.global::<Icons>();
    let icon = |n: &str| match n {
        "startup" => icons.get_startup(),
        "admin" => icons.get_admin(),
        "sidebar" => icons.get_sidebar(),
        "lock" => icons.get_lock(),
        "rgb" => icons.get_rgb(),
        "mic" => icons.get_mic(),
        "border" => icons.get_border(),
        "bell" => icons.get_bell(),
        "shield" => icons.get_shield(),
        "move" => icons.get_move(),
        "gamepad" => icons.get_gamepad(),
        "pin" => icons.get_pin(),
        "ram" => icons.get_ram(),
        "speed" => icons.get_speed(),
        _ => icons.get_monitor(),
    };
    let st = &u.doc["settings"];
    let rows = |items: &[Item]| -> Vec<SettingRow> {
        items
            .iter()
            .filter(|i| i.0 != "TrayOnTaskbar" || super::traytools::can_place())
            .map(|(k, i, t, d)| SettingRow { key: (*k).into(), title: crate::i18n::tr(t).into(), desc: crate::i18n::tr(d).into(), icon: icon(i), on: truthy(&st[*k]) || (["TrayOnTaskbar", "KeepInRam", "HighPriority"].contains(k) && st[*k].is_null()) })
            .collect()
    };
    let (g, m, ind) = (rows(&GENERAL), rows(&MIC), rows(&INDICATORS));
    let pos = st["IndicatorPosition"].as_str().and_then(|p| POSITIONS.iter().position(|x| *x == p)).unwrap_or(2) as i32;
    u.lists.set_general.set(g);
    u.lists.set_mic.set(m);
    u.lists.set_ind.set(ind);
    let mi = rows(&MIC_IND);
    u.lists.set_mic_ind.set(mi);
    u.st().set_set_position(pos);
    u.st().set_set_language(crate::i18n::is_arabic() as i32);
    u.st().set_upd_auto(st["AutoCheckUpdates"].is_null() || truthy(&st["AutoCheckUpdates"]));
    u.st().set_backup_profiles(st["BackupProfiles"].is_null() || truthy(&st["BackupProfiles"]));
    u.st().set_backup_library(st["BackupLibrary"].is_null() || truthy(&st["BackupLibrary"]));
    u.st().set_backup_boards(st["BackupBoards"].is_null() || truthy(&st["BackupBoards"]));
    u.st().set_backup_clips(truthy(&st["BackupClipboard"]));
    let (id, secret) = (st["IgdbId"].as_str().unwrap_or("").to_string(), st["IgdbSecret"].as_str().unwrap_or("").to_string());
    u.st().set_set_igdb_id(id.into());
    u.st().set_set_igdb_secret(secret.into());
    u.st().set_set_val_rank(truthy(&st[super::account::RANK]));
    u.st().set_set_henrik(st[super::account::KEY].as_str().unwrap_or("").into());
}

// ---------------------------------------------------------------- updates

/// Checks GitHub for a newer version. `asked`: from the button (says when
/// there's nothing new, and when it failed).
pub fn check_now(u: &mut Ui, asked: bool) {
    if matches!(u.st().get_upd_state(), 1 | 4) {
        return;
    }
    u.st().set_upd_state(1);
    spawn(crate::update::check, move |u, r| match r {
        Ok(Some(rel)) => {
            let first = u.release.as_ref().is_none_or(|old| old.version != rel.version);
            u.st().set_upd_state(3);
            u.st().set_upd_version(rel.version.clone().into());
            u.st().set_upd_text(rel.notes.clone().into());
            u.st().set_upd_error("".into());
            u.release = Some(rel.clone());
            // Offered in the middle of the window (once per version, or when asked).
            if first || asked {
                if u.st().get_modal().is_empty() {
                    u.set_modal("update");
                } else {
                    u.toast(&crate::trf!("InputForge {} is out. Install it from Settings.", rel.version), 0);
                }
            }
        }
        Ok(None) => {
            u.st().set_upd_state(2);
            if asked {
                u.toast(&crate::i18n::tr("InputForge is up to date"), 1);
            }
        }
        Err(e) => {
            crate::log::warn(&format!("update check: {e}"));
            u.st().set_upd_state(if asked { 5 } else { 0 });
            u.st().set_upd_text(e.clone().into());
            if asked {
                u.toast(&crate::trf!("Couldn't check for updates: {}", e), 2);
            }
        }
    });
}

/// Downloads the new version in the update window (with its progress),
/// starts the setup and closes InputForge; the setup installs it and opens it.
fn install_update(u: &mut Ui) {
    let Some(rel) = u.release.clone() else { return };
    let s = u.st();
    s.set_upd_state(4);
    s.set_upd_progress(0.0);
    s.set_upd_size("".into());
    s.set_upd_error("".into());
    if s.get_modal() != "update" {
        u.set_modal("update");
    }
    spawn(
        move || {
            let mut last = u64::MAX;
            crate::update::install(&rel, &mut |got, total| {
                // Only when the shown numbers change (a tenth of a percent, or 100 KB).
                let step = if total > 0 { got * 1000 / total } else { got / 100_000 };
                if step == last {
                    return;
                }
                last = step;
                let mb = |b: u64| b as f64 / 1_048_576.0;
                let size = if total > 0 { format!("{:.1} / {:.1} MB", mb(got), mb(total)) } else { format!("{:.1} MB", mb(got)) };
                let frac = if total > 0 { (got as f32 / total as f32).min(0.99) } else { 0.0 };
                let _ = slint::invoke_from_event_loop(move || {
                    with(move |u| {
                        u.st().set_upd_progress(frac);
                        u.st().set_upd_size(size.into());
                    })
                });
            })
        },
        |u, r| match r {
            Ok(()) => {
                // The setup waits for this copy to close.
                u.st().set_upd_progress(1.0);
                slint::Timer::single_shot(std::time::Duration::from_millis(600), || with(|u| u.quit()));
            }
            Err(e) => {
                crate::log::warn(&format!("update: {e}"));
                u.st().set_upd_state(3);
                u.st().set_upd_error(e.into());
            }
        },
    );
}

/// A minute after start, then every 6 hours: look for a new version (when
/// Settings › Check for updates is on).
pub fn watch_updates() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(60));
        loop {
            let on = crate::app::app().store.lock().unwrap().setting_bool("AutoCheckUpdates", true);
            if on {
                let _ = slint::invoke_from_event_loop(|| with(|u| check_now(u, false)));
            }
            std::thread::sleep(std::time::Duration::from_secs(6 * 3600));
        }
    });
}

/// "2026-12-10", for a backup's file name.
fn today() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}

/// "11 profiles, 15 macros and 6 mouse buttons · 304 games · the clipboard
/// history": the parts a backup has.
fn what_inside(v: &Value) -> String {
    let has = |k: &str| v["parts"][k].as_bool().unwrap_or(!v["parts"].is_object() && k != "clipboard" && k != "boards");
    let mut out = Vec::new();
    if has("profiles") {
        out.push(crate::trf!("{} profiles, {} macros and {} mouse buttons", v["profiles"], v["macros"], v["maps"]));
    }
    if has("library") {
        out.push(crate::trf!("{} games with their pictures", v["games"]));
    }
    if has("boards") {
        out.push(crate::trf!("the whiteboard's boards ({})", v["boards"]));
    }
    if has("clipboard") {
        out.push(crate::i18n::tr("the clipboard history"));
    }
    out.join("  ·  ")
}
