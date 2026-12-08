//! Xbox / Microsoft Store PC games. Playnite asks the Xbox account online;
//! here it is all on this PC: every installed app package whose folder holds
//! a MicrosoftGame.config is a game (that file is what makes a package a PC
//! game). Started with `shell:AppsFolder\<family>!<app id>`.

use super::super::{Found, Launch, reg};
use super::{Scan, file_exists};

const PACKAGES: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

pub fn scan() -> Scan {
    let Some(list) = reg::Key::open(reg::HKCU, PACKAGES, reg::View::Native) else { return Ok(Vec::new()) };
    let mut out: Vec<Found> = Vec::new();
    for full in list.subkeys() {
        // Name_Version_Arch_Resource_Publisher; resource packs and frameworks aren't apps.
        let parts: Vec<&str> = full.split('_').collect();
        if parts.len() != 5 || !parts[3].is_empty() {
            continue;
        }
        let Some(key) = list.sub(&full) else { continue };
        let Some(root) = key.string("PackageRootFolder").map(|r| reg::clean_dir(&r)) else { continue };
        let config_path = format!("{root}\\MicrosoftGame.config");
        if !file_exists(&config_path) {
            continue;
        }
        let config = read_text(&config_path);
        let family = format!("{}_{}", parts[0], parts[4]);
        if out.iter().any(|f| f.game_id == family) {
            continue;
        }
        let app_id = attr(&config, "<Executable", "Id").or_else(|| key.subkeys().into_iter().next()).unwrap_or_else(|| "App".into());
        let name = attr(&config, "<ShellVisuals", "DefaultDisplayName")
            .map(|n| resolve(&full, parts[0], &n))
            .filter(|n| !n.is_empty() && !n.starts_with("ms-resource:"))
            .or_else(|| key.string("DisplayName").map(|n| resolve(&full, parts[0], &n)).filter(|n| !n.is_empty() && !n.starts_with("ms-resource:")))
            .unwrap_or_else(|| parts[0].rsplit('.').next().unwrap_or(parts[0]).to_string());
        let exe = attr(&config, "<Executable", "Name").map(|x| format!("{root}\\{}", x.replace('/', "\\"))).unwrap_or_default();
        out.push(Found::new(family.clone(), &name, &root, Launch::url(format!("shell:AppsFolder\\{family}!{app_id}"))).with_exe(&exe));
    }
    Ok(out)
}

/// The file as text, whether UTF-8 or UTF-16 (configs come in both).
fn read_text(path: &str) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes)).into_owned()
}

/// `attr="value"` on the first `tag` element.
fn attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let start = xml.find(tag)?;
    let end = xml[start..].find('>').map(|e| start + e)?;
    let el = &xml[start..end];
    let needle = format!("{attr}=\"");
    let at = el.find(&needle)? + needle.len();
    let v = el[at..].split('"').next()?;
    Some(v.replace("&amp;", "&").replace("&apos;", "'").replace("&quot;", "\""))
}

/// An "ms-resource:" name, read from the package's resources.
fn resolve(full: &str, name: &str, value: &str) -> String {
    let Some(res) = value.strip_prefix("ms-resource:") else { return value.to_string() };
    let uri = if res.starts_with("//") {
        format!("ms-resource:{res}")
    } else if res.starts_with('/') {
        format!("ms-resource://{name}{res}")
    } else {
        format!("ms-resource://{name}/Resources/{res}")
    };
    let src = windows::core::HSTRING::from(format!("@{{{full}?{uri}}}"));
    let mut buf = [0u16; 512];
    match unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(&src, &mut buf, None) } {
        Ok(()) => {
            let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        }
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_game_config() {
        let x = r#"<Game configVersion="1"><Executable Name="Game/Forza.exe" Id="Game" /><ShellVisuals DefaultDisplayName="Forza Horizon 5" /></Game>"#;
        assert_eq!(attr(x, "<Executable", "Id").as_deref(), Some("Game"));
        assert_eq!(attr(x, "<Executable", "Name").as_deref(), Some("Game/Forza.exe"));
        assert_eq!(attr(x, "<ShellVisuals", "DefaultDisplayName").as_deref(), Some("Forza Horizon 5"));
    }
}
