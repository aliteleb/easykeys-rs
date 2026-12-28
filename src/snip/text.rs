//! Text written on a screenshot: its lines, their pictures, and where the
//! caret goes in them. Windows shapes it (Arabic, and English words inside
//! it); it's drawn bigger and made smaller, so it's smooth at every size.

use super::*;
use windows::Win32::Globalization::{SSA_FALLBACK, SSA_GLYPHS, SSA_LINK, SSA_RTL, ScriptString_pSize, ScriptStringAnalyse, ScriptStringCPtoX, ScriptStringFree, ScriptStringOut};

/// The text of a shape and how it looks. Its size is the shape's, in pixels;
/// its place is the shape's first point: the top corner it grows away from,
/// the right one for Arabic.
#[derive(Clone, Default)]
pub(super) struct Words {
    pub text: String,
    pub rtl: bool,
    pub bold: bool,
    /// Filled behind the letters, which are then white or dark.
    pub back: bool,
    /// 0 the side it starts at, 1 the middle, 2 the other side.
    pub align: u8,
    /// How wide its lines may be; as long as they are without it.
    pub wrap: Option<f32>,
    pub lay: std::rc::Rc<Layout>,
}

pub(super) struct Line {
    /// Its letters in the text; a line break isn't one of them.
    pub from: usize,
    pub to: usize,
    pub w: f32,
    /// Where each letter begins and ends, as it's read.
    cells: Vec<(f32, f32)>,
    /// The letters, and a soft edge around them; both begin `pad` before the line.
    mask: (u32, u32, Vec<u8>),
    edge: (u32, u32, Vec<u8>),
}

#[derive(Default)]
pub(super) struct Layout {
    pub lines: Vec<Line>,
    pub w: f32,
    pub line_h: f32,
    /// How much a line's picture is higher than the line.
    more: f32,
    pad: i32,
}

/// The direction the first letter gives; none if there's no letter.
pub(super) fn direction(text: &str) -> Option<bool> {
    text.chars().find(|c| c.is_alphabetic()).map(|c| has_arabic(&c.to_string()) || crate::overlay::rtl_first(&c.to_string()))
}

/// Whether the keyboard writes Arabic now.
pub(super) fn keyboard_rtl() -> bool {
    let lang = unsafe { GetKeyboardLayout(0) }.0 as usize & 0x3FF;
    // Arabic, Hebrew, Urdu, Persian.
    matches!(lang, 0x01 | 0x0D | 0x20 | 0x29)
}

fn font(w: &Words) -> (&'static str, i32) {
    if has_arabic(&w.text) || (w.rtl && w.text.is_empty()) {
        (crate::overlay::arabic_face(), if w.bold { 800 } else { 500 })
    } else if w.bold {
        ("Segoe UI Black", 900)
    } else {
        ("Segoe UI Semibold", 600)
    }
}

/// A device with the font, `k` times as big.
struct Pencil {
    dc: HDC,
    font: HFONT,
    old: HGDIOBJ,
    k: i32,
    line_h: i32,
}

impl Pencil {
    fn new(face: &str, weight: i32, px: f32) -> Pencil {
        let k = if px < 48.0 { 4 } else if px < 90.0 { 3 } else { 2 };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let font = crate::overlay::font(face, weight, (px * k as f32).round() as i32);
            let old = SelectObject(dc, font.into());
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(dc, &mut tm);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            Pencil { dc, font, old, k, line_h: (tm.tmHeight + k - 1) / k * k }
        }
    }

    fn shape(&self, chars: &[char], rtl: bool) -> Option<Shaped> {
        let wide: Vec<u16> = chars.iter().collect::<String>().encode_utf16().collect();
        if wide.is_empty() {
            return None;
        }
        let n = wide.len() as i32;
        let flags = SSA_GLYPHS | SSA_FALLBACK | SSA_LINK | if rtl { SSA_RTL } else { 0 };
        let mut ssa = std::ptr::null_mut();
        unsafe { ScriptStringAnalyse(self.dc, wide.as_ptr() as _, n, n * 3 / 2 + 16, -1, flags, 0, None, None, None, None, std::ptr::null(), &mut ssa) }.ok()?;
        (!ssa.is_null()).then_some(Shaped(ssa))
    }

    fn width(&self, chars: &[char], rtl: bool) -> f32 {
        self.shape(chars, rtl).map_or(0.0, |s| s.width() as f32 / self.k as f32)
    }
}

impl Drop for Pencil {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.font.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct Shaped(*mut std::ffi::c_void);

impl Shaped {
    fn width(&self) -> i32 {
        unsafe { ScriptString_pSize(self.0).as_ref() }.map_or(0, |s| s.cx)
    }
}

impl Drop for Shaped {
    fn drop(&mut self) {
        unsafe {
            let _ = ScriptStringFree(&mut self.0);
        }
    }
}

/// Lines of letters `from..to` no wider than `max`, broken after spaces; a
/// word that's too long by itself is cut.
fn broken(p: &Pencil, chars: &[char], (from, to): (usize, usize), rtl: bool, max: f32) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let (mut start, mut at, mut w) = (from, from, 0.0f32);
    while at < to {
        let word = at + chars[at..to].iter().take_while(|c| **c != ' ').count();
        let next = word + chars[word..to].iter().take_while(|c| **c == ' ').count();
        if at > start && w + p.width(&chars[at..word], rtl) > max {
            lines.push((start, at));
            (start, w) = (at, 0.0);
        }
        while p.width(&chars[start.max(at)..word], rtl) > max && word - start.max(at) > 1 {
            let mut n = 1;
            while p.width(&chars[at..at + n + 1], rtl) <= max {
                n += 1;
            }
            lines.push((at, at + n));
            at += n;
            (start, w) = (at, 0.0);
        }
        w += p.width(&chars[at..next], rtl);
        at = next;
    }
    lines.push((start, to));
    lines
}

/// The highest coverage within `r` pixels, a bit see-through.
fn edge(m: &(u32, u32, Vec<u8>), r: i32) -> (u32, u32, Vec<u8>) {
    let (w, h) = (m.0 as i32, m.1 as i32);
    let d = (r as f32 * 0.7).round() as i32;
    let around = [(0, 0), (-r, 0), (r, 0), (0, -r), (0, r), (-d, -d), (d, -d), (-d, d), (d, d)];
    let mut out = vec![0u8; m.2.len()];
    for (dx, dy) in around {
        for y in 0.max(-dy)..h.min(h - dy) {
            for x in 0.max(-dx)..w.min(w - dx) {
                let c = m.2[(y * w + x) as usize];
                let o = &mut out[((y + dy) * w + x + dx) as usize];
                *o = (*o).max(c);
            }
        }
    }
    out.iter_mut().for_each(|c| *c = (*c as u32 * 7 / 10) as u8);
    (m.0, m.1, out)
}

impl Words {
    /// Lays it out again, after any change.
    pub fn relay(&mut self, px: f32) {
        self.lay_out(px, None);
    }

    /// The same lines, `f` times as big.
    pub fn resize(&mut self, px: f32, f: f32) {
        self.wrap = self.wrap.map(|w| w * f);
        let lines = self.lay.lines.iter().map(|l| (l.from, l.to)).collect();
        self.lay_out(px, Some(lines));
    }

    fn lay_out(&mut self, px: f32, lines: Option<Vec<(usize, usize)>>) {
        let (face, weight) = font(self);
        let p = Pencil::new(face, weight, px);
        let chars: Vec<char> = self.text.chars().collect();
        if let Some(lines) = lines {
            return self.set(&p, &chars, lines, px);
        }
        let mut spans = Vec::new();
        let mut from = 0;
        loop {
            let to = from + chars[from..].iter().take_while(|c| **c != '\n').count();
            match self.wrap {
                Some(max) if to > from => spans.extend(broken(&p, &chars, (from, to), self.rtl, max)),
                _ => spans.push((from, to)),
            }
            if to == chars.len() {
                break;
            }
            from = to + 1;
        }
        self.set(&p, &chars, spans, px);
    }

    fn set(&mut self, p: &Pencil, chars: &[char], spans: Vec<(usize, usize)>, px: f32) {
        let pad = (px * 0.3).ceil() as i32 + 2;
        let lines: Vec<Line> = spans.into_iter().map(|(from, to)| line(p, &chars[from..to], from, self.rtl, pad, px)).collect();
        let w = self.wrap.unwrap_or_else(|| lines.iter().map(|l| l.w).fold(0.0, f32::max));
        // The font leaves more room between lines than a label needs.
        let high = (p.line_h / p.k) as f32;
        let line_h = (high * 0.86).round();
        self.lay = std::rc::Rc::new(Layout { lines, w, line_h, more: high - line_h, pad });
    }
}

fn line(p: &Pencil, chars: &[char], from: usize, rtl: bool, pad: i32, px: f32) -> Line {
    let k = p.k;
    let mut l = Line { from, to: from + chars.len(), w: 0.0, cells: Vec::new(), mask: (0, 0, Vec::new()), edge: (0, 0, Vec::new()) };
    let Some(s) = p.shape(chars, rtl) else { return l };
    l.w = s.width() as f32 / k as f32;
    let mut at = 0;
    for c in chars {
        let n = c.len_utf16() as i32;
        let x = |i: i32, end: bool| unsafe { ScriptStringCPtoX(s.0, i, end) }.unwrap_or(0) as f32 / k as f32;
        l.cells.push((x(at, false), x(at + n - 1, true)));
        at += n;
    }
    let (w, h) = (s.width() / k + 1 + 2 * pad, p.line_h / k);
    let Some((bmp, bits)) = section(p.dc, w * k, h * k) else { return l };
    let mut cov = vec![0u8; (w * h) as usize];
    unsafe {
        let old = SelectObject(p.dc, bmp.into());
        let _ = ScriptStringOut(s.0, pad * k, 0, ETO_OPTIONS(0), None, 0, 0, false);
        let _ = GdiFlush();
        let big = std::slice::from_raw_parts(bits as *const u8, (w * k * h * k * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0u32;
                for yy in y * k..(y + 1) * k {
                    let row = ((yy * w * k + x * k) * 4) as usize;
                    sum += big[row..row + (k * 4) as usize].iter().skip(1).step_by(4).map(|c| *c as u32).sum::<u32>();
                }
                cov[(y * w + x) as usize] = (sum / (k * k) as u32) as u8;
            }
        }
        SelectObject(p.dc, old);
        let _ = DeleteObject(bmp.into());
    }
    l.mask = (w as u32, h as u32, cov);
    l.edge = edge(&l.mask, (px / 18.0).round().clamp(1.0, 6.0) as i32);
    l
}

impl Layout {
    pub fn h(&self) -> f32 {
        self.lines.len().max(1) as f32 * self.line_h
    }

    /// Where a line begins, from the box's left side.
    fn line_x(&self, l: &Line, words: &Words) -> f32 {
        let room = self.w - l.w;
        match (words.align, words.rtl) {
            (1, _) => room / 2.0,
            (0, false) | (2, true) => 0.0,
            _ => room,
        }
    }

    pub fn line_of(&self, caret: usize) -> usize {
        self.lines.iter().rposition(|l| l.from <= caret).unwrap_or(0)
    }

    /// The caret's place before letter `caret`: x, and the top of its line.
    pub fn caret(&self, caret: usize, words: &Words) -> (f32, f32) {
        let i = self.line_of(caret);
        let Some(l) = self.lines.get(i) else { return (0.0, 0.0) };
        let x = match l.cells.get(caret - l.from) {
            Some(c) => c.0,
            None => l.cells.last().map_or(0.0, |c| c.1),
        };
        (self.line_x(l, words) + x, i as f32 * self.line_h)
    }

    /// The letter the caret goes before for a click there.
    pub fn at(&self, x: f32, y: f32, words: &Words) -> usize {
        let i = ((y / self.line_h.max(1.0)).floor().max(0.0) as usize).min(self.lines.len().saturating_sub(1));
        let Some(l) = self.lines.get(i) else { return 0 };
        let x = x - self.line_x(l, words);
        let near = l.cells.iter().enumerate().flat_map(|(n, c)| [(n, (c.0 - x).abs()), (n + 1, (c.1 - x).abs())]).min_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |c| c.0);
        // The end of a broken line is the start of the next one.
        let end = self.lines.get(i + 1).is_some_and(|n| n.from == l.to) && l.from + near == l.to;
        l.from + near - end as usize
    }

    /// The marked letters' boxes: left, right, top. Letters side by side
    /// share one.
    pub fn marked(&self, from: usize, to: usize, words: &Words) -> Vec<(f32, f32, f32)> {
        let mut out: Vec<(f32, f32, f32)> = Vec::new();
        for (i, l) in self.lines.iter().enumerate() {
            let (x0, y) = (self.line_x(l, words), i as f32 * self.line_h);
            for n in from.max(l.from)..to.min(l.to) {
                let c = l.cells[n - l.from];
                let (a, b) = (x0 + c.0.min(c.1), x0 + c.0.max(c.1));
                match out.last_mut() {
                    Some(o) if o.2 == y && a <= o.1 + 1.0 && b >= o.0 - 1.0 => (o.0, o.1) = (o.0.min(a), o.1.max(b)),
                    _ => out.push((a, b, y)),
                }
            }
        }
        out
    }

    /// Draws it with the box's top left corner at (x, y). Colors blue first.
    pub fn draw(&self, pm: &mut Pixmap, (x, y): (f32, f32), words: &Words, color: (u8, u8, u8), edge: Option<(u8, u8, u8)>) {
        let places = || self.lines.iter().enumerate().map(|(i, l)| (l, (x + self.line_x(l, words)).round() as i32 - self.pad, (y + i as f32 * self.line_h - self.more / 2.0).round() as i32));
        if let Some(c) = edge {
            places().for_each(|(l, x, y)| crate::overlay::blit_text_color(pm, &l.edge, x, y, c));
        }
        places().for_each(|(l, x, y)| crate::overlay::blit_text_color(pm, &l.mask, x, y, color));
    }
}

/// The text on the clipboard.
pub(super) fn pasted() -> Option<String> {
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(13).ok().and_then(|h| {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let all = std::slice::from_raw_parts(p, GlobalSize(g) / 2);
            let n = all.iter().position(|c| *c == 0).unwrap_or(all.len());
            let t = String::from_utf16_lossy(&all[..n]);
            let _ = GlobalUnlock(g);
            Some(t)
        });
        let _ = CloseClipboard();
        // A picture's label, not a document.
        text.map(|t| t.replace("\r\n", "\n").replace('\t', " ").chars().filter(|c| *c == '\n' || !c.is_control()).take(2000).collect())
    }
}
