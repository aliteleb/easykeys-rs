//! A backup: one .zip with the parts picked, out of four:
//! - profiles: the settings, profiles, macros and mouse buttons (data.db)
//! - library: the games (library.db, play days, every picture)
//! - boards: the whiteboard's boards
//! - clipboard: the clipboard history (its pictures can take gigabytes)
//!
//! Restoring unpacks it beside the data first (restore-pending) and starts
//! InputForge again. Before anything opens, the next start moves the current
//! data aside (before-restore-<time>) and puts the backup's in its place.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const PENDING: &str = "restore-pending";
const ART: &str = "library/art";
const CLIPS: &str = "Clipboard";
const BOARDS: &str = "whiteboard";

/// Which parts a backup has.
#[derive(Clone, Copy)]
pub struct Parts {
    pub profiles: bool,
    pub library: bool,
    pub boards: bool,
    pub clipboard: bool,
}

fn dir() -> PathBuf {
    crate::data::data_dir()
}

fn playdays() -> PathBuf {
    crate::library::db_path().with_file_name("playdays.json")
}

/// Pictures are compressed already: stored as they are, which is much faster.
fn method(name: &str) -> zip::CompressionMethod {
    let n = name.to_ascii_lowercase();
    if [".jpg", ".jpeg", ".png", ".webp", ".thumb", ".gif"].iter().any(|e| n.ends_with(e)) {
        zip::CompressionMethod::Stored
    } else {
        zip::CompressionMethod::Deflated
    }
}

fn files_in(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// Writes everything to `path`. Returns what's inside (see [`inspect`]).
pub fn export(path: &Path, parts: Parts) -> Result<Value, String> {
    let fail = |e: &dyn std::fmt::Display| crate::trf!("Saving failed: {}", e);
    // The library as one consistent file, even while it's being written.
    let tmp = std::env::temp_dir().join(format!("inputforge-backup-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let games = if !parts.library { 0 } else {
        let c = rusqlite::Connection::open(crate::library::db_path()).map_err(|e| fail(&e))?;
        c.execute("VACUUM INTO ?1", [tmp.to_string_lossy()]).map_err(|e| fail(&e))?;
        c.query_row("SELECT COUNT(*) FROM games", [], |r| r.get::<_, i64>(0)).unwrap_or(0)
    };
    let doc = crate::app::app().store.lock().unwrap().doc.clone();
    let list = |k: &str| doc[k].as_array().map_or(0, |a| a.len());
    let macros = doc["Macros"].as_array().map_or(0, |a| a.iter().filter(|m| m["Group"] != "BuiltIn").count());
    let mut pictures = 0;
    let mut clip_files = 0;
    let mut boards = 0;

    let out = std::fs::File::create(path).map_err(|e| fail(&e))?;
    let mut z = zip::ZipWriter::new(std::io::BufWriter::new(out));
    let add = |z: &mut zip::ZipWriter<_>, name: &str, bytes: &[u8]| -> Result<(), String> {
        let o = zip::write::SimpleFileOptions::default().compression_method(method(name)).large_file(bytes.len() as u64 >= u32::MAX as u64);
        z.start_file(name, o).map_err(|e| fail(&e))?;
        z.write_all(bytes).map_err(|e| fail(&e))
    };
    let r: Result<Value, String> = (|| {
        if parts.profiles {
            add(&mut z, "data.json", serde_json::to_string_pretty(&doc).unwrap_or_default().as_bytes())?;
        }
        if parts.library {
            add(&mut z, "library.db", &std::fs::read(&tmp).map_err(|e| fail(&e))?)?;
            if let Ok(b) = std::fs::read(playdays()) {
                add(&mut z, "playdays.json", &b)?;
            }
        }
        let folders = [(ART, parts.library), (BOARDS, parts.boards), (CLIPS, parts.clipboard)];
        for f in folders.into_iter().filter(|(_, on)| *on).map(|(f, _)| f) {
            let root = dir().join(f);
            for p in files_in(&root) {
                let Ok(rel) = p.strip_prefix(dir()) else { continue };
                let name = rel.to_string_lossy().replace('\\', "/");
                let Ok(b) = std::fs::read(&p) else { continue };
                add(&mut z, &name, &b)?;
                match f {
                    CLIPS => clip_files += 1,
                    BOARDS => boards += (name.starts_with("whiteboard/boards/") && name.ends_with(".json")) as i32,
                    _ => pictures += 1,
                }
            }
        }
        let info = json!({
            "InputForgeBackup": 1,
            "Version": env!("CARGO_PKG_VERSION"),
            "Made": crate::library::now(),
            "parts": { "profiles": parts.profiles, "library": parts.library, "boards": parts.boards, "clipboard": parts.clipboard },
            "profiles": if parts.profiles { list("Profiles") } else { 0 },
            "macros": if parts.profiles { macros } else { 0 },
            "maps": if parts.profiles { list("HardwareMaps") } else { 0 },
            "games": games,
            "pictures": pictures,
            "boards": boards,
            "clips": clip_files,
        });
        add(&mut z, "backup.json", serde_json::to_string_pretty(&info).unwrap_or_default().as_bytes())?;
        z.finish().map_err(|e| fail(&e))?;
        Ok(info)
    })();
    let _ = std::fs::remove_file(&tmp);
    if r.is_err() {
        let _ = std::fs::remove_file(path);
    }
    let mut info = r?;
    info["bytes"] = json!(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
    crate::log::info(&format!("backup: saved {}", path.display()));
    Ok(info)
}

/// What a backup holds, from its backup.json.
pub fn inspect(path: &Path) -> Result<Value, String> {
    let bad = || crate::i18n::tr("This isn't an InputForge backup.");
    let f = std::fs::File::open(path).map_err(|e| crate::trf!("Reading failed: {}", e))?;
    let mut z = zip::ZipArchive::new(f).map_err(|_| bad())?;
    let mut text = String::new();
    z.by_name("backup.json").map_err(|_| bad())?.read_to_string(&mut text).map_err(|_| bad())?;
    let v: Value = serde_json::from_str(&text).map_err(|_| bad())?;
    if v["InputForgeBackup"].is_null() || !["data.json", "library.db", "backup.json"].iter().any(|n| z.by_name(n).is_ok()) {
        return Err(bad());
    }
    Ok(v)
}

/// Unpacks a backup into restore-pending, for the next start to put in place.
pub fn stage(path: &Path) -> Result<(), String> {
    inspect(path)?;
    let fail = |e: &dyn std::fmt::Display| crate::trf!("Restoring failed: {}", e);
    let to = dir().join(PENDING);
    let _ = std::fs::remove_dir_all(&to);
    let f = std::fs::File::open(path).map_err(|e| fail(&e))?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| fail(&e))?;
    let r: Result<(), String> = (|| {
        for i in 0..z.len() {
            let mut e = z.by_index(i).map_err(|e| fail(&e))?;
            // Only names inside the folder (never "..\" or a drive).
            let Some(rel) = e.enclosed_name() else { continue };
            if e.is_dir() {
                continue;
            }
            let p = to.join(rel);
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| fail(&e))?;
            }
            let mut out = std::fs::File::create(&p).map_err(|e| fail(&e))?;
            std::io::copy(&mut e, &mut out).map_err(|e| fail(&e))?;
        }
        Ok(())
    })();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&to);
    }
    r
}

/// At start, before anything is read: puts an unpacked backup in place. The
/// data it replaces goes to before-restore-<time> in the data folder.
pub fn apply_pending() {
    let from = dir().join(PENDING);
    if !from.join("backup.json").is_file() {
        return;
    }
    let keep = dir().join(format!("before-restore-{}", chrono_stamp()));
    if std::fs::create_dir_all(&keep).is_err() {
        return;
    }
    let data = crate::data::data_path();
    let lib = crate::library::db_path();
    let side = |name: &str| PathBuf::from(format!("{}{name}", lib.display()));
    // (what's in the backup, where it goes, where the current one is kept).
    // Only the parts the backup has are replaced.
    let mut swap: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
    if from.join("data.json").is_file() {
        swap.push((from.join("data.json"), data, keep.join("data.db")));
    }
    if from.join("library.db").is_file() {
        swap.push((from.join("library.db"), lib.clone(), keep.join("library.db")));
        swap.push((from.join("library.db-wal"), side("-wal"), keep.join("library.db-wal")));
        swap.push((from.join("library.db-shm"), side("-shm"), keep.join("library.db-shm")));
        swap.push((from.join("playdays.json"), playdays(), keep.join("playdays.json")));
        swap.push((from.join(ART), dir().join(ART), keep.join(ART)));
    }
    for f in [BOARDS, CLIPS] {
        if from.join(f).is_dir() {
            swap.push((from.join(f), dir().join(f), keep.join(f)));
        }
    }
    let mv = |a: &Path, b: &Path| {
        if !a.exists() {
            return;
        }
        if let Some(d) = b.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = std::fs::rename(a, b) {
            crate::log::warn(&format!("restore: couldn't move {} to {}: {e}", a.display(), b.display()));
        }
    };
    for (_, now, kept) in &swap {
        mv(now, kept);
    }
    for (new, now, _) in &swap {
        mv(new, now);
    }
    let _ = std::fs::remove_dir_all(&from);
    crate::log::info(&format!("restore: backup put in place; the data before it is in {}", keep.display()));
}

fn chrono_stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Starts InputForge again: a new copy that waits for this one to close.
pub fn restart_after_exit() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe).arg("--wait-pid").arg(std::process::id().to_string()).spawn().is_ok()
}

/// `--wait-pid <id>`: waits (up to 20 s) for that copy to close.
pub fn wait_for(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, 20_000);
            let _ = CloseHandle(h);
        }
    }
}
