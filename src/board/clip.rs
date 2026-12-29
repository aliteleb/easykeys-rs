//! The clipboard for the whiteboard. Copied items go on it in a format of
//! their own, with their words as plain text for other programs: the
//! clipboard history keeps the words, not pages of data.

use crate::clips::{bytes_of, dib_to_rgba, format};
use std::path::PathBuf;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, IsClipboardFormatAvailable, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::core::{PCWSTR, w};

const ITEMS: PCWSTR = w!("InputForge Whiteboard Items");
const CF_DIB: u32 = 8;
const CF_TEXT: u32 = 13;
const CF_FILES: u32 = 15;

#[derive(Default)]
pub struct Found {
    /// Items copied on a board (JSON).
    pub items: Option<String>,
    pub image: Option<(u32, u32, Vec<u8>)>,
    /// Files copied in Explorer.
    pub files: Vec<PathBuf>,
    pub text: String,
}

/// Something that can go on a board is there (without opening it).
pub fn any() -> bool {
    [CF_TEXT, CF_DIB, CF_FILES, format(ITEMS), format(w!("PNG"))].iter().any(|f| unsafe { IsClipboardFormatAvailable(*f) }.is_ok())
}

pub fn read() -> Found {
    let mut out = Found::default();
    unsafe {
        if !crate::snip::open_clipboard() {
            return out;
        }
        if let Some(b) = bytes_of(format(ITEMS)) {
            let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
            out.items = String::from_utf8(b[..end].to_vec()).ok();
        }
        if out.items.is_none() {
            if let Some(b) = bytes_of(CF_TEXT) {
                let wide: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
                out.text = String::from_utf16_lossy(&wide);
            }
            // PNG first: it keeps what's see-through.
            out.image = bytes_of(format(w!("PNG"))).and_then(|b| crate::clips::load_png(&b)).or_else(|| bytes_of(CF_DIB).and_then(|b| dib_to_rgba(&b)));
            if let Ok(h) = windows::Win32::System::DataExchange::GetClipboardData(CF_FILES) {
                let d = HDROP(h.0);
                for i in 0..DragQueryFileW(d, u32::MAX, None) {
                    let mut buf = vec![0u16; DragQueryFileW(d, i, None) as usize + 1];
                    let n = DragQueryFileW(d, i, Some(&mut buf)) as usize;
                    out.files.push(String::from_utf16_lossy(&buf[..n]).into());
                }
            }
        }
        let _ = CloseClipboard();
    }
    out
}

/// Copies items (as JSON) and their words.
pub fn put(items: &str, text: &str) -> bool {
    unsafe {
        if !crate::snip::open_clipboard() {
            return false;
        }
        let _ = EmptyClipboard();
        let set = |format: u32, bytes: &[u8]| -> bool {
            let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
            let p = GlobalLock(g) as *mut u8;
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(g);
            SetClipboardData(format, Some(HANDLE(g.0))).is_ok()
        };
        let mut b = items.as_bytes().to_vec();
        b.push(0);
        let ok = set(format(ITEMS), &b);
        if !text.trim().is_empty() {
            let wide: Vec<u8> = text.encode_utf16().chain(Some(0)).flat_map(|c| c.to_le_bytes()).collect();
            set(CF_TEXT, &wide);
        }
        let _ = CloseClipboard();
        ok
    }
}
