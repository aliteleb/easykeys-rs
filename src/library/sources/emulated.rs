//! Emulated games: the files in each game folder the user set up (emu.rs),
//! each started by its folder's emulator.

use super::super::emu;
use super::super::{Found, Launch};
use super::Scan;
use std::path::Path;

pub fn scan() -> Scan {
    let settings = emu::settings();
    let mut out = Vec::new();
    for f in &settings.folders {
        // A drive that isn't plugged in: its games stay as they were.
        if !Path::new(&f.dir).is_dir() {
            return Err(format!("{} isn't there", f.dir));
        }
        let emu_dir = Path::new(&f.exe).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
        for rom in emu::roms(&f.dir, &f.platform) {
            let args = f.args.replace("{rom}", &rom.path);
            let mut launch = Launch::file(f.exe.clone(), args);
            launch.dir = emu_dir.clone();
            let dir = Path::new(&rom.path).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
            let mut found = Found::new(emu::rom_id(&f.platform, &rom.path), &rom.name, &dir, launch).with_exe(&f.exe);
            found.rom = rom.path;
            out.push(found);
        }
    }
    Ok(out)
}
