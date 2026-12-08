//! GOG: installed games are in Windows' program list as "<id>_is1" by GOG.com;
//! goggame-<id>.info in the game's folder says how it starts, and whether it
//! is DLC (no play task, or another game as its root). Owned games not
//! installed come from GOG Galaxy's own database, when it's installed.

use super::super::reg::Program;
use super::super::{Found, Launch, LaunchKind, reg};
use super::{Scan, dir_exists};
use serde_json::Value;

pub fn scan(programs: &[Program]) -> Scan {
    let mut out = Vec::new();
    for p in programs {
        let Some(id) = p.key.strip_suffix("_is1").filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit())) else { continue };
        if p.publisher != "GOG.com" || !dir_exists(&p.dir) {
            continue;
        }
        let info = std::fs::read_to_string(format!("{}\\goggame-{id}.info", p.dir)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let Some(info) = info else { continue };
        if info["rootGameId"].as_str().is_some_and(|root| !root.is_empty() && root != id) {
            continue;
        }
        let Some(task) = info["playTasks"].as_array().and_then(|t| t.iter().find(|t| t["isPrimary"].as_bool() == Some(true))) else { continue };
        let launch = task_launch(task, &p.dir);
        let exe = if launch.kind == LaunchKind::File { full(&launch) } else { String::new() };
        if out.iter().any(|f: &Found| f.game_id == id) {
            continue;
        }
        out.push(Found::new(id, &p.name, &p.dir, launch).with_exe(&exe));
    }
    for f in owned() {
        if !out.iter().any(|o| o.game_id == f.game_id) {
            out.push(f);
        }
    }
    Ok(out)
}

/// The games in GOG Galaxy's library (its galaxy-2.0.db), read only.
fn owned() -> Vec<Found> {
    let pd = std::env::var_os("PROGRAMDATA").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\ProgramData".into());
    let db = pd.join("GOG.com").join("Galaxy").join("storage").join("galaxy-2.0.db");
    if !db.is_file() {
        return Vec::new();
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX) else { return Vec::new() };
    let sql = "SELECT lr.releaseKey, gp.value FROM LibraryReleases lr JOIN GamePieces gp ON gp.releaseKey = lr.releaseKey JOIN GamePieceTypes t ON t.id = gp.gamePieceTypeId WHERE t.type = 'title' AND substr(lr.releaseKey, 1, 4) = 'gog_'";
    let Ok(mut stmt) = conn.prepare(sql) else { return Vec::new() };
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
    let mut out = Vec::new();
    for (key, value) in rows.into_iter().flatten().flatten() {
        let Some(id) = key.strip_prefix("gog_").filter(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit())) else { continue };
        let title = serde_json::from_str::<Value>(&value).ok().and_then(|v| v["title"].as_str().map(str::to_string)).unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        out.push(Found::owned(id, &title, Launch::url(format!("goggalaxy://openGameView/gog_{id}"))));
    }
    out
}

/// A play task as Playnite reads it, with its fix for games (The Witcher 3)
/// whose path repeats the working folder.
fn task_launch(task: &Value, dir: &str) -> Launch {
    let s = |k: &str| task[k].as_str().unwrap_or("").to_string();
    if s("type") == "URLTask" {
        return Launch::url(s("link"));
    }
    let mut path = format!("{dir}\\{}", s("path").replace('/', "\\"));
    let mut work = String::new();
    let wd = s("workingDir");
    if !wd.is_empty() {
        let fixed = format!("{dir}\\{}", wd.replace('/', "\\"));
        if let Some(rest) = path.strip_prefix(&fixed) {
            path = rest.trim_start_matches('\\').to_string();
        }
        work = fixed;
    }
    Launch { kind: LaunchKind::File, target: path, args: s("arguments"), dir: work }
}

/// The program's full path, for a task whose path is inside its working folder.
fn full(l: &Launch) -> String {
    if l.dir.is_empty() || l.target.contains(':') { l.target.clone() } else { format!("{}\\{}", reg::clean_dir(&l.dir), l.target) }
}
