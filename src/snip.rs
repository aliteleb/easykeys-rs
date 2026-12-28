//! Screenshot (the "Screenshot" tool) and Text Extractor (the "Copy Text"
//! tool): a still of the screen to select an area on.
//!
//! Screenshot (like Lightshot): the screen dims, "Select area" follows the
//! pointer, and you drag the area yourself. Then the bar under it: the whole
//! screen or the app that was in front instead, then pen, line, arrow, box,
//! marker, text and blur to draw on it, in six colors
//! (the wheel sets the size; Shift keeps lines straight and boxes square).
//! A text has a box around it: drag it to move it, its corners for bigger
//! letters, its sides for shorter lines, and the buttons over it for the rest.
//! Enter / Ctrl+C copies, Ctrl+S saves, O copies the text in it, Ctrl+Z
//! undoes, Esc or right-click closes.
//!
//! Text Extractor: the same selection; letting go copies the text in it
//! (Windows' own OCR, in the languages installed on the PC).
//!
//! A picture of the clipboard history opens in the same tools (`edit`), over
//! a dark screen instead of a still of it: see snip/picture.rs.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, PathBuilder, Pixmap, Stroke, Transform};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use picture::{Pic, View};
use windows::core::{PCWSTR, w};

mod picture;
mod text;
mod textbox;

static OPEN: AtomicBool = AtomicBool::new(false);

/// Whether a screenshot is being taken now.
pub fn is_open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

/// Opens the screenshot tool; `ocr`: only to copy the text in an area.
pub fn open(ocr: bool) {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = unsafe { run(Job::Screen { ocr }) } {
            crate::log::warn(&format!("screenshot: {e:?}"));
        }
        OPEN.store(false, Ordering::SeqCst);
    });
}

/// Opens a picture (a PNG file) in the same tools, on the screen window `near`
/// is on; that window gets the focus back.
pub fn edit(file: std::path::PathBuf, near: isize) {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let read = std::fs::read(&file).ok().and_then(|b| crate::clips::load_png(&b));
        let done = match read {
            Some((w, h, rgba)) => unsafe { run(Job::Picture { w, h, rgba, near }) }.map_err(|e| format!("{e:?}")),
            None => Err("can't be read".into()),
        };
        if let Err(e) = done {
            crate::log::warn(&format!("picture to draw on: {e}"));
            crate::overlay::notice(crate::overlay::Notice { title: crate::i18n::tr(crate::i18n::mark("Couldn't open the picture")), text: String::new(), color: None, warn: true });
        }
        OPEN.store(false, Ordering::SeqCst);
    });
}

/// What to select on, or draw on.
enum Job {
    Screen { ocr: bool },
    Picture { w: u32, h: u32, rgba: Vec<u8>, near: isize },
}

// ---------------------------------------------------------------- drawing

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Select,
    Pen,
    Line,
    Arrow,
    Rect,
    Marker,
    Text,
    Blur,
}

const COLORS: [(u8, u8, u8); 6] = [(0xff, 0x3b, 0x4e), (0xff, 0xc4, 0x1f), (0x2e, 0xd1, 0x73), (0x00, 0xb4, 0xff), (0xff, 0xff, 0xff), (0x14, 0x15, 0x18)];

#[derive(Clone)]
struct Shape {
    tool: Tool,
    color: (u8, u8, u8),
    /// How thick its lines are; for a text, how high its letters.
    size: f32,
    /// Window pixels.
    pts: Vec<(f32, f32)>,
    words: text::Words,
    /// The view of the picture these are for.
    view: View,
}

/// A box in window pixels: left, top, width, height.
type Box4 = (f32, f32, f32, f32);

impl Shape {
    /// The room between a text and its box.
    fn pad(&self) -> (f32, f32) {
        ((self.size * 0.4).max(6.0), (self.size * 0.12).max(3.0))
    }

    /// The box around a text.
    fn frame(&self) -> Box4 {
        let ((x, y), (px, py)) = (self.pts[0], self.pad());
        let w = self.words.lay.w;
        (if self.words.rtl { x - w } else { x } - px, y - py, w + 2.0 * px, self.words.lay.h() + 2.0 * py)
    }

    /// Puts the box's top left corner there.
    fn put(&mut self, left: f32, top: f32) {
        let (px, py) = self.pad();
        self.pts[0] = (left + px + if self.words.rtl { self.words.lay.w } else { 0.0 }, top + py);
    }

    fn relay(&mut self) {
        self.words.relay(self.size);
    }

    /// Keeps a text being written inside the area: at its edge the lines
    /// break; a text begun right beside it moves away for some room first.
    fn fit(&mut self, sel: &RECT) {
        let (px, py) = self.pad();
        let (l, r) = (sel.left as f32 + px, sel.right as f32 - px);
        let x = self.pts[0].0;
        let room = if self.words.rtl { x - l } else { r - x };
        let need = self.words.lay.w;
        if self.words.wrap.is_none() && need > room {
            let want = need.min(self.size * 10.0).min(r - l).max(room);
            self.pts[0].0 += if self.words.rtl { want - room } else { room - want };
            if need > want {
                self.words.wrap = Some(want.max(self.size * 2.0));
                self.relay();
            }
        }
        let over = self.pts[0].1 + self.words.lay.h() + py - sel.bottom as f32;
        if over > 0.0 {
            self.pts[0].1 = (self.pts[0].1 - over).max(sel.top as f32 + py);
        }
    }
}

/// The pixmaps are sent to Windows as BGRA, so colors go in blue first.
fn bgr(c: (u8, u8, u8), a: u8) -> Color {
    Color::from_rgba8(c.2, c.1, c.0, a)
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{0750}'..='\u{077F}').contains(&c) || ('\u{FB50}'..='\u{FEFF}').contains(&c))
}

fn text_face(s: &str) -> &'static str {
    if has_arabic(s) { crate::overlay::arabic_face() } else { "Segoe UI Variable Display" }
}

/// Dark on light colors, white on dark ones.
fn over(c: (u8, u8, u8)) -> (u8, u8, u8) {
    if c.0 as u32 * 3 + c.1 as u32 * 6 + c.2 as u32 > 1550 { (0x14, 0x15, 0x18) } else { (0xff, 0xff, 0xff) }
}

/// A 32-bit picture Windows can draw with its alpha.
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u8,
    w: i32,
    h: i32,
}

/// An empty 32-bit bitmap and its pixels, from the top.
fn section(dc: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut u8)> {
    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    Some((bmp, bits as *mut u8))
}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let Some((bmp, bits)) = section(dc, w, h) else {
                let _ = DeleteDC(dc);
                return None;
            };
            SelectObject(dc, bmp.into());
            Some(Dib { dc, bmp, bits, w, h })
        }
    }

    fn from(pm: &Pixmap) -> Option<Dib> {
        let d = Dib::new(pm.width() as i32, pm.height() as i32)?;
        unsafe { std::slice::from_raw_parts_mut(d.bits, (d.w * d.h * 4) as usize) }.copy_from_slice(pm.data());
        Some(d)
    }

    fn blend(&self, to: HDC, x: i32, y: i32) {
        let f = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe {
            let _ = AlphaBlend(to, x, y, self.w, self.h, self.dc, 0, 0, self.w, self.h, f);
        }
    }
}

/// Black at 55% over a part.
unsafe fn darken(to: HDC, l: i32, t: i32, r: i32, b: i32) {
    if r <= l || b <= t {
        return;
    }
    if let Some(black) = Dib::new(1, 1) {
        unsafe {
            std::slice::from_raw_parts_mut(black.bits, 4).copy_from_slice(&[0, 0, 0, 255]);
            let f = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 140, AlphaFormat: 0 };
            let _ = AlphaBlend(to, l, t, r - l, b - t, black.dc, 0, 0, 1, 1, f);
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

// ---------------------------------------------------------------- the bar

#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// The whole screen the area is on.
    Full,
    /// The app that was in front when it opened.
    App,
    /// Closer to the picture, or further.
    Zoom(bool),
    Tool(Tool),
    Color(usize),
    Undo,
    Ocr,
    Save,
    Copy,
    Close,
    /// For the text with the box around it.
    Smaller,
    Bigger,
    Bold,
    Back,
    Align,
    Delete,
}

const I_MOVE: &str = "M13,11H18L16.5,9.5L17.92,8.08L21.84,12L17.92,15.92L16.5,14.5L18,13H13V18L14.5,16.5L15.92,17.92L12,21.84L8.08,17.92L9.5,16.5L11,18V13H6L7.5,14.5L6.08,15.92L2.16,12L6.08,8.08L7.5,9.5L6,11H11V6L9.5,7.5L8.08,6.08L12,2.16L15.92,6.08L14.5,7.5L13,6V11Z";
const I_LESS: &str = "M19,13H5V11H19V13Z";
const I_MORE: &str = "M19,13H13V19H11V13H5V11H11V5H13V11H19V13Z";
const I_BOLD: &str = "M13.5,15.5H10V12.5H13.5A1.5,1.5 0 0,1 15,14A1.5,1.5 0 0,1 13.5,15.5M10,6.5H13A1.5,1.5 0 0,1 14.5,8A1.5,1.5 0 0,1 13,9.5H10M15.6,10.79C16.57,10.11 17.25,9 17.25,8C17.25,5.74 15.5,4 13.25,4H7V18H14.04C16.14,18 17.75,16.3 17.75,14.21C17.75,12.69 16.89,11.39 15.6,10.79Z";
const I_BACK: &str = "M5,3H19A2,2 0 0,1 21,5V19A2,2 0 0,1 19,21H5A2,2 0 0,1 3,19V5A2,2 0 0,1 5,3M11,7L7.5,17H9.6L10.3,15H13.7L14.4,17H16.5L13,7H11M12,9.9L13.1,13H10.9L12,9.9Z";
const I_LEFT: &str = "M3,3H21V5H3V3M3,7H15V9H3V7M3,11H21V13H3V11M3,15H15V17H3V15M3,19H21V21H3V19Z";
const I_CENTER: &str = "M3,3H21V5H3V3M7,7H17V9H7V7M3,11H21V13H3V11M7,15H17V17H7V15M3,19H21V21H3V19Z";
const I_RIGHT: &str = "M3,3H21V5H3V3M9,7H21V9H9V7M3,11H21V13H3V11M9,15H21V17H9V15M3,19H21V21H3V19Z";
const I_DELETE: &str = "M19,4H15.5L14.5,3H9.5L8.5,4H5V6H19M6,19A2,2 0 0,0 8,21H16A2,2 0 0,0 18,19V7H6V19Z";
const I_SELECT: &str = "M13.64,21.97C13.14,22.21 12.54,22 12.31,21.5L10.13,16.76L7.62,18.78C7.45,18.92 7.24,19 7,19A1,1 0 0,1 6,18V3A1,1 0 0,1 7,2C7.24,2 7.47,2.09 7.64,2.23L19.14,11.86C19.57,12.22 19.62,12.85 19.27,13.27C19.12,13.45 18.91,13.57 18.7,13.61L15.54,14.23L17.74,18.96C18,19.46 17.76,20.05 17.26,20.28L13.64,21.97Z";
const I_PEN: &str = "M20.71,7.04C21.1,6.65 21.1,6 20.71,5.63L18.37,3.29C18,2.9 17.35,2.9 16.96,3.29L15.12,5.12L18.87,8.87M3,17.25V21H6.75L17.81,9.93L14.06,6.18L3,17.25Z";
const I_LINE: &str = "M4,18.6L18.6,4L20,5.4L5.4,20Z";
const I_ARROW: &str = "M5,17.59L15.59,7H9V5H19V15H17V8.41L6.41,19L5,17.59Z";
const I_RECT: &str = "M4,6V19H20V6H4M18,17H6V8H18V17Z";
const I_MARKER: &str = "M18.5,1.15C17.97,1.15 17.46,1.34 17.07,1.73L11.26,7.55L16.91,13.2L22.73,7.39C23.5,6.61 23.5,5.35 22.73,4.56L19.89,1.73C19.5,1.34 19,1.15 18.5,1.15M10.3,8.5L4.34,14.46C3.56,15.24 3.56,16.5 4.36,17.31C3.14,18.54 1.9,19.77 0.67,21H6.33L7.19,20.14C7.97,20.9 9.22,20.89 10,20.12L15.95,14.16Z";
const I_TEXT: &str = "M18.5,4L19.66,8.35L18.7,8.61C18.25,7.74 17.79,6.87 17.26,6.43C16.73,6 16.11,6 15.5,6H13V16.5C13,17 13,17.5 13.33,17.75C13.67,18 14.33,18 15,18V19H9V18C9.67,18 10.33,18 10.67,17.75C11,17.5 11,17 11,16.5V6H8.5C7.89,6 7.27,6 6.74,6.43C6.21,6.87 5.75,7.74 5.3,8.61L4.34,8.35L5.5,4H18.5Z";
const I_BLUR: &str = "M3,3H9V9H3V3M15,3H21V9H15V3M9,9H15V15H9V9M3,15H9V21H3V15M15,15H21V21H15V15Z";
const I_UNDO: &str = "M12.5,8C9.85,8 7.45,9 5.6,10.6L2,7V16H11L7.38,12.38C8.77,11.22 10.54,10.5 12.5,10.5C16.04,10.5 19.05,12.81 20.1,16L22.47,15.22C21.08,11.03 17.15,8 12.5,8Z";
const I_OCR: &str = "M2,2H7V4H4V7H2V2M17,2H22V7H20V4H17V2M2,17H4V20H7V22H2V17M20,17H22V22H17V20H20V17M7,7H17V9H13V17H11V9H7V7Z";
const I_SAVE: &str = "M15,9H5V5H15M12,19A3,3 0 0,1 9,16A3,3 0 0,1 12,13A3,3 0 0,1 15,16A3,3 0 0,1 12,19M17,3H5C3.89,3 3,3.9 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19V7L17,3Z";
const I_COPY: &str = "M19,21H8V7H19M19,5H8A2,2 0 0,0 6,7V21A2,2 0 0,0 8,23H19A2,2 0 0,0 21,21V7A2,2 0 0,0 19,5M16,1H4A2,2 0 0,0 2,3V17H4V3H16V1Z";
const I_FULL: &str = "M5,5H10V7H7V10H5V5M14,5H19V10H17V7H14V5M17,14H19V19H14V17H17V14M10,17V19H5V14H7V17H10Z";
const I_NEARER: &str = "M15.5,14L20.5,19L19,20.5L14,15.5V14.71L13.73,14.43C12.59,15.41 11.11,16 9.5,16A6.5,6.5 0 0,1 3,9.5A6.5,6.5 0 0,1 9.5,3A6.5,6.5 0 0,1 16,9.5C16,11.11 15.41,12.59 14.43,13.73L14.71,14H15.5M9.5,14C12,14 14,12 14,9.5C14,7 12,5 9.5,5C7,5 5,7 5,9.5C5,12 7,14 9.5,14M12,10H10V12H9V10H7V9H9V7H10V9H12V10Z";
const I_FURTHER: &str = "M15.5,14H14.71L14.43,13.73C15.41,12.59 16,11.11 16,9.5A6.5,6.5 0 0,0 9.5,3A6.5,6.5 0 0,0 3,9.5A6.5,6.5 0 0,0 9.5,16C11.11,16 12.59,15.41 13.73,14.43L14,14.71V15.5L19,20.5L20.5,19L15.5,14M9.5,14C7,14 5,12 5,9.5C5,7 7,5 9.5,5C12,5 14,7 14,9.5C14,12 12,14 9.5,14M7,9H12V10H7V9Z";
const I_APP: &str = "M21,2H3C1.9,2 1,2.9 1,4V20C1,21.1 1.9,22 3,22H21C22.1,22 23,21.1 23,20V4C23,2.9 22.1,2 21,2M21,20H3V6H21V20Z";
const I_CLOSE: &str = "M19,6.41L17.59,5L12,10.59L6.41,5L5,6.41L10.59,12L5,17.59L6.41,19L12,13.41L17.59,19L19,17.59L13.41,12L19,6.41Z";

/// The bar's buttons: what they do, their icon and their tooltip. `None` is a gap.
fn bar_items(app: bool, picture: bool) -> Vec<Option<(Act, &'static str, &'static str)>> {
    let mut v = vec![Some((Act::Full, I_FULL, if picture { crate::i18n::mark("Whole picture  Ctrl+A") } else { crate::i18n::mark("Whole screen  Ctrl+A") }))];
    if picture {
        v.push(Some((Act::Zoom(false), I_FURTHER, crate::i18n::mark("Zoom out  Ctrl+Wheel"))));
        v.push(Some((Act::Zoom(true), I_NEARER, crate::i18n::mark("Zoom in  Ctrl+Wheel"))));
    }
    if app {
        v.push(Some((Act::App, I_APP, crate::i18n::mark("The app in front  W"))));
    }
    v.push(None);
    v.extend([
        Some((Act::Tool(Tool::Select), I_SELECT, crate::i18n::mark("Move & resize  V"))),
        Some((Act::Tool(Tool::Pen), I_PEN, crate::i18n::mark("Pen  P"))),
        Some((Act::Tool(Tool::Line), I_LINE, crate::i18n::mark("Line  L"))),
        Some((Act::Tool(Tool::Arrow), I_ARROW, crate::i18n::mark("Arrow  A"))),
        Some((Act::Tool(Tool::Rect), I_RECT, crate::i18n::mark("Box  R"))),
        Some((Act::Tool(Tool::Marker), I_MARKER, crate::i18n::mark("Marker  H"))),
        Some((Act::Tool(Tool::Text), I_TEXT, crate::i18n::mark("Text  T"))),
        Some((Act::Tool(Tool::Blur), I_BLUR, crate::i18n::mark("Blur  B"))),
        None,
        Some((Act::Color(0), "", crate::i18n::mark("Red  1"))),
        Some((Act::Color(1), "", crate::i18n::mark("Yellow  2"))),
        Some((Act::Color(2), "", crate::i18n::mark("Green  3"))),
        Some((Act::Color(3), "", crate::i18n::mark("Blue  4"))),
        Some((Act::Color(4), "", crate::i18n::mark("White  5"))),
        Some((Act::Color(5), "", crate::i18n::mark("Black  6"))),
        None,
        Some((Act::Undo, I_UNDO, crate::i18n::mark("Undo  Ctrl+Z"))),
        Some((Act::Ocr, I_OCR, crate::i18n::mark("Copy the text  O"))),
        Some((Act::Save, I_SAVE, crate::i18n::mark("Save  Ctrl+S"))),
        Some((Act::Copy, I_COPY, crate::i18n::mark("Copy  Enter"))),
        Some((Act::Close, I_CLOSE, crate::i18n::mark("Close  Esc"))),
    ]);
    v
}

// ---------------------------------------------------------------- the window

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    /// A new area from this corner.
    New(i32, i32),
    /// The area, grabbed at this point.
    Move(i32, i32, RECT),
    /// One of its 8 handles (0 top-left, clockwise), from this area.
    Resize(usize, RECT),
    Draw,
    /// The text with the box, grabbed at this point, from this place;
    /// whether a click there writes in it.
    TextMove((i32, i32), (f32, f32), bool),
    /// One of the box's handles, from this box, letter height and line width.
    TextSize(usize, Box4, f32, Option<f32>),
    /// Marking letters.
    TextMark,
    /// The picture itself, grabbed at this point, from this view of it.
    Pan(i32, i32, View),
}

/// What changed last, for undoing.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    /// Each is undone by itself.
    One,
    Type,
    Size,
    Nudge,
    Drag,
}

struct Snip {
    hwnd: HWND,
    ocr_only: bool,
    w: i32,
    h: i32,
    s: f32,
    snap: HDC,
    snap_bmp: HBITMAP,
    dim: HDC,
    dim_bmp: HBITMAP,
    back: HDC,
    back_bmp: HBITMAP,
    /// The still, as 0x00RRGGBB per pixel (none for a picture).
    px: Vec<u32>,
    /// The picture that's drawn on instead of the screen.
    pic: Option<Pic>,
    /// When closing was last asked for with drawings on it.
    leaving: Option<std::time::Instant>,
    /// The app in front when it opened (window pixels).
    front: Option<RECT>,
    /// The window that had the focus then, to give it back.
    before: HWND,
    sel: Option<RECT>,
    drag: Drag,
    tool: Tool,
    color: usize,
    size: f32,
    /// How big the squares of a blur are.
    grain: f32,
    shapes: Vec<Shape>,
    /// The text with the box around it, and whether it's being written in:
    /// its caret, and the other end of what's marked.
    pick: Option<usize>,
    typing: bool,
    caret: usize,
    mark: usize,
    /// The first half of a letter Windows sends in two (emoji).
    half: Option<u16>,
    /// What the next text looks like.
    text_size: f32,
    text_bold: bool,
    text_back: bool,
    /// The drawings before each change, and what the last change was: many
    /// small ones of a kind are undone together.
    undo: Vec<Vec<Shape>>,
    why: Why,
    annot: Option<Dib>,
    /// Where it goes on the window.
    annot_at: (i32, i32),
    annot_dirty: bool,
    bar: Option<Dib>,
    bar_at: (i32, i32),
    /// Buttons, in window pixels.
    buttons: Vec<(RECT, Act)>,
    hot: Option<usize>,
    mouse: (i32, i32),
    look: crate::overlay::Look,
}

thread_local! {
    static S: RefCell<Option<Snip>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Snip) -> R) -> Option<R> {
    S.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

fn norm(a: (i32, i32), b: (i32, i32)) -> RECT {
    RECT { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Whether a key is held down now.
#[cfg(not(test))]
fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

#[cfg(test)]
thread_local! {
    /// The key a test holds: not what's pressed on the real keyboard meanwhile.
    static HELD: std::cell::Cell<Option<VIRTUAL_KEY>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn held(vk: VIRTUAL_KEY) -> bool {
    HELD.get() == Some(vk)
}

fn shift() -> bool {
    held(VK_SHIFT)
}

impl Snip {
    fn redraw(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn handles(&self, r: &RECT) -> [(i32, i32); 8] {
        let (mx, my) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        [(r.left, r.top), (mx, r.top), (r.right, r.top), (r.right, my), (r.right, r.bottom), (mx, r.bottom), (r.left, r.bottom), (r.left, my)]
    }

    fn handle_at(&self, x: i32, y: i32) -> Option<usize> {
        let r = self.sel?;
        let d = (8.0 * self.s) as i32;
        self.handles(&r).iter().position(|(hx, hy)| (x - hx).abs() <= d && (y - hy).abs() <= d)
    }

    // ------------------------------------------------------------ shapes

    fn render_annot(&mut self) {
        self.annot_dirty = false;
        self.annot = None;
        let Some(sel) = self.sel else { return };
        // A picture up close is far bigger than the window.
        let seen = RECT { left: sel.left.max(0), top: sel.top.max(0), right: sel.right.min(self.w), bottom: sel.bottom.min(self.h) };
        self.annot_at = (seen.left, seen.top);
        self.annot = self.drawn(&seen).and_then(|pm| Dib::from(&pm));
    }

    /// What's drawn on a part of the window; none if there's nothing.
    fn drawn(&self, part: &RECT) -> Option<Pixmap> {
        let (w, h) = (part.right - part.left, part.bottom - part.top);
        if self.shapes.is_empty() || w < 1 || h < 1 {
            return None;
        }
        let mut pm = Pixmap::new(w as u32, h as u32)?;
        let from = (part.left as f32, part.top as f32);
        for sh in &self.shapes {
            let pts: Vec<(f32, f32)> = sh.pts.iter().map(|(x, y)| (x - from.0, y - from.1)).collect();
            self.draw_shape(&mut pm, sh, &pts, from);
        }
        Some(pm)
    }

    /// The average color of a part of what's under the drawings.
    fn mean(&self, l: i32, t: i32, r: i32, b: i32) -> Option<(u8, u8, u8)> {
        if let Some(p) = &self.pic {
            return p.mean(l as f32, t as f32, r as f32, b as f32);
        }
        let (mut sr, mut sg, mut sb, mut n) = (0u32, 0u32, 0u32, 0u32);
        // Every other pixel is plenty for an average.
        for y in (t..b).step_by(2).filter(|y| (0..self.h).contains(y)) {
            for x in (l..r).step_by(2).filter(|x| (0..self.w).contains(x)) {
                let p = self.px[(y * self.w + x) as usize];
                sr += p >> 16 & 0xFF;
                sg += p >> 8 & 0xFF;
                sb += p & 0xFF;
                n += 1;
            }
        }
        (n > 0).then(|| ((sr / n) as u8, (sg / n) as u8, (sb / n) as u8))
    }

    /// Draws one; `from` is the window's point at the pixmap's corner.
    fn draw_shape(&self, pm: &mut Pixmap, sh: &Shape, pts: &[(f32, f32)], from: (f32, f32)) {
        let Some(&(x0, y0)) = pts.first() else { return };
        let &(x1, y1) = pts.last().unwrap();
        let stroke = |w: f32| Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
        let mut paint = crate::overlay::paint(bgr(sh.color, 0xFF));
        match sh.tool {
            Tool::Pen | Tool::Marker => {
                let mut pb = PathBuilder::new();
                pb.move_to(x0, y0);
                if pts.len() == 1 {
                    pb.line_to(x0 + 0.1, y0);
                }
                for w in pts.windows(2).skip(1) {
                    // Smooth through the midpoints.
                    let (a, b) = (w[0], w[1]);
                    pb.quad_to(a.0, a.1, (a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                }
                if pts.len() >= 2 {
                    pb.line_to(x1, y1);
                }
                let wide = if sh.tool == Tool::Marker { sh.size * 4.0 } else { sh.size };
                if sh.tool == Tool::Marker {
                    paint = crate::overlay::paint(bgr(sh.color, 0x66));
                }
                if let Some(p) = pb.finish() {
                    let mut st = stroke(wide);
                    if sh.tool == Tool::Marker {
                        st.line_cap = LineCap::Square;
                    }
                    pm.stroke_path(&p, &paint, &st, Transform::identity(), None);
                }
            }
            Tool::Line | Tool::Arrow => {
                if (x1 - x0).hypot(y1 - y0) < 1.0 {
                    return;
                }
                let head = sh.size * 3.2 + 6.0;
                let ang = (y1 - y0).atan2(x1 - x0);
                // The line stops under the head, so its end stays sharp.
                let (ex, ey) = if sh.tool == Tool::Arrow { (x1 - ang.cos() * head * 0.7, y1 - ang.sin() * head * 0.7) } else { (x1, y1) };
                let mut pb = PathBuilder::new();
                pb.move_to(x0, y0);
                pb.line_to(ex, ey);
                if let Some(p) = pb.finish() {
                    pm.stroke_path(&p, &paint, &stroke(sh.size), Transform::identity(), None);
                }
                if sh.tool == Tool::Arrow {
                    let spread = 0.45;
                    let mut pb = PathBuilder::new();
                    pb.move_to(x1, y1);
                    pb.line_to(x1 - head * (ang - spread).cos(), y1 - head * (ang - spread).sin());
                    pb.line_to(x1 - head * (ang + spread).cos(), y1 - head * (ang + spread).sin());
                    pb.close();
                    if let Some(p) = pb.finish() {
                        pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
                        pm.stroke_path(&p, &paint, &stroke(sh.size * 0.6), Transform::identity(), None);
                    }
                }
            }
            Tool::Rect => {
                if let Some(r) = tiny_skia::Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)) {
                    let p = PathBuilder::from_rect(r);
                    pm.stroke_path(&p, &paint, &Stroke { width: sh.size, line_join: LineJoin::Round, ..Default::default() }, Transform::identity(), None);
                }
            }
            Tool::Blur => {
                let (l, t, r, b) = (x0.min(x1) as i32, y0.min(y1) as i32, x0.max(x1) as i32, y0.max(y1) as i32);
                let (ox, oy) = (from.0 as i32, from.1 as i32);
                let (wide, high) = (pm.width() as i32, pm.height() as i32);
                // The squares' sides, on whole pixels: nothing shows between them.
                let sides = |from: i32, to: i32| -> Vec<i32> {
                    let n = ((to - from) as f32 / self.grain).ceil().max(0.0) as i32;
                    (0..=n).map(|i| (from + (i as f32 * self.grain).round() as i32).min(to)).collect()
                };
                let (xs, ys) = (sides(l, r), sides(t, b));
                for y in ys.windows(2).filter(|y| y[1] > 0 && y[0] < high) {
                    for x in xs.windows(2).filter(|x| x[1] > 0 && x[0] < wide) {
                        if let Some(c) = self.mean(x[0] + ox, y[0] + oy, x[1] + ox, y[1] + oy)
                            && let Some(rect) = tiny_skia::Rect::from_ltrb(x[0] as f32, y[0] as f32, x[1] as f32, y[1] as f32)
                        {
                            pm.fill_rect(rect, &crate::overlay::paint(bgr(c, 0xFF)), Transform::identity(), None);
                        }
                    }
                }
            }
            Tool::Text => {
                let f = sh.frame();
                let (left, top) = (f.0 - from.0, f.1 - from.1);
                let pad = sh.pad();
                let flip = |c: (u8, u8, u8)| (c.2, c.1, c.0);
                let mut color = sh.color;
                // An edge keeps light text readable on light screens and back.
                let mut edge = None;
                if sh.words.back {
                    if let Some(p) = crate::overlay::rounded(left, top, f.2, f.3, sh.size * 0.22) {
                        pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
                    }
                    color = over(color);
                } else if color != COLORS[4] && color != COLORS[5] {
                    edge = Some(if color.0 as u32 + color.1 as u32 + color.2 as u32 > 384 { (0, 0, 0) } else { (255, 255, 255) });
                }
                sh.words.lay.draw(pm, (left + pad.0, top + pad.1), &sh.words, flip(color), edge);
            }
            Tool::Select => {}
        }
    }

    // ------------------------------------------------------------ the bar

    fn render_bar(&mut self) {
        self.bar = None;
        self.buttons.clear();
        let Some(sel) = self.sel else { return };
        if self.ocr_only || matches!(self.drag, Drag::New(..)) {
            return;
        }
        let s = self.s;
        let items = bar_items(self.front.is_some(), self.pic.is_some());
        let b = (34.0 * s).round();
        let gap = (12.0 * s).round();
        let pad = (6.0 * s).round();
        let sp = (14.0 * s).round();
        let wbar = pad * 2.0 + items.iter().map(|i| if i.is_some() { b } else { gap }).sum::<f32>();
        let hbar = b + pad * 2.0;
        let tip_h = (30.0 * s).round();
        let (pw, ph) = (wbar + sp * 2.0, hbar + sp * 2.0 + tip_h);
        let Some(mut pm) = Pixmap::new(pw as u32, ph as u32) else { return };
        let look = self.look;
        let sw = |c: (u8, u8, u8)| (c.2, c.1, c.0);
        let (bx, by) = (sp, sp + tip_h);
        crate::overlay::shadow(&mut pm, |g| crate::overlay::rounded(bx - g * 0.5, by - g * 0.5, wbar + g, hbar + g, 12.0 * s + g * 0.5), 3.0 * s, 14.0 * s, 0.7);
        if let Some(p) = crate::overlay::rounded(bx, by, wbar, hbar, 12.0 * s) {
            pm.fill_path(&p, &crate::overlay::paint(bgr(look.panel, 0xF6)), FillRule::Winding, Transform::identity(), None);
            pm.stroke_path(&p, &crate::overlay::paint(bgr(look.line, 0xFF)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
        }
        // Where the bar goes: under the area, else over it, else inside it.
        let mut x = (sel.right as f32 - pw + sp).max(0.0).min(self.w as f32 - pw);
        x = x.max(0.0);
        let below = sel.bottom as f32 + 8.0 * s - sp - tip_h;
        let above = sel.top as f32 - 8.0 * s - hbar - sp - tip_h;
        let mut y = if below + ph < self.h as f32 { below } else if above >= -tip_h { above } else { sel.bottom as f32 - ph - 8.0 * s + sp };
        // For a picture always at the bottom: it can be bigger than the window.
        if self.pic.is_some() {
            (x, y) = (((self.w as f32 - pw) / 2.0).max(0.0).round(), (self.h as f32 - ph - 2.0 * s).round());
        }
        self.bar_at = (x as i32, y as i32);
        let mut cx = bx + pad;
        let mut tip: Option<(f32, &str)> = None;
        for it in items {
            let Some((act, icon, label)) = it else {
                if let Some(r) = tiny_skia::Rect::from_xywh(cx + gap / 2.0 - 0.5 * s, by + pad + 6.0 * s, 1.0 * s, b - 12.0 * s) {
                    pm.fill_rect(r, &crate::overlay::paint(bgr(look.line, 0xFF)), Transform::identity(), None);
                }
                cx += gap;
                continue;
            };
            let idx = self.buttons.len();
            let rect = RECT { left: (x + cx) as i32, top: (y + by + pad) as i32, right: (x + cx + b) as i32, bottom: (y + by + pad + b) as i32 };
            self.buttons.push((rect, act));
            let on = match act {
                Act::Tool(t) => t == self.tool,
                Act::Color(c) => c == self.color,
                _ => false,
            };
            let hot = self.hot == Some(idx);
            if (on || hot)
                && !matches!(act, Act::Color(_))
                && let Some(p) = crate::overlay::rounded(cx + 2.0 * s, by + pad + 2.0 * s, b - 4.0 * s, b - 4.0 * s, 8.0 * s)
            {
                let c = if on { bgr(look.accent, 0x38) } else { bgr(look.panel3, 0xFF) };
                pm.fill_path(&p, &crate::overlay::paint(c), FillRule::Winding, Transform::identity(), None);
            }
            match act {
                Act::Color(c) => {
                    let (mx, my) = (cx + b / 2.0, by + pad + b / 2.0);
                    let r = if on { 9.0 * s } else if hot { 8.0 * s } else { 7.0 * s };
                    if on {
                        crate::overlay::ring(&mut pm, mx, my, r + 3.5 * s, 1.5 * s, bgr(look.text, 0xFF));
                    }
                    crate::overlay::circle(&mut pm, mx, my, r, bgr(COLORS[c], 0xFF));
                    crate::overlay::ring(&mut pm, mx, my, r, 1.0 * s, bgr((0x80, 0x80, 0x80), 0x90));
                }
                _ => {
                    let col = if on { look.accent } else if act == Act::Close && hot { (0xff, 0x5a, 0x6a) } else if hot { look.text } else { (0xc8, 0xca, 0xd0) };
                    let isz = 18.0 * s;
                    crate::overlay::icon(&mut pm, icon, cx + (b - isz) / 2.0, by + pad + (b - isz) / 2.0, isz, bgr(col, 0xFF));
                }
            }
            if hot {
                tip = Some((cx + b / 2.0, label));
            }
            cx += b;
        }
        // The tooltip over the hovered button.
        if let Some((tx, label)) = tip {
            let label = crate::i18n::tr(label);
            let m = crate::overlay::text_mask_in(&label, (12.0 * s) as i32, 600, text_face(&label));
            let tw = m.0 as f32 + 18.0 * s;
            let th = 24.0 * s;
            let lx = (tx - tw / 2.0).clamp(0.0, pw - tw);
            let ty = sp + tip_h - th - 4.0 * s;
            if let Some(p) = crate::overlay::rounded(lx, ty, tw, th, 6.0 * s) {
                pm.fill_path(&p, &crate::overlay::paint(bgr(look.panel3, 0xFA)), FillRule::Winding, Transform::identity(), None);
            }
            crate::overlay::blit_text_color(&mut pm, &m, (lx + 9.0 * s) as i32, (ty + (th - m.1 as f32) / 2.0) as i32, sw(look.text));
        }
        self.bar = Dib::from(&pm);
    }

    /// "Select area" beside the pointer, before an area is picked.
    fn hint(&self) -> Option<Dib> {
        self.pill(&crate::i18n::tr(if self.ocr_only { crate::i18n::mark("Select the text") } else { crate::i18n::mark("Select area") }))
    }

    /// A few words on a small panel.
    fn pill(&self, text: &str) -> Option<Dib> {
        let s = self.s;
        let look = self.look;
        let m = crate::overlay::text_mask_in(text, (12.5 * s) as i32, 600, text_face(text));
        let (w, h) = (m.0 as f32 + 18.0 * s, 26.0 * s);
        let mut pm = Pixmap::new(w as u32, h as u32)?;
        let p = crate::overlay::rounded(0.0, 0.0, w, h, 6.0 * s)?;
        pm.fill_path(&p, &crate::overlay::paint(bgr(look.panel, 0xEE)), FillRule::Winding, Transform::identity(), None);
        pm.stroke_path(&p, &crate::overlay::paint(bgr(look.accent, 0xC0)), &Stroke { width: 1.0 * s, ..Default::default() }, Transform::identity(), None);
        crate::overlay::blit_text_color(&mut pm, &m, (9.0 * s) as i32, ((h - m.1 as f32) / 2.0) as i32, (look.text.2, look.text.1, look.text.0));
        Dib::from(&pm)
    }

    /// "1280 × 720" over the area's corner; a picture's own pixels, and how
    /// close it's looked at.
    fn size_label(&self, sel: &RECT) -> Option<(Dib, i32, i32)> {
        let s = self.s;
        let text = match &self.pic {
            Some(p) => format!("{} × {}  ·  {}%", p.crop.right - p.crop.left, p.crop.bottom - p.crop.top, (p.view.k * 100.0).round()),
            None => format!("{} × {}", sel.right - sel.left, sel.bottom - sel.top),
        };
        let m = crate::overlay::text_mask_in(&text, (11.5 * s) as i32, 600, "Segoe UI Variable Text");
        let (w, h) = (m.0 as f32 + 14.0 * s, 22.0 * s);
        let mut pm = Pixmap::new(w as u32, h as u32)?;
        let p = crate::overlay::rounded(0.0, 0.0, w, h, 6.0 * s)?;
        pm.fill_path(&p, &crate::overlay::paint(Color::from_rgba8(0, 0, 0, 0xC0)), FillRule::Winding, Transform::identity(), None);
        crate::overlay::blit_text_color(&mut pm, &m, (7.0 * s) as i32, ((h - m.1 as f32) / 2.0) as i32, (0xff, 0xff, 0xff));
        let y = if sel.top as f32 - h - 6.0 * s >= 0.0 { sel.top - h as i32 - (6.0 * s) as i32 } else { sel.top + (6.0 * s) as i32 };
        let x = if sel.top as f32 - h - 6.0 * s >= 0.0 { sel.left } else { sel.left + (6.0 * s) as i32 };
        // In sight, wherever the picture was moved.
        let edge = (6.0 * s) as i32;
        let (x, y) = if self.pic.is_some() { (x.clamp(edge, (self.w - w as i32 - edge).max(edge)), y.clamp(edge, (self.h - h as i32 - edge).max(edge))) } else { (x, y) };
        Some((Dib::from(&pm)?, x, y))
    }

    // ------------------------------------------------------------ painting

    unsafe fn paint(&mut self, dc: HDC) {
        unsafe {
            if self.annot_dirty {
                self.render_annot();
            }
            let back = self.back;
            let _ = BitBlt(back, 0, 0, self.w, self.h, Some(self.dim), 0, 0, SRCCOPY);
            let accent = COLORREF((self.look.accent.2 as u32) << 16 | (self.look.accent.1 as u32) << 8 | self.look.accent.0 as u32);
            if let Some(r) = self.sel {
                let _ = BitBlt(back, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(self.snap), r.left, r.top, SRCCOPY);
                if self.sel.is_some()
                    && let Some(a) = &self.annot
                {
                    a.blend(back, self.annot_at.0, self.annot_at.1);
                }
                let pen = CreatePen(PS_SOLID, (1.5 * self.s).round() as i32, accent);
                let old_pen = SelectObject(back, pen.into());
                let old_brush = SelectObject(back, GetStockObject(NULL_BRUSH));
                // At a screen edge the frame goes inside, so all four sides show.
                let pw = (1.5 * self.s).round() as i32;
                let half = pw / 2 + 1;
                let _ = Rectangle(back, (r.left - 1).max(half - 1), (r.top - 1).max(half - 1), (r.right + 1).min(self.w - half + 1), (r.bottom + 1).min(self.h - half + 1));
                SelectObject(back, old_brush);
                SelectObject(back, old_pen);
                let _ = DeleteObject(pen.into());
                if self.sel.is_some() && self.tool == Tool::Select && !self.ocr_only {
                    let d = (4.0 * self.s).round() as i32;
                    let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
                    let edge = CreateSolidBrush(accent);
                    for (hx, hy) in self.handles(&r) {
                        let _ = FillRect(back, &RECT { left: hx - d - 1, top: hy - d - 1, right: hx + d + 1, bottom: hy + d + 1 }, edge);
                        let _ = FillRect(back, &RECT { left: hx - d + 1, top: hy - d + 1, right: hx + d - 1, bottom: hy + d - 1 }, white);
                    }
                    let _ = DeleteObject(white.into());
                    let _ = DeleteObject(edge.into());
                }
                if self.sel.is_some()
                    && let Some((d, x, y)) = self.size_label(&r)
                {
                    d.blend(back, x, y);
                }
            }
            if self.sel.is_none() && !matches!(self.drag, Drag::New(..))
                && let Some(h) = self.hint()
            {
                // Below-right of the pointer; flipped near the screen's edges.
                let (mx, my) = self.mouse;
                let off = (18.0 * self.s) as i32;
                let x = if mx + off + h.w > self.w { mx - off - h.w } else { mx + off };
                let y = if my + off + h.h > self.h { my - off - h.h } else { my + off };
                h.blend(back, x, y);
            }
            if self.sel.is_some() && matches!(self.drag, Drag::None | Drag::TextMark) {
                self.render_bar();
                if let Some(b) = &self.bar {
                    b.blend(back, self.bar_at.0, self.bar_at.1);
                }
            } else {
                self.buttons.clear();
            }
            self.paint_text_box(back);
            if let Some(d) = self.says() {
                d.blend(back, (self.w - d.w) / 2, (10.0 * self.s) as i32);
            }
            let _ = BitBlt(dc, 0, 0, self.w, self.h, Some(back), 0, 0, SRCCOPY);
        }
    }

    // ------------------------------------------------------------ input

    fn button_at(&self, x: i32, y: i32) -> Option<usize> {
        // The text's buttons, drawn last, are on top.
        self.buttons.iter().rposition(|(r, _)| inside(r, x, y))
    }

    fn act(&mut self, a: Act) {
        // These are for the text with the box as well.
        if !matches!(a, Act::Zoom(_) | Act::Color(_) | Act::Smaller | Act::Bigger | Act::Bold | Act::Back | Act::Align | Act::Delete) {
            self.let_go();
        }
        match a {
            Act::Full if self.pic.is_some() => self.whole_picture(),
            Act::Zoom(nearer) => {
                let c = self.bounds();
                let at = |a: i32, b: i32, max: i32| (a.max(0) + b.min(max)) as f32 / 2.0;
                self.zoom(if nearer { 1.25 } else { 0.8 }, (at(c.left, c.right, self.w), at(c.top, c.bottom, self.h)));
            }
            Act::Full | Act::App => {
                let to = if a == Act::App {
                    self.front
                } else {
                    let c = self.sel.map(|r| ((r.left + r.right) / 2, (r.top + r.bottom) / 2)).unwrap_or(self.mouse);
                    Some(self.monitor_at(c.0, c.1))
                };
                if let Some(r) = to {
                    self.sel = Some(r);
                    self.annot_dirty = true;
                }
            }
            Act::Tool(t) => self.tool = t,
            Act::Color(c) => {
                self.color = c;
                if let Some(i) = self.pick {
                    self.remember(Why::One);
                    self.shapes[i].color = COLORS[c];
                    self.annot_dirty = true;
                }
            }
            Act::Undo => self.undo(),
            Act::Ocr => self.finish(Finish::Text),
            Act::Save => self.finish(Finish::Save),
            Act::Copy => self.finish(Finish::Copy),
            Act::Close => self.leave(),
            _ => self.text_act(a),
        }
        self.redraw();
    }

    fn close(&self) {
        unsafe {
            self.give_back();
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn down(&mut self, x: i32, y: i32) {
        if let Some(i) = self.button_at(x, y) {
            let a = self.buttons[i].1;
            self.act(a);
            return;
        }
        // With Space held the picture moves, whatever the tool.
        if self.pic.is_some() && !self.typing && held(VK_SPACE) {
            self.hold(x, y);
            return;
        }
        let Some(sel) = self.sel else {
            self.drag = Drag::New(x, y);
            self.redraw();
            return;
        };
        if matches!(self.tool, Tool::Select | Tool::Text) && !self.ocr_only {
            if self.text_down(x, y, shift()) {
                self.redraw();
                return;
            }
            // A click beside a text only finishes it.
            if self.pick.is_some() {
                self.let_go();
                self.redraw();
                return;
            }
        }
        if self.tool == Tool::Select || self.ocr_only {
            self.drag = if let Some(h) = self.handle_at(x, y) {
                Drag::Resize(h, sel)
            } else if inside(&sel, x, y) {
                match &self.pic {
                    // All of it is kept: there's only the picture to move.
                    Some(p) if !p.cut() => if p.zoomed() { Drag::Pan(x, y, p.view) } else { Drag::None },
                    _ => Drag::Move(x, y, sel),
                }
            } else if self.pic.is_some() {
                // Another part of the picture; what's drawn on it stays.
                if inside(&self.bounds(), x, y) {
                    self.sel = None;
                    Drag::New(x, y)
                } else {
                    Drag::None
                }
            } else {
                self.shapes.clear();
                self.undo.clear();
                self.annot_dirty = true;
                self.sel = None;
                Drag::New(x, y)
            };
            self.redraw();
            return;
        }
        if !inside(&sel, x, y) {
            // Nothing drawn yet: a drag outside picks another area.
            if self.shapes.is_empty() && self.pic.is_none() {
                self.sel = None;
                self.drag = Drag::New(x, y);
                self.redraw();
            }
            return;
        }
        let (fx, fy) = (x as f32, y as f32);
        if self.tool == Tool::Text {
            self.new_text(fx, fy);
        } else {
            self.remember(Why::One);
            self.shapes.push(Shape { tool: self.tool, color: COLORS[self.color], size: self.size, pts: vec![(fx, fy)], words: Default::default(), view: self.view() });
            self.drag = Drag::Draw;
        }
        self.annot_dirty = true;
        self.redraw();
    }

    fn moved(&mut self, x: i32, y: i32) {
        self.mouse = (x, y);
        match self.drag {
            Drag::None => {
                if self.sel.is_none() {
                    // "Select area" follows the pointer.
                    self.redraw();
                } else {
                    let hot = self.button_at(x, y);
                    if hot != self.hot {
                        self.hot = hot;
                        self.redraw();
                    }
                    let on_text = if matches!(self.tool, Tool::Select | Tool::Text) { self.text_cursor(x, y) } else { None };
                    let cur = if hot.is_some() {
                        IDC_HAND
                    } else if let Some(c) = on_text {
                        c
                    } else if self.tool == Tool::Select || self.ocr_only {
                        match self.handle_at(x, y) {
                            Some(0 | 4) => IDC_SIZENWSE,
                            Some(2 | 6) => IDC_SIZENESW,
                            Some(1 | 5) => IDC_SIZENS,
                            Some(_) => IDC_SIZEWE,
                            None if self.sel.is_some_and(|r| inside(&r, x, y)) => {
                                if self.pic.as_ref().is_some_and(|p| !p.cut() && !p.zoomed()) { IDC_ARROW } else { IDC_SIZEALL }
                            }
                            None if self.pic.is_some() && !inside(&self.bounds(), x, y) => IDC_ARROW,
                            None => IDC_CROSS,
                        }
                    } else if self.tool == Tool::Text {
                        IDC_IBEAM
                    } else {
                        IDC_CROSS
                    };
                    unsafe {
                        if let Ok(c) = LoadCursorW(None, cur) {
                            SetCursor(Some(c));
                        }
                    }
                }
            }
            Drag::TextMove(..) | Drag::TextSize(..) | Drag::TextMark => self.text_moved(x, y),
            Drag::Pan(x0, y0, from) => self.pan(x - x0, y - y0, from),
            Drag::New(x0, y0) => {
                let (x, y) = if self.pic.is_some() { self.within_bounds(x, y) } else { (x, y) };
                let r = norm((x0, y0), (x, y));
                self.sel = if r.right - r.left > 2 || r.bottom - r.top > 2 { Some(r) } else { None };
                self.redraw();
            }
            Drag::Move(gx, gy, from) if self.pic.is_some() => {
                self.move_area(x - gx, y - gy, from);
                self.redraw();
            }
            Drag::Move(gx, gy, from) => {
                let (w, h) = (from.right - from.left, from.bottom - from.top);
                let nx = (from.left + x - gx).clamp(0, self.w - w);
                let ny = (from.top + y - gy).clamp(0, self.h - h);
                let (dx, dy) = ((nx - self.sel.map_or(nx, |s| s.left)) as f32, (ny - self.sel.map_or(ny, |s| s.top)) as f32);
                // The drawings go with it.
                for p in self.shapes.iter_mut().chain(self.undo.iter_mut().flatten()).flat_map(|s| &mut s.pts) {
                    p.0 += dx;
                    p.1 += dy;
                }
                self.sel = Some(RECT { left: nx, top: ny, right: nx + w, bottom: ny + h });
                self.annot_dirty = true;
                self.redraw();
            }
            Drag::Resize(hd, from) => {
                let mut r = from;
                let (x, y) = self.within_bounds(x, y);
                if matches!(hd, 0 | 6 | 7) {
                    r.left = x;
                }
                if matches!(hd, 2 | 3 | 4) {
                    r.right = x;
                }
                if matches!(hd, 0 | 1 | 2) {
                    r.top = y;
                }
                if matches!(hd, 4 | 5 | 6) {
                    r.bottom = y;
                }
                let r = norm((r.left, r.top), (r.right, r.bottom));
                if r.right - r.left >= 4 && r.bottom - r.top >= 4 {
                    self.sel = Some(r);
                    self.keep_area();
                    self.annot_dirty = true;
                    self.redraw();
                }
            }
            Drag::Draw => {
                let tool = self.tool;
                if let Some(sh) = self.shapes.last_mut() {
                    let sel = self.sel.unwrap_or_default();
                    let (mut fx, mut fy) = (x.clamp(sel.left, sel.right) as f32, y.clamp(sel.top, sel.bottom) as f32);
                    match tool {
                        Tool::Pen | Tool::Marker => {
                            let last = *sh.pts.last().unwrap();
                            if (fx - last.0).hypot(fy - last.1) >= 2.0 {
                                sh.pts.push((fx, fy));
                            }
                        }
                        _ => {
                            let (x0, y0) = sh.pts[0];
                            if shift() {
                                if tool == Tool::Rect || tool == Tool::Blur {
                                    let d = (fx - x0).abs().max((fy - y0).abs());
                                    fx = x0 + d * (fx - x0).signum();
                                    fy = y0 + d * (fy - y0).signum();
                                } else {
                                    // Lines snap to every 45°.
                                    let ang = (fy - y0).atan2(fx - x0);
                                    let snap = (ang / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
                                    let len = (fx - x0).hypot(fy - y0);
                                    fx = x0 + len * snap.cos();
                                    fy = y0 + len * snap.sin();
                                }
                            }
                            sh.pts.truncate(1);
                            sh.pts.push((fx, fy));
                        }
                    }
                    self.annot_dirty = true;
                    self.redraw();
                }
            }
        }
    }

    fn up(&mut self, x: i32, y: i32) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::New(x0, y0) => {
                if (x - x0).abs() < 4 && (y - y0).abs() < 4 {
                    // A click picks nothing: the area is dragged.
                    self.sel = None;
                }
                self.keep_area();
                self.settle_area();
                if self.ocr_only && self.sel.is_some() {
                    self.finish(Finish::Text);
                    return;
                }
                // The area stays on Move & resize: drag it, or pick a tool to draw.
            }
            Drag::Draw => {
                if let Some(sh) = self.shapes.last()
                    && !matches!(sh.tool, Tool::Pen | Tool::Marker)
                    && sh.pts.len() < 2
                {
                    self.shapes.pop();
                    self.undo.pop();
                }
                self.annot_dirty = true;
            }
            Drag::TextMove(..) | Drag::TextSize(..) | Drag::TextMark => self.text_up(drag, x, y),
            Drag::Resize(..) => self.settle_area(),
            _ => {}
        }
        self.redraw();
    }

    /// The nearest point an area can reach.
    fn within_bounds(&self, x: i32, y: i32) -> (i32, i32) {
        let b = self.bounds();
        (x.clamp(b.left, b.right), y.clamp(b.top, b.bottom))
    }

    /// The monitor at a point, in window pixels.
    fn monitor_at(&self, x: i32, y: i32) -> RECT {
        let (vx, vy) = (unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) }, unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) });
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let m = MonitorFromPoint(POINT { x: x + vx, y: y + vy }, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(m, &mut mi);
        }
        let r = mi.rcMonitor;
        RECT { left: (r.left - vx).max(0), top: (r.top - vy).max(0), right: (r.right - vx).min(self.w), bottom: (r.bottom - vy).min(self.h) }
    }

    fn key(&mut self, vk: VIRTUAL_KEY) {
        let ctrl = held(VK_CONTROL);
        if self.text_key(vk, ctrl, shift()) {
            self.redraw();
            return;
        }
        match vk {
            VK_ESCAPE => self.leave(),
            VK_RETURN => self.finish(Finish::Copy),
            // Ctrl + A: the whole screen the pointer is on.
            _ if ctrl && vk.0 == 0x41 => {
                self.sel = None;
                self.drag = Drag::None;
                self.act(Act::Full);
                if self.ocr_only {
                    self.finish(Finish::Text);
                }
            }
            // W: the app that was in front.
            _ if vk.0 == 0x57 && self.front.is_some() && (self.sel.is_none() || !ctrl) => {
                self.drag = Drag::None;
                self.act(Act::App);
                if self.ocr_only {
                    self.finish(Finish::Text);
                }
            }
            _ if self.sel.is_none() || self.ocr_only => {}
            // Ctrl and + - 0: closer to a picture, further, all of it.
            VK_OEM_PLUS | VK_ADD if ctrl => self.act(Act::Zoom(true)),
            VK_OEM_MINUS | VK_SUBTRACT if ctrl => self.act(Act::Zoom(false)),
            _ if ctrl && matches!(vk.0, 0x30 | 0x60) => self.fitted(),
            _ if ctrl => match vk.0 {
                0x43 => self.finish(Finish::Copy),
                0x53 => self.finish(Finish::Save),
                0x5A => self.act(Act::Undo),
                _ => {}
            },
            _ => {
                let a = match vk.0 {
                    0x56 => Some(Act::Tool(Tool::Select)),
                    0x50 => Some(Act::Tool(Tool::Pen)),
                    0x4C => Some(Act::Tool(Tool::Line)),
                    0x41 => Some(Act::Tool(Tool::Arrow)),
                    0x52 => Some(Act::Tool(Tool::Rect)),
                    0x48 => Some(Act::Tool(Tool::Marker)),
                    0x54 => Some(Act::Tool(Tool::Text)),
                    0x42 => Some(Act::Tool(Tool::Blur)),
                    0x4F => Some(Act::Ocr),
                    0x31..=0x36 => Some(Act::Color((vk.0 - 0x31) as usize)),
                    _ => None,
                };
                if let Some(a) = a {
                    self.act(a);
                }
            }
        }
    }

    fn wheel(&mut self, up: bool, ctrl: bool) {
        if self.sel.is_none() {
            return;
        }
        if ctrl && self.pic.is_some() {
            self.zoom(if up { 1.2 } else { 1.0 / 1.2 }, (self.mouse.0 as f32, self.mouse.1 as f32));
            return;
        }
        // As thick on the picture as it looks, however close it is.
        let s = self.s * self.closer();
        if self.pick.is_some() {
            self.text_wheel(up);
        } else {
            self.size = if up { (self.size + 1.0 * s).min(24.0 * s) } else { (self.size - 1.0 * s).max(1.0 * s) };
        }
        self.redraw();
    }

    // ------------------------------------------------------------ results

    /// The area with what was drawn on it, as RGBA. A picture in its own size.
    fn picture(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.let_go();
        let view = self.view();
        self.see(View::default());
        let out = self.area();
        self.see(view);
        out
    }

    fn area(&self) -> Option<(u32, u32, Vec<u8>)> {
        let r = self.sel?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let over = self.drawn(&r);
        if over.is_none() && !self.shapes.is_empty() {
            return None;
        }
        let over = over.as_ref().map(|pm| pm.data());
        let (px, wide) = self.pic.as_ref().map_or((&self.px[..], self.w), |p| (p.pixels(), p.wide()));
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let src = &px[((r.top + y) * wide + r.left) as usize..][..w as usize];
            for x in 0..w as usize {
                let p = src[x];
                let (mut cr, mut cg, mut cb) = ((p >> 16 & 0xFF), (p >> 8 & 0xFF), (p & 0xFF));
                let k = (y as usize * w as usize + x) * 4;
                if let Some(o) = over {
                    let a = o[k + 3] as u32;
                    if a > 0 {
                        // Premultiplied BGRA over the screen.
                        cb = (o[k] as u32 + cb * (255 - a) / 255).min(255);
                        cg = (o[k + 1] as u32 + cg * (255 - a) / 255).min(255);
                        cr = (o[k + 2] as u32 + cr * (255 - a) / 255).min(255);
                    }
                }
                out[k..k + 4].copy_from_slice(&[cr as u8, cg as u8, cb as u8, 255]);
            }
        }
        Some((w as u32, h as u32, out))
    }

    /// The focus goes back to the window it was taken from (the clipboard
    /// history closes when another app gets it), while it's still this one's
    /// to give.
    fn give_back(&self) {
        unsafe {
            if GetForegroundWindow() == self.hwnd && !self.before.is_invalid() {
                let _ = SetForegroundWindow(self.before);
            }
        }
    }

    fn finish(&mut self, how: Finish) {
        if self.sel.is_none() {
            return;
        }
        let Some((w, h, rgba)) = self.picture() else { return };
        // The window to save it in would come up under one that's always on top
        // (the clipboard history): then it belongs to this one, which stays.
        let stays = matches!(how, Finish::Save) && (self.pic.is_some() || unsafe { !self.before.is_invalid() && GetWindowLongPtrW(self.before, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 });
        if !stays {
            self.give_back();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        let notify = |title: &str, text: String, warn: bool| {
            crate::overlay::notice(crate::overlay::Notice { title: crate::i18n::tr(title), text, color: None, warn });
        };
        match how {
            Finish::Copy => {
                if self.pic.is_some() {
                    // It comes into the history as a new one; the first stays.
                    crate::ui::clips::edited();
                }
                if !copy_image(w, h, &rgba) {
                    // Back to it, to try again: nothing is lost.
                    notify(crate::i18n::mark("Couldn't copy the picture"), crate::i18n::tr("Another program is using the clipboard."), true);
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_SHOW);
                        let _ = SetForegroundWindow(self.hwnd);
                    }
                    self.redraw();
                    return;
                }
                notify(if self.pic.is_some() { crate::i18n::mark("Edited picture copied") } else { crate::i18n::mark("Screenshot copied") }, format!("{w} × {h}"), false);
            }
            Finish::Save => {
                if let Some(path) = save_dialog(stays.then_some(self.hwnd), self.pic.is_none()) {
                    match std::fs::write(&path, crate::sysinfo::encode_png(w, h, &rgba)) {
                        Ok(()) => notify(if self.pic.is_some() { crate::i18n::mark("Picture saved") } else { crate::i18n::mark("Screenshot saved") }, path.display().to_string(), false),
                        Err(e) => {
                            notify(if self.pic.is_some() { crate::i18n::mark("Couldn't save the picture") } else { crate::i18n::mark("Couldn't save the screenshot") }, e.to_string(), true);
                            // What's drawn on it isn't lost: another place may do.
                            if self.pic.is_some() {
                                return;
                            }
                        }
                    }
                } else {
                    // Cancelled: back to it.
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_SHOW);
                        let _ = SetForegroundWindow(self.hwnd);
                    }
                    self.redraw();
                    return;
                }
            }
            Finish::Text => match ocr(w, h, &rgba) {
                Ok(text) if !text.trim().is_empty() => {
                    crate::picker::copy_text(&text);
                    let first: String = text.lines().next().unwrap_or("").chars().take(60).collect();
                    let n = text.lines().count();
                    let title = if let Some(t) = crate::i18n::ar_count(n, ["", "تم نسخ النص", "تم نسخ سطرين", "تم نسخ {} أسطر", "تم نسخ {} سطرًا"]) {
                        t
                    } else if n == 1 {
                        crate::i18n::tr("Text copied")
                    } else {
                        crate::trf!("{} lines copied", n)
                    };
                    crate::overlay::notice(crate::overlay::Notice { title, text: first, color: None, warn: false });
                }
                Ok(_) => notify(crate::i18n::mark("No text found"), crate::i18n::tr("Try a bigger area, or text that's clearer."), true),
                Err(e) => notify(crate::i18n::mark("Couldn't read the text"), e, true),
            },
        }
        self.close();
    }
}

#[derive(Clone, Copy)]
enum Finish {
    Copy,
    Save,
    Text,
}

// ---------------------------------------------------------------- clipboard, file, OCR

/// Opens the clipboard, waiting for another program that has it open (half a
/// second at most). The caller closes it.
pub(crate) unsafe fn open_clipboard() -> bool {
    use windows::Win32::System::DataExchange::*;
    for n in 0..25 {
        unsafe {
            if OpenClipboard(None).is_ok() {
                return true;
            }
            if n == 24 {
                let mut pid = 0u32;
                if let Ok(h) = GetOpenClipboardWindow() {
                    GetWindowThreadProcessId(h, Some(&mut pid));
                }
                let who = crate::engine::foreground::process_path(pid).and_then(|p| Some(std::path::Path::new(&p).file_name()?.to_string_lossy().to_string()));
                crate::log::warn(&format!("the clipboard is kept open by {}", who.unwrap_or_else(|| "another program".into())));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// Puts a picture on the clipboard; false if it couldn't.
pub(crate) fn copy_image(w: u32, h: u32, rgba: &[u8]) -> bool {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    // A bottom-up 32-bit DIB, which every app reads, plus a PNG for those that keep it.
    let head = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: h as i32, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, biSizeImage: w * h * 4, ..Default::default() };
    let mut dib = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + (w * h * 4) as usize);
    dib.extend_from_slice(unsafe { std::slice::from_raw_parts(&head as *const _ as *const u8, size_of::<BITMAPINFOHEADER>()) });
    for y in (0..h).rev() {
        for x in 0..w {
            let k = ((y * w + x) * 4) as usize;
            dib.extend_from_slice(&[rgba[k + 2], rgba[k + 1], rgba[k], 255]);
        }
    }
    let png = crate::sysinfo::encode_png(w, h, rgba);
    unsafe {
        if !open_clipboard() {
            return false;
        }
        let _ = EmptyClipboard();
        let put = |format: u32, bytes: &[u8]| -> bool {
            let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
            let p = GlobalLock(g) as *mut u8;
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(g);
            match SetClipboardData(format, Some(HANDLE(g.0))) {
                Ok(_) => true,
                Err(e) => {
                    crate::log::warn(&format!("a picture couldn't be put on the clipboard: {e:?}"));
                    let _ = GlobalFree(Some(g));
                    false
                }
            }
        };
        let done = put(8, &dib); // CF_DIB
        let png_format = RegisterClipboardFormatW(w!("PNG"));
        if png_format != 0 {
            put(png_format, &png);
        }
        let _ = CloseClipboard();
        done
    }
}

/// Where to save it; `owner` is the window it belongs to, `shot` whether it's
/// a screenshot.
fn save_dialog(owner: Option<HWND>, shot: bool) -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Controls::Dialogs::*;
    let now = chrono_like_now();
    let name = format!("{} {now}.png", if shot { "Screenshot" } else { "Picture" });
    let mut file: Vec<u16> = name.encode_utf16().collect();
    file.resize(1024, 0);
    let dir = pictures();
    let dir_w: Vec<u16> = dir.encode_utf16().chain(Some(0)).collect();
    let filter: Vec<u16> = "PNG image\0*.png\0\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrInitialDir: PCWSTR(dir_w.as_ptr()),
        lpstrDefExt: w!("png"),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !unsafe { GetSaveFileNameW(&mut ofn) }.as_bool() {
        return None;
    }
    let n = file.iter().position(|c| *c == 0).unwrap_or(file.len());
    Some(String::from_utf16_lossy(&file[..n]).into())
}

/// The Pictures folder (Screenshots in it, if there is one).
fn pictures() -> String {
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    let base = unsafe { SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) }.map(|p| unsafe { crate::ram::take_text(p) }).unwrap_or_default();
    let shots = std::path::Path::new(&base).join("Screenshots");
    if shots.is_dir() { shots.display().to_string() } else { base }
}

/// "2026-12-05 143012", local time.
fn chrono_like_now() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// The text in a picture, with Windows' own OCR. Tries the languages of the
/// PC in turn until one finds text.
fn ocr(w: u32, h: u32, rgba: &[u8]) -> Result<String, String> {
    // Small text reads better bigger.
    let k = if h < 120 { 3 } else if h < 400 { 2 } else { 1 };
    let max = 4000 / k.max(1);
    let k = if w > max { 1 } else { k };
    let (bw, bh) = (w * k, h * k);
    let mut bgra = vec![0u8; (bw * bh * 4) as usize];
    for y in 0..bh {
        for x in 0..bw {
            let s = (((y / k) * w + x / k) * 4) as usize;
            let d = ((y * bw + x) * 4) as usize;
            bgra[d] = rgba[s + 2];
            bgra[d + 1] = rgba[s + 1];
            bgra[d + 2] = rgba[s];
            bgra[d + 3] = 255;
        }
    }
    // WinRT wants a thread of its own (multithreaded COM).
    std::thread::spawn(move || -> Result<String, String> {
        use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
        use windows::Media::Ocr::OcrEngine;
        use windows::Storage::Streams::DataWriter;
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let run = || -> windows::core::Result<String> {
            let writer = DataWriter::new()?;
            writer.WriteBytes(&bgra)?;
            let buf = writer.DetachBuffer()?;
            let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, bw as i32, bh as i32, BitmapAlphaMode::Premultiplied)?;
            // Every language on the PC reads it; each line is then taken from
            // the language it's written in (Arabic lines from the Arabic one…).
            let mut engines = Vec::new();
            if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
                for l in langs {
                    if let Ok(e) = OcrEngine::TryCreateFromLanguage(&l) {
                        engines.push((l.LanguageTag()?.to_string(), e));
                    }
                }
            }
            if engines.is_empty()
                && let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages()
            {
                engines.push((String::new(), e));
            }
            // (top, bottom, left, text) per line, per language.
            let mut reads: Vec<(String, Vec<(f32, f32, f32, String)>)> = Vec::new();
            for (tag, e) in engines {
                let result = e.RecognizeAsync(&bmp)?.join()?;
                let mut lines = Vec::new();
                for line in result.Lines()? {
                    let (mut t, mut b, mut l) = (f32::MAX, f32::MIN, f32::MAX);
                    let mut words = Vec::new();
                    for word in line.Words()? {
                        let r = word.BoundingRect()?;
                        t = t.min(r.Y);
                        b = b.max(r.Y + r.Height);
                        l = l.min(r.X);
                        words.push((r.X, word.Text()?.to_string()));
                    }
                    // Words come left to right as seen; Arabic reads right to left.
                    let all: String = words.iter().map(|w| w.1.as_str()).collect();
                    let ar = all.chars().filter(|c| ('\u{0600}'..='\u{06FF}').contains(c)).count();
                    let text = if ar * 2 > all.chars().filter(|c| c.is_alphanumeric()).count() {
                        words.sort_by(|a, b| b.0.total_cmp(&a.0));
                        words.into_iter().map(|w| w.1).collect::<Vec<_>>().join(" ")
                    } else {
                        line.Text()?.to_string()
                    };
                    lines.push((t, b, l, text));
                }
                reads.push((tag, lines));
            }
            Ok(merge(reads))
        };
        run().map_err(|e| e.message().to_string())
    })
    .join()
    .map_err(|_| "OCR stopped".to_string())?
}

/// One text from what each language read: a line written in a language
/// (mostly its letters) comes from that language's reading; the rest from
/// the reading that found the most letters. Lines go top to bottom.
fn merge(reads: Vec<(String, Vec<(f32, f32, f32, String)>)>) -> String {
    let arabic = |s: &str| s.chars().filter(|c| ('\u{0600}'..='\u{06FF}').contains(c)).count();
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count();
    let mut picked: Vec<(f32, f32, f32, String)> = Vec::new();
    // Arabic lines, from the Arabic reading.
    for (tag, lines) in &reads {
        if tag.starts_with("ar") {
            for l in lines {
                if arabic(&l.3) * 2 > letters(&l.3) {
                    picked.push(l.clone());
                }
            }
        }
    }
    // The others, from the non-Arabic reading with the most letters.
    let other = reads
        .iter()
        .filter(|(tag, _)| !tag.starts_with("ar") || reads.len() == 1)
        .max_by_key(|(_, lines)| lines.iter().map(|l| letters(&l.3)).sum::<usize>());
    if let Some((_, lines)) = other {
        for l in lines {
            let mid = (l.0 + l.1) / 2.0;
            let taken = picked.iter().any(|p| mid >= p.0 && mid <= p.1);
            if !taken && letters(&l.3) > 0 && (arabic(&l.3) * 2 <= letters(&l.3) || picked.is_empty()) {
                picked.push(l.clone());
            }
        }
    }
    picked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.total_cmp(&b.2)));
    picked.into_iter().map(|l| l.3).collect::<Vec<_>>().join("\r\n")
}

// ---------------------------------------------------------------- window

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pt = || ((lp.0 & 0xFFFF) as i16 as i32, (lp.0 >> 16 & 0xFFFF) as i16 as i32);
    unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|s| s.paint(dc));
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                let has_sel = with(|s| s.sel.is_some()).unwrap_or(false);
                if !has_sel && let Ok(c) = LoadCursorW(None, IDC_CROSS) {
                    SetCursor(Some(c));
                }
                if !has_sel {
                    return LRESULT(1);
                }
                // With an area, the cursor is set as the mouse moves.
                return LRESULT(1);
            }
            WM_MOUSEMOVE => {
                let (x, y) = pt();
                with(|s| s.moved(x, y));
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let _ = SetCapture(hwnd);
                let (x, y) = pt();
                with(|s| s.down(x, y));
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let (x, y) = pt();
                with(|s| s.up(x, y));
                return LRESULT(0);
            }
            // The wheel, pressed: moves the picture.
            WM_MBUTTONDOWN => {
                let (x, y) = pt();
                with(|s| s.hold(x, y));
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }
            WM_MBUTTONUP => {
                let _ = ReleaseCapture();
                let (x, y) = pt();
                with(|s| if matches!(s.drag, Drag::Pan(..)) { s.up(x, y) });
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                with(|s| s.leave());
                return LRESULT(0);
            }
            WM_TIMER => {
                // What was said over the picture goes.
                let _ = KillTimer(Some(hwnd), wp.0);
                with(|s| s.redraw());
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let up = (wp.0 >> 16) as i16 > 0;
                with(|s| s.wheel(up, wp.0 & 0x8 != 0));
                return LRESULT(0);
            }
            WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR => return LRESULT(0),
            WM_SYSCOMMAND if (wp.0 & 0xFFF0) as u32 == SC_KEYMENU => return LRESULT(0),
            WM_KEYDOWN => {
                with(|s| s.key(VIRTUAL_KEY(wp.0 as u16)));
                return LRESULT(0);
            }
            WM_CHAR => {
                with(|s| s.char(wp.0 as u16));
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

/// The window in front, in window pixels, if it's an app's window.
unsafe fn front_window(vx: i32, vy: i32, w: i32, h: i32) -> Option<RECT> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return None;
        }
        let mut r = RECT::default();
        if windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(hwnd, windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        let r = RECT { left: (r.left - vx).max(0), top: (r.top - vy).max(0), right: (r.right - vx).min(w), bottom: (r.bottom - vy).min(h) };
        (r.right - r.left > 40 && r.bottom - r.top > 40).then_some(r)
    }
}

unsafe fn run(job: Job) -> windows::core::Result<()> {
    unsafe {
        let (vx, vy, w, h) = match &job {
            Job::Screen { .. } => (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)),
            // A picture: only the screen it was opened from.
            Job::Picture { near, .. } => {
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromWindow(HWND(*near as _), MONITOR_DEFAULTTOPRIMARY), &mut mi);
                let r = mi.rcMonitor;
                (r.left, r.top, r.right - r.left, r.bottom - r.top)
            }
        };
        let (ocr_only, of_picture) = (matches!(job, Job::Screen { ocr: true }), matches!(job, Job::Picture { .. }));
        // The app in front (not the desktop or the taskbar), for its button.
        let (front, before) = match &job {
            Job::Screen { .. } => (front_window(vx, vy, w, h), GetForegroundWindow()),
            Job::Picture { near, .. } => (None, HWND(*near as _)),
        };
        let screen = GetDC(None);
        let snap = CreateCompatibleDC(Some(screen));
        let snap_bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(snap, snap_bmp.into());
        // The dimmed still around the area: the still with black at 55% over it.
        let dim = CreateCompatibleDC(Some(screen));
        let dim_bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(dim, dim_bmp.into());
        let mut px = Vec::new();
        if !of_picture {
            let _ = BitBlt(snap, 0, 0, w, h, Some(screen), vx, vy, SRCCOPY | CAPTUREBLT);
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            px = vec![0u32; (w * h) as usize];
            let tmp = CreateCompatibleBitmap(screen, 1, 1);
            let old = SelectObject(snap, tmp.into());
            GetDIBits(screen, snap_bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
            SelectObject(snap, old);
            let _ = DeleteObject(tmp.into());
            let _ = BitBlt(dim, 0, 0, w, h, Some(snap), 0, 0, SRCCOPY);
            darken(dim, 0, 0, w, h);
        }
        let back = CreateCompatibleDC(Some(screen));
        let back_bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(back, back_bmp.into());
        ReleaseDC(None, screen);

        let inst = GetModuleHandleW(None)?;
        let class = w!("InputForgeScreenshot");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_CROSS)?, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, PCWSTR::null(), WS_POPUP, vx, vy, w, h, None, None, Some(inst.into()), None)?;
        let s = GetDpiForWindow(hwnd) as f32 / 96.0;
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let (mx, my) = (pt.x - vx, pt.y - vy);
        let pic = match job {
            Job::Picture { w: pw, h: ph, rgba, .. } => Pic::new(pw, ph, &rgba, (w, h), s),
            _ => None,
        };
        if pic.is_none() && of_picture {
            let _ = DestroyWindow(hwnd);
            return Err(E_OUTOFMEMORY.into());
        }
        S.with(|p| {
            let snip = Snip {
                hwnd,
                ocr_only,
                w,
                h,
                s,
                snap,
                snap_bmp,
                dim,
                dim_bmp,
                back,
                back_bmp,
                px,
                front,
                before,
                // Nothing taken yet: the area is dragged first. All of a picture is.
                sel: pic.as_ref().map(|p| p.on_window(p.crop)),
                // As big as on a screenshot, or bigger: a picture's own pixels
                // must not be readable through it.
                grain: pic.as_ref().map_or((9.0 * s).max(6.0).floor(), |_| (9.0 * s).max(9.0)),
                pic,
                leaving: None,
                drag: Drag::None,
                tool: Tool::Select,
                color: 0,
                size: (3.0 * s).round(),
                shapes: Vec::new(),
                pick: None,
                typing: false,
                caret: 0,
                mark: 0,
                half: None,
                text_size: (22.0 * s).round(),
                text_bold: false,
                text_back: false,
                undo: Vec::new(),
                why: Why::One,
                annot: None,
                annot_at: (0, 0),
                annot_dirty: false,
                bar: None,
                bar_at: (0, 0),
                buttons: Vec::new(),
                hot: None,
                mouse: (mx, my),
                look: crate::overlay::look(),
            };
            snip.draw_picture();
            *p.borrow_mut() = Some(snip);
        });

        // Lets this window take the focus from the app in front.
        let nothing = [
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), ..Default::default() } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: KEYEVENTF_KEYUP, ..Default::default() } } },
        ];
        SendInput(&nothing, size_of::<INPUT>() as i32);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(p) = S.with(|p| p.borrow_mut().take()) {
            for (dc, bmp) in [(p.snap, p.snap_bmp), (p.dim, p.dim_bmp), (p.back, p.back_bmp)] {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bmp.into());
            }
        }
        let _ = UnregisterClassW(class, Some(inst.into()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn ocr_reads_text() {
        let mut pm = tiny_skia::Pixmap::new(520, 140).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        let m = crate::overlay::text_mask_in("Hello InputForge 2026", 34, 600, "Segoe UI");
        crate::overlay::blit_text_color(&mut pm, &m, 20, 20, (0, 0, 0));
        let m = crate::overlay::text_mask_in("مرحبا بكم في البرنامج", 40, 400, crate::overlay::arabic_face());
        crate::overlay::blit_text_color(&mut pm, &m, 20, 80, (0, 0, 0));
        let text = super::ocr(pm.width(), pm.height(), pm.data()).unwrap();
        println!("OCR: {text:?}");
        assert!(text.contains("Easy") && text.contains("بكم"), "{text}");
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    fn png(name: &str, d: &Dib, bg: (u8, u8, u8)) {
        let px = unsafe { std::slice::from_raw_parts(d.bits, (d.w * d.h * 4) as usize) };
        let mut out = Vec::with_capacity(px.len());
        for p in px.chunks_exact(4) {
            let a = p[3] as u32;
            let mix = |s: u8, b: u8| (s as u32 + b as u32 * (255 - a) / 255).min(255) as u8;
            out.extend_from_slice(&[mix(p[2], bg.0), mix(p[1], bg.1), mix(p[0], bg.2), 255]);
        }
        let dir = std::path::PathBuf::from(std::env::var("INPUTFORGE_RENDER_DIR").unwrap_or_else(|_| ".".into()));
        std::fs::write(dir.join(name), crate::sysinfo::encode_png(d.w as u32, d.h as u32, &out)).unwrap();
    }

    /// The tool over a made-up screen, with no window. `back` and the
    /// others are real, so it can paint.
    fn snip(w: i32, h: i32, s: f32) -> Snip {
        let px: Vec<u32> = (0..w * h).map(|i| { let (x, y) = (i % w, i / w); if x < w / 2 { 0x1b1b1b } else { (((x * 255 / w) << 16) | ((y * 255 / h) << 8) | 0x90) as u32 } }).collect();
        let dc = |k: u32| {
            let d = Dib::new(w, h).unwrap();
            let to = unsafe { std::slice::from_raw_parts_mut(d.bits as *mut u32, px.len()) };
            to.iter_mut().zip(&px).for_each(|(t, p)| *t = 0xFF00_0000 | (((p >> 16 & 0xFF) * k / 100) << 16) | (((p >> 8 & 0xFF) * k / 100) << 8) | ((p & 0xFF) * k / 100));
            let d = std::mem::ManuallyDrop::new(d);
            (d.dc, d.bmp)
        };
        let ((snap, snap_bmp), (dim, dim_bmp), (back, back_bmp)) = (dc(100), dc(45), dc(0));
        Snip {
            hwnd: HWND::default(), ocr_only: false, w, h, s, snap, snap_bmp, dim, dim_bmp, back, back_bmp, px, pic: None, leaving: None, grain: 9.0 * s, annot_at: (0, 0),
            front: Some(RECT { left: 0, top: 0, right: 400, bottom: 300 }), before: HWND::default(), sel: Some(RECT { left: 20, top: 20, right: w - 20, bottom: h - 180 }), drag: Drag::None, tool: Tool::Text, color: 0, size: 4.5,
            shapes: vec![], pick: None, typing: false, caret: 0, mark: 0, half: None, text_size: 22.0 * s, text_bold: false, text_back: false, undo: vec![], why: Why::One,
            annot: None, annot_dirty: false, bar: None, bar_at: (0, 0), buttons: vec![], hot: None, mouse: (0, 0),
            look: crate::overlay::Look { panel: (0x1c, 0x1d, 0x20), panel3: (0x2c, 0x2d, 0x31), line: (0x30, 0x31, 0x35), text: (0xf2, 0xf3, 0xf5), muted: (0x8b, 0x8d, 0x94), accent: (0x00, 0xb4, 0xff) },
        }
    }

    fn click(sn: &mut Snip, x: i32, y: i32) {
        sn.down(x, y);
        sn.up(x, y);
    }

    fn drag(sn: &mut Snip, from: (f32, f32), to: (f32, f32)) {
        let at = |p: (f32, f32)| (p.0.round() as i32, p.1.round() as i32);
        sn.down(at(from).0, at(from).1);
        sn.moved(at(((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0)).0, at(((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0)).1);
        sn.moved(at(to).0, at(to).1);
        sn.up(at(to).0, at(to).1);
    }

    fn write(sn: &mut Snip, text: &str) {
        text.encode_utf16().for_each(|c| sn.char(if c == 10 { 13 } else { c }));
    }

    fn box_of(sn: &Snip) -> Box4 {
        sn.picked().unwrap().frame()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1.6
    }

    #[test]
    fn arabic_grows_to_the_left() {
        let mut sn = snip(900, 600, 1.0);
        click(&mut sn, 600, 200);
        let mut last = 0.0;
        for word in ["الكتابة ", "بالعربي ", "ايه ", "الخط"] {
            write(&mut sn, word);
            let f = box_of(&sn);
            assert!(close(f.0 + f.2, 600.0 + sn.picked().unwrap().pad().0), "the right side moved: {f:?}");
            assert!(f.2 > last && f.0 < 600.0);
            last = f.2;
        }
        // English keeps growing to the right.
        sn.key(VK_ESCAPE);
        sn.key(VK_ESCAPE);
        click(&mut sn, 300, 300);
        write(&mut sn, "Look here");
        let (f, pad) = (box_of(&sn), sn.picked().unwrap().pad().0);
        assert!(close(f.0, 300.0 - pad), "{f:?}");
    }

    #[test]
    fn a_text_stays_in_the_area() {
        let mut sn = snip(900, 600, 1.0);
        let sel = sn.sel.unwrap();
        for (x, text) in [(400, "الكتابة بالعربي ايه الخط المستخدم محتاجين خط البرنامج العربي في كل مكان"), (30, "كلام طويل من عند الحافة على طول"), (870, "A long line of English that begins right at the edge of the area")] {
            click(&mut sn, x, 100);
            write(&mut sn, text);
            let f = box_of(&sn);
            assert!(f.0 >= sel.left as f32 - 1.0 && f.0 + f.2 <= sel.right as f32 + 1.0 && f.1 + f.3 <= sel.bottom as f32 + 1.0, "{text}: {f:?}");
            let sh = sn.picked().unwrap();
            assert!(sh.words.lay.lines.iter().all(|l| l.w <= sh.words.lay.w + sh.size), "a line is wider than the box");
            // Every letter is on one line.
            let n: usize = sh.words.lay.lines.iter().map(|l| l.to - l.from).sum();
            assert_eq!(n, text.chars().count());
            sn.text_act(Act::Delete);
        }
        assert!(sn.shapes.is_empty() && sn.pick.is_none());
    }

    #[test]
    fn the_box_moves_and_resizes_a_text() {
        let mut sn = snip(900, 600, 1.0);
        click(&mut sn, 500, 200);
        write(&mut sn, "اضغط هنا الآن");
        sn.key(VK_ESCAPE);
        assert!(!sn.typing && sn.pick == Some(0), "the box stays after writing");
        let (f, size) = (box_of(&sn), sn.shapes[0].size);
        // From inside it.
        let mid = (f.0 + f.2 / 2.0, f.1 + f.3 / 2.0);
        drag(&mut sn, mid, (mid.0 - 80.0, mid.1 + 60.0));
        let g = box_of(&sn);
        assert!(close(g.0, f.0 - 80.0) && close(g.1, f.1 + 60.0) && !sn.typing, "{f:?} {g:?}");
        // The bottom left corner: bigger letters, the top right one stays.
        drag(&mut sn, (g.0, g.1 + g.3), (g.0 - g.2 * 0.5, g.1 + g.3 * 1.5));
        let k = box_of(&sn);
        assert!((sn.shapes[0].size / size - 1.5).abs() < 0.03, "{} {size}", sn.shapes[0].size);
        assert!(close(k.0 + k.2, g.0 + g.2) && close(k.1, g.1), "{g:?} {k:?}");
        // The left side: shorter lines, the same letters.
        drag(&mut sn, (k.0, k.1 + k.3 / 2.0), (k.0 + k.2 * 0.45, k.1 + k.3 / 2.0));
        let n = box_of(&sn);
        assert!(sn.shapes[0].words.lay.lines.len() > 1 && close(n.0 + n.2, k.0 + k.2) && n.2 < k.2 * 0.7, "{k:?} {n:?}");
        // One step back each.
        sn.act(Act::Undo);
        assert!(sn.shapes[0].words.wrap.is_none());
        sn.act(Act::Undo);
        assert_eq!(sn.shapes[0].size, size);
        sn.act(Act::Undo);
        assert!(close(sn.shapes[0].frame().0, f.0) && close(sn.shapes[0].frame().1, f.1));
        sn.act(Act::Undo);
        assert!(sn.shapes.is_empty());
    }

    #[test]
    fn writing_in_the_middle_of_a_text() {
        let mut sn = snip(900, 600, 1.0);
        click(&mut sn, 600, 200);
        write(&mut sn, "الخط المستخدم");
        // Every place in it can be clicked.
        for text in ["الخط المستخدم", "Look at this"] {
            let mut w = text::Words { text: text.into(), rtl: text::direction(text).unwrap(), ..Default::default() };
            w.relay(30.0);
            for i in 0..=text.chars().count() {
                let (x, y) = w.lay.caret(i, &w);
                assert_eq!(w.lay.at(x, y + 5.0, &w), i, "{text}");
            }
        }
        // Left goes on in Arabic; the caret is after the first word.
        sn.text_key(VK_HOME, false, false);
        (0..4).for_each(|_| { sn.text_key(VK_LEFT, false, false); });
        write(&mut sn, " الجديد");
        assert_eq!(sn.shapes[0].words.text, "الخط الجديد المستخدم");
        sn.text_key(VIRTUAL_KEY(0x41), true, false);
        write(&mut sn, "😀 تم");
        assert_eq!(sn.shapes[0].words.text, "😀 تم");
        sn.char(8);
        assert_eq!(sn.shapes[0].words.text, "😀 ت");
        sn.text_key(VK_BACK, true, false);
        sn.text_key(VK_BACK, true, false);
        sn.text_key(VK_ESCAPE, false, false);
        assert!(sn.shapes.is_empty(), "an empty text goes");
    }

    #[test]
    fn the_box_is_not_in_the_picture() {
        let mut sn = snip(900, 600, 1.0);
        click(&mut sn, 300, 200);
        write(&mut sn, "صورة");
        let f = box_of(&sn);
        let (w, h, with) = sn.picture().unwrap();
        assert!(sn.pick.is_none());
        let sel = sn.sel.unwrap();
        // Around the letters it's the screen as it was.
        for x in f.0 as i32 - 6..(f.0 + f.2) as i32 + 6 {
            for y in [f.1 as i32, (f.1 + f.3) as i32, (f.1 + f.3) as i32 + 20] {
                let k = (((y - sel.top) * w as i32 + x - sel.left) * 4) as usize;
                assert_eq!(&with[k..k + 3], &[0x1b, 0x1b, 0x1b], "at {x}, {y}");
            }
        }
        assert!(with.chunks_exact(4).any(|p| p[0] > 0xf0 && p[1] < 0x50), "the text is in it");
        assert_eq!(with.len(), (w * h * 4) as usize);
    }

    /// A made-up picture in the tool: colors both ways, and a red dot at (100, 50).
    fn picture_in(win: (i32, i32), w: u32, h: u32) -> (Snip, Vec<u8>) {
        let mut sn = snip(win.0, win.1, 1.0);
        let px: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| if x.abs_diff(100) < 3 && y.abs_diff(50) < 3 { [255, 0, 0, 255] } else { [(x * 7 % 256) as u8, (y * 5 % 256) as u8, ((x / 8 + y / 8) % 2 * 200) as u8, 255] })).collect();
        sn.pic = Pic::new(w, h, &px, win, 1.0);
        sn.px = Vec::new();
        (sn.front, sn.tool) = (None, Tool::Select);
        sn.settle_area();
        sn.draw_picture();
        (sn, px)
    }

    #[test]
    fn a_picture_keeps_its_size_and_pixels() {
        // Bigger than the window, smaller, and very tall.
        for (w, h) in [(2560, 1440), (300, 200), (700, 6000)] {
            let (mut sn, px) = picture_in((1200, 800), w, h);
            let sel = sn.sel.unwrap();
            assert!(sel.left >= 0 && sel.top >= 0 && sel.right <= 1200 && sel.bottom <= 800, "all of it is seen: {sel:?}");
            for by in [1.0, 1.2, 1.2, 1.2, 0.8, 3.0, 2.0, 0.3] {
                sn.zoom(by, (500.0, 300.0));
                let (w2, h2, out) = sn.picture().unwrap();
                assert!((w2, h2) == (w, h) && out == px, "{w} × {h} zoomed by {by}");
            }
            sn.fitted();
            assert_eq!(sn.sel, Some(sel));
        }
    }

    #[test]
    fn drawings_stay_where_they_are_on_a_picture() {
        let (mut sn, px) = picture_in((1200, 800), 2560, 1440);
        let at = |sn: &Snip, x: f32, y: f32| { let v = sn.view(); ((v.x + x * v.k).round() as i32, (v.y + y * v.k).round() as i32) };
        let red = |out: &[u8], x: usize, y: usize| { let k = (y * 2560 + x) * 4; out[k] > 0xf0 && out[k + 1] < 0x60 && out[k + 2] < 0x70 };
        // A line drawn at a glance, and one up close.
        sn.act(Act::Tool(Tool::Line));
        let (a, b) = (at(&sn, 400.0, 1000.0), at(&sn, 1000.0, 1000.0));
        drag(&mut sn, (a.0 as f32, a.1 as f32), (b.0 as f32, b.1 as f32));
        let c = at(&sn, 1800.0, 700.0);
        for _ in 0..8 {
            sn.zoom(1.25, (c.0 as f32, c.1 as f32));
        }
        assert!(sn.view().k > 2.0, "{:?}", sn.view());
        let (a, b) = (at(&sn, 1790.0, 700.0), at(&sn, 1810.0, 700.0));
        drag(&mut sn, (a.0 as f32, a.1 as f32), (b.0 as f32, b.1 as f32));
        // A text of several lines breaks the same way in the result.
        sn.act(Act::Tool(Tool::Text));
        let c = at(&sn, 1850.0, 760.0);
        click(&mut sn, c.0, c.1);
        write(&mut sn, "النص ده طويل شوية عشان ينزل على كذا سطر جوه الصورة");
        sn.let_go();
        let i = sn.shapes.len() - 1;
        sn.shapes[i].words.wrap = Some(sn.shapes[i].size * 6.0);
        sn.shapes[i].relay();
        let lines = |sn: &Snip| sn.shapes[i].words.lay.lines.iter().map(|l| (l.from, l.to)).collect::<Vec<_>>();
        let before = lines(&sn);
        assert!(before.len() > 1);
        for view in [0.5, 0.5, 0.5, 1.7, 1.7] {
            sn.zoom(view, (300.0, 300.0));
            assert_eq!(lines(&sn), before);
            let (_, _, out) = sn.picture().unwrap();
            assert!(red(&out, 700, 1000) && red(&out, 1800, 700), "at {:?}", sn.view());
            assert!(!red(&out, 700, 960) && !red(&out, 1800, 730));
            // Far from what's drawn it's the picture as it was.
            assert_eq!(out[..2560 * 4 * 300], px[..2560 * 4 * 300]);
        }
        // Undone in another view than it was drawn in.
        (0..2).for_each(|_| sn.act(Act::Undo));
        let (_, _, out) = sn.picture().unwrap();
        assert!(red(&out, 700, 1000) && !red(&out, 1800, 700), "{} left", sn.shapes.len());
    }

    #[test]
    fn space_moves_the_picture_whatever_the_tool() {
        let (mut sn, px) = picture_in((1200, 800), 2560, 1440);
        sn.act(Act::Tool(Tool::Pen));
        sn.zoom(4.0, (600.0, 400.0));
        let before = sn.view();
        HELD.set(Some(VK_SPACE));
        drag(&mut sn, (600.0, 400.0), (520.0, 460.0));
        HELD.set(None);
        assert_eq!(sn.view(), View { k: before.k, x: before.x - 80.0, y: before.y + 60.0 });
        assert!(sn.shapes.is_empty() && sn.drag == Drag::None);
        assert_eq!(sn.picture().unwrap().2, px);
        // Let go of, it draws again.
        drag(&mut sn, (600.0, 400.0), (520.0, 460.0));
        assert_eq!(sn.shapes.len(), 1);
    }

    #[test]
    fn a_picture_can_be_cut() {
        let (mut sn, px) = picture_in((1200, 800), 2560, 1440);
        let s = sn.sel.unwrap();
        // Its corner, then an area of its own, then moved: always whole pixels.
        drag(&mut sn, (s.left as f32, s.top as f32), (s.left as f32 + 100.0, s.top as f32 + 60.0));
        let c = sn.pic.as_ref().unwrap().crop;
        assert!(c.right == 2560 && c.bottom == 1440 && c.left > 150 && c.top > 80, "{c:?}");
        let same = |sn: &mut Snip| {
            let c = sn.pic.as_ref().unwrap().crop;
            let (w, h, out) = sn.picture().unwrap();
            assert_eq!((w as i32, h as i32), (c.right - c.left, c.bottom - c.top));
            for y in [0, h as usize / 2, h as usize - 1] {
                let k = ((c.top as usize + y) * 2560 + c.left as usize) * 4;
                assert_eq!(out[y * w as usize * 4..][..w as usize * 4], px[k..][..w as usize * 4]);
            }
            (w, h)
        };
        same(&mut sn);
        drag(&mut sn, (s.left as f32 + 30.0, s.top as f32 + 30.0), (s.left as f32 + 330.0, s.top as f32 + 230.0));
        let size = same(&mut sn);
        for by in [(-500.0, -500.0), (333.0, 77.0), (900.0, 900.0)] {
            let r = sn.sel.unwrap();
            let mid = ((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0);
            drag(&mut sn, mid, (mid.0 + by.0, mid.1 + by.1));
            assert_eq!(same(&mut sn), size);
        }
        let c = sn.pic.as_ref().unwrap().crop;
        assert!(c.right == 2560 && c.bottom == 1440, "against the corner: {c:?}");
        // A click beside it keeps the area; Ctrl+A is all of it again.
        click(&mut sn, s.left + 5, s.top + 5);
        assert_eq!(sn.pic.as_ref().unwrap().crop, c);
        sn.act(Act::Full);
        assert_eq!(same(&mut sn), (2560, 1440));
    }

    #[test]
    fn a_blur_hides_what_is_under_it_at_any_size() {
        let (mut sn, px) = picture_in((1200, 800), 2560, 1440);
        sn.act(Act::Tool(Tool::Blur));
        let s = sn.sel.unwrap();
        drag(&mut sn, (s.left as f32 + 100.0, s.top as f32 + 100.0), (s.left as f32 + 400.0, s.top as f32 + 300.0));
        for by in [1.0, 4.0, 0.2] {
            sn.zoom(by, (600.0, 400.0));
            let (_, _, out) = sn.picture().unwrap();
            // Along a row in it, the color changes only from square to square.
            let row = |v: &[u8], x: usize| v[(500 * 2560 + x) * 4..][..3].to_vec();
            let changes = (400..700).filter(|x| row(&out, *x) != row(&out, x - 1)).count();
            assert!(changes <= 300 / 15, "{changes} changes in 300 pixels at {by}");
            assert_ne!(row(&out, 500), row(&px, 500));
        }
    }

    #[test]
    fn closing_asks_once_when_something_is_drawn() {
        let (mut sn, _) = picture_in((1200, 800), 500, 300);
        sn.act(Act::Tool(Tool::Pen));
        let s = sn.sel.unwrap();
        drag(&mut sn, (s.left as f32 + 10.0, s.top as f32 + 10.0), (s.left as f32 + 90.0, s.top as f32 + 90.0));
        assert!(sn.says().is_none());
        sn.key(VK_ESCAPE);
        assert!(sn.leaving.is_some() && sn.says().is_some());
    }

    #[test]
    #[ignore]
    fn render_picture() {
        let shot = |sn: &mut Snip, name: &str| {
            let to = Dib::new(sn.w, sn.h).unwrap();
            unsafe { sn.paint(to.dc) };
            unsafe { std::slice::from_raw_parts_mut(to.bits, (to.w * to.h * 4) as usize) }.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            png(name, &to, (0, 0, 0));
        };
        crate::i18n::set("ar");
        let (mut sn, _) = picture_in((1600, 900), 2560, 1440);
        sn.hot = Some(2);
        shot(&mut sn, "pic-1.png");
        sn.hot = None;
        let s = sn.sel.unwrap();
        let p = |x: f32, y: f32| (s.left as f32 + x, s.top as f32 + y);
        sn.act(Act::Tool(Tool::Rect));
        drag(&mut sn, p(100.0, 100.0), p(400.0, 260.0));
        sn.act(Act::Tool(Tool::Arrow));
        sn.act(Act::Color(1));
        drag(&mut sn, p(700.0, 500.0), p(420.0, 270.0));
        sn.act(Act::Tool(Tool::Blur));
        drag(&mut sn, p(800.0, 100.0), p(1100.0, 220.0));
        sn.act(Act::Tool(Tool::Text));
        click(&mut sn, p(900.0, 420.0).0 as i32, p(900.0, 420.0).1 as i32);
        write(&mut sn, "اكتب هنا على الصورة");
        shot(&mut sn, "pic-2.png");
        sn.zoom(1.9, p(500.0, 300.0));
        shot(&mut sn, "pic-3.png");
        sn.let_go();
        sn.fitted();
        sn.act(Act::Tool(Tool::Select));
        drag(&mut sn, (s.left as f32, s.top as f32), p(60.0, 60.0));
        sn.leave();
        shot(&mut sn, "pic-4.png");
        let (w, h, out) = sn.picture().unwrap();
        let dir = std::path::PathBuf::from(std::env::var("INPUTFORGE_RENDER_DIR").unwrap_or_else(|_| ".".into()));
        std::fs::write(dir.join("pic-out.png"), crate::sysinfo::encode_png(w, h, &out)).unwrap();
        let (mut sn, _) = picture_in((1600, 900), 240, 160);
        shot(&mut sn, "pic-5.png");
    }

    #[test]
    #[ignore]
    fn render_snip() {
        let shot = |sn: &mut Snip, name: &str| {
            let to = Dib::new(sn.w, sn.h).unwrap();
            unsafe { sn.paint(to.dc) };
            unsafe { std::slice::from_raw_parts_mut(to.bits, (to.w * to.h * 4) as usize) }.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            png(name, &to, (0, 0, 0));
        };
        let mut sn = snip(1200, 700, 1.0);
        click(&mut sn, 560, 150);
        write(&mut sn, "الكتابة بالعربي ايه الخط");
        shot(&mut sn, "snip-1.png");
        (sn.caret, sn.mark) = (8, 15);
        shot(&mut sn, "snip-2.png");
        sn.key(VK_ESCAPE);
        let f = box_of(&sn);
        drag(&mut sn, (f.0, f.1 + f.3), (f.0 - f.2 * 0.6, f.1 + f.3 * 1.6));
        let f = box_of(&sn);
        drag(&mut sn, (f.0, f.1 + f.3 / 2.0), (f.0 + f.2 * 0.4, f.1 + f.3 / 2.0));
        shot(&mut sn, "snip-3.png");
        sn.key(VK_ESCAPE);
        let sh = |tool, c: usize, pts: Vec<(f32, f32)>| Shape { tool, color: COLORS[c], size: 4.5, pts, words: Default::default(), view: Default::default() };
        sn.shapes = vec![
            sh(Tool::Rect, 0, vec![(60.0, 60.0), (300.0, 200.0)]),
            sh(Tool::Arrow, 1, vec![(420.0, 300.0), (310.0, 210.0)]),
            sh(Tool::Pen, 2, vec![(500.0, 80.0), (520.0, 120.0), (560.0, 100.0), (600.0, 150.0), (640.0, 110.0)]),
            sh(Tool::Marker, 1, vec![(680.0, 450.0), (1000.0, 450.0)]),
            sh(Tool::Blur, 0, vec![(800.0, 300.0), (1040.0, 400.0)]),
        ];
        for (c, x, y, back, text) in [(0, 1100, 80, false, "النص العادي على خلفية ملونة"), (1, 1100, 150, false, "أصفر مع Windows 11 في النص"), (3, 700, 250, false, "Look here, please"), (4, 1100, 220, true, "خلفية بيضاء"), (0, 500, 400, true, "اضغط هنا\nثم هنا")] {
            sn.act(Act::Color(c));
            (sn.text_back, sn.text_bold) = (back, c == 4);
            click(&mut sn, x, y);
            write(&mut sn, text);
            if c != 0 || !back {
                sn.let_go();
            }
        }
        sn.hot = Some(22);
        shot(&mut sn, "snip-4.png");
        let mut sn = snip(1200, 900, 2.0);
        click(&mut sn, 560, 250);
        write(&mut sn, "شاشة بدقة أعلى 200%");
        sn.key(VK_ESCAPE);
        shot(&mut sn, "snip-5.png");
    }
}
