//! Epic Games: the launcher's manifests (*.item, JSON) in ProgramData, with
//! LauncherInstalled.dat for the folder when a manifest's is stale. Owned
//! games not installed come from the launcher's catalog cache (catcache.bin).

use super::super::{Found, Launch};
use super::{Scan, dir_exists};
use serde_json::Value;
use std::path::PathBuf;

fn epic_data() -> PathBuf {
    let pd = std::env::var_os("PROGRAMDATA").map(PathBuf::from).unwrap_or_else(|| r"C:\ProgramData".into());
    pd.join("Epic")
}

pub fn scan() -> Scan {
    let root = epic_data();
    let mut out = old_launcher(&root);
    // The new launcher (2026) keeps its own lists: they add to the old one's.
    for f in v2::scan() {
        match out.iter_mut().find(|o| o.game_id.eq_ignore_ascii_case(&f.game_id)) {
            // Installed by the new launcher, listed as owned by the old one.
            Some(o) if o.not_installed && !f.not_installed => *o = f,
            Some(_) => {}
            None => out.push(f),
        }
    }
    Ok(out)
}

fn old_launcher(root: &std::path::Path) -> Vec<Found> {
    let Ok(entries) = std::fs::read_dir(root.join("EpicGamesLauncher").join("Data").join("Manifests")) else { return owned(root) };
    // AppName -> folder, from the launcher's own list.
    let listed: Vec<(String, String)> = std::fs::read_to_string(root.join("UnrealEngineLauncher").join("LauncherInstalled.dat"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["InstallationList"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|a| (a["AppName"].as_str().unwrap_or("").to_string(), a["InstallLocation"].as_str().unwrap_or("").to_string()))
        .collect();

    let mut out: Vec<Found> = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| !x.eq_ignore_ascii_case("item")) {
            continue;
        }
        // The launcher sometimes leaves empty or broken manifests.
        let Some(m) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        if m["bIsIncompleteInstall"].as_bool() == Some(true) {
            continue;
        }
        let cats: Vec<&str> = m["AppCategories"].as_array().map(|a| a.iter().filter_map(|c| c.as_str()).collect()).unwrap_or_default();
        // DLC (unless it starts by itself) and Unreal Engine plugins.
        if cats.contains(&"addons") && !cats.contains(&"addons/launchable") {
            continue;
        }
        let compatible_ue = m["CompatibleApps"].as_array().is_some_and(|a| a.iter().any(|x| x.as_str().is_some_and(|s| s.starts_with("UE_"))));
        if cats.iter().any(|c| *c == "plugins" || *c == "plugins/engine") || compatible_ue || m["TechnicalType"].as_str().is_some_and(|t| t.contains("plugins/engine")) {
            continue;
        }
        let app = m["AppName"].as_str().unwrap_or("").to_string();
        if app.is_empty() {
            continue;
        }
        let mut dir = m["InstallLocation"].as_str().unwrap_or("").to_string();
        if !dir_exists(&dir)
            && let Some((_, d)) = listed.iter().find(|(a, _)| a.eq_ignore_ascii_case(&app))
        {
            dir = d.clone();
        }
        if !dir_exists(&dir) {
            continue;
        }
        let name = m["DisplayName"].as_str().filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| super::super::reg::clean_dir(&dir).rsplit('\\').next().unwrap_or("").to_string());
        let ns = m["CatalogNamespace"].as_str().unwrap_or("");
        let item = m["CatalogItemId"].as_str().unwrap_or("");
        let url = format!("com.epicgames.launcher://apps/{ns}%3A{item}%3A{app}?action=launch&silent=true");
        let exe = m["LaunchExecutable"].as_str().filter(|x| !x.is_empty()).map(|x| format!("{}\\{}", super::super::reg::clean_dir(&dir), x.replace('/', "\\"))).unwrap_or_default();
        let found = Found::new(app.clone(), &name, &dir, Launch::url(url)).with_exe(&exe);
        // Several manifests for one game: the one the launcher's list agrees with wins.
        match out.iter_mut().find(|f| f.game_id == app) {
            Some(f) => {
                if listed.iter().any(|(a, d)| a.eq_ignore_ascii_case(&app) && super::super::reg::clean_dir(d).eq_ignore_ascii_case(&found.dir)) {
                    *f = found;
                }
            }
            None => out.push(found),
        }
    }
    for f in owned(root) {
        if !out.iter().any(|o| o.game_id.eq_ignore_ascii_case(&f.game_id)) {
            out.push(f);
        }
    }
    out
}

/// A game's pictures from the launchers' own catalog caches (by its app
/// name): its tall box, its wide box and its logo. Kept even for games the
/// store no longer sells.
pub fn key_images(app: &str) -> Option<(String, String, String)> {
    use base64::Engine;
    let mut items: Vec<Value> = Vec::new();
    // The new launcher: cache\prod\catalog-cache.json, items by id.
    if let Some(d) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("com.epicgames.eglv2").join("cache").join("prod").join("catalog-cache.json"))
        && let Ok(text) = std::fs::read_to_string(d)
        && let Ok(v) = serde_json::from_str::<Value>(&text)
        && let Some(map) = v["items"].as_object()
    {
        items.extend(map.values().map(|x| x["item"].clone()));
    }
    // The old one: catcache.bin (base64 JSON).
    if let Ok(raw) = std::fs::read(epic_data().join("EpicGamesLauncher").join("Data").join("Catalog").join("catcache.bin")) {
        let text: Vec<u8> = raw.into_iter().filter(|b| !b.is_ascii_whitespace()).collect();
        if let Ok(json) = base64::engine::general_purpose::STANDARD.decode(&text)
            && let Ok(Value::Array(v)) = serde_json::from_slice::<Value>(&json)
        {
            items.extend(v);
        }
    }
    let it = items.iter().find(|it| it["releaseInfo"].as_array().is_some_and(|r| r.iter().any(|r| r["appId"].as_str() == Some(app))))?;
    let pic = |kinds: &[&str]| {
        kinds.iter().find_map(|k| it["keyImages"].as_array()?.iter().find(|i| i["type"].as_str() == Some(k))?["url"].as_str().map(String::from)).unwrap_or_default()
    };
    let cover = pic(&["DieselGameBoxTall", "OfferImageTall", "Thumbnail"]);
    let hero = pic(&["DieselGameBox", "OfferImageWide", "DieselStoreFrontWide"]);
    let logo = pic(&["DieselGameBoxLogo"]);
    (!cover.is_empty() || !hero.is_empty()).then_some((cover, hero, logo))
}

/// The games in the account's library, from the launcher's catalog cache
/// (base64 JSON). Extra content and engine plugins are left out.
fn owned(root: &std::path::Path) -> Vec<Found> {
    use base64::Engine;
    let Ok(raw) = std::fs::read(root.join("EpicGamesLauncher").join("Data").join("Catalog").join("catcache.bin")) else { return Vec::new() };
    let text: Vec<u8> = raw.into_iter().filter(|b| !b.is_ascii_whitespace()).collect();
    let Ok(json) = base64::engine::general_purpose::STANDARD.decode(&text) else { return Vec::new() };
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&json) else { return Vec::new() };
    let mut out = Vec::new();
    for it in &items {
        let cats: Vec<&str> = it["categories"].as_array().map(|a| a.iter().filter_map(|c| c["path"].as_str()).collect()).unwrap_or_default();
        if !cats.contains(&"games") || cats.iter().any(|c| c.starts_with("addons") || c.starts_with("plugins") || *c == "digitalextras") || !it["mainGameItem"].is_null() {
            continue;
        }
        let Some(app) = it["releaseInfo"].as_array().and_then(|r| r.first()).and_then(|r| r["appId"].as_str()).filter(|a| !a.is_empty()) else { continue };
        let title = it["title"].as_str().unwrap_or("");
        let ns = it["namespace"].as_str().unwrap_or("");
        let id = it["id"].as_str().unwrap_or("");
        if title.is_empty() || out.iter().any(|f: &Found| f.game_id == app) {
            continue;
        }
        let url = format!("com.epicgames.launcher://apps/{ns}%3A{id}%3A{app}?action=install");
        out.push(Found::owned(app, title, Launch::url(url)));
    }
    out
}

/// The new Epic launcher (installed per user, in AppData\Local\Epic Games):
/// what's installed in installations.jsonl, the account's library in
/// cache\prod\account\<id>\library-cache.json, both in
/// AppData\Local\com.epicgames.eglv2.
mod v2 {
    use super::super::super::{Found, Launch};
    use super::super::dir_exists;
    use serde_json::Value;
    use std::path::PathBuf;

    fn data() -> Option<PathBuf> {
        let d = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("com.epicgames.eglv2");
        d.is_dir().then_some(d)
    }

    fn url(ns: &str, item: &str, app: &str, action: &str) -> String {
        format!("com.epicgames.launcher://apps/{ns}%3A{item}%3A{app}?action={action}&silent=true")
    }

    /// Extras sold with a game, listed like games: left out by their names.
    fn extra(title: &str) -> bool {
        let t = title.to_lowercase();
        let words = ["dlc", "soundtrack", "art book", "artbook", "wallpaper", "texture pack", "season pass", "tech beta", "content", "expansion pass", "bonus"];
        words.iter().any(|w| t.split(|c: char| !c.is_alphanumeric()).collect::<Vec<_>>().join(" ").contains(w))
    }

    fn key(s: &str) -> String {
        s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
    }

    pub fn scan() -> Vec<Found> {
        let Some(root) = data() else { return Vec::new() };
        let mut out: Vec<Found> = Vec::new();
        // Installed: (namespace, item) -> the game.
        let mut installed: Vec<(String, String, Found)> = Vec::new();
        if let Ok(text) = std::fs::read_to_string(root.join("installations.jsonl")) {
            for line in text.lines() {
                let Ok(j) = serde_json::from_str::<Value>(line) else { continue };
                let dir = j["dir"].as_str().unwrap_or("").trim_end_matches(['\\', '/']).to_string();
                let app = j["artifactId"].as_str().unwrap_or("");
                // Still downloading, or gone.
                if app.is_empty() || j["complete"].as_bool() != Some(true) || !dir_exists(&dir) {
                    continue;
                }
                let ns = j["namespace"].as_str().unwrap_or("");
                let item = j["itemId"].as_str().unwrap_or("");
                let exe = j["launchExecutable"].as_str().filter(|x| !x.is_empty()).map(|x| format!("{dir}\\{}", x.replace('/', "\\"))).unwrap_or_default();
                let name = dir.rsplit('\\').next().unwrap_or(app).to_string();
                let f = Found::new(app.to_string(), &name, &dir, Launch::url(url(ns, item, app, "launch"))).with_exe(&exe);
                installed.push((ns.to_string(), item.to_string(), f));
            }
        }
        // The library and the time played: every account signed in on this PC.
        let mut items: Vec<Value> = Vec::new();
        let mut played: Vec<(String, i64)> = Vec::new();
        let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        if let Ok(accounts) = std::fs::read_dir(root.join("cache").join("prod").join("account")) {
            for a in accounts.flatten() {
                if let Some(v) = read(a.path().join("library-cache.json")) {
                    items.extend(v["items"].as_array().cloned().unwrap_or_default());
                }
                if let Some(v) = read(a.path().join("playtime-cache.json")) {
                    for t in v["items"].as_array().into_iter().flatten() {
                        played.push((t["artifactId"].as_str().unwrap_or("").to_lowercase(), t["totalTime"].as_i64().unwrap_or(0)));
                    }
                }
            }
        }
        let games: Vec<&Value> = items
            .iter()
            .filter(|x| x["owned"].as_bool() != Some(false) && x["recordType"].as_str().is_none_or(|r| r == "APPLICATION"))
            .filter(|x| !extra(x["title"].as_str().unwrap_or("")))
            .collect();
        for x in &games {
            let title = x["title"].as_str().unwrap_or("").trim();
            let ns = x["appId"]["namespaceId"].as_str().unwrap_or("");
            let item = x["appId"]["itemId"].as_str().unwrap_or("");
            let app = x["appId"]["appName"].as_str().unwrap_or("");
            if title.is_empty() || app.is_empty() || out.iter().any(|f| f.game_id == app) {
                continue;
            }
            // A story added to a game ("The Long Dark: Wintermute"): its name
            // starts with the game's, from the same publisher.
            let k = key(title);
            let part_of = games.iter().any(|o| {
                let ok = key(o["title"].as_str().unwrap_or(""));
                o["appId"]["namespaceId"].as_str() == Some(ns) && !ok.is_empty() && ok != k && k.starts_with(&ok)
            });
            if part_of {
                continue;
            }
            match installed.iter().position(|(n, i, f)| (n == ns && i == item) || f.game_id.eq_ignore_ascii_case(app)) {
                Some(at) => {
                    let (_, _, mut f) = installed.remove(at);
                    f.name = title.to_string();
                    out.push(f);
                }
                None => out.push(Found::owned(app.to_string(), title, Launch::url(url(ns, item, app, "install")))),
            }
        }
        // Installed but not in the cached library (another account's).
        out.extend(installed.into_iter().map(|(_, _, f)| f));
        for f in &mut out {
            let id = f.game_id.to_lowercase();
            f.playtime = played.iter().filter(|(a, _)| *a == id).map(|(_, t)| *t).sum();
        }
        out
    }
}
