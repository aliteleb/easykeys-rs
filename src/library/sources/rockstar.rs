//! Rockstar Games Launcher: games in Windows' program list removed with the
//! launcher's `uninstall=<title id>`. The name comes from the list itself, so
//! new games need no table (Playnite keeps one). Started through the launcher
//! with `-launchTitleInFolder`.

use super::super::reg::Program;
use super::super::{Found, Launch, reg};
use super::{Scan, dir_exists, file_exists};

pub fn scan(programs: &[Program]) -> Scan {
    let mut out: Vec<Found> = Vec::new();
    for p in programs {
        let low = p.uninstall.to_ascii_lowercase();
        if !(low.contains("launcher.exe") || low.contains("uninstall.exe")) || !low.contains("uninstall=") || !low.contains("rockstar") {
            continue;
        }
        let Some(title) = reg::arg(&p.uninstall, "uninstall=") else { continue };
        if !dir_exists(&p.dir) {
            continue;
        }
        let tool = reg::command_exe(&p.uninstall);
        let launcher = std::path::Path::new(&tool).with_file_name("Launcher.exe").to_string_lossy().to_string();
        if !file_exists(&launcher) || out.iter().any(|f| f.game_id == title) {
            continue;
        }
        let launch = Launch::file(&launcher, format!("-launchTitleInFolder \"{}\"", p.dir));
        out.push(Found::new(title, &p.name, &p.dir, launch));
    }
    Ok(out)
}
