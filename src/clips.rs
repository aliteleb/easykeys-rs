//! Clipboard history (the "Clipboard History" tool): every text and picture
//! copied is kept, newest first, to paste again (copied files are not, only
//! the recorder's own).
//!
//! - Kept apart from the program and its data.db, in
//!   %LOCALAPPDATA%\InputForge\Clipboard (INPUTFORGE_CLIPS to put it elsewhere):
//!   the list as plain JSON (clips.json), pictures as PNG files beside it.
//!   The older `clips\` folder next to data.db (encrypted list) moves there.
//! - What apps mark as private (password managers set
//!   ExcludeClipboardContentFromMonitorProcessing, or CanIncludeInClipboardHistory
//!   to 0) is never kept.
//! - Copying the same thing again moves it to the top. Pinned items stay on
//!   top; they and the ones put in a group are never dropped.
//! - Old ones can be dropped after some days, and some apps never kept.

pub mod ditto;

use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text,
    Image,
    Files,
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub id: u64,
    pub kind: Kind,
    /// The text, or the files one per line.
    pub text: String,
    /// The same text with its formatting, as the app copied it.
    pub html: Option<Vec<u8>>,
    pub rtf: Option<Vec<u8>>,
    /// Picture size.
    pub w: u32,
    pub h: u32,
    /// When it was last used (copied, pasted from the history, dragged
    /// out), Unix seconds.
    pub time: i64,
    /// When it was first copied.
    pub created: i64,
    pub pinned: bool,
    /// The program it came from ("chrome").
    pub app: String,
    /// To spot the same picture copied again.
    pub hash: u64,
    /// A few words of the user's own, to find it by.
    pub note: String,
    /// The group it was put in (0: none).
    pub group: u64,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub id: u64,
    pub name: String,
}

struct Clips {
    list: Vec<Clip>,
    groups: Vec<Group>,
    next: u64,
}

/// Text InputForge pastes that it made itself (several joined, or changed
/// case): not kept again when it lands on the clipboard.
static SKIP: Mutex<Option<String>> = Mutex::new(None);

pub fn skip_next(text: &str) {
    *SKIP.lock().unwrap() = Some(text.to_string());
}

static CLIPS: OnceLock<Mutex<Clips>> = OnceLock::new();
/// Set while InputForge itself writes the clipboard for a paste.
static PASTING: AtomicBool = AtomicBool::new(false);

fn clips() -> &'static Mutex<Clips> {
    CLIPS.get_or_init(|| Mutex::new(load()))
}

pub fn dir() -> std::path::PathBuf {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = match std::env::var_os("INPUTFORGE_CLIPS") {
            Some(p) => std::path::PathBuf::from(p),
            None => crate::data::data_dir().join("Clipboard"),
        };
        // Where it was kept before: next to data.db.
        let old = crate::data::data_path().with_file_name("clips");
        if old.is_dir() && !d.join("clips.json").exists() && !d.join("clips.db").exists() {
            if let Some(p) = d.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::remove_dir(&d);
            if std::fs::rename(&old, &d).is_err() {
                // Another drive: copy, then drop the old one.
                let _ = std::fs::create_dir_all(&d);
                let mut ok = true;
                for e in std::fs::read_dir(&old).into_iter().flatten().flatten() {
                    ok &= std::fs::copy(e.path(), d.join(e.file_name())).is_ok();
                }
                if ok {
                    let _ = std::fs::remove_dir_all(&old);
                }
            }
        }
        let _ = std::fs::create_dir_all(&d);
        d
    })
    .clone()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn setting_bool(key: &str, default: bool) -> bool {
    crate::app::app().store.lock().unwrap().setting_bool(key, default)
}

/// How long clips are kept, in days (0: for good); the choices in Tools.
pub const KEEP_DAYS: [i64; 7] = [1, 7, 30, 90, 180, 365, 0];
pub const KEEP_DEFAULT: i64 = 30;

fn setting_int(key: &str, default: u64) -> u64 {
    crate::app::app().store.lock().unwrap().settings().get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(default)
}

/// Kept for this many days (0: for good).
pub fn keep_days() -> i64 {
    setting_int("ClipKeepDays", KEEP_DEFAULT as u64) as i64
}

/// Programs whose copies are never kept ("keepass, bitwarden").
fn skipped(app: &str) -> bool {
    let list = crate::app::app().store.lock().unwrap().setting_str("ClipSkip");
    let app = app.to_lowercase();
    !app.is_empty() && list.split([',', ';', '\n']).map(|s| s.trim().trim_end_matches(".exe").to_lowercase()).any(|s| !s.is_empty() && s == app)
}


// ---------------------------------------------------------------- saving

fn b64(v: &Option<Vec<u8>>) -> Value {
    use base64::Engine;
    v.as_ref().map(|b| json!(base64::engine::general_purpose::STANDARD.encode(b))).unwrap_or(Value::Null)
}

fn unb64(v: &Value) -> Option<Vec<u8>> {
    use base64::Engine;
    v.as_str().and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
}

fn load() -> Clips {
    // Plain JSON now; the older one was encrypted (clips.db).
    let path = if dir().join("clips.json").exists() { dir().join("clips.json") } else { dir().join("clips.db") };
    let mut list = Vec::new();
    let mut groups = Vec::new();
    let mut read = false;
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(plain) = crate::data::crypto::open_text(&text)
        && let Ok(doc) = serde_json::from_str::<Value>(&plain)
    {
        read = true;
        // At first it was the list alone; now the list and the groups.
        let items = if doc.is_array() { doc.as_array().cloned().unwrap_or_default() } else { doc["Clips"].as_array().cloned().unwrap_or_default() };
        for g in doc["Groups"].as_array().into_iter().flatten() {
            groups.push(Group { id: g["Id"].as_u64().unwrap_or(0), name: g["Name"].as_str().unwrap_or("").to_string() });
        }
        for v in items {
            let kind = match v["Kind"].as_str() {
                Some("Image") => Kind::Image,
                Some("Files") => Kind::Files,
                _ => Kind::Text,
            };
            list.push(Clip {
                id: v["Id"].as_u64().unwrap_or(0),
                kind,
                text: v["Text"].as_str().unwrap_or("").to_string(),
                html: unb64(&v["Html"]),
                rtf: unb64(&v["Rtf"]),
                w: v["W"].as_u64().unwrap_or(0) as u32,
                h: v["H"].as_u64().unwrap_or(0) as u32,
                time: v["Time"].as_i64().unwrap_or(0),
                // Kept from before there was a date added: the last use stands in.
                created: v["Created"].as_i64().or(v["Time"].as_i64()).unwrap_or(0),
                pinned: v["Pinned"].as_bool().unwrap_or(false),
                app: v["App"].as_str().unwrap_or("").to_string(),
                hash: v["Hash"].as_u64().unwrap_or(0),
                note: v["Note"].as_str().unwrap_or("").to_string(),
                group: v["Group"].as_u64().unwrap_or(0),
            });
        }
    }
    // Copied files aren't kept, only InputForge's own recordings, while they're there.
    list.retain(|c: &Clip| c.kind != Kind::Files || (c.app == OWN && c.text.lines().any(|f| std::path::Path::new(f).exists())));
    let next = list.iter().map(|c| c.id).chain(groups.iter().map(|g| g.id)).max().unwrap_or(0) + 1;
    let mut c = Clips { list, groups, next };
    // Ones put in a group that's gone go back to the history.
    let ids: Vec<u64> = c.groups.iter().map(|g| g.id).collect();
    for x in &mut c.list {
        if x.group != 0 && !ids.contains(&x.group) {
            x.group = 0;
        }
    }
    // The older encrypted list: saved again as plain JSON right away.
    if read && path.extension().is_some_and(|e| e == "db") {
        save(&c);
    }
    c
}

fn save(c: &Clips) {
    let items: Vec<Value> = c
        .list
        .iter()
        .map(|c| {
            json!({
                "Id": c.id, "Kind": format!("{:?}", c.kind), "Text": c.text, "Html": b64(&c.html), "Rtf": b64(&c.rtf),
                "W": c.w, "H": c.h, "Time": c.time, "Created": c.created, "Pinned": c.pinned, "App": c.app, "Hash": c.hash,
                "Note": c.note, "Group": c.group,
            })
        })
        .collect();
    let groups: Vec<Value> = c.groups.iter().map(|g| json!({ "Id": g.id, "Name": g.name })).collect();
    let path = dir().join("clips.json");
    let tmp = path.with_extension("tmp");
    let data = json!({ "Clips": items, "Groups": groups }).to_string();
    if std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
        let _ = std::fs::remove_file(dir().join("clips.db"));
    }
}

pub fn image_path(id: u64) -> std::path::PathBuf {
    dir().join(format!("{id}.png"))
}

/// Whether it stays whatever the limits say.
/// A picture's small copy for the list (raw RGBA), made once.
pub fn thumb_path(id: u64) -> std::path::PathBuf {
    dir().join(format!("{id}.thumb"))
}

/// A clip's picture and its small copy, when it goes.
fn drop_files(id: u64) {
    let _ = std::fs::remove_file(image_path(id));
    let _ = std::fs::remove_file(thumb_path(id));
}

fn kept_for_good(x: &Clip) -> bool {
    x.pinned || x.group != 0
}

/// Drops the ones older than the days kept, and their pictures. (By age,
/// not by count: a busy day doesn't push out last week's.)
fn trim(c: &mut Clips) {
    trim_to(c, keep_days());
}

fn trim_to(c: &mut Clips, days: i64) {
    let oldest = if days > 0 { now() - days * 86400 } else { i64::MIN };
    let mut gone = Vec::new();
    c.list.retain(|x| {
        if kept_for_good(x) {
            return true;
        }
        if x.time < oldest {
            gone.push(x.id);
            false
        } else {
            true
        }
    });
    for id in gone {
        drop_files(id);
    }
}

// ---------------------------------------------------------------- the list, for the popup and the page

/// Last used first, or newest added first (the pinned ones have their own tab).
pub fn list(by_added: bool) -> Vec<Clip> {
    let mut v = clips().lock().unwrap().list.clone();
    if by_added {
        v.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
    } else {
        v.sort_by(|a, b| b.time.cmp(&a.time));
    }
    v
}

/// Clips used from the history (pasted, copied, dragged out): they count as used now.
pub fn used(ids: &[u64]) {
    let t = now();
    change(|c| c.list.iter_mut().filter(|x| ids.contains(&x.id)).for_each(|x| x.time = t));
}

/// The newest first, whatever is pinned (for "paste the one before").
pub fn newest() -> Vec<Clip> {
    let mut v = clips().lock().unwrap().list.clone();
    v.sort_by(|a, b| b.time.cmp(&a.time));
    v
}

pub fn count() -> usize {
    clips().lock().unwrap().list.len()
}

pub fn groups() -> Vec<Group> {
    clips().lock().unwrap().groups.clone()
}

fn change(f: impl FnOnce(&mut Clips)) {
    let mut c = clips().lock().unwrap();
    f(&mut c);
    save(&c);
}

pub fn set_pinned(ids: &[u64], on: bool) {
    change(|c| c.list.iter_mut().filter(|x| ids.contains(&x.id)).for_each(|x| x.pinned = on));
}

pub fn remove(ids: &[u64]) {
    change(|c| {
        c.list.retain(|x| !ids.contains(&x.id));
        for id in ids {
            drop_files(*id);
        }
    });
}

/// New text for a clip (its formatting no longer matches, so it goes), and its note.
pub fn edit(id: u64, text: Option<String>, note: String) {
    change(|c| {
        if let Some(x) = c.list.iter_mut().find(|x| x.id == id) {
            if let Some(t) = text.filter(|t| x.kind == Kind::Text && *t != x.text && !t.trim().is_empty()) {
                x.text = t;
                x.html = None;
                x.rtf = None;
            }
            x.note = note.trim().to_string();
        }
    });
}

/// A new group, with these clips in it. Returns its id.
pub fn new_group(name: &str, ids: &[u64]) -> u64 {
    let mut id = 0;
    change(|c| {
        id = c.next;
        c.next += 1;
        c.groups.push(Group { id, name: name.trim().to_string() });
        c.list.iter_mut().filter(|x| ids.contains(&x.id)).for_each(|x| x.group = id);
    });
    id
}

pub fn rename_group(id: u64, name: &str) {
    change(|c| c.groups.iter_mut().filter(|g| g.id == id).for_each(|g| g.name = name.trim().to_string()));
}

/// The group goes; what was in it goes back to the history.
pub fn remove_group(id: u64) {
    change(|c| {
        c.groups.retain(|g| g.id != id);
        c.list.iter_mut().filter(|x| x.group == id).for_each(|x| x.group = 0);
        trim(c);
    });
}

/// Puts clips in a group (0: out of any group).
pub fn move_to(ids: &[u64], group: u64) {
    change(|c| {
        c.list.iter_mut().filter(|x| ids.contains(&x.id)).for_each(|x| x.group = group);
        trim(c);
    });
}

/// Clears the history (pinned ones, and those in groups, stay).
pub fn clear() {
    change(|c| {
        let gone: Vec<u64> = c.list.iter().filter(|x| !kept_for_good(x)).map(|x| x.id).collect();
        c.list.retain(kept_for_good);
        for id in gone {
            drop_files(id);
        }
    });
}

fn add(mut clip: Clip) {
    let mut c = clips().lock().unwrap();
    // The same thing again: it moves to the top.
    if let Some(i) = c.list.iter().position(|x| x.kind == clip.kind && x.text == clip.text && x.hash == clip.hash) {
        let old = c.list.remove(i);
        clip.id = old.id;
        clip.created = old.created;
        clip.pinned = old.pinned;
        clip.note = old.note;
        clip.group = old.group;
        // Pasted again from the history: it still came from where it first did.
        if clip.app.is_empty() || is_us(&clip.app) {
            clip.app = old.app;
        }
        if clip.html.is_none() {
            clip.html = old.html;
        }
        if clip.rtf.is_none() {
            clip.rtf = old.rtf;
        }
    } else {
        clip.id = c.next;
        c.next += 1;
    }
    c.list.insert(0, clip);
    trim(&mut c);
    save(&c);
}

/// Whether a program name is InputForge itself.
fn is_us(app: &str) -> bool {
    std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase())).is_some_and(|me| me == app.to_lowercase())
}

// ---------------------------------------------------------------- reading the clipboard

pub(crate) fn format(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

pub(crate) unsafe fn bytes_of(fmt: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(fmt).ok()?;
        let g = HGLOBAL(h.0);
        let size = GlobalSize(g);
        let p = GlobalLock(g) as *const u8;
        if p.is_null() || size == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }
}

/// What is on the clipboard now, unless it's private or InputForge put it
/// there. `Err`: another program still has it open.
fn read() -> Result<Option<Clip>, ()> {
    unsafe {
        if !crate::snip::open_clipboard() {
            return Err(());
        }
        let out = read_open();
        let _ = CloseClipboard();
        Ok(out)
    }
}

unsafe fn read_open() -> Option<Clip> {
    unsafe {
        // Private: password managers and apps that ask not to be kept.
        if IsClipboardFormatAvailable(format(w!("ExcludeClipboardContentFromMonitorProcessing"))).is_ok() || IsClipboardFormatAvailable(format(w!("Clipboard Viewer Ignore"))).is_ok() {
            return None;
        }
        let can = format(w!("CanIncludeInClipboardHistory"));
        if IsClipboardFormatAvailable(can).is_ok()
            && let Some(b) = bytes_of(can)
            && b.len() >= 4
            && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0
        {
            return None;
        }
        let mut app = String::new();
        if let Ok(owner) = GetClipboardOwner() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(owner, Some(&mut pid));
            if let Some(p) = crate::engine::foreground::process_path(pid) {
                app = std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            }
        }
        if skipped(&app) {
            return None;
        }
        let base = Clip { id: 0, kind: Kind::Text, text: String::new(), html: None, rtf: None, w: 0, h: 0, time: now(), created: now(), pinned: false, app, hash: 0, note: String::new(), group: 0 };
        // Copied files aren't kept: only text and pictures.
        if IsClipboardFormatAvailable(15).is_ok() {
            return None;
        }
        // Text (with its formatting, when there is some).
        if IsClipboardFormatAvailable(13).is_ok()
            && let Some(b) = bytes_of(13)
        {
            let wide: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            let text = String::from_utf16_lossy(&wide);
            if text.trim().is_empty() {
                return None;
            }
            // Made by InputForge for a paste: not kept again.
            let mut skip = SKIP.lock().unwrap();
            if skip.as_deref() == Some(text.as_str()) {
                *skip = None;
                return None;
            }
            drop(skip);
            let small = |v: Option<Vec<u8>>| v.filter(|b| b.len() < 2_000_000);
            let html = small(bytes_of(format(w!("HTML Format"))));
            let rtf = small(bytes_of(format(w!("Rich Text Format"))));
            return Some(Clip { kind: Kind::Text, text, html, rtf, ..base });
        }
        // A picture.
        if setting_bool("ClipImages", true)
            && IsClipboardFormatAvailable(8).is_ok()
            && let Some(b) = bytes_of(8)
            && let Some((w, h, rgba)) = dib_to_rgba(&b)
        {
            let hash = rgba.iter().step_by(97).fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3)) ^ ((w as u64) << 32 | h as u64);
            return Some(Clip { kind: Kind::Image, text: format!("{w} × {h}"), w, h, hash, html: Some(crate::sysinfo::encode_png(w, h, &rgba)), ..base });
        }
        None
    }
}

/// A CF_DIB (24 or 32 bits) as RGBA, top row first.
pub(crate) fn dib_to_rgba(b: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if b.len() < 40 {
        return None;
    }
    let rd = |o: usize| i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let head = rd(0) as usize;
    let w = rd(4);
    let h = rd(8);
    let bits = u16::from_le_bytes([b[14], b[15]]);
    let comp = rd(16);
    let colors = rd(32) as usize;
    if w <= 0 || h == 0 || w > 16000 || h.abs() > 16000 || !(bits == 24 || bits == 32) {
        return None;
    }
    // BI_BITFIELDS keeps three masks after the header.
    let mut off = head + colors * 4;
    if comp == 3 && head == 40 {
        off += 12;
    }
    let (wu, hu) = (w as usize, h.unsigned_abs() as usize);
    let bpp = bits as usize / 8;
    let stride = (wu * bpp).div_ceil(4) * 4;
    if b.len() < off + stride * hu {
        return None;
    }
    let mut out = vec![0u8; wu * hu * 4];
    // Many apps leave alpha at 0 in a 32-bit DIB: then it's opaque.
    let alpha_used = bits == 32 && (0..hu).any(|y| (0..wu).any(|x| b[off + y * stride + x * 4 + 3] != 0));
    for y in 0..hu {
        let sy = if h > 0 { hu - 1 - y } else { y };
        let row = &b[off + sy * stride..];
        for x in 0..wu {
            let p = &row[x * bpp..];
            let k = (y * wu + x) * 4;
            out[k] = p[2];
            out[k + 1] = p[1];
            out[k + 2] = p[0];
            out[k + 3] = if alpha_used { p[3] } else { 255 };
        }
    }
    Some((wu as u32, hu as u32, out))
}

/// A picture of the history, decoded (for pasting and thumbnails).
pub fn load_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let px = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => px.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        _ => return None,
    };
    Some((w, h, rgba))
}

// ---------------------------------------------------------------- the watcher

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WM_CLIPBOARDUPDATE: u32 = 0x031D;
    if msg == WM_CLIPBOARDUPDATE || msg == WM_TIMER {
        if msg == WM_TIMER {
            unsafe {
                let _ = KillTimer(Some(hwnd), wp.0);
            }
        }
        let now = if setting_bool("ClipOn", true) { read() } else { Ok(None) };
        // Kept open for long by another program: once more, a bit later.
        if now.is_err() && msg == WM_CLIPBOARDUPDATE {
            unsafe {
                SetTimer(Some(hwnd), 1, 1000, None);
            }
        }
        if let Ok(Some(mut c)) = now {
            // Pictures go to a file of their own (the PNG rode along in `html`).
            if c.kind == Kind::Image {
                let png = c.html.take().unwrap_or_default();
                add(c.clone());
                let id = clips().lock().unwrap().list.first().map(|x| x.id).unwrap_or(0);
                if !image_path(id).exists() {
                    let _ = std::fs::write(image_path(id), png);
                }
            } else {
                add(c);
            }
            crate::ui::clips::changed();
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Starts keeping the clipboard history (on a thread of its own).
pub fn start() {
    std::thread::spawn(|| unsafe {
        let _ = clips();
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let class = w!("InputForgeClipboard");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst.into()), None) else { return };
        if AddClipboardFormatListener(hwnd).is_err() {
            crate::log::warn("clipboard history: can't watch the clipboard");
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    });
}

// ---------------------------------------------------------------- pasting

/// Puts a clip on the clipboard. `plain`: the text only, no formatting.
pub fn put(c: &Clip, plain: bool) {
    PASTING.store(true, Ordering::SeqCst);
    match c.kind {
        Kind::Image => {
            if let Ok(bytes) = std::fs::read(image_path(c.id))
                && let Some((w, h, rgba)) = load_png(&bytes)
            {
                let _ = crate::snip::copy_image(w, h, &rgba);
            }
        }
        Kind::Files if !plain => {
            put_files(&c.text);
        }
        _ => unsafe {
            if OpenClipboard(None).is_err() {
                PASTING.store(false, Ordering::SeqCst);
                return;
            }
            let _ = EmptyClipboard();
            let set = |fmt: u32, bytes: &[u8]| {
                if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                    let p = GlobalLock(g) as *mut u8;
                    if !p.is_null() {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
                        let _ = GlobalUnlock(g);
                        let _ = SetClipboardData(fmt, Some(HANDLE(g.0)));
                    }
                }
            };
            let wide: Vec<u8> = c.text.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
            set(13, &wide);
            if !plain {
                if let Some(h) = &c.html {
                    set(format(w!("HTML Format")), h);
                }
                if let Some(r) = &c.rtf {
                    set(format(w!("Rich Text Format")), r);
                }
            }
            let _ = CloseClipboard();
        },
    }
    PASTING.store(false, Ordering::SeqCst);
}

/// The program a recording's clip says it came from.
const OWN: &str = "InputForge";

/// Copies files InputForge made (recordings), and keeps them in the history
/// when `keep`. False when another program holds the clipboard.
pub fn copy_files(paths: &[std::path::PathBuf], keep: bool) -> bool {
    let text = paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
    if text.is_empty() || !put_files(&text) {
        return false;
    }
    if keep && setting_bool("ClipOn", true) {
        add(Clip { id: 0, kind: Kind::Files, text, html: None, rtf: None, w: 0, h: 0, time: now(), created: now(), pinned: false, app: OWN.into(), hash: 0, note: String::new(), group: 0 });
        crate::ui::clips::changed();
    }
    true
}

/// Recordings that were deleted leave the history too.
pub fn files_gone(paths: &[std::path::PathBuf]) {
    let gone = |f: &str| paths.iter().any(|p| p.as_os_str() == f);
    if clips().lock().unwrap().list.iter().any(|c| c.kind == Kind::Files && c.text.lines().any(gone)) {
        change(|c| {
            for x in c.list.iter_mut().filter(|x| x.kind == Kind::Files) {
                x.text = x.text.lines().filter(|f| !gone(f)).collect::<Vec<_>>().join("\n");
            }
            c.list.retain(|x| x.kind != Kind::Files || !x.text.is_empty());
        });
        crate::ui::clips::changed();
    }
}

/// Recordings that were renamed.
pub fn files_moved(moves: &[(std::path::PathBuf, std::path::PathBuf)]) {
    let to = |f: &str| moves.iter().find(|(a, _)| a.as_os_str() == f).map_or(f.to_string(), |(_, b)| b.to_string_lossy().to_string());
    change(|c| {
        for x in c.list.iter_mut().filter(|x| x.kind == Kind::Files) {
            x.text = x.text.lines().map(to).collect::<Vec<_>>().join("\n");
        }
    });
    crate::ui::clips::changed();
}

/// Files, as Explorer copies them (CF_HDROP).
fn put_files(text: &str) -> bool {
    // DROPFILES: offset of the list, a point, "in client area", "wide".
    let mut b: Vec<u8> = Vec::new();
    b.extend_from_slice(&20u32.to_le_bytes());
    b.extend_from_slice(&[0u8; 8]);
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    for f in text.lines() {
        b.extend(f.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes));
    }
    b.extend_from_slice(&[0, 0]);
    unsafe {
        // Another app may still have it open for a moment.
        let mut tries = 0;
        while OpenClipboard(None).is_err() {
            tries += 1;
            if tries == 20 {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        // The files, and that pasting them is a copy, not a move.
        for (fmt, b) in [(15, &b[..]), (format(w!("Preferred DropEffect")), &1u32.to_le_bytes()[..])] {
            if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, b.len()) {
                let p = GlobalLock(g) as *mut u8;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
                    let _ = GlobalUnlock(g);
                    ok |= SetClipboardData(fmt, Some(HANDLE(g.0))).is_ok() && fmt == 15;
                }
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Puts the clip on the clipboard and pastes it into `target`.
pub fn paste(c: &Clip, plain: bool, target: HWND) {
    put(c, plain);
    unsafe {
        if !target.is_invalid() {
            let _ = SetForegroundWindow(target);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(60));
    crate::tools::send_paste();
}

#[cfg(test)]
mod tests {
    #[test]
    fn dib_32_and_24() {
        // 2×1, bottom-up, 24-bit: blue then red.
        let mut b = vec![0u8; 40];
        b[0] = 40;
        b[4] = 2;
        b[8] = 1;
        b[12] = 1;
        b[14] = 24;
        b.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 0]);
        let (w, h, px) = super::dib_to_rgba(&b).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&px[..8], &[0, 0, 255, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn png_round_trip() {
        let rgba = vec![10, 20, 30, 255, 40, 50, 60, 255];
        let png = crate::sysinfo::encode_png(2, 1, &rgba);
        assert_eq!(super::load_png(&png).unwrap(), (2, 1, rgba));
    }
}
