//! Bringing in the history of Ditto (the clipboard manager), if it's installed.
//!
//! - Ditto keeps its clips in an SQLite file. Where: `DBPath3` in its
//!   Ditto.Settings (UTF-16 INI; the Store version keeps it under its
//!   package's LocalCache), else %APPDATA%\Ditto\Ditto.db.
//! - `Main` has a row per clip (and per group, `bIsGroup`); `Data` the
//!   clipboard formats of each. Text comes from CF_UNICODETEXT (else the
//!   clip's own text, `mText`), pictures from CF_DIB (or PNG).
//! - Its groups become groups here (nested ones as "Parent / Child"), its
//!   "never delete" clips are pinned, its quick-paste text the note.
//! - Ones already here aren't added twice, so bringing it in again is safe.
//! - How long Ditto kept clips becomes how long they're kept here, if longer.

use super::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Found {
    pub db: PathBuf,
    /// How long Ditto keeps clips, in days (0: for good).
    pub days: i64,
}

pub struct Done {
    pub added: usize,
    pub had: usize,
    pub groups: usize,
    /// How long clips are kept now (the longer of ours and Ditto's).
    pub days: i64,
}

fn read_ini(path: &Path) -> Option<HashMap<String, String>> {
    let b = std::fs::read(path).ok()?;
    let text = if b.starts_with(&[0xff, 0xfe]) {
        let w: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&w)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    };
    let mut out = HashMap::new();
    let mut top = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            top = line.eq_ignore_ascii_case("[Ditto]");
        } else if top && let Some((k, v)) = line.split_once('=') {
            out.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    Some(out)
}

fn settings_files() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        // The Store version.
        if let Ok(rd) = std::fs::read_dir(Path::new(&local).join("Packages")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().to_lowercase().contains("ditto") {
                    v.push(e.path().join(r"LocalCache\Local\Ditto_WindowsApp\Ditto.Settings"));
                }
            }
        }
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        v.push(Path::new(&roaming).join(r"Ditto\Ditto.Settings"));
    }
    v
}

/// Where Ditto's history is, if Ditto is (or was) installed.
pub fn find() -> Option<Found> {
    for s in settings_files() {
        let Some(ini) = read_ini(&s) else { continue };
        let mut days = 0;
        if ini.get("checkforexpiredentries").map(|v| v != "0").unwrap_or(true) {
            days = ini.get("expiredentries").and_then(|v| v.parse().ok()).unwrap_or(5);
        }
        let mut db = ini.get("dbpath3").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| "Ditto.db".into());
        if db.is_relative() {
            db = s.parent().unwrap_or(Path::new(".")).join(db);
        }
        if db.exists() {
            return Some(Found { db, days });
        }
    }
    let db = Path::new(&std::env::var_os("APPDATA")?).join(r"Ditto\Ditto.db");
    db.exists().then_some(Found { db, days: 5 })
}

/// The longer of two "kept for" days (0 is for good), rounded up to a choice.
pub fn longer(a: i64, b: i64) -> i64 {
    if a <= 0 || b <= 0 {
        return 0;
    }
    let d = a.max(b);
    KEEP_DAYS.iter().copied().find(|c| *c >= d).unwrap_or(0)
}

struct Item {
    clip: Clip,
    /// PNG of a picture, written next to the list once it has an id.
    png: Option<Vec<u8>>,
    /// Ditto's group (0: none).
    parent: i64,
}

fn image_hash(w: u32, h: u32, rgba: &[u8]) -> u64 {
    rgba.iter().step_by(97).fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3)) ^ ((w as u64) << 32 | h as u64)
}

fn read_db(path: &Path) -> Result<(Vec<Item>, Vec<(i64, String, i64)>), String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(10));
    let mut groups = Vec::new();
    {
        let mut q = db.prepare("SELECT lID, IFNULL(mText,''), IFNULL(lParentID,0) FROM Main WHERE bIsGroup = 1").map_err(|e| e.to_string())?;
        let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).map_err(|e| e.to_string())?;
        groups.extend(rows.flatten());
    }
    let mut items = Vec::new();
    let mut main = db
        .prepare("SELECT lID, IFNULL(lDate,0), IFNULL(lastPasteDate,0), IFNULL(mText,''), IFNULL(lDontAutoDelete,0), IFNULL(lParentID,0), IFNULL(QuickPasteText,'') FROM Main WHERE IFNULL(bIsGroup,0) = 0")
        .map_err(|e| e.to_string())?;
    let mut data = db.prepare("SELECT strClipBoardFormat, ooData FROM Data WHERE lParentID = ?1").map_err(|e| e.to_string())?;
    let rows = main
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, String>(6)?))
        })
        .map_err(|e| e.to_string())?;
    for (id, date, pasted, mtext, keep, parent, quick) in rows.flatten() {
        let mut formats: HashMap<String, Vec<u8>> = HashMap::new();
        if let Ok(rs) = data.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))) {
            for (f, b) in rs.flatten() {
                if let Some(b) = b {
                    formats.insert(f, b);
                }
            }
        }
        let parent = if parent > 0 { parent } else { 0 };
        let base = Clip {
            id: 0,
            kind: Kind::Text,
            text: String::new(),
            html: None,
            rtf: None,
            w: 0,
            h: 0,
            time: date.max(pasted),
            created: date,
            pinned: keep > 0 && parent == 0,
            app: "ditto".into(),
            hash: 0,
            note: quick.trim().to_string(),
            group: 0,
        };
        // Text first (with its formatting), like a copy is read.
        let text = if let Some(b) = formats.get("CF_UNICODETEXT") {
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            Some(String::from_utf16_lossy(&w))
        } else if formats.contains_key("CF_TEXT") || formats.contains_key("CF_OEMTEXT") {
            Some(mtext.clone())
        } else {
            None
        };
        if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
            let small = |v: Option<&Vec<u8>>| v.filter(|b| b.len() < 2_000_000).cloned();
            let html = small(formats.get("HTML Format"));
            let rtf = small(formats.get("Rich Text Format"));
            items.push(Item { clip: Clip { kind: Kind::Text, text, html, rtf, ..base }, png: None, parent });
            continue;
        }
        let pic = formats.get("CF_DIB").and_then(|b| dib_to_rgba(b)).or_else(|| formats.get("PNG").and_then(|b| load_png(b)));
        if let Some((w, h, rgba)) = pic {
            let hash = image_hash(w, h, &rgba);
            let png = crate::sysinfo::encode_png(w, h, &rgba);
            items.push(Item { clip: Clip { kind: Kind::Image, text: format!("{w} × {h}"), w, h, hash, ..base }, png: Some(png), parent });
        }
    }
    Ok((items, groups))
}

/// Brings in everything from Ditto's history (slow for a big one: run it off
/// the UI thread). `keep` is how long clips are kept here now.
pub fn import(found: &Found, keep: i64) -> Result<Done, String> {
    let (items, dgroups) = read_db(&found.db)?;
    let days = longer(keep, found.days);
    // Ditto's group names, nested ones under their parents'.
    let by_id: HashMap<i64, (String, i64)> = dgroups.iter().map(|(id, n, p)| (*id, (n.clone(), *p))).collect();
    let full_name = |mut id: i64| {
        let mut parts = Vec::new();
        while let Some((n, p)) = by_id.get(&id) {
            parts.push(n.trim().to_string());
            if parts.len() > 8 || *p <= 0 {
                break;
            }
            id = *p;
        }
        parts.reverse();
        parts.join(" / ")
    };
    let mut c = clips().lock().unwrap();
    let mut map: HashMap<i64, u64> = HashMap::new();
    let mut new_groups = 0;
    let (mut added, mut had) = (0, 0);
    for it in items {
        let mut clip = it.clip;
        if it.parent > 0 && by_id.contains_key(&it.parent) {
            let gid = match map.get(&it.parent) {
                Some(g) => *g,
                None => {
                    let name = full_name(it.parent);
                    let g = match c.groups.iter().find(|g| g.name == name) {
                        Some(g) => g.id,
                        None => {
                            let id = c.next;
                            c.next += 1;
                            c.groups.push(Group { id, name });
                            new_groups += 1;
                            id
                        }
                    };
                    map.insert(it.parent, g);
                    g
                }
            };
            clip.group = gid;
        }
        if let Some(x) = c.list.iter_mut().find(|x| x.kind == clip.kind && x.text == clip.text && x.hash == clip.hash) {
            // Already here: keep what it had, take Ditto's group or pin if it had none.
            if x.group == 0 && clip.group != 0 {
                x.group = clip.group;
            }
            x.pinned |= clip.pinned && x.group == 0;
            if x.note.is_empty() {
                x.note = clip.note;
            }
            had += 1;
            continue;
        }
        clip.id = c.next;
        c.next += 1;
        if let Some(png) = it.png
            && std::fs::write(image_path(clip.id), png).is_err()
        {
            continue;
        }
        c.list.push(clip);
        added += 1;
    }
    trim_to(&mut c, days);
    save(&c);
    Ok(Done { added, had, groups: new_groups, days })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longer_rounds_up() {
        assert_eq!(longer(30, 365), 365);
        assert_eq!(longer(30, 5), 30);
        assert_eq!(longer(30, 40), 90);
        assert_eq!(longer(0, 7), 0);
        assert_eq!(longer(30, 0), 0);
        assert_eq!(longer(30, 999), 0);
    }

    /// A copy of a real Ditto.db: `DITTO_DB=… cargo test ditto_reads -- --ignored`.
    #[test]
    #[ignore]
    fn ditto_reads() {
        let path = std::env::var("DITTO_DB").unwrap();
        let (items, groups) = read_db(Path::new(&path)).unwrap();
        let pics = items.iter().filter(|i| i.clip.kind == Kind::Image).count();
        let grouped = items.iter().filter(|i| i.parent > 0).count();
        let pinned = items.iter().filter(|i| i.clip.pinned).count();
        println!("{} clips, {pics} pictures, {} groups, {grouped} in groups, {pinned} pinned", items.len(), groups.len());
        assert!(!items.is_empty());
    }
}
