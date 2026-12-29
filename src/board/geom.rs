//! Item geometry: bounds, moving, scaling and hit-testing.

use super::model::{Item, Kind, Pt};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn from_points(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Rect { x: x1.min(x2), y: y1.min(y2), w: (x2 - x1).abs(), h: (y2 - y1).abs() }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && self.x + self.w > o.x && self.y < o.y + o.h && self.y + self.h > o.y
    }
    pub fn contains_rect(&self, o: &Rect) -> bool {
        o.x >= self.x && o.y >= self.y && o.x + o.w <= self.x + self.w && o.y + o.h <= self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32, pad: f32) -> bool {
        x >= self.x - pad && x <= self.x + self.w + pad && y >= self.y - pad && y <= self.y + self.h + pad
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
    }
    pub fn inflate(&self, d: f32) -> Rect {
        Rect { x: self.x - d, y: self.y - d, w: self.w + 2.0 * d, h: self.h + 2.0 * d }
    }
}

pub fn clamp(v: f32, a: f32, b: f32) -> f32 {
    v.max(a).min(b)
}

pub fn points_bb(pts: &[Pt]) -> Rect {
    if pts.is_empty() {
        return Rect::new(0.0, 0.0, 1.0, 1.0);
    }
    let (mut x1, mut y1, mut x2, mut y2) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for p in pts {
        x1 = x1.min(p.x);
        y1 = y1.min(p.y);
        x2 = x2.max(p.x);
        y2 = y2.max(p.y);
    }
    Rect { x: x1, y: y1, w: (x2 - x1).max(1.0), h: (y2 - y1).max(1.0) }
}

/// The item's bounds in board units.
pub fn bbox(it: &Item) -> Rect {
    match &it.kind {
        Kind::Stroke(s) => {
            let h = s.size / 2.0;
            Rect { x: s.bb.x - h, y: s.bb.y - h, w: s.bb.w + s.size, h: s.bb.h + s.size }
        }
        Kind::Line(l) => {
            Rect { x: l.x1.min(l.x2), y: l.y1.min(l.y2), w: (l.x2 - l.x1).abs().max(1.0), h: (l.y2 - l.y1).abs().max(1.0) }
        }
        Kind::Shape(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Sticky(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Text(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Image(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Frame(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Table(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Chart(s) => Rect::new(s.x, s.y, s.w, s.h),
        Kind::Stamp(s) => Rect::new(s.x, s.y, s.w, s.h),
    }
}

/// The drawn area, a little larger than the bounds (arrow heads, shadows).
pub fn paint_bbox(it: &Item) -> Rect {
    let b = bbox(it);
    match &it.kind {
        Kind::Line(l) => b.inflate(l.sw.max(10.0 / 4.0) * 4.0),
        Kind::Shape(s) => b.inflate(s.sw),
        Kind::Sticky(_) => b.inflate(14.0),
        Kind::Frame(_) | Kind::Chart(_) => b.inflate(2.0),
        _ => b,
    }
}

pub fn union_bb<'a>(items: impl IntoIterator<Item = &'a Item>) -> Option<Rect> {
    let mut out: Option<Rect> = None;
    for it in items {
        let b = bbox(it);
        out = Some(match out {
            Some(o) => o.union(&b),
            None => b,
        });
    }
    out
}

fn xywh(it: &mut Item) -> Option<(&mut f32, &mut f32, &mut f32, &mut f32)> {
    match &mut it.kind {
        Kind::Shape(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Sticky(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Text(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Image(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Frame(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Table(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Chart(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        Kind::Stamp(s) => Some((&mut s.x, &mut s.y, &mut s.w, &mut s.h)),
        _ => None,
    }
}

pub fn move_item(it: &mut Item, dx: f32, dy: f32) {
    match &mut it.kind {
        Kind::Stroke(s) => {
            for p in Arc::make_mut(&mut s.pts.0).iter_mut() {
                p.x += dx;
                p.y += dy;
            }
            s.bb.x += dx;
            s.bb.y += dy;
        }
        Kind::Line(l) => {
            l.x1 += dx;
            l.y1 += dy;
            l.x2 += dx;
            l.y2 += dy;
        }
        _ => {
            if let Some((x, y, _, _)) = xywh(it) {
                *x += dx;
                *y += dy;
            }
        }
    }
}

/// Maps the item from the box `from` to the box `to`.
pub fn scale_item(it: &mut Item, from: Rect, to: Rect) {
    let sx = if from.w != 0.0 { to.w / from.w } else { 1.0 };
    let sy = if from.h != 0.0 { to.h / from.h } else { 1.0 };
    let fx = |x: f32| to.x + (x - from.x) * sx;
    let fy = |y: f32| to.y + (y - from.y) * sy;
    match &mut it.kind {
        Kind::Stroke(s) => {
            for p in Arc::make_mut(&mut s.pts.0).iter_mut() {
                p.x = fx(p.x);
                p.y = fy(p.y);
            }
            s.refresh();
        }
        Kind::Line(l) => {
            l.x1 = fx(l.x1);
            l.y1 = fy(l.y1);
            l.x2 = fx(l.x2);
            l.y2 = fy(l.y2);
        }
        _ => {
            let is_text = matches!(it.kind, Kind::Text(_));
            if let Some((x, y, w, h)) = xywh(it) {
                let (nx, ny) = (fx(*x), fy(*y));
                *w = (*w * sx).max(8.0);
                *h = (*h * sy).max(8.0);
                *x = nx;
                *y = ny;
            }
            if is_text && let Kind::Text(t) = &mut it.kind {
                t.font_size = clamp(t.font_size * sy, 6.0, 400.0);
            }
        }
    }
}

pub fn dist_to_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { clamp(((px - ax) * dx + (py - ay) * dy) / l2, 0.0, 1.0) } else { 0.0 };
    let (cx, cy) = (ax + t * dx, ay + t * dy);
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// Is the board point (x, y) on the item (with `tol` board units of slack)?
pub fn hit_item(it: &Item, x: f32, y: f32, tol: f32) -> bool {
    let b = bbox(it);
    if !b.contains(x, y, tol) {
        return false;
    }
    match &it.kind {
        Kind::Stroke(s) => {
            let r = s.size / 2.0 + tol;
            let p = &s.pts.0;
            if p.len() == 1 {
                return ((x - p[0].x).powi(2) + (y - p[0].y).powi(2)).sqrt() <= r;
            }
            p.windows(2).any(|w| dist_to_seg(x, y, w[0].x, w[0].y, w[1].x, w[1].y) <= r)
        }
        Kind::Line(l) => dist_to_seg(x, y, l.x1, l.y1, l.x2, l.y2) <= l.sw / 2.0 + tol + 3.0,
        // A frame is picked by its edge and title, so what's inside it stays clickable.
        Kind::Frame(f) => {
            let inner = Rect { x: f.x + tol + 4.0, y: f.y + 40.0, w: f.w - 2.0 * tol - 8.0, h: f.h - 44.0 - tol };
            !inner.contains(x, y, 0.0)
        }
        _ => true,
    }
}

pub fn point_in_poly(x: f32, y: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Is the item's middle inside the polygon (the lasso)?
pub fn contains_center(it: &Item, poly: &[(f32, f32)]) -> bool {
    let b = bbox(it);
    point_in_poly(b.cx(), b.cy(), poly)
}

/// (x, y) moved onto the nearest 45° direction from (ox, oy).
pub fn snap45(ox: f32, oy: f32, x: f32, y: f32) -> (f32, f32) {
    let step = std::f32::consts::FRAC_PI_4;
    let a = ((y - oy).atan2(x - ox) / step).round() * step;
    let d = ((x - ox).powi(2) + (y - oy).powi(2)).sqrt();
    (ox + a.cos() * d, oy + a.sin() * d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::model::*;

    #[test]
    fn move_and_scale() {
        let mut it = Item::new(Kind::Sticky(Sticky { x: 0.0, y: 0.0, w: 100.0, h: 100.0, color: "#fff".into(), text: String::new(), font_size: 24.0, author: None }));
        move_item(&mut it, 10.0, 5.0);
        assert_eq!(bbox(&it), Rect::new(10.0, 5.0, 100.0, 100.0));
        scale_item(&mut it, Rect::new(10.0, 5.0, 100.0, 100.0), Rect::new(0.0, 0.0, 200.0, 50.0));
        assert_eq!(bbox(&it), Rect::new(0.0, 0.0, 200.0, 50.0));
        assert!(hit_item(&it, 5.0, 5.0, 1.0));
        assert!(!hit_item(&it, 300.0, 5.0, 1.0));
    }

    #[test]
    fn snaps() {
        let (x, y) = snap45(0.0, 0.0, 10.0, 1.0);
        assert!((y).abs() < 1e-4 && x > 9.0);
    }
}
