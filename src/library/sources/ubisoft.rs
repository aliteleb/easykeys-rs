//! Ubisoft Connect: HKLM\SOFTWARE\Ubisoft\Launcher\Installs\<id> (32-bit view).
//! The name comes from its "Uplay Install <id>" program entry when there is
//! one (Playnite uses the folder name), else from the folder.

use super::super::{Found, Launch, reg};
use super::{Scan, dir_exists};

pub fn scan() -> Scan {
    let installs = reg::Key::open(reg::HKLM, r"SOFTWARE\Ubisoft\Launcher\Installs", reg::View::Bits32).or_else(|| reg::Key::open(reg::HKLM, r"SOFTWARE\Ubisoft\Launcher\Installs", reg::View::Bits64));
    let Some(installs) = installs else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for id in installs.subkeys() {
        let Some(dir) = installs.sub(&id).and_then(|k| k.string("InstallDir")).map(|d| reg::clean_dir(&d)) else { continue };
        if !dir_exists(&dir) {
            continue;
        }
        let uninstall = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Uplay Install {id}");
        let name = reg::string(reg::HKLM, &uninstall, "DisplayName", reg::View::Bits32)
            .or_else(|| reg::string(reg::HKLM, &uninstall, "DisplayName", reg::View::Bits64))
            .unwrap_or_else(|| dir.rsplit('\\').next().unwrap_or(&id).to_string());
        out.push(Found::new(id.clone(), &name, &dir, Launch::url(format!("uplay://launch/{id}/0"))));
    }
    Ok(out)
}
