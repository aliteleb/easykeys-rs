//! EA app: its games are in Windows' program list, removed through EA's
//! installer ("EAInstaller" in the uninstall command). The game's exe is its
//! DisplayIcon; started directly, it brings up the EA app by itself.

use super::super::reg::Program;
use super::super::{Found, Launch, reg};
use super::{Scan, dir_exists, file_exists};

pub fn scan(programs: &[Program]) -> Scan {
    let mut out: Vec<Found> = Vec::new();
    for p in programs {
        let by_ea = p.uninstall.contains("EAInstaller") || (p.publisher == "Electronic Arts" && p.uninstall.contains("Cleanup.exe"));
        if !by_ea || !dir_exists(&p.dir) {
            continue;
        }
        let exe = reg::icon_exe(&p.icon);
        if !exe.to_ascii_lowercase().ends_with(".exe") || !file_exists(&exe) {
            continue;
        }
        let id = p.key.trim_matches(|c| c == '{' || c == '}').to_string();
        if out.iter().any(|f| f.game_id == id) {
            continue;
        }
        let mut launch = Launch::file(&exe, "");
        launch.dir = p.dir.clone();
        out.push(Found::new(id, &p.name, &p.dir, launch).with_exe(&exe));
    }
    Ok(out)
}
