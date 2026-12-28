//! A picture of the clipboard history, drawn on with the screenshot's tools.
//! It's shown whole and can be zoomed into; what comes out has the picture's
//! own size and sharpness, not the screen's.

use super::*;

/// How the picture lies on the window: window pixels for one of its own, and
/// where its top left corner is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct View {
    pub k: f32,
    pub x: f32,
    pub y: f32,
}

impl Default for View {
    fn default() -> View {
        View { k: 1.0, x: 0.0, y: 0.0 }
    }
}

pub(super) struct Pic {
    /// Its pixels, all opaque.
    dib: Dib,
    pub view: View,
    /// All of it on the window.
    pub fit: View,
    /// What's kept of it, in its own pixels.
    pub crop: RECT,
}

/// Around the picture.
const BACK: COLORREF = COLORREF(0x0010_0E0D);

impl Pic {
    /// For a window of `win` pixels at scale `s`.
    pub fn new(w: u32, h: u32, rgba: &[u8], win: (i32, i32), s: f32) -> Option<Pic> {
        if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
            return None;
        }
        let dib = Dib::new(w as i32, h as i32)?;
        let to = unsafe { std::slice::from_raw_parts_mut(dib.bits, (w * h * 4) as usize) };
        for (t, p) in to.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            // What shows through is white, as on paper.
            let mix = |c: u8| (c as u32 * p[3] as u32 / 255 + 255 - p[3] as u32) as u8;
            t.copy_from_slice(&[mix(p[2]), mix(p[1]), mix(p[0]), 255]);
        }
        // Room for the size over it, and the buttons under it.
        let (left, top, wide, high) = room(win, s);
        let k = (wide / w as f32).min(high / h as f32).min(1.0);
        let fit = View { k, x: (left + (wide - w as f32 * k) / 2.0).round(), y: (top + (high - h as f32 * k) / 2.0).round() };
        Some(Pic { dib, view: fit, fit, crop: RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 } })
    }

    pub fn whole(&self) -> RECT {
        RECT { left: 0, top: 0, right: self.dib.w, bottom: self.dib.h }
    }

    pub fn cut(&self) -> bool {
        self.crop != self.whole()
    }

    /// Whether some of it is outside what the window shows at first.
    pub fn zoomed(&self) -> bool {
        self.view.k > self.fit.k * 1.001
    }

    /// 0xFFRRGGBB per pixel, from the top.
    pub fn pixels(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.dib.bits as *const u32, (self.dib.w * self.dib.h) as usize) }
    }

    pub fn wide(&self) -> i32 {
        self.dib.w
    }

    /// A part of it on the window.
    pub fn on_window(&self, r: RECT) -> RECT {
        let v = self.view;
        let (x, y) = (|a: i32| (v.x + a as f32 * v.k).round() as i32, |a: i32| (v.y + a as f32 * v.k).round() as i32);
        let (left, top) = (x(r.left), y(r.top));
        RECT { left, top, right: x(r.right).max(left + 1), bottom: y(r.bottom).max(top + 1) }
    }

    /// The average color of a part of the window.
    pub fn mean(&self, l: f32, t: f32, r: f32, b: f32) -> Option<(u8, u8, u8)> {
        let v = self.view;
        let span = |a: f32, b: f32, at: f32, max: i32| {
            let from = (((a - at) / v.k).floor() as i32).clamp(0, max);
            (from, (((b - at) / v.k).ceil() as i32).clamp(0, max))
        };
        let ((x0, x1), (y0, y1)) = (span(l, r, v.x, self.dib.w), span(t, b, v.y, self.dib.h));
        let step = |a: i32, b: i32| ((b - a) / 6).max(1) as usize;
        let (px, mut sum, mut n) = (self.pixels(), [0u32; 3], 0);
        for y in (y0..y1).step_by(step(y0, y1)) {
            for x in (x0..x1).step_by(step(x0, x1)) {
                let p = px[(y * self.dib.w + x) as usize];
                sum = [sum[0] + (p >> 16 & 0xFF), sum[1] + (p >> 8 & 0xFF), sum[2] + (p & 0xFF)];
                n += 1;
            }
        }
        (n > 0).then(|| ((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8))
    }

    /// Draws what the window (`w` × `h`) shows of it.
    unsafe fn draw(&self, to: HDC, w: i32, h: i32) {
        let v = self.view;
        unsafe {
            if v.k == 1.0 {
                let r = self.on_window(self.whole());
                let _ = BitBlt(to, r.left, r.top, self.dib.w, self.dib.h, Some(self.dib.dc), 0, 0, SRCCOPY);
                return;
            }
            // Only the pixels on the window: up close, the rest would be huge.
            let part = |at: f32, win: i32, all: i32| {
                let from = ((-at / v.k).floor() as i32).clamp(0, all);
                (from, (((win as f32 - at) / v.k).ceil() as i32).clamp(from, all))
            };
            let ((x0, x1), (y0, y1)) = (part(v.x, w, self.dib.w), part(v.y, h, self.dib.h));
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            let r = self.on_window(RECT { left: x0, top: y0, right: x1, bottom: y1 });
            // Up close its pixels are what one looks for.
            SetStretchBltMode(to, if v.k < 3.0 { HALFTONE } else { COLORONCOLOR });
            let _ = SetBrushOrgEx(to, 0, 0, None);
            let _ = StretchBlt(to, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(self.dib.dc), x0, y0, x1 - x0, y1 - y0, SRCCOPY);
        }
    }
}

/// Where a picture is put at first: left, top, width, height.
fn room(win: (i32, i32), s: f32) -> Box4 {
    let (side, top, under) = (24.0 * s, 44.0 * s, 84.0 * s);
    (side, top, (win.0 as f32 - 2.0 * side).max(1.0), (win.1 as f32 - top - under).max(1.0))
}

impl Shape {
    /// The same drawing on the picture, for another view of it.
    pub(super) fn see(&mut self, to: View) {
        let from = std::mem::replace(&mut self.view, to);
        if from == to {
            return;
        }
        let f = to.k / from.k;
        for p in &mut self.pts {
            *p = ((p.0 - from.x) * f + to.x, (p.1 - from.y) * f + to.y);
        }
        if f != 1.0 {
            self.size *= f;
            if self.tool == Tool::Text {
                self.words.resize(self.size, f);
            }
        }
    }
}

impl Snip {
    /// The view new drawings are made in.
    pub(super) fn view(&self) -> View {
        self.pic.as_ref().map_or(View::default(), |p| p.view)
    }

    /// How much closer than at first it's looked at.
    pub(super) fn closer(&self) -> f32 {
        self.pic.as_ref().map_or(1.0, |p| p.view.k / p.fit.k)
    }

    /// Moves everything to another view of the picture.
    pub(super) fn see(&mut self, to: View) {
        let Some(p) = &mut self.pic else { return };
        let f = to.k / p.view.k;
        p.view = to;
        self.sel = Some(p.on_window(p.crop));
        self.shapes.iter_mut().for_each(|s| s.see(to));
        self.size *= f;
        self.text_size *= f;
        self.grain *= f;
        self.annot_dirty = true;
    }

    /// Looks at it another way, never past its edges.
    fn look_at(&mut self, mut to: View) {
        let Some(p) = &self.pic else { return };
        if to != p.fit {
            let (l, t, w, h) = room((self.w, self.h), self.s);
            let (cx, cy, all) = (l + w / 2.0, t + h / 2.0, p.whole());
            to.x = to.x.clamp(cx - all.right as f32 * to.k, cx);
            to.y = to.y.clamp(cy - all.bottom as f32 * to.k, cy);
            if to.k == 1.0 {
                (to.x, to.y) = (to.x.round(), to.y.round());
            }
        }
        self.see(to);
        self.draw_picture();
        self.redraw();
    }

    /// Closer, or further; what's at `at` stays there.
    pub(super) fn zoom(&mut self, by: f32, at: (f32, f32)) {
        let Some(p) = &self.pic else { return };
        if self.drag != Drag::None {
            return;
        }
        let (v, fit) = (p.view, p.fit);
        let mut k = (v.k * by).clamp(fit.k * 0.5, 8.0);
        // Its own size, and all of it, are stops on the way.
        for stop in [1.0, fit.k] {
            if (v.k < stop * 0.999 && k > stop) || (v.k > stop * 1.001 && k < stop) {
                k = stop;
            }
        }
        let f = k / v.k;
        self.look_at(if k == fit.k { fit } else { View { k, x: at.0 - (at.0 - v.x) * f, y: at.1 - (at.1 - v.y) * f } });
    }

    /// All of it again, and all of it kept.
    pub(super) fn whole_picture(&mut self) {
        let Some(p) = &mut self.pic else { return };
        p.crop = p.whole();
        let fit = p.fit;
        self.look_at(fit);
    }

    pub(super) fn fitted(&mut self) {
        if let Some(fit) = self.pic.as_ref().map(|p| p.fit) {
            self.look_at(fit);
        }
    }

    /// Takes hold of the picture itself, to look at another part.
    pub(super) fn hold(&mut self, x: i32, y: i32) {
        if self.pic.is_some() && self.drag == Drag::None {
            self.drag = Drag::Pan(x, y, self.view());
        }
    }

    pub(super) fn pan(&mut self, dx: i32, dy: i32, from: View) {
        self.look_at(View { k: from.k, x: from.x + dx as f32, y: from.y + dy as f32 });
    }

    /// Where an area can be: the window, or the picture on it.
    pub(super) fn bounds(&self) -> RECT {
        self.pic.as_ref().map_or(RECT { left: 0, top: 0, right: self.w, bottom: self.h }, |p| p.on_window(p.whole()))
    }

    /// The area was changed by hand: that's what's kept of the picture. Sides
    /// that weren't touched stay to the pixel.
    pub(super) fn keep_area(&mut self) {
        let (Some(p), Some(sel)) = (&mut self.pic, self.sel) else { return };
        let (was, all, v) = (p.on_window(p.crop), p.on_window(p.whole()), p.view);
        let side = |now: i32, was: i32, old: i32, (from, to): (i32, i32), at: f32, max: i32| {
            if now == was {
                old
            } else if now <= from {
                0
            } else if now >= to {
                max
            } else {
                (((now as f32 - at) / v.k).round() as i32).clamp(0, max)
            }
        };
        let ((w, h), c) = ((p.dib.w, p.dib.h), p.crop);
        let (x, y) = ((all.left, all.right), (all.top, all.bottom));
        let left = side(sel.left, was.left, c.left, x, v.x, w).min(w - 1);
        let top = side(sel.top, was.top, c.top, y, v.y, h).min(h - 1);
        p.crop = RECT { left, top, right: side(sel.right, was.right, c.right, x, v.x, w).max(left + 1), bottom: side(sel.bottom, was.bottom, c.bottom, y, v.y, h).max(top + 1) };
    }

    /// The area to the pixel again, after it was changed by hand.
    pub(super) fn settle_area(&mut self) {
        if let Some(p) = &self.pic {
            self.sel = Some(p.on_window(p.crop));
            self.annot_dirty = true;
        }
    }

    /// Moves the area over the picture; what's drawn stays where it is.
    pub(super) fn move_area(&mut self, dx: i32, dy: i32, from: RECT) {
        let Some(p) = &mut self.pic else { return };
        let (v, c) = (p.view, p.crop);
        let (w, h) = (c.right - c.left, c.bottom - c.top);
        let left = ((((from.left + dx) as f32 - v.x) / v.k).round() as i32).clamp(0, p.dib.w - w);
        let top = ((((from.top + dy) as f32 - v.y) / v.k).round() as i32).clamp(0, p.dib.h - h);
        p.crop = RECT { left, top, right: left + w, bottom: top + h };
        self.settle_area();
    }

    /// The picture as it's looked at: bright for the area, dark around it.
    pub(super) fn draw_picture(&self) {
        let Some(p) = &self.pic else { return };
        unsafe {
            let brush = CreateSolidBrush(BACK);
            let _ = FillRect(self.snap, &RECT { left: 0, top: 0, right: self.w, bottom: self.h }, brush);
            let _ = DeleteObject(brush.into());
            p.draw(self.snap, self.w, self.h);
            let _ = BitBlt(self.dim, 0, 0, self.w, self.h, Some(self.snap), 0, 0, SRCCOPY);
            let r = p.on_window(p.whole());
            darken(self.dim, r.left.max(0), r.top.max(0), r.right.min(self.w), r.bottom.min(self.h));
        }
    }

    /// Closing would lose what's drawn on a picture: the first time it only says so.
    pub(super) fn leave(&mut self) {
        let sure = self.leaving.is_some_and(|t| t.elapsed() < LEAVING);
        if self.pic.is_none() || self.shapes.is_empty() || sure {
            self.close();
            return;
        }
        self.leaving = Some(std::time::Instant::now());
        if !self.hwnd.is_invalid() {
            unsafe {
                SetTimer(Some(self.hwnd), 1, LEAVING.as_millis() as u32 + 50, None);
            }
        }
        self.redraw();
    }

    /// What's said over the picture, at the top.
    pub(super) fn says(&self) -> Option<Dib> {
        self.leaving.filter(|t| t.elapsed() < LEAVING)?;
        self.pill(&crate::i18n::tr(crate::i18n::mark("Once more closes it without what you drew")))
    }
}

/// How long the second try to close has.
const LEAVING: std::time::Duration = std::time::Duration::from_secs(4);
