//! Where boards live: the "whiteboard" folder in InputForge's data.
//!
//! boards\<id>.json   a board, with <id>.json.bak from the save before
//! drafts\<id>.json   what was drawn and not saved yet, so it isn't lost when
//!                    the computer goes off; gone once it's saved or let go of
//! thumbs\<id>.jpg    its small picture for the side list
//! index.json         names and dates of all boards, so the list opens fast
//! settings.json      the tools' colors and sizes, the window's place

use crate::board::model::{Board, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static ELSEWHERE: OnceLock<PathBuf> = OnceLock::new();

/// Development pictures and tests keep away from the real boards.
pub fn keep_in(p: PathBuf) {
    let _ = ELSEWHERE.set(p);
}

/// A board's file, by its name: ours, or DWS Whiteboard's.
pub fn is_board_file(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("inkb") || e.eq_ignore_ascii_case("wboard")) && p.is_file()
}

pub fn dir() -> PathBuf {
    ELSEWHERE.get().cloned().unwrap_or_else(|| crate::data::data_dir().join("whiteboard"))
}

fn boards_dir() -> PathBuf {
    dir().join("boards")
}
fn thumbs_dir() -> PathBuf {
    dir().join("thumbs")
}
fn drafts_dir() -> PathBuf {
    dir().join("drafts")
}
fn draft_path(id: &str) -> PathBuf {
    drafts_dir().join(format!("{}.json", safe(id)))
}
pub fn board_path(id: &str) -> PathBuf {
    boards_dir().join(format!("{}.json", safe(id)))
}
pub fn thumb_path(id: &str) -> PathBuf {
    thumbs_dir().join(format!("{}.jpg", safe(id)))
}

/// Ids come from files too: keep them to plain characters.
fn safe(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(64).collect()
}

/// Writes through a temporary file, so a crash never leaves half a file;
/// the old one is kept as .bak when `bak`.
pub fn write_atomic(path: &Path, data: &[u8], bak: bool) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    if bak && path.exists() {
        let _ = std::fs::copy(path, path.with_extension("json.bak"));
    }
    std::fs::rename(&tmp, path)
}

// ---------------------------------------------------------------- index

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub updated: i64,
    /// There's something on it that isn't saved.
    #[serde(skip)]
    pub unsaved: bool,
}

static INDEX: Mutex<Option<Vec<Entry>>> = Mutex::new(None);

fn index_path() -> PathBuf {
    dir().join("index.json")
}

fn load_index() -> Vec<Entry> {
    if let Ok(t) = std::fs::read_to_string(index_path())
        && let Ok(v) = serde_json::from_str::<Vec<Entry>>(&t)
    {
        // Boards copied in by hand (or lost from the index) still show.
        let mut v: Vec<Entry> = v.into_iter().filter(|e| board_path(&e.id).exists()).collect();
        if let Ok(rd) = std::fs::read_dir(boards_dir()) {
            for f in rd.flatten() {
                let p = f.path();
                if p.extension().is_some_and(|e| e == "json")
                    && let Some(id) = p.file_stem().map(|s| s.to_string_lossy().to_string())
                    && !v.iter().any(|e| e.id == id)
                    && let Some(e) = entry_from_file(&p)
                {
                    v.push(e);
                }
            }
        }
        return v;
    }
    rebuild_index()
}

fn entry_from_file(p: &Path) -> Option<Entry> {
    let t = std::fs::read_to_string(p).ok()?;
    let b = Board::from_json(&t).ok()?;
    let id = p.file_stem()?.to_string_lossy().to_string();
    Some(Entry { id, name: b.name, created: b.created, updated: b.updated, unsaved: false })
}

fn rebuild_index() -> Vec<Entry> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(boards_dir()) {
        for f in rd.flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "json")
                && let Some(e) = entry_from_file(&p)
            {
                out.push(e);
            }
        }
    }
    out
}

fn with_index<R>(f: impl FnOnce(&mut Vec<Entry>) -> R) -> R {
    let mut g = INDEX.lock().unwrap();
    if g.is_none() {
        *g = Some(load_index());
    }
    f(g.as_mut().unwrap())
}

fn save_index(v: &[Entry]) {
    if let Ok(t) = serde_json::to_string(v) {
        let _ = write_atomic(&index_path(), t.as_bytes(), false);
    }
}

/// All boards, newest first (with new ones that were never saved, if
/// something is on them).
pub fn list() -> Vec<Entry> {
    let mut v = with_index(|v| v.clone());
    with_drafts(|d| {
        for e in &mut v {
            e.unsaved = d.contains_key(&e.id);
        }
        let new: Vec<Entry> = d.values().filter(|x| !v.iter().any(|e| e.id == x.id)).cloned().collect();
        v.extend(new);
    });
    v.sort_by(|a, b| b.updated.cmp(&a.updated));
    v
}

// ---------------------------------------------------------------- not saved yet

/// The drafts there are, so the list doesn't look for files.
static DRAFTS: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);

fn with_drafts<R>(f: impl FnOnce(&mut HashMap<String, Entry>) -> R) -> R {
    let mut g = DRAFTS.lock().unwrap();
    f(g.get_or_insert_with(|| {
        let files = std::fs::read_dir(drafts_dir()).into_iter().flatten().flatten().map(|f| f.path());
        files.filter(|p| p.extension().is_some_and(|e| e == "json")).filter_map(|p| entry_from_file(&p)).map(|e| (e.id.clone(), Entry { unsaved: true, ..e })).collect()
    }))
}

/// Keeps a board as it is now apart from its file, which stays as it was saved.
pub fn save_draft(b: &Board) -> Result<(), String> {
    let mut b = b.clone();
    b.prune_assets();
    let text = serde_json::to_string(&b).map_err(|e| e.to_string())?;
    write_atomic(&draft_path(&b.id), text.as_bytes(), false).map_err(|e| e.to_string())?;
    with_drafts(|d| d.insert(b.id.clone(), Entry { id: b.id.clone(), name: b.name.clone(), created: b.created, updated: b.updated, unsaved: true }));
    Ok(())
}

pub fn drop_draft(id: &str) {
    if with_drafts(|d| d.remove(id)).is_some() {
        let _ = std::fs::remove_file(draft_path(id));
    }
}

/// A board as it was left.
pub struct Opened {
    pub board: Board,
    /// It has something that isn't in its file.
    pub unsaved: bool,
    /// It has a file.
    pub on_disk: bool,
}

pub fn open(id: &str) -> Result<Opened, String> {
    let on_disk = board_path(id).exists();
    if with_drafts(|d| d.contains_key(id)) {
        match std::fs::read_to_string(draft_path(id)).map_err(|e| e.to_string()).and_then(|t| Board::from_json(&t)) {
            Ok(mut board) => {
                board.id = id.to_string();
                return Ok(Opened { board, unsaved: true, on_disk });
            }
            Err(e) => crate::log::warn(&format!("board {id}: what wasn't saved can't be read: {e}")),
        }
    }
    load(id).map(|board| Opened { board, unsaved: false, on_disk: true })
}

/// The Save button: what's on the board goes to its file.
pub fn commit(b: &Board) -> Result<(), String> {
    save(b)?;
    drop_draft(&b.id);
    Ok(())
}

// ---------------------------------------------------------------- boards

pub fn load(id: &str) -> Result<Board, String> {
    let p = board_path(id);
    let text = std::fs::read_to_string(&p).map_err(|e| e.to_string());
    match text.and_then(|t| Board::from_json(&t)) {
        Ok(mut b) => {
            b.id = id.to_string();
            Ok(b)
        }
        // A broken file: the copy from the save before.
        Err(e) => {
            crate::log::warn(&format!("board {id}: {e}; trying the backup"));
            let t = std::fs::read_to_string(p.with_extension("json.bak")).map_err(|_| e.clone())?;
            let mut b = Board::from_json(&t)?;
            b.id = id.to_string();
            Ok(b)
        }
    }
}

/// Saves a board (call off the UI thread).
pub fn save(b: &Board) -> Result<(), String> {
    write(b, true)
}

/// Only where it was looked at changed: the copy from the save before stays.
pub fn save_view(b: &Board) -> Result<(), String> {
    write(b, false)
}

fn write(b: &Board, bak: bool) -> Result<(), String> {
    let mut b = b.clone();
    b.prune_assets();
    let text = serde_json::to_string(&b).map_err(|e| e.to_string())?;
    write_atomic(&board_path(&b.id), text.as_bytes(), bak).map_err(|e| e.to_string())?;
    with_index(|v| {
        match v.iter_mut().find(|e| e.id == b.id) {
            Some(e) => {
                e.name = b.name.clone();
                e.updated = b.updated;
            }
            None => v.push(Entry { id: b.id.clone(), name: b.name.clone(), created: b.created, updated: b.updated, unsaved: false }),
        }
        save_index(v);
    });
    Ok(())
}

pub fn save_thumb(id: &str, jpeg: Option<&[u8]>) {
    let p = thumb_path(id);
    match jpeg {
        Some(d) => {
            let _ = write_atomic(&p, d, false);
        }
        None => {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// A new name, in its file at once; what isn't saved stays that way.
pub fn rename(id: &str, name: &str) -> Result<(), String> {
    if let Ok(Opened { mut board, unsaved: true, on_disk }) = open(id) {
        board.name = name.to_string();
        save_draft(&board)?;
        if !on_disk {
            return Ok(());
        }
    }
    let mut b = load(id)?;
    b.name = name.to_string();
    b.updated = now_ms();
    save(&b)
}

/// A copy of a board, as it is now, under a new id ("name (copy)").
pub fn duplicate(id: &str, copy_word: &str) -> Result<String, String> {
    let mut b = open(id)?.board;
    b.id = crate::board::model::uid();
    b.name = format!("{} ({copy_word})", b.name);
    b.created = now_ms();
    b.updated = b.created;
    save(&b)?;
    let _ = std::fs::copy(thumb_path(id), thumb_path(&b.id));
    Ok(b.id)
}

/// Moves the board's file to the Recycle Bin (it can be brought back from there).
pub fn delete(id: &str) -> Result<(), String> {
    let p = board_path(id);
    // With what wasn't saved, so it comes back whole.
    if let Ok(Opened { board, unsaved: true, .. }) = open(id) {
        save(&board)?;
    }
    if ELSEWHERE.get().is_some() {
        // A check's made-up board: not for the Recycle Bin.
        std::fs::remove_file(&p).map_err(|e| e.to_string())?;
    } else {
        recycle(&p)?;
    }
    let _ = std::fs::remove_file(p.with_extension("json.bak"));
    let _ = std::fs::remove_file(thumb_path(id));
    drop_draft(id);
    with_index(|v| {
        v.retain(|e| e.id != id);
        save_index(v);
    });
    Ok(())
}

fn recycle(p: &Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
    if !p.exists() {
        return Ok(());
    }
    // Two zeros at the end: the list of names ends there.
    let mut from: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r == 0 { Ok(()) } else { Err(format!("recycle failed ({r})")) }
}

/// Boards made with InkForge (this whiteboard as a program of its own), or
/// with DWS Whiteboard before it, copied in once. They stay where they were.
pub fn import_old() -> usize {
    if let Some(from) = inkforge() {
        let n = import_from(&from);
        if n > 0 {
            return n;
        }
    }
    let Some(appdata) = std::env::var_os("APPDATA") else { return 0 };
    import_boards(&PathBuf::from(appdata).join("DWS Whiteboard").join("boards"))
}

/// InkForge's folder, if it was used here.
fn inkforge() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("InkForge")).filter(|p| p.join("boards").is_dir())
}

/// What its tools were set to.
pub fn old_settings() -> Option<Settings> {
    serde_json::from_str(&std::fs::read_to_string(inkforge()?.join("settings.json")).ok()?).ok()
}

/// Copies the boards and their pictures as they are (names and dates too).
fn import_from(from: &Path) -> usize {
    let mut new = Vec::new();
    for f in std::fs::read_dir(from.join("boards")).into_iter().flatten().flatten() {
        let p = f.path();
        let Some(id) = p.file_stem().map(|s| s.to_string_lossy().to_string()) else { continue };
        if !p.extension().is_some_and(|e| e == "json") || safe(&id) != id || board_path(&id).exists() {
            continue;
        }
        let Some(e) = entry_from_file(&p) else { continue };
        if std::fs::create_dir_all(boards_dir()).is_err() || std::fs::copy(&p, board_path(&id)).is_err() {
            continue;
        }
        let _ = std::fs::create_dir_all(thumbs_dir());
        let _ = std::fs::copy(from.join("thumbs").join(format!("{id}.jpg")), thumb_path(&id));
        new.push(e);
    }
    let n = new.len();
    with_index(|v| {
        for e in new {
            if !v.iter().any(|x| x.id == e.id) {
                v.push(e);
            }
        }
        save_index(v);
    });
    n
}

fn import_boards(old: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(old) else { return 0 };
    let mut n = 0;
    for f in rd.flatten() {
        let p = f.path();
        if !p.extension().is_some_and(|e| e == "json") {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(&p) else { continue };
        let Ok(mut b) = Board::from_json(&t) else { continue };
        if b.id.is_empty() || board_path(&b.id).exists() {
            b.id = crate::board::model::uid();
        }
        if save(&b).is_ok() {
            if let Some(j) = crate::board::render::thumbnail(&b) {
                save_thumb(&b.id, Some(&j));
            }
            n += 1;
        }
    }
    n
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub tool: String,
    pub pen_color: String,
    pub pen_size: f32,
    pub hl_color: String,
    pub hl_size: f32,
    pub ink_shape: bool,
    pub shape: String,
    pub shape_fill: String,
    pub shape_stroke: String,
    pub shape_sw: f32,
    pub line_color: String,
    pub line_sw: f32,
    pub line_start: bool,
    pub line_end: bool,
    pub line_dash: bool,
    pub sticky_color: String,
    pub text_color: String,
    pub text_size: f32,
    pub text_bold: bool,
    pub emoji: String,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            tool: "pen".into(),
            pen_color: "#1f1f1f".into(),
            pen_size: 4.0,
            hl_color: "#ffe066".into(),
            hl_size: 20.0,
            ink_shape: false,
            shape: "rect".into(),
            shape_fill: "transparent".into(),
            shape_stroke: "#1f1f1f".into(),
            shape_sw: 3.0,
            line_color: "#1f1f1f".into(),
            line_sw: 3.0,
            line_start: false,
            line_end: true,
            line_dash: false,
            sticky_color: "#fff3a0".into(),
            text_color: "#1f1f1f".into(),
            text_size: 24.0,
            text_bold: false,
            emoji: "👍".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// White boards show dark.
    pub dark_board: bool,
    /// Boards from InkForge or DWS Whiteboard were looked for.
    pub imported_old: bool,
    /// Window bounds in physical pixels.
    pub win: Option<(i32, i32, u32, u32)>,
    pub maximized: bool,
    /// `win` is from since its window is a small one.
    pub small: bool,
    /// Stays over the other windows.
    pub on_top: bool,
    /// The side list is put away.
    pub list_off: bool,
    /// The board that was open last.
    pub last: String,
    pub opts: Opts,
}

fn settings_path() -> PathBuf {
    dir().join("settings.json")
}

pub fn load_settings() -> Settings {
    std::fs::read_to_string(settings_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_settings(s: &Settings) {
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = write_atomic(&settings_path(), t.as_bytes(), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// InkForge's boards on this computer can all be read (only read).
    #[test]
    #[ignore]
    fn inkforge_here() {
        let Some(from) = inkforge() else { return };
        for f in std::fs::read_dir(from.join("boards")).unwrap().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "json") {
                let b = Board::from_json(&std::fs::read_to_string(&p).unwrap()).unwrap();
                let t = std::time::Instant::now();
                let thumb = crate::board::render::thumbnail(&b).is_some();
                println!("{} items, a small picture: {thumb}, {} ms", b.items.len(), t.elapsed().as_millis());
            }
        }
        println!("settings: {}", old_settings().is_some());
    }

    /// Everything a board goes through, in a folder of its own.
    #[test]
    fn boards_are_kept_and_brought_in() {
        let root = std::env::temp_dir().join(format!("inputforge-boards-{}", std::process::id()));
        keep_in(root.join("whiteboard"));
        // A board of InkForge's, and something in its folder that isn't one.
        let old = root.join("InkForge");
        let mut b = Board::new("Plans");
        b.items = crate::board::templates::instantiate("flowchart", false, 0.0, 0.0);
        b.updated = 1_700_000_000_000;
        std::fs::create_dir_all(old.join("boards")).unwrap();
        std::fs::create_dir_all(old.join("thumbs")).unwrap();
        let file = old.join("boards").join(format!("{}.json", b.id));
        std::fs::write(&file, serde_json::to_string(&b).unwrap()).unwrap();
        std::fs::write(old.join("boards").join("notes.json"), "not a board").unwrap();
        std::fs::write(old.join("thumbs").join(format!("{}.jpg", b.id)), [1, 2, 3]).unwrap();
        let before = std::fs::read(&file).unwrap();
        assert_eq!(import_from(&old), 1);
        // Once: a second time brings nothing, and the original is as it was.
        assert_eq!(import_from(&old), 0);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let l = list();
        assert_eq!((l.len(), l[0].name.as_str(), l[0].updated), (1, "Plans", 1_700_000_000_000));
        assert_eq!(std::fs::read(thumb_path(&b.id)).unwrap(), [1, 2, 3]);
        assert_eq!(load(&b.id).unwrap().items.len(), b.items.len());

        rename(&b.id, "Plans 2").unwrap();
        let copy = duplicate(&b.id, "copy").unwrap();
        assert_eq!(list().iter().map(|e| e.name.clone()).collect::<std::collections::HashSet<_>>(), ["Plans 2".to_string(), "Plans 2 (copy)".to_string()].into());
        assert_ne!(copy, b.id);

        // A file broken half way: the one from the save before.
        let mut c = load(&copy).unwrap();
        c.name = "Third".into();
        save(&c).unwrap();
        std::fs::write(board_path(&copy), "{\"name\": \"Thi").unwrap();
        assert_eq!(load(&copy).unwrap().name, "Plans 2 (copy)");

        // What isn't saved is apart from the file until it is.
        let drawn = |id: &str| (load(id).map(|b| b.items.len()).unwrap_or(0), open(id).map(|o| (o.board.items.len(), o.unsaved, o.on_disk)).unwrap_or_default());
        let n = b.items.len();
        let mut d = open(&b.id).unwrap().board;
        d.items.truncate(n - 1);
        save_draft(&d).unwrap();
        assert_eq!(drawn(&b.id), (n, (n - 1, true, true)));
        assert!(list().iter().find(|e| e.id == b.id).unwrap().unsaved);
        // As the program finds it the next time it starts.
        *DRAFTS.lock().unwrap() = None;
        assert_eq!(drawn(&b.id), (n, (n - 1, true, true)));
        rename(&b.id, "Plans 3").unwrap();
        assert_eq!((load(&b.id).unwrap().name, open(&b.id).unwrap().board.name), ("Plans 3".to_string(), "Plans 3".to_string()));
        assert_eq!(drawn(&b.id), (n, (n - 1, true, true)));
        // Let go of; then done again and saved.
        drop_draft(&b.id);
        assert_eq!(drawn(&b.id), (n, (n, false, true)));
        save_draft(&d).unwrap();
        commit(&d).unwrap();
        assert_eq!(drawn(&b.id), (n - 1, (n - 1, false, true)));
        assert!(!draft_path(&b.id).exists());
        // A new board, not saved yet: in the list, without a file.
        let new = Board::new("New");
        save_draft(&new).unwrap();
        assert!(list().iter().any(|e| e.id == new.id && e.unsaved) && !board_path(&new.id).exists());
        delete(&new.id).unwrap();
        assert!(!list().iter().any(|e| e.id == new.id) && !draft_path(&new.id).exists());

        assert!(is_board_file(&{ let p = root.join("a.INKB"); std::fs::write(&p, b.to_file_json()).unwrap(); p }));
        assert!(!is_board_file(&file) && !is_board_file(&root.join("gone.inkb")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
