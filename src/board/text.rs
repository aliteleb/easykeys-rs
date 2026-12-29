//! Text on the board: laid out by parley (Arabic shaping, both directions,
//! word wrap), drawn from swash's glyph outlines with tiny-skia, so it stays
//! sharp at any zoom and colored emoji come out in color.
//!
//! Each thread that draws keeps its own engine (layouts and outlines cached).

use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use parley::style::{FontFamily, FontFamilyName, FontWeight, LineHeight, OverflowWrap, StyleProperty};
use parley::{Alignment, AlignmentOptions, FontContext, Layout, LayoutContext, PositionedLayoutItem};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, PixmapMut, Transform};

/// The ranges the original treated as Arabic.
pub fn is_rtl(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF))
}

struct FontFile {
    blob: Blob<u8>,
}

/// A font file Windows reads as it's needed: not 20 MB of the program's own memory.
struct Mapped(*const u8, usize);
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}
impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        // Kept for as long as the program runs.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}

fn map(p: &std::path::Path) -> Option<Mapped> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY};
    let f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len() as usize;
    if len == 0 {
        return None;
    }
    unsafe {
        let m = CreateFileMappingW(HANDLE(f.as_raw_handle()), None, PAGE_READONLY, 0, 0, None).ok()?;
        let v = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
        let _ = CloseHandle(m);
        (!v.Value.is_null()).then_some(Mapped(v.Value as *const u8, len))
    }
}

/// Board fonts: Segoe UI (its Arabic too), emoji and symbols from Windows,
/// and Vazirmatn (built in) for anything left.
fn fonts() -> &'static Vec<FontFile> {
    static F: OnceLock<Vec<FontFile>> = OnceLock::new();
    F.get_or_init(|| {
        let win = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let dir = std::path::Path::new(&win).join("Fonts");
        let mut out = Vec::new();
        for name in ["segoeui.ttf", "seguisb.ttf", "segoeuib.ttf", "seguiemj.ttf", "seguisym.ttf"] {
            if let Some(m) = map(&dir.join(name)) {
                out.push(FontFile { blob: Blob::new(Arc::new(m)) });
            }
        }
        let ours: &'static [u8] = include_bytes!("../../assets/fonts/vazirmatn.ttf");
        out.push(FontFile { blob: Blob::new(Arc::new(ours)) });
        out
    })
}

/// Starts reading the fonts (on a worker), so the first board doesn't wait.
pub fn warm_up() {
    std::thread::spawn(|| {
        with(|e| {
            let _ = e.layout("Aa أب 👍", 16.0, false, None, Align::Left);
        })
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A glyph placed in a laid-out text: font, glyph, position (baseline), size.
#[derive(Clone, Copy, Debug)]
pub struct G {
    font: u16,
    face: u16,
    gid: u16,
    /// Which of the layout's variation settings (weight) it uses.
    var: u16,
    pub x: f32,
    pub y: f32,
    size: f32,
}

#[derive(Debug, Default)]
pub struct Laid {
    pub glyphs: Vec<G>,
    /// Font variation coordinates (a variable font's weight), per run kind.
    vars: Vec<Vec<i16>>,
    pub width: f32,
    pub height: f32,
    pub lines: usize,
}

/// (font, face, glyph, variation, size in quarter pixels, x and y offset in quarter pixels)
type MaskKey = (u16, u16, u16, Vec<i16>, u32, u8, u8);

/// A glyph's coverage, its top-left `left`, `top` pixels from the pen.
struct GlyphMask {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    alpha: Vec<u8>,
}

/// Glyphs bigger than this (pixels) are filled from their outline.
const MAX_MASK: f32 = 160.0;

struct Outline {
    /// Layers at 64 px per em, y down; a color for emoji layers, None for the text's color.
    layers: Vec<(Option<Color>, Path)>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    size: u32,
    bold: bool,
    width: Option<u32>,
    align: Align,
}

pub struct Engine {
    fcx: FontContext,
    lcx: LayoutContext<()>,
    scale: swash::scale::ScaleContext,
    outlines: HashMap<(u16, u16, u16, Vec<i16>), Option<Arc<Outline>>>,
    layouts: HashMap<Key, Arc<Laid>>,
    /// Glyphs drawn once at a pixel size and a quarter-pixel offset.
    masks: HashMap<MaskKey, Option<Arc<GlyphMask>>>,
    /// Font blob id -> index in `fonts()`.
    by_blob: HashMap<u64, u16>,
}

const PPEM: f32 = 64.0;
const LINE: f32 = 1.3;

impl Engine {
    fn new() -> Self {
        let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts: false });
        let mut by_blob = HashMap::new();
        for (i, f) in fonts().iter().enumerate() {
            collection.register_fonts(f.blob.clone(), None);
            by_blob.insert(f.blob.id(), i as u16);
        }
        Engine {
            fcx: FontContext { collection, source_cache: SourceCache::default() },
            lcx: LayoutContext::new(),
            scale: swash::scale::ScaleContext::new(),
            outlines: HashMap::new(),
            layouts: HashMap::new(),
            masks: HashMap::new(),
            by_blob,
        }
    }

    /// Lays out `text` at `size`, wrapped at `width` (none: one line per paragraph).
    pub fn layout(&mut self, text: &str, size: f32, bold: bool, width: Option<f32>, align: Align) -> Arc<Laid> {
        let key = Key { text: text.to_string(), size: (size * 64.0) as u32, bold, width: width.map(|w| (w * 16.0) as u32), align };
        if let Some(l) = self.layouts.get(&key) {
            return l.clone();
        }
        if self.layouts.len() > 4000 {
            self.layouts.clear();
        }
        let laid = Arc::new(self.build(text, size, bold, width, align));
        self.layouts.insert(key, laid.clone());
        laid
    }

    fn build(&mut self, text: &str, size: f32, bold: bool, width: Option<f32>, align: Align) -> Laid {
        // An empty text still has one line's height.
        let shown = if text.is_empty() { " " } else { text };
        // Arabic in Vazirmatn (InputForge's Arabic font), the rest in Segoe UI.
        static FAMILIES: [FontFamilyName<'static>; 4] = [
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Segoe UI")),
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Segoe UI Emoji")),
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Vazirmatn")),
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Segoe UI Symbol")),
        ];
        static FAMILIES_AR: [FontFamilyName<'static>; 4] = [
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Vazirmatn")),
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Segoe UI Emoji")),
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Segoe UI")),
            FontFamilyName::Named(std::borrow::Cow::Borrowed("Segoe UI Symbol")),
        ];
        let mut b = self.lcx.ranged_builder(&mut self.fcx, shown, 1.0, false);
        b.push_default(FontFamily::List(std::borrow::Cow::Borrowed(if is_rtl(text) { &FAMILIES_AR } else { &FAMILIES })));
        b.push_default(StyleProperty::FontSize(size));
        b.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(LINE)));
        b.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        if bold {
            b.push_default(StyleProperty::FontWeight(FontWeight::new(600.0)));
        }
        let mut layout: Layout<()> = b.build(shown);
        layout.break_all_lines(width);
        let al = match align {
            Align::Left => Alignment::Left,
            Align::Center => Alignment::Center,
            Align::Right => Alignment::Right,
        };
        layout.align(al, AlignmentOptions::default());
        let mut out = Laid { glyphs: Vec::new(), vars: vec![Vec::new()], width: layout.width(), height: layout.height(), lines: 0 };
        for line in layout.lines() {
            out.lines += 1;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else { continue };
                let font = run.run().font();
                let Some(&fi) = self.by_blob.get(&font.data.id()) else { continue };
                let fsize = run.run().font_size();
                let coords: Vec<i16> = run.run().normalized_coords().iter().map(|c| c.to_bits()).collect();
                let var = match out.vars.iter().position(|v| *v == coords) {
                    Some(i) => i,
                    None => {
                        out.vars.push(coords);
                        out.vars.len() - 1
                    }
                } as u16;
                for g in run.positioned_glyphs() {
                    if text.is_empty() {
                        continue;
                    }
                    out.glyphs.push(G { font: fi, face: font.index as u16, gid: g.id as u16, var, x: g.x, y: g.y, size: fsize });
                }
            }
        }
        if out.lines == 0 {
            out.lines = 1;
            out.height = size * LINE;
        }
        out
    }

    fn outline(&mut self, font: u16, face: u16, gid: u16, coords: &[i16]) -> Option<Arc<Outline>> {
        let key = (font, face, gid, coords.to_vec());
        if let Some(o) = self.outlines.get(&key) {
            return o.clone();
        }
        let o = self.make_outline(font, face, gid, coords).map(Arc::new);
        self.outlines.insert(key, o.clone());
        o
    }

    fn make_outline(&mut self, font: u16, face: u16, gid: u16, coords: &[i16]) -> Option<Outline> {
        let file = fonts().get(font as usize)?;
        let fref = swash::FontRef::from_index(file.blob.data(), face as usize)?;
        let mut scaler = self.scale.builder(fref).size(PPEM).hint(false).normalized_coords(coords.iter()).build();
        let to_path = |data: &dyn Fn(&mut PathBuilder)| {
            let mut pb = PathBuilder::new();
            data(&mut pb);
            pb.finish()
        };
        if scaler.has_color_outlines()
            && let Some(o) = scaler.scale_color_outline(gid)
        {
            let palette = fref.color_palettes().next();
            let mut layers = Vec::new();
            for i in 0..o.len() {
                let Some(layer) = o.get(i) else { continue };
                let color = layer.color_index().and_then(|ci| palette.as_ref().map(|p| p.get(ci))).map(|c| Color::from_rgba8(c[0], c[1], c[2], c[3]));
                let path = to_path(&|pb| push_commands(pb, layer.path()));
                if let Some(p) = path {
                    layers.push((color, p));
                }
            }
            if !layers.is_empty() {
                return Some(Outline { layers });
            }
        }
        let o = scaler.scale_outline(gid)?;
        let path = to_path(&|pb| push_commands(pb, o.path()))?;
        Some(Outline { layers: vec![(None, path)] })
    }

    /// Draws a laid-out text with its top-left at (x, y) in the transform's space.
    pub fn draw(&mut self, pm: &mut PixmapMut, tf: Transform, laid: &Laid, x: f32, y: f32, color: Color) {
        let mut paint = Paint { anti_alias: true, ..Default::default() };
        // Plain scale and move (always, on the board): glyphs come from the cache.
        let simple = tf.kx == 0.0 && tf.ky == 0.0 && tf.sx > 0.0 && (tf.sx - tf.sy).abs() < 1e-4;
        let pc = color.premultiply().to_color_u8();
        for g in &laid.glyphs {
            let coords = laid.vars.get(g.var as usize).map(Vec::as_slice).unwrap_or(&[]);
            let Some(o) = self.outline(g.font, g.face, g.gid, coords) else { continue };
            let px_size = g.size * tf.sx;
            if simple && px_size <= MAX_MASK && o.layers.len() == 1 && o.layers[0].0.is_none() {
                let (gx, gy) = (tf.sx * (x + g.x) + tf.tx, tf.sy * (y + g.y) + tf.ty);
                let (ix, iy) = (gx.floor(), gy.floor());
                let (qx, qy) = (((gx - ix) * 4.0).floor().min(3.0) as u8, ((gy - iy) * 4.0).floor().min(3.0) as u8);
                let qs = (px_size * 4.0).round() as u32;
                let key = (g.font, g.face, g.gid, coords.to_vec(), qs, qx, qy);
                let m = match self.masks.get(&key) {
                    Some(m) => m.clone(),
                    None => {
                        if self.masks.len() > 8000 {
                            self.masks.clear();
                        }
                        let m = make_mask(&o.layers[0].1, qs as f32 / 4.0 / PPEM, qx as f32 / 4.0, qy as f32 / 4.0).map(Arc::new);
                        self.masks.insert(key, m.clone());
                        m
                    }
                };
                if let Some(m) = m {
                    blend(pm, &m, ix as i32 + m.left, iy as i32 + m.top, pc);
                }
                continue;
            }
            let k = g.size / PPEM;
            let t = tf.pre_translate(x + g.x, y + g.y).pre_scale(k, k);
            for (c, path) in &o.layers {
                let mut col = c.unwrap_or(color);
                if c.is_some() {
                    col.apply_opacity(color.alpha());
                }
                paint.set_color(col);
                pm.fill_path(path, &paint, FillRule::Winding, t, None);
            }
        }
    }

    /// Width of one line of text.
    pub fn measure(&mut self, text: &str, size: f32, bold: bool) -> f32 {
        self.layout(text, size, bold, None, Align::Left).width
    }
}

/// Draws a glyph's outline once: scale `k`, offset (ox, oy) in pixels.
fn make_mask(path: &Path, k: f32, ox: f32, oy: f32) -> Option<GlyphMask> {
    let b = path.bounds();
    let left = (b.left() * k + ox).floor() as i32 - 1;
    let top = (b.top() * k + oy).floor() as i32 - 1;
    let w = ((b.right() * k + ox).ceil() as i32 + 1 - left).max(1) as u32;
    let h = ((b.bottom() * k + oy).ceil() as i32 + 1 - top).max(1) as u32;
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    let paint = Paint { anti_alias: true, shader: tiny_skia::Shader::SolidColor(Color::BLACK), ..Default::default() };
    let t = Transform::from_row(k, 0.0, 0.0, k, ox - left as f32, oy - top as f32);
    pm.fill_path(path, &paint, FillRule::Winding, t, None);
    let alpha: Vec<u8> = pm.data().chunks_exact(4).map(|p| p[3]).collect();
    Some(GlyphMask { left, top, w: w as usize, h: h as usize, alpha })
}

/// Puts a glyph's coverage in `c` (premultiplied) at (x, y).
fn blend(pm: &mut PixmapMut, m: &GlyphMask, x: i32, y: i32, c: tiny_skia::PremultipliedColorU8) {
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let (x0, y0) = (x.max(0), y.max(0));
    let (x1, y1) = ((x + m.w as i32).min(pw), (y + m.h as i32).min(ph));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (cr, cg, cb, ca) = (c.red() as u32, c.green() as u32, c.blue() as u32, c.alpha() as u32);
    let data = pm.data_mut();
    for yy in y0..y1 {
        let mrow = &m.alpha[(yy - y) as usize * m.w..];
        let drow = (yy * pw) as usize * 4;
        for xx in x0..x1 {
            let cov = mrow[(xx - x) as usize] as u32;
            if cov == 0 {
                continue;
            }
            let i = drow + xx as usize * 4;
            let sa = ca * cov / 255;
            let inv = 255 - sa;
            let d = &mut data[i..i + 4];
            d[0] = ((cr * cov + d[0] as u32 * inv) / 255) as u8;
            d[1] = ((cg * cov + d[1] as u32 * inv) / 255) as u8;
            d[2] = ((cb * cov + d[2] as u32 * inv) / 255) as u8;
            d[3] = (sa + d[3] as u32 * inv / 255).min(255) as u8;
        }
    }
}

fn push_commands(pb: &mut PathBuilder, data: impl swash::zeno::PathData) {
    use swash::zeno::Command;
    // swash's y goes up; the board's goes down.
    for c in data.commands() {
        match c {
            Command::MoveTo(p) => pb.move_to(p.x, -p.y),
            Command::LineTo(p) => pb.line_to(p.x, -p.y),
            Command::QuadTo(a, p) => pb.quad_to(a.x, -a.y, p.x, -p.y),
            Command::CurveTo(a, b, p) => pb.cubic_to(a.x, -a.y, b.x, -b.y, p.x, -p.y),
            Command::Close => pb.close(),
        }
    }
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

/// Runs `f` with this thread's text engine.
pub fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
    ENGINE.with(|e| {
        let mut g = e.borrow_mut();
        if g.is_none() {
            *g = Some(Engine::new());
        }
        f(g.as_mut().unwrap())
    })
}

/// Lets go of what this thread kept of texts (the board closed).
pub fn forget() {
    ENGINE.with(|e| *e.borrow_mut() = None);
}

/// How a block of text sits in its box (the original's drawTextBlock).
#[derive(Clone, Copy)]
pub struct Block {
    pub size: f32,
    pub pad: f32,
    pub center: bool,
    pub top: bool,
    pub bold: bool,
    /// Smaller font until it fits the box's height (down to 9).
    pub shrink: bool,
    pub color: Color,
}

impl Block {
    pub fn new(size: f32, color: Color) -> Self {
        Block { size, pad: 8.0, center: false, top: false, bold: false, shrink: false, color }
    }
}

/// Draws `text` in the box; returns the height it takes.
pub fn draw_block(pm: &mut PixmapMut, tf: Transform, text: &str, x: f32, y: f32, w: f32, h: f32, o: Block) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    with(|e| {
        let inner = (w - o.pad * 2.0).max(10.0);
        let align = if o.center {
            Align::Center
        } else if is_rtl(text) {
            Align::Right
        } else {
            Align::Left
        };
        let mut size = o.size;
        let mut laid;
        loop {
            laid = e.layout(text, size, o.bold, Some(inner), align);
            if !o.shrink || laid.height <= h - o.pad * 2.0 || size <= 9.0 {
                break;
            }
            size = (size - 1.0).max(9.0);
        }
        let total = laid.height;
        let ty = if o.top { y + o.pad } else { y + h / 2.0 - total / 2.0 };
        // Wrapped at `inner`, parley has placed the lines inside that width.
        let lx = x + o.pad;
        e.draw(pm, tf, &laid, lx, ty, o.color);
        total + o.pad * 2.0
    })
}

/// The height a text item needs at width `w` (the original's measureTextHeight).
pub fn measure_height(text: &str, w: f32, size: f32, bold: bool) -> f32 {
    with(|e| e.layout(if text.is_empty() { " " } else { text }, size, bold, Some((w - 16.0).max(10.0)), Align::Left).lines as f32 * size * LINE + 16.0)
}

/// One line, shortened with "…" to fit `max_w` (charts' labels).
pub fn draw_line(pm: &mut PixmapMut, tf: Transform, s: &str, x: f32, y: f32, size: f32, color: Color, align: Align, bold: bool, max_w: Option<f32>) {
    with(|e| {
        let mut text = s.to_string();
        if let Some(mw) = max_w {
            while text.chars().count() > 1 && e.measure(&text, size, bold) > mw {
                let mut cs: Vec<char> = text.trim_end_matches('…').chars().collect();
                cs.pop();
                text = cs.into_iter().collect::<String>() + "…";
            }
        }
        let laid = e.layout(&text, size, bold, None, Align::Left);
        let lx = match align {
            Align::Left => x,
            Align::Center => x - laid.width / 2.0,
            Align::Right => x - laid.width,
        };
        // y is the line's middle.
        e.draw(pm, tf, &laid, lx, y - laid.height / 2.0, color);
    })
}

pub fn measure_line(s: &str, size: f32, bold: bool) -> f32 {
    with(|e| e.measure(s, size, bold))
}
