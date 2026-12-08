//! Steam: the library folders in libraryfolders.vdf, and each installed game's
//! appmanifest_<id>.acf in them (as Playnite's SteamLocalService). Also,
//! with no sign-in or key (Playnite asks for a web key): the games owned but
//! not installed (Steam keeps pictures of every game in its library), and
//! the play time Steam counted (localconfig.vdf).

use super::super::vdf;
use super::super::{Found, Launch, reg};
use super::{Scan, dir_exists};
use std::path::{Path, PathBuf};

/// Steam's tools that show up as apps: redistributables, Proton, runtimes.
const TOOLS: [&str; 8] = ["228980", "1070560", "1391110", "1628350", "1493710", "1826330", "2180100", "2348590"];

/// "Fully installed" in an app manifest's StateFlags.
const FULLY_INSTALLED: u32 = 4;

pub fn steam_dir() -> Option<PathBuf> {
    reg::string(reg::HKCU, r"Software\Valve\Steam", "SteamPath", reg::View::Native)
        .or_else(|| reg::string(reg::HKLM, r"SOFTWARE\Valve\Steam", "InstallPath", reg::View::Bits32))
        .map(|p| PathBuf::from(reg::clean_dir(&p)))
        .filter(|p| p.is_dir())
}

pub fn scan() -> Scan {
    let Some(steam) = steam_dir() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for lib in library_folders(&steam) {
        let apps = lib.join("steamapps");
        let Ok(entries) = std::fs::read_dir(&apps) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            if let Some(f) = read_manifest(&e.path(), &apps) {
                out.push(f);
            }
        }
    }
    // Owned, not installed: the store lookup names them, and drops what isn't a game.
    let have: std::collections::HashSet<String> = out.iter().map(|f| f.game_id.clone()).collect();
    for id in owned_ids(&steam) {
        if !have.contains(&id) && !TOOLS.contains(&id.as_str()) {
            let url = format!("steam://install/{id}");
            out.push(Found::owned(id, "", Launch::url(url)));
        }
    }
    let times = play_times(&steam);
    for f in &mut out {
        if let Some((secs, last)) = times.get(&f.game_id) {
            f.playtime = *secs;
            f.last_played = *last;
        }
    }
    Ok(out)
}

/// The app ids in the account's library: Steam keeps each one's pictures in
/// appcache/librarycache/<id>.
fn owned_ids(steam: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(steam.join("appcache").join("librarycache")) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.is_empty() && n.len() <= 10 && n.bytes().all(|b| b.is_ascii_digit()))
        .collect()
}

/// Play time (seconds) and last played (Unix seconds) by app id, as Steam
/// counted them, from the account used last.
fn play_times(steam: &Path) -> std::collections::HashMap<String, (i64, i64)> {
    let mut out = std::collections::HashMap::new();
    let Ok(users) = std::fs::read_dir(steam.join("userdata")) else { return out };
    let newest = users
        .flatten()
        .map(|u| u.path().join("config").join("localconfig.vdf"))
        .filter_map(|p| p.metadata().and_then(|m| m.modified()).ok().map(|t| (t, p)))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p);
    let Some(file) = newest else { return out };
    let Ok(text) = std::fs::read_to_string(file) else { return out };
    let root = vdf::parse(&text);
    let apps = root.get("UserLocalConfigStore").and_then(|n| n.get("Software")).and_then(|n| n.get("Valve")).and_then(|n| n.get("Steam")).and_then(|n| n.get("apps"));
    for (id, app) in apps.map(|a| a.items()).unwrap_or(&[]) {
        let minutes: i64 = app.text("Playtime").and_then(|t| t.parse().ok()).unwrap_or(0);
        let last: i64 = app.text("LastPlayed").and_then(|t| t.parse().ok()).unwrap_or(0);
        if minutes > 0 || last > 0 {
            out.insert(id.clone(), (minutes * 60, last));
        }
    }
    out
}

/// Each library's steamapps\common.
pub fn common_dirs(steam: &Path) -> Vec<PathBuf> {
    library_folders(steam).into_iter().map(|l| l.join("steamapps").join("common")).filter(|d| d.is_dir()).collect()
}

/// Steam's own folder and every library listed in libraryfolders.vdf.
fn library_folders(steam: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![steam.to_path_buf()];
    for file in [steam.join("steamapps").join("libraryfolders.vdf"), steam.join("config").join("libraryfolders.vdf")] {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let root = vdf::parse(&text);
        let Some(list) = root.get("libraryfolders") else { continue };
        for (key, node) in list.items() {
            if key.parse::<u32>().is_err() {
                continue;
            }
            let path = match node {
                vdf::Node::Text(p) => p.clone(),
                vdf::Node::Group(_) => node.text("path").unwrap_or_default().to_string(),
            };
            let p = PathBuf::from(reg::clean_dir(&path));
            if !path.is_empty() && !dirs.iter().any(|d| d.as_os_str().eq_ignore_ascii_case(p.as_os_str())) {
                dirs.push(p);
            }
        }
        break;
    }
    dirs
}

fn read_manifest(file: &Path, apps: &Path) -> Option<Found> {
    let text = std::fs::read_to_string(file).ok()?;
    let root = vdf::parse(&text);
    let app = root.get("AppState")?;
    let flags: u32 = app.text("StateFlags")?.parse().ok()?;
    if flags & FULLY_INSTALLED == 0 {
        return None;
    }
    let id = app.text("appid")?.to_string();
    if TOOLS.contains(&id.as_str()) {
        return None;
    }
    let name = app.text("name").filter(|n| !n.is_empty()).or_else(|| app.get("UserConfig").and_then(|u| u.text("name")))?;
    // Soundtracks install under "music"; only games under "common" count.
    let dir = apps.join("common").join(app.text("installdir")?);
    let dir = dir.to_string_lossy().to_string();
    if !dir_exists(&dir) {
        return None;
    }
    let name = name.to_string();
    if name.starts_with("Proton ") || name.starts_with("Steam Linux Runtime") || name.starts_with("Steamworks ") {
        return None;
    }
    Some(Found::new(id.clone(), &name, &dir, Launch::url(format!("steam://rungameid/{id}"))))
}
