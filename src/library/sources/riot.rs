//! Riot Games (VALORANT, League of Legends…), which Playnite doesn't have:
//! entries "Riot Game <product>.<patchline>" in Windows' program list, removed
//! with `RiotClientServices.exe --uninstall-product=… --uninstall-patchline=…`.
//! The same program starts them with `--launch-product`/`--launch-patchline`.

use super::super::reg::Program;
use super::super::{Found, Launch, reg};
use super::{Scan, dir_exists, file_exists};

pub fn scan(programs: &[Program]) -> Scan {
    let mut out: Vec<Found> = Vec::new();
    for p in programs {
        if !p.key.starts_with("Riot Game ") || !p.uninstall.contains("RiotClientServices") {
            continue;
        }
        let (Some(product), Some(line)) = (reg::arg(&p.uninstall, "--uninstall-product="), reg::arg(&p.uninstall, "--uninstall-patchline=")) else { continue };
        let client = reg::command_exe(&p.uninstall);
        if !file_exists(&client) || !dir_exists(&p.dir) {
            continue;
        }
        let id = format!("{product}.{line}");
        if out.iter().any(|f| f.game_id == id) {
            continue;
        }
        let launch = Launch::file(&client, format!("--launch-product={product} --launch-patchline={line}"));
        out.push(Found::new(id, &p.name, &p.dir, launch));
    }
    Ok(out)
}
