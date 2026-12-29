//! Drawing items with tiny-skia: on worker threads for the board on screen,
//! exports and thumbnails. Nothing here touches the UI.

use super::geom::{Rect, clamp, paint_bbox, union_bb};
use super::model::{Board, Item, Kind, Pt, Stroke, Table, View};
use super::text::{self, Block};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapMut, SpreadMode, Stroke as SkStroke, StrokeDash, Transform,
};

pub const STICKY_COLORS: [&str; 8] = ["#fff3a0", "#ffd6a5", "#ffadad", "#caffbf", "#9bf6ff", "#bdb2ff", "#ffc6ff", "#e9ecef"];
#[cfg(test)]
const SHAPES: [&str; 18] = [
    "rect", "roundrect", "ellipse", "triangle", "rtriangle", "diamond", "pentagon", "hexagon", "star", "parallelogram", "trapezoid", "arrowRight", "arrowLeft", "callout", "heart", "cylinder", "cloud", "plus",
];

// ---------------------------------------------------------------- colors

/// "#rgb", "#rrggbb", "#rrggbbaa", "rgba(r,g,b,a)", "rgb(…)", "transparent".
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("transparent") || s.eq_ignore_ascii_case("none") {
        return None;
    }
    if let Some(h) = s.strip_prefix('#') {
        let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
        let (r, g, b, a) = match h.len() {
            3 => (v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17, 255),
            4 => (v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17, v(3, 1)? * 17),
            6 => (v(0, 2)?, v(2, 2)?, v(4, 2)?, 255),
            8 => (v(0, 2)?, v(2, 2)?, v(4, 2)?, v(6, 2)?),
            _ => return None,
        };
        return Some(Color::from_rgba8(r, g, b, a));
    }
    let inner = s.strip_prefix("rgba(").or_else(|| s.strip_prefix("rgb("))?.trim_end_matches(')');
    let parts: Vec<f32> = inner.split(',').filter_map(|p| p.trim().parse::<f32>().ok()).collect();
    if parts.len() < 3 {
        return None;
    }
    let a = parts.get(3).copied().unwrap_or(1.0);
    Some(Color::from_rgba8(parts[0] as u8, parts[1] as u8, parts[2] as u8, (clamp(a, 0.0, 1.0) * 255.0).round() as u8))
}

fn col(s: &str, fallback: Color) -> Color {
    parse_color(s).unwrap_or(fallback)
}

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba8(r, g, b, (a * 255.0).round() as u8)
}

fn ink0() -> Color {
    Color::from_rgba8(31, 31, 31, 255)
}

/// Black and white ink swap in dark mode so they stay readable (the original's ink()).
fn ink(s: &str, dark: bool) -> Color {
    if dark {
        let l = s.to_ascii_lowercase();
        if matches!(l.as_str(), "#1f1f1f" | "#000000" | "#000" | "#212529") {
            return Color::from_rgba8(0xf1, 0xf3, 0xf5, 255);
        }
        if matches!(l.as_str(), "#ffffff" | "#fff") {
            return ink0();
        }
    }
    col(s, ink0())
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Default::default() };
    p.set_color(c);
    p
}

fn stroke_style(w: f32, cap: LineCap, dash: Option<Vec<f32>>) -> SkStroke {
    SkStroke { width: w.max(0.01), line_cap: cap, line_join: LineJoin::Round, dash: dash.and_then(|d| StrokeDash::new(d, 0.0)), ..Default::default() }
}

// ---------------------------------------------------------------- paths

pub fn round_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

/// An elliptical arc from angle a0 to a1 (radians, clockwise on screen),
/// joined to the current point with a line.
pub fn arc(pb: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32, a0: f32, a1: f32, start: bool) {
    let n = (((a1 - a0).abs() / std::f32::consts::FRAC_PI_2).ceil() as usize).max(1);
    let step = (a1 - a0) / n as f32;
    let (sx, sy) = (cx + a0.cos() * rx, cy + a0.sin() * ry);
    if start {
        pb.move_to(sx, sy);
    } else {
        pb.line_to(sx, sy);
    }
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let mut a = a0;
    for _ in 0..n {
        let b = a + step;
        let (c0, s0, c1, s1) = (a.cos(), a.sin(), b.cos(), b.sin());
        pb.cubic_to(cx + rx * (c0 - k * s0), cy + ry * (s0 + k * c0), cx + rx * (c1 + k * s1), cy + ry * (s1 - k * c1), cx + rx * c1, cy + ry * s1);
        a = b;
    }
}

fn ellipse(pb: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    if let Some(r) = tiny_skia::Rect::from_xywh(cx - rx, cy - ry, (rx * 2.0).max(0.01), (ry * 2.0).max(0.01)) {
        pb.push_oval(r);
    }
}

fn poly(pb: &mut PathBuilder, pts: &[(f32, f32)]) {
    if let Some((first, rest)) = pts.split_first() {
        pb.move_to(first.0, first.1);
        for p in rest {
            pb.line_to(p.0, p.1);
        }
        pb.close();
    }
}

fn regular(n: usize, x: f32, y: f32, w: f32, h: f32) -> Vec<(f32, f32)> {
    let rot = -std::f32::consts::FRAC_PI_2;
    (0..n)
        .map(|i| {
            let a = rot + i as f32 * 2.0 * std::f32::consts::PI / n as f32;
            (x + w / 2.0 + a.cos() * w / 2.0, y + h / 2.0 + a.sin() * h / 2.0)
        })
        .collect()
}

/// The outline of one of the 18 shapes, filling the box.
pub fn shape_path(s: &str, x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    let (w, h) = (w.max(0.5), h.max(0.5));
    let mut pb = PathBuilder::new();
    let pi = std::f32::consts::PI;
    match s {
        "roundrect" => round_rect(&mut pb, x, y, w, h, w.min(h) * 0.18),
        "ellipse" => ellipse(&mut pb, x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0),
        "triangle" => poly(&mut pb, &[(x + w / 2.0, y), (x + w, y + h), (x, y + h)]),
        "rtriangle" => poly(&mut pb, &[(x, y), (x + w, y + h), (x, y + h)]),
        "diamond" => poly(&mut pb, &[(x + w / 2.0, y), (x + w, y + h / 2.0), (x + w / 2.0, y + h), (x, y + h / 2.0)]),
        "pentagon" => poly(&mut pb, &regular(5, x, y, w, h)),
        "hexagon" => poly(&mut pb, &[(x + w * 0.25, y), (x + w * 0.75, y), (x + w, y + h / 2.0), (x + w * 0.75, y + h), (x + w * 0.25, y + h), (x, y + h / 2.0)]),
        "star" => {
            let pts: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let a = -pi / 2.0 + i as f32 * pi / 5.0;
                    let r = if i % 2 == 1 { 0.4 } else { 1.0 };
                    (x + w / 2.0 + a.cos() * w / 2.0 * r, y + h / 2.0 + a.sin() * h / 2.0 * r + h * 0.05)
                })
                .collect();
            poly(&mut pb, &pts)
        }
        "parallelogram" => poly(&mut pb, &[(x + w * 0.22, y), (x + w, y), (x + w * 0.78, y + h), (x, y + h)]),
        "trapezoid" => poly(&mut pb, &[(x + w * 0.2, y), (x + w * 0.8, y), (x + w, y + h), (x, y + h)]),
        "arrowRight" => poly(&mut pb, &[(x, y + h * 0.25), (x + w * 0.6, y + h * 0.25), (x + w * 0.6, y), (x + w, y + h / 2.0), (x + w * 0.6, y + h), (x + w * 0.6, y + h * 0.75), (x, y + h * 0.75)]),
        "arrowLeft" => poly(
            &mut pb,
            &[(x + w, y + h * 0.25), (x + w * 0.4, y + h * 0.25), (x + w * 0.4, y), (x, y + h / 2.0), (x + w * 0.4, y + h), (x + w * 0.4, y + h * 0.75), (x + w, y + h * 0.75)],
        ),
        "plus" => {
            let (a, b) = (w / 3.0, h / 3.0);
            poly(
                &mut pb,
                &[
                    (x + a, y),
                    (x + 2.0 * a, y),
                    (x + 2.0 * a, y + b),
                    (x + w, y + b),
                    (x + w, y + 2.0 * b),
                    (x + 2.0 * a, y + 2.0 * b),
                    (x + 2.0 * a, y + h),
                    (x + a, y + h),
                    (x + a, y + 2.0 * b),
                    (x, y + 2.0 * b),
                    (x, y + b),
                    (x + a, y + b),
                ],
            )
        }
        "callout" => {
            let bh = h * 0.78;
            let r = w.min(bh) * 0.15;
            pb.move_to(x + r, y);
            pb.line_to(x + w - r, y);
            pb.quad_to(x + w, y, x + w, y + r);
            pb.line_to(x + w, y + bh - r);
            pb.quad_to(x + w, y + bh, x + w - r, y + bh);
            pb.line_to(x + w * 0.45, y + bh);
            pb.line_to(x + w * 0.25, y + h);
            pb.line_to(x + w * 0.28, y + bh);
            pb.line_to(x + r, y + bh);
            pb.quad_to(x, y + bh, x, y + bh - r);
            pb.line_to(x, y + r);
            pb.quad_to(x, y, x + r, y);
            pb.close();
        }
        "heart" => {
            pb.move_to(x + w / 2.0, y + h * 0.3);
            pb.cubic_to(x + w / 2.0, y, x, y, x, y + h * 0.35);
            pb.cubic_to(x, y + h * 0.65, x + w / 2.0, y + h * 0.8, x + w / 2.0, y + h);
            pb.cubic_to(x + w / 2.0, y + h * 0.8, x + w, y + h * 0.65, x + w, y + h * 0.35);
            pb.cubic_to(x + w, y, x + w / 2.0, y, x + w / 2.0, y + h * 0.3);
            pb.close();
        }
        "cylinder" => {
            let e = h * 0.12;
            pb.move_to(x, y + e);
            arc(&mut pb, x + w / 2.0, y + e, w / 2.0, e, pi, 2.0 * pi, false);
            pb.line_to(x + w, y + h - e);
            arc(&mut pb, x + w / 2.0, y + h - e, w / 2.0, e, 0.0, pi, false);
            pb.close();
            arc(&mut pb, x + w / 2.0, y + e, w / 2.0, e, 0.0, pi, true);
        }
        "cloud" => {
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            for (bx, by, r) in [(-0.28, 0.1, 0.26), (-0.1, -0.18, 0.3), (0.2, -0.14, 0.28), (0.32, 0.12, 0.22), (0.05, 0.2, 0.3)] {
                ellipse(&mut pb, cx + bx * w, cy + by * h, r * w, r * h * 1.2);
            }
        }
        _ => {
            if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w, h) {
                pb.push_rect(r);
            }
        }
    }
    pb.finish()
}

/// The original's smoothing: quadratic curves through the midpoints.
fn stroke_path(pts: &[Pt]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let first = pts.first()?;
    pb.move_to(first.x, first.y);
    if pts.len() < 3 {
        for p in pts {
            pb.line_to(p.x, p.y);
        }
        if pts.len() == 1 {
            pb.line_to(first.x + 0.01, first.y);
        }
        return pb.finish();
    }
    for i in 1..pts.len() - 1 {
        let (mx, my) = ((pts[i].x + pts[i + 1].x) / 2.0, (pts[i].y + pts[i + 1].y) / 2.0);
        pb.quad_to(pts[i].x, pts[i].y, mx, my);
    }
    let l = pts[pts.len() - 1];
    pb.line_to(l.x, l.y);
    pb.finish()
}

/// A pen stroke whose width follows the pressure, as one filled outline
/// (sides along the normals, a round dot at every point).
pub fn pressure_path(pts: &[Pt], size: f32) -> Option<Path> {
    let width = |p: f32| (size * (0.35 + p * 1.3)).max(0.5);
    let mut pb = PathBuilder::new();
    let n = pts.len();
    if n == 0 {
        return None;
    }
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i.saturating_sub(1)];
        let b = pts[(i + 1).min(n - 1)];
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
        let (nx, ny) = (-dy / len, dx / len);
        let r = width(pts[i].p) / 2.0;
        left.push((pts[i].x + nx * r, pts[i].y + ny * r));
        right.push((pts[i].x - nx * r, pts[i].y - ny * r));
    }
    if n > 1 {
        pb.move_to(left[0].0, left[0].1);
        for p in &left[1..] {
            pb.line_to(p.0, p.1);
        }
        for p in right.iter().rev() {
            pb.line_to(p.0, p.1);
        }
        pb.close();
    }
    for p in pts {
        let r = width(p.p) / 2.0;
        ellipse(&mut pb, p.x, p.y, r, r);
    }
    pb.finish()
}

// ---------------------------------------------------------------- pictures

/// A decoded picture with smaller copies for zoomed-out drawing.
pub struct Picture {
    levels: Vec<Pixmap>,
}

impl Picture {
    pub fn width(&self) -> u32 {
        self.levels[0].width()
    }
    fn level_for(&self, scale: f32) -> &Pixmap {
        // The smallest copy still at least as large as it is drawn.
        let mut best = &self.levels[0];
        for l in &self.levels {
            if l.width() as f32 >= self.levels[0].width() as f32 * scale {
                best = l;
            }
        }
        best
    }
}

fn pictures() -> &'static Mutex<HashMap<String, Option<Arc<Picture>>>> {
    static P: OnceLock<Mutex<HashMap<String, Option<Arc<Picture>>>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Forget decoded pictures (a board closed).
pub fn forget_pictures() {
    pictures().lock().unwrap().clear();
}

/// The bytes of a data URL (or None).
pub fn data_url_bytes(url: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let (_, b64) = url.split_once(";base64,")?;
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()
}

pub fn decode_picture(bytes: &[u8]) -> Option<Picture> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let mut levels = vec![rgba_to_pixmap(&img)?];
    let mut cur = img;
    while cur.width() > 64 && cur.height() > 64 && levels.len() < 6 {
        cur = image::imageops::resize(&cur, cur.width() / 2, cur.height() / 2, image::imageops::FilterType::Triangle);
        if let Some(p) = rgba_to_pixmap(&cur) {
            levels.push(p);
        }
    }
    Some(Picture { levels })
}

pub fn rgba_to_pixmap(img: &image::RgbaImage) -> Option<Pixmap> {
    let mut pm = Pixmap::new(img.width().max(1), img.height().max(1))?;
    for (d, s) in pm.pixels_mut().iter_mut().zip(img.pixels()) {
        let c = tiny_skia::ColorU8::from_rgba(s[0], s[1], s[2], s[3]);
        *d = c.premultiply();
    }
    Some(pm)
}

/// The picture for an asset, decoded once (on the calling thread).
pub fn picture(key: &str, data: &str) -> Option<Arc<Picture>> {
    if let Some(p) = pictures().lock().unwrap().get(key) {
        return p.clone();
    }
    let p = data_url_bytes(data).and_then(|b| decode_picture(&b)).map(Arc::new);
    pictures().lock().unwrap().insert(key.to_string(), p.clone());
    p
}

// ---------------------------------------------------------------- items

/// What drawing needs besides the items.
pub struct Ctx<'a> {
    pub dark: bool,
    pub assets: &'a HashMap<String, Arc<str>>,
    /// The item being typed in: its text isn't drawn (the text box shows it).
    pub editing: Option<&'a str>,
    pub edit_cell: Option<(usize, usize)>,
    /// Board units to pixels (for picking a picture's size).
    pub scale: f32,
}

pub fn draw_item(pm: &mut PixmapMut, tf: Transform, it: &Item, cx: &Ctx) {
    let editing = cx.editing == Some(it.id.as_str());
    match &it.kind {
        Kind::Stroke(s) => draw_stroke(pm, tf, s, cx.dark),
        Kind::Line(l) => {
            let c = ink(&l.stroke, cx.dark);
            let s = if l.sw > 0.0 { l.sw } else { 3.0 };
            let len = ((l.x2 - l.x1).powi(2) + (l.y2 - l.y1).powi(2)).sqrt().max(1.0);
            let hs = (10f32).max(s * 4.0) * 0.8 / len;
            let (sx, sy) = if l.arrow_start { (l.x1 + (l.x2 - l.x1) * hs, l.y1 + (l.y2 - l.y1) * hs) } else { (l.x1, l.y1) };
            let (ex, ey) = if l.arrow_end { (l.x2 - (l.x2 - l.x1) * hs, l.y2 - (l.y2 - l.y1) * hs) } else { (l.x2, l.y2) };
            let mut pb = PathBuilder::new();
            pb.move_to(sx, sy);
            pb.line_to(ex, ey);
            if let Some(p) = pb.finish() {
                let dash = l.dash.then(|| vec![s * 3.0, s * 2.5]);
                pm.stroke_path(&p, &paint(c), &stroke_style(s, LineCap::Round, dash), tf, None);
            }
            if l.arrow_end {
                arrow_head(pm, tf, l.x1, l.y1, l.x2, l.y2, s, c);
            }
            if l.arrow_start {
                arrow_head(pm, tf, l.x2, l.y2, l.x1, l.y1, s, c);
            }
        }
        Kind::Shape(s) => {
            if let Some(path) = shape_path(&s.shape, s.x, s.y, s.w, s.h) {
                let fill = parse_color(&s.fill);
                if let Some(f) = fill {
                    pm.fill_path(&path, &paint(f), FillRule::Winding, tf, None);
                }
                if s.sw > 0.0 && parse_color(&s.stroke).is_some() {
                    let dash = s.dash.then(|| vec![s.sw * 3.0, s.sw * 2.0]);
                    pm.stroke_path(&path, &paint(ink(&s.stroke, cx.dark)), &stroke_style(s.sw, LineCap::Butt, dash), tf, None);
                }
                if !s.text.is_empty() && !editing {
                    let tc = if fill.is_some() { col(&s.text_color, ink0()) } else { ink(&s.text_color, cx.dark) };
                    let mut b = Block::new(s.font_size, tc);
                    b.center = true;
                    b.bold = s.bold;
                    b.shrink = true;
                    b.pad = s.w.min(s.h) * 0.12;
                    text::draw_block(pm, tf, &s.text, s.x, s.y, s.w, s.h, b);
                }
            }
        }
        Kind::Sticky(s) => {
            // A soft shadow, then the note and its darker top band.
            // Only the ring around the note: the note covers the rest, and
            // filling the inside six times made notes the slowest thing to draw.
            let inner = tiny_skia::Rect::from_xywh(s.x + 1.0, s.y + 1.0, (s.w - 2.0).max(0.5), (s.h - 2.0).max(0.5));
            for i in [7.0f32, 5.5, 4.0, 2.8, 1.8, 1.0] {
                let a = 0.022;
                let mut pb = PathBuilder::new();
                round_rect(&mut pb, s.x - i + 1.0, s.y + 4.0 - i, s.w + 2.0 * i - 2.0, s.h + 2.0 * i, i + 1.0);
                if let Some(r) = inner {
                    pb.push_rect(r);
                }
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &paint(rgba(0, 0, 0, a)), FillRule::EvenOdd, tf, None);
                }
            }
            fill_rect(pm, tf, s.x, s.y, s.w, s.h, col(&s.color, col(STICKY_COLORS[0], ink0())));
            fill_rect(pm, tf, s.x, s.y, s.w, s.h * 0.08, rgba(0, 0, 0, 0.05));
            if !s.text.is_empty() && !editing {
                let mut b = Block::new(s.font_size, ink0());
                b.center = true;
                b.shrink = true;
                b.pad = 14.0;
                text::draw_block(pm, tf, &s.text, s.x, s.y, s.w, s.h, b);
            }
            if let Some(a) = &s.author {
                text::draw_line(pm, tf, a, s.x + s.w / 2.0, s.y + s.h - 10.0, 11.0, rgba(0, 0, 0, 0.45), text::Align::Center, false, Some(s.w - 10.0));
            }
        }
        Kind::Text(t) => {
            if let Some(bg) = t.bg.as_deref().and_then(parse_color) {
                fill_rect(pm, tf, t.x, t.y, t.w, t.h, bg);
            }
            if !editing {
                let mut b = Block::new(t.font_size, ink(&t.color, cx.dark));
                b.bold = t.bold;
                b.center = t.align.as_deref() == Some("center");
                b.top = true;
                text::draw_block(pm, tf, &t.text, t.x, t.y, t.w, t.h, b);
            }
        }
        Kind::Image(im) => {
            let data = cx.assets.get(&im.asset).map(|s| &**s).or(im.src.as_deref());
            let pic = data.and_then(|d| picture(if im.asset.is_empty() { d } else { &im.asset }, d));
            match pic {
                Some(p) => draw_picture(pm, tf, &p, im.x, im.y, im.w, im.h, cx.scale),
                None => fill_rect(pm, tf, im.x, im.y, im.w, im.h, Color::from_rgba8(0xe9, 0xec, 0xef, 255)),
            }
        }
        Kind::Frame(f) => {
            let mut pb = PathBuilder::new();
            round_rect(&mut pb, f.x, f.y, f.w, f.h, 14.0);
            if let Some(p) = pb.finish() {
                if let Some(c) = parse_color(&f.fill) {
                    pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
                }
                pm.stroke_path(&p, &paint(col(&f.stroke, rgba(79, 107, 237, 0.35))), &stroke_style(2.0, LineCap::Butt, None), tf, None);
            }
            if !editing && !f.title.is_empty() {
                let tc = f.title_color.as_deref().map(|c| col(c, ink0())).unwrap_or(if cx.dark { Color::from_rgba8(0xdd, 0xe1, 0xe6, 255) } else { Color::from_rgba8(0x34, 0x3a, 0x40, 255) });
                let mut b = Block::new(f.font_size, tc);
                b.bold = true;
                b.top = true;
                text::draw_block(pm, tf, &f.title, f.x + 6.0, f.y + 4.0, f.w - 12.0, 36.0, b);
            }
        }
        Kind::Table(t) => draw_table(pm, tf, t, if editing { cx.edit_cell } else { None }),
        Kind::Chart(c) => super::chart::draw(pm, tf, c),
        Kind::Stamp(s) => {
            text::with(|e| {
                let size = s.h * 0.85;
                let laid = e.layout(&s.emoji, size, false, None, text::Align::Left);
                e.draw(pm, tf, &laid, s.x + s.w / 2.0 - laid.width / 2.0, s.y + s.h / 2.0 - laid.height / 2.0 + s.h * 0.02, ink0());
            });
        }
    }
}

fn fill_rect(pm: &mut PixmapMut, tf: Transform, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w.max(0.01), h.max(0.01)) {
        pm.fill_rect(r, &paint(c), tf, None);
    }
}

fn draw_picture(pm: &mut PixmapMut, tf: Transform, p: &Picture, x: f32, y: f32, w: f32, h: f32, scale: f32) {
    let shown = w * scale / p.width() as f32;
    let lv = p.level_for(shown);
    let (sx, sy) = (w / lv.width() as f32, h / lv.height() as f32);
    let pat = Pattern::new(lv.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, Transform::from_row(sx, 0.0, 0.0, sy, x, y));
    let pt = Paint { shader: pat, anti_alias: true, ..Default::default() };
    if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w.max(0.01), h.max(0.01)) {
        pm.fill_rect(r, &pt, tf, None);
    }
}

fn draw_stroke(pm: &mut PixmapMut, tf: Transform, s: &Stroke, dark: bool) {
    let pts = &s.pts.0;
    if pts.is_empty() {
        return;
    }
    let mut c = if s.hl { col(&s.color, ink0()) } else { ink(&s.color, dark) };
    if s.pr && pts.len() > 2 {
        if let Some(p) = pressure_path(pts, s.size) {
            pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
        }
        return;
    }
    if s.hl {
        c.apply_opacity(0.4);
    }
    // The stroke's outline, made once per zoom step and then only filled:
    // stroking a long curve costs far more than filling its outline.
    let k = tf.sx.abs().max(tf.ky.abs()).max(1e-3);
    let step = k.log2().round().clamp(-8.0, 6.0) as i32;
    let kb = 2f32.powi(step);
    let key = (Arc::as_ptr(&s.pts.0) as usize, s.size.to_bits(), s.hl, step);
    let outline = STROKES.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((_, o)) = c.get(&key) {
            return o.clone();
        }
        if c.len() > 30_000 {
            c.clear();
        }
        // Points closer than a third of a pixel at this zoom add nothing.
        let tol = 0.35 / kb;
        let mut few: Vec<Pt> = Vec::with_capacity(pts.len());
        for p in pts.iter() {
            match few.last() {
                Some(l) if (p.x - l.x).abs() < tol && (p.y - l.y).abs() < tol => {}
                _ => few.push(*p),
            }
        }
        if few.len() < pts.len() && pts.len() > 1 {
            let l = pts[pts.len() - 1];
            if few.last().is_some_and(|f| f.x != l.x || f.y != l.y) {
                few.push(l);
            }
        }
        let st = stroke_style(s.size, if s.hl { LineCap::Butt } else { LineCap::Round }, None);
        let o = stroke_path(&few).and_then(|p| p.stroke(&st, kb)).map(Arc::new);
        // The points are kept with it, so their address can't be reused.
        c.insert(key, (s.pts.0.clone(), o.clone()));
        o
    });
    if let Some(p) = outline {
        pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
    }
}

thread_local! {
    /// Stroke outlines by (points, width, highlighter, zoom step).
    static STROKES: std::cell::RefCell<HashMap<(usize, u32, bool, i32), (Arc<Vec<Pt>>, Option<Arc<Path>>)>> = std::cell::RefCell::new(HashMap::new());
}

fn arrow_head(pm: &mut PixmapMut, tf: Transform, x1: f32, y1: f32, x2: f32, y2: f32, size: f32, c: Color) {
    let a = (y2 - y1).atan2(x2 - x1);
    let s = (10f32).max(size * 4.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x2, y2);
    pb.line_to(x2 - s * (a - 0.45).cos(), y2 - s * (a - 0.45).sin());
    pb.line_to(x2 - s * (a + 0.45).cos(), y2 - s * (a + 0.45).sin());
    pb.close();
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
    }
}

pub fn table_cell_rect(t: &Table, r: usize, c: usize) -> Rect {
    let (rh, cw) = (t.h / t.rows.max(1) as f32, t.w / t.cols.max(1) as f32);
    let x = if t.is_rtl() { t.x + t.w - (c as f32 + 1.0) * cw } else { t.x + c as f32 * cw };
    Rect::new(x, t.y + r as f32 * rh, cw, rh)
}

pub fn table_cell_at(t: &Table, x: f32, y: f32) -> (usize, usize) {
    let (rh, cw) = (t.h / t.rows.max(1) as f32, t.w / t.cols.max(1) as f32);
    let r = clamp(((y - t.y) / rh).floor(), 0.0, (t.rows.max(1) - 1) as f32) as usize;
    let mut c = clamp(((x - t.x) / cw).floor(), 0.0, (t.cols.max(1) - 1) as f32) as usize;
    if t.is_rtl() {
        c = t.cols.max(1) - 1 - c;
    }
    (r, c)
}

fn draw_table(pm: &mut PixmapMut, tf: Transform, t: &Table, edit: Option<(usize, usize)>) {
    let (rows, cols) = (t.rows.max(1), t.cols.max(1));
    let (rh, cw) = (t.h / rows as f32, t.w / cols as f32);
    fill_rect(pm, tf, t.x, t.y, t.w, t.h, Color::WHITE);
    if t.header {
        fill_rect(pm, tf, t.x, t.y, t.w, rh, col(&t.header_color, col("#4f6bed", ink0())));
    }
    let mut pb = PathBuilder::new();
    for r in 0..=rows {
        pb.move_to(t.x, t.y + r as f32 * rh);
        pb.line_to(t.x + t.w, t.y + r as f32 * rh);
    }
    for c in 0..=cols {
        pb.move_to(t.x + c as f32 * cw, t.y);
        pb.line_to(t.x + c as f32 * cw, t.y + t.h);
    }
    if let Some(p) = pb.finish() {
        pm.stroke_path(&p, &paint(Color::from_rgba8(0xad, 0xb5, 0xbd, 255)), &stroke_style(1.2, LineCap::Butt, None), tf, None);
    }
    for r in 0..rows {
        for c in 0..cols {
            if edit == Some((r, c)) {
                continue;
            }
            let txt = t.cell(r, c);
            if txt.is_empty() {
                continue;
            }
            let cell = table_cell_rect(t, r, c);
            let head = r == 0 && t.header;
            let mut b = Block::new(t.font_size, if head { Color::WHITE } else { ink0() });
            b.center = true;
            b.bold = head;
            b.shrink = true;
            b.pad = 6.0;
            text::draw_block(pm, tf, txt, cell.x, cell.y, cell.w, cell.h, b);
        }
    }
}

// ---------------------------------------------------------------- background

pub fn board_bg(board_bg_color: &str, dark: bool) -> Color {
    let c = board_bg_color.trim().to_ascii_lowercase();
    if (c.is_empty() || c == "#ffffff") && dark {
        Color::from_rgba8(0x1e, 0x1f, 0x22, 255)
    } else {
        col(&c, Color::WHITE)
    }
}

/// The board's color and pattern, in pixels (`view` in logical pixels).
pub fn draw_background(pm: &mut PixmapMut, view: View, origin: (f32, f32), w: f32, h: f32, dpr: f32, style: &str, bg_color: &str, dark: bool) {
    pm.fill(board_bg(bg_color, dark));
    if style == "plain" {
        return;
    }
    let tf = Transform::from_scale(dpr, dpr);
    let mut step = 40.0 * view.z;
    while step < 18.0 {
        step *= 2.0;
    }
    // origin: where (0, 0) of this picture is in the window.
    let vx = view.x - origin.0;
    let vy = view.y - origin.1;
    let ox = ((vx % step) + step) % step;
    let oy = ((vy % step) + step) % step;
    let darkish = dark && (bg_color.is_empty() || bg_color.eq_ignore_ascii_case("#ffffff"));
    if style == "dots" {
        let c = if darkish { rgba(255, 255, 255, 0.18) } else { rgba(0, 0, 0, 0.18) };
        let r = (view.z * 1.4).clamp(1.0, 2.0);
        let mut pb = PathBuilder::new();
        let mut x = ox;
        while x < w {
            let mut y = oy;
            while y < h {
                // On whole pixels, so dots stay crisp at every zoom.
                let (dx, dy) = (((x - r / 2.0) * dpr).round() / dpr, ((y - r / 2.0) * dpr).round() / dpr);
                let rr = (r * dpr).round().max(1.0) / dpr;
                if let Some(rc) = tiny_skia::Rect::from_xywh(dx, dy, rr, rr) {
                    pb.push_rect(rc);
                }
                y += step;
            }
            x += step;
        }
        if let Some(p) = pb.finish() {
            pm.fill_path(&p, &paint(c), FillRule::Winding, tf, None);
        }
    } else {
        let c = if darkish { rgba(255, 255, 255, 0.07) } else { rgba(0, 0, 0, 0.065) };
        let mut pb = PathBuilder::new();
        if style == "grid" {
            let mut x = ox;
            while x < w {
                let px = (x * dpr).round() / dpr + 0.5 / dpr;
                pb.move_to(px, 0.0);
                pb.line_to(px, h);
                x += step;
            }
        }
        let mut y = oy;
        while y < h {
            let py = (y * dpr).round() / dpr + 0.5 / dpr;
            pb.move_to(0.0, py);
            pb.line_to(w, py);
            y += step;
        }
        if let Some(p) = pb.finish() {
            pm.stroke_path(&p, &paint(c), &stroke_style(1.0 / dpr, LineCap::Butt, None), tf, None);
        }
    }
}

// ---------------------------------------------------------------- whole pictures

/// Draws `items` that touch `area` (board units) with `tf` (board to pixels).
pub fn draw_items(pm: &mut PixmapMut, tf: Transform, items: &[Item], area: Rect, cx: &Ctx) {
    for it in items {
        if paint_bbox(it).intersects(&area) {
            draw_item(pm, tf, it, cx);
        }
    }
}

pub struct ExportOpts {
    pub scale: f32,
    pub pad: f32,
    /// Fit into this many pixels (thumbnails), centered.
    pub fit: Option<(u32, u32)>,
    pub transparent: bool,
}

/// The items on their own picture (export, copy, thumbnails), never dark.
pub fn render_items(items: &[Item], assets: &HashMap<String, Arc<str>>, bg_color: &str, o: &ExportOpts) -> Option<Pixmap> {
    let bb = union_bb(items).unwrap_or(Rect::new(0.0, 0.0, 800.0, 600.0));
    let (w0, h0) = (bb.w + o.pad * 2.0, bb.h + o.pad * 2.0);
    let mut scale = o.scale;
    if let Some((fw, fh)) = o.fit {
        scale = (fw as f32 / w0).min(fh as f32 / h0);
    }
    let max_dim = 8000.0;
    scale = scale.min(max_dim / w0).min(max_dim / h0);
    let (pw, ph) = match o.fit {
        Some((fw, fh)) => (fw, fh),
        None => ((w0 * scale).round().max(1.0) as u32, (h0 * scale).round().max(1.0) as u32),
    };
    let mut pm = Pixmap::new(pw, ph)?;
    if !o.transparent {
        pm.fill(col(bg_color, Color::WHITE));
    }
    let off_x = if o.fit.is_some() { (pw as f32 - w0 * scale) / 2.0 } else { 0.0 };
    let off_y = if o.fit.is_some() { (ph as f32 - h0 * scale) / 2.0 } else { 0.0 };
    let tf = Transform::from_row(scale, 0.0, 0.0, scale, off_x + (o.pad - bb.x) * scale, off_y + (o.pad - bb.y) * scale);
    let cx = Ctx { dark: false, assets, editing: None, edit_cell: None, scale };
    let area = bb.inflate(o.pad + 50.0);
    draw_items(&mut pm.as_mut(), tf, items, area, &cx);
    Some(pm)
}

/// A board's small picture for the boards page (JPEG bytes).
pub fn thumbnail(b: &Board) -> Option<Vec<u8>> {
    if b.items.is_empty() {
        return None;
    }
    let pm = render_items(&b.items, &b.assets, &b.bg_color, &ExportOpts { scale: 1.0, pad: 30.0, fit: Some((480, 300)), transparent: false })?;
    encode_jpeg(&pm, 80)
}

/// Straight (not premultiplied) RGBA bytes.
pub fn unpremultiplied(pm: &Pixmap) -> Vec<u8> {
    let mut out = Vec::with_capacity(pm.data().len());
    for p in pm.pixels() {
        let c = p.demultiply();
        out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    out
}

pub fn encode_png(pm: &Pixmap) -> Option<Vec<u8>> {
    pm.encode_png().ok()
}

pub fn encode_jpeg(pm: &Pixmap, quality: u8) -> Option<Vec<u8>> {
    let rgba = unpremultiplied(pm);
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|c| {
        // On white where it's see-through.
        let a = c[3] as f32 / 255.0;
        [(c[0] as f32 * a + 255.0 * (1.0 - a)) as u8, (c[1] as f32 * a + 255.0 * (1.0 - a)) as u8, (c[2] as f32 * a + 255.0 * (1.0 - a)) as u8]
    }).collect();
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    image::ImageEncoder::write_image(enc, &rgb, pm.width(), pm.height(), image::ExtendedColorType::Rgb8).ok()?;
    Some(out)
}

/// The board area a window of `w`×`h` logical pixels shows.
pub fn visible_area(view: View, w: f32, h: f32) -> Rect {
    let (x1, y1) = view.to_world(0.0, 0.0);
    let (x2, y2) = view.to_world(w, h);
    Rect::from_points(x1, y1, x2, y2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#fff").unwrap().to_color_u8().red(), 255);
        let c = parse_color("rgba(79,107,237,.06)").unwrap().to_color_u8();
        assert_eq!((c.red(), c.green(), c.alpha()), (79, 107, 15));
        assert_eq!(parse_color("#2f9e4414").unwrap().to_color_u8().alpha(), 0x14);
        assert!(parse_color("transparent").is_none());
    }

    #[test]
    fn every_shape_has_a_path() {
        for s in SHAPES {
            assert!(shape_path(s, 0.0, 0.0, 100.0, 80.0).is_some(), "{s}");
        }
    }
}
