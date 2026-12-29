//! A game added by hand: an exe the user picked (or dropped on the page).

use super::super::{Found, Launch};

/// Exe names that say nothing about the game: its folder names it instead.
const GENERIC: [&str; 12] = ["game", "launcher", "start", "play", "run", "main", "client", "bin", "win64", "win32", "x64", "binaries"];

/// Names version info often has that aren't the game's.
const NOT_NAMES: [&str; 8] = ["", "game", "launcher", "unreal engine", "unity", "bootstrappackagedgame", "epic games launcher", "steam"];

pub fn from_file(path: &str) -> Result<Found, String> {
    let p = std::path::Path::new(path);
    if !p.is_file() {
        return Err("file not found".into());
    }
    let full = std::fs::canonicalize(p).map(|c| c.to_string_lossy().trim_start_matches(r"\\?\").to_string()).unwrap_or_else(|_| path.to_string());
    let dir = std::path::Path::new(&full).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
    let name = version_name(&full).unwrap_or_else(|| name_from_path(&full));
    // The same exe always gets the same id: adding it twice keeps one game.
    let id = format!("{:016x}", fnv(&full.to_lowercase()));
    let mut launch = Launch::file(&full, "");
    launch.dir = dir.clone();
    Ok(Found::new(id, &name, &dir, launch).with_exe(&full))
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// What a program calls itself, or its file's name made readable.
pub fn app_name(path: &str) -> String {
    version_name(path).unwrap_or_else(|| name_from_path(path))
}

/// The exe's own product name, when it has a real one.
pub fn version_name(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows::core::HSTRING;
    let file = HSTRING::from(path);
    let size = unsafe { GetFileVersionInfoSizeW(&file, None) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    unsafe { GetFileVersionInfoW(&file, None, size, data.as_mut_ptr() as _) }.ok()?;
    let query = |sub: &str| -> Option<(*const u8, u32)> {
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let ok = unsafe { VerQueryValueW(data.as_ptr() as _, &HSTRING::from(sub), &mut ptr, &mut len) }.as_bool();
        (ok && !ptr.is_null() && len > 0).then_some((ptr as *const u8, len))
    };
    let (tp, tl) = query(r"\VarFileInfo\Translation")?;
    if tl < 4 {
        return None;
    }
    let pair = unsafe { std::slice::from_raw_parts(tp as *const u16, 2) };
    let (lang, cp) = (pair[0], pair[1]);
    for field in ["ProductName", "FileDescription"] {
        let Some((sp, sl)) = query(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{field}")) else { continue };
        let chars = unsafe { std::slice::from_raw_parts(sp as *const u16, sl as usize) };
        let end = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
        let v = String::from_utf16_lossy(&chars[..end]).trim().to_string();
        let low = v.to_lowercase();
        if !NOT_NAMES.contains(&low.as_str()) && !low.contains("operating system") && v.chars().any(|c| c.is_alphabetic()) {
            return Some(v);
        }
    }
    None
}

/// "D:\Games\Hollow Knight\hollow_knight.exe" gives "Hollow Knight"-ish: the
/// exe's name made readable, or its folder's when the exe's says nothing.
pub fn name_from_path(path: &str) -> String {
    let p = std::path::Path::new(path);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // Words apart; all lower case ("hollow_knight") gets capitals.
    let readable = |s: &str| {
        let lower = !s.chars().any(|c| c.is_uppercase());
        s.replace(['_', '-', '.'], " ")
            .split_whitespace()
            .map(|w| {
                let mut c = w.chars();
                match (lower, c.next()) {
                    (true, Some(f)) => f.to_uppercase().chain(c).collect(),
                    _ => w.to_string(),
                }
            })
            .collect::<Vec<String>>()
            .join(" ")
    };
    let low = stem.to_lowercase();
    let generic = GENERIC.contains(&low.as_str()) || low.ends_with("-win64-shipping") || low.ends_with("_x64") || low.len() <= 2;
    if !generic {
        return readable(&stem);
    }
    // Up the folders past bin\x64-like ones.
    for dir in p.ancestors().skip(1) {
        let n = dir.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if !n.is_empty() && !GENERIC.contains(&n.to_lowercase().as_str()) {
            return readable(&n);
        }
    }
    readable(&stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_paths() {
        assert_eq!(name_from_path(r"D:\Games\Hollow Knight\hollow_knight.exe"), "Hollow Knight");
        assert_eq!(name_from_path(r"D:\Games\Elden Ring\Game\game.exe"), "Elden Ring");
        assert_eq!(name_from_path(r"D:\Games\My Game\Binaries\Win64\launcher.exe"), "My Game");
    }
}
