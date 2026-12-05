//! Clipboard history (the "Clipboard History" tool): every text, picture
//! and file list copied is kept, newest first, to paste again from a popup.
//!
//! - Kept next to data.db in `clips\`: the list encrypted like data.db,
//!   pictures as PNG files beside it.
//! - What apps mark as private (password managers set
//!   ExcludeClipboardContentFromMonitorProcessing, or CanIncludeInClipboardHistory
//!   to 0) is never kept.
//! - Copying the same thing again moves it to the top. Pinned items stay on
//!   top and are never dropped.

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
    /// When it was (last) copied, Unix seconds.
    pub time: i64,
    pub pinned: bool,
    /// The program it came from ("chrome").
    pub app: String,
    /// To spot the same picture copied again.
    pub hash: u64,
}

struct Clips {
    list: Vec<Clip>,
    next: u64,
}

static CLIPS: OnceLock<Mutex<Clips>> = OnceLock::new();
/// Set while Easy Keys itself writes the clipboard for a paste.
static PASTING: AtomicBool = AtomicBool::new(false);

fn clips() -> &'static Mutex<Clips> {
    CLIPS.get_or_init(|| Mutex::new(load()))
}

pub fn dir() -> std::path::PathBuf {
    let d = crate::data::data_path().parent().map(|p| p.join("clips")).unwrap_or_else(|| "clips".into());
    let _ = std::fs::create_dir_all(&d);
    d
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn setting_bool(key: &str, default: bool) -> bool {
    crate::app::app().store.lock().unwrap().setting_bool(key, default)
}

/// How many are kept (pinned ones aside).
pub const MAX_CHOICES: [usize; 5] = [50, 100, 200, 500, 1000];

fn max_items() -> usize {
    let i = crate::app::app().store.lock().unwrap().settings().get("ClipMax").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(2) as usize;
    MAX_CHOICES[i.min(MAX_CHOICES.len() - 1)]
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
    let path = dir().join("clips.db");
    let mut list = Vec::new();
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(plain) = crate::data::crypto::decrypt(&text)
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&plain)
    {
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
                pinned: v["Pinned"].as_bool().unwrap_or(false),
                app: v["App"].as_str().unwrap_or("").to_string(),
                hash: v["Hash"].as_u64().unwrap_or(0),
            });
        }
    }
    let next = list.iter().map(|c| c.id).max().unwrap_or(0) + 1;
    Clips { list, next }
}

fn save(list: &[Clip]) {
    let items: Vec<Value> = list
        .iter()
        .map(|c| {
            json!({
                "Id": c.id, "Kind": format!("{:?}", c.kind), "Text": c.text, "Html": b64(&c.html), "Rtf": b64(&c.rtf),
                "W": c.w, "H": c.h, "Time": c.time, "Pinned": c.pinned, "App": c.app, "Hash": c.hash,
            })
        })
        .collect();
    let path = dir().join("clips.db");
    let tmp = path.with_extension("tmp");
    let data = crate::data::crypto::encrypt(&Value::Array(items).to_string());
    if std::fs::write(&tmp, data).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn image_path(id: u64) -> std::path::PathBuf {
    dir().join(format!("{id}.png"))
}

/// Drops the oldest unpinned ones over the limit, and their pictures.
fn trim(c: &mut Clips) {
    let max = max_items();
    let mut kept = 0;
    let mut gone = Vec::new();
    c.list.retain(|x| {
        if x.pinned {
            return true;
        }
        kept += 1;
        if kept > max {
            gone.push(x.id);
            false
        } else {
            true
        }
    });
    for id in gone {
        let _ = std::fs::remove_file(image_path(id));
    }
}

// ---------------------------------------------------------------- the list, for the popup and the page

pub fn list() -> Vec<Clip> {
    let c = clips().lock().unwrap();
    // Pinned first, then newest first.
    let mut v = c.list.clone();
    v.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.time.cmp(&a.time)));
    v
}

pub fn count() -> usize {
    clips().lock().unwrap().list.len()
}

pub fn set_pinned(id: u64, on: bool) {
    let mut c = clips().lock().unwrap();
    if let Some(x) = c.list.iter_mut().find(|x| x.id == id) {
        x.pinned = on;
    }
    save(&c.list);
}

pub fn remove(id: u64) {
    let mut c = clips().lock().unwrap();
    c.list.retain(|x| x.id != id);
    let _ = std::fs::remove_file(image_path(id));
    save(&c.list);
}

/// Clears the history (pinned ones stay).
pub fn clear() {
    let mut c = clips().lock().unwrap();
    let gone: Vec<u64> = c.list.iter().filter(|x| !x.pinned).map(|x| x.id).collect();
    c.list.retain(|x| x.pinned);
    for id in gone {
        let _ = std::fs::remove_file(image_path(id));
    }
    save(&c.list);
}

fn add(mut clip: Clip) {
    let mut c = clips().lock().unwrap();
    // The same thing again: it moves to the top.
    if let Some(i) = c.list.iter().position(|x| x.kind == clip.kind && x.text == clip.text && x.hash == clip.hash) {
        let old = c.list.remove(i);
        clip.id = old.id;
        clip.pinned = old.pinned;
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
    let id = clip.id;
    c.list.insert(0, clip);
    trim(&mut c);
    save(&c.list);
    drop(c);
    let _ = id;
}

// ---------------------------------------------------------------- reading the clipboard

fn format(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

unsafe fn bytes_of(fmt: u32) -> Option<Vec<u8>> {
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

/// What is on the clipboard now, unless it's private or Easy Keys put it there.
fn read() -> Option<Clip> {
    unsafe {
        // Another app may still have it open for a moment.
        let mut open = false;
        for _ in 0..10 {
            if OpenClipboard(None).is_ok() {
                open = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if !open {
            return None;
        }
        let out = read_open();
        let _ = CloseClipboard();
        out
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
        let base = Clip { id: 0, kind: Kind::Text, text: String::new(), html: None, rtf: None, w: 0, h: 0, time: now(), pinned: false, app, hash: 0 };
        // Files.
        if IsClipboardFormatAvailable(15).is_ok()
            && let Ok(h) = GetClipboardData(15)
        {
            use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
            let drop = HDROP(h.0);
            let n = DragQueryFileW(drop, u32::MAX, None);
            let mut files = Vec::new();
            for i in 0..n {
                let len = DragQueryFileW(drop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(drop, i, Some(&mut buf));
                files.push(String::from_utf16_lossy(&buf[..len]));
            }
            if !files.is_empty() {
                return Some(Clip { kind: Kind::Files, text: files.join("\n"), ..base });
            }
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
fn dib_to_rgba(b: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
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
    if msg == WM_CLIPBOARDUPDATE {
        if setting_bool("ClipOn", true)
            && let Some(mut c) = read()
        {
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
            crate::clips_ui::changed();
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
        let class = w!("EasyKeysClipboard");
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
                crate::snip::copy_image(w, h, &rgba);
            }
        }
        Kind::Files if !plain => put_files(&c.text),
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

/// Files, as Explorer copies them (CF_HDROP).
fn put_files(text: &str) {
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
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, b.len()) {
            let p = GlobalLock(g) as *mut u8;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(15, Some(HANDLE(g.0)));
            }
        }
        let _ = CloseClipboard();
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
