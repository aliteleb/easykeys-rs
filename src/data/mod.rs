mod builtin;
pub mod crypto;
pub mod model;
pub mod store;

pub use model::{Config, Key, Macro, MacroKind, Model, Profile, Step};
pub use store::{Store, ensure_schema};

/// The one folder all of InputForge's data lives in, wherever the program is
/// run from: %LOCALAPPDATA%\InputForge (data.db, the log, the clipboard).
///
/// The app was called Easy Keys before: the first time, its folder
/// (%LOCALAPPDATA%\Easy Keys) moves here whole.
pub fn data_dir() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
        let d = base.as_ref().map(|p| p.join("InputForge")).unwrap_or_else(|| r"C:\InputForge".into());
        if !d.exists()
            && let Some(old) = base.map(|p| p.join(OLD_NAME)).filter(|o| o.is_dir())
            && std::fs::rename(&old, &d).is_err()
        {
            // Something holds a file in it: copy instead, the old one stays.
            copy_dir(&old, &d);
        }
        if !d.join("inputforge.log").exists() {
            let _ = std::fs::rename(d.join("easykeys.log"), d.join("inputforge.log"));
        }
        let _ = std::fs::create_dir_all(&d);
        d
    })
    .clone()
}

/// The app's name before it was InputForge.
pub const OLD_NAME: &str = "Easy Keys";

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    let _ = std::fs::create_dir_all(to);
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            let _ = std::fs::copy(&p, to.join(e.file_name()));
        }
    }
}

/// Where data.db lives: `INPUTFORGE_DATA` if set, else in [`data_dir`].
///
/// Earlier versions (and the C# one) kept it next to the program: the first
/// time, the newest such copy (beside this exe, or in the installed folder)
/// is copied here; the old file stays where it was.
pub fn data_path() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("INPUTFORGE_DATA") {
        return p.into();
    }
    static PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let path = data_dir().join("data.db");
        if !path.exists() {
            let mut old: Vec<std::path::PathBuf> = Vec::new();
            if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf())) {
                old.push(d.join("data.db"));
            }
            if let Some(l) = std::env::var_os("LOCALAPPDATA") {
                old.push(std::path::PathBuf::from(l).join("Programs").join(OLD_NAME).join("data.db"));
            }
            let newest = old.into_iter().filter_map(|p| std::fs::metadata(&p).and_then(|m| m.modified()).ok().map(|t| (t, p))).max_by_key(|(t, _)| *t);
            if let Some((_, p)) = newest {
                let _ = std::fs::copy(p, &path);
            }
        }
        path
    })
    .clone()
}
