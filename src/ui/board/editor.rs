//! The open board: what the pointer and keys do, and what the window shows
//! over the board's picture (the stroke being drawn, the selection…).

use super::canvas::{Canvas, MARGIN, Request};
use super::{BoardWindow as AppWindow, Port};
use crate::board::links::{self, SIDES, linkable, port};
use crate::board::doc::{CLIP_PREFIX, Doc, OLD_CLIP_PREFIX, Payload};
use crate::board::geom::{Rect, bbox, clamp, move_item, scale_item, snap45};
use crate::board::model::*;
use crate::board::render::{self, table_cell_at, table_cell_rect};
use crate::board::text::{is_rtl, measure_height};
use crate::board::store::Opts;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

pub const MIN_Z: f32 = 0.08;
/// How far outside an item its pull handles sit (window pixels).
const GRAB_OUT: f32 = 20.0;
pub const MAX_Z: f32 = 8.0;
const CHUNK: usize = 48;

pub enum Action {
    None,
    Pan { sx: f32, sy: f32, v0: View },
    Draw { screen: Vec<(f32, f32, f32)>, world: Vec<Pt>, hl: bool, pr: bool },
    Erase { cp: bool },
    Lasso { poly: Vec<(f32, f32)> },
    Marquee { x0: f32, y0: f32, x1: f32, y1: f32, add: bool },
    Move { lx: f32, ly: f32, sx: f32, sy: f32, cp: bool, moved: bool, dx: f32, dy: f32 },
    Resize { k: &'static str, bb: Rect, orig: Vec<Item>, keep: bool, cp: bool, nb: Rect },
    Endpoint { id: String, p1: bool, cp: bool },
    CreateShape { x0: f32, y0: f32, item: Item },
    CreateLine { item: Item },
    Laser,
}

pub struct Edit {
    pub id: String,
    pub cell: Option<(usize, usize)>,
    pub is_new: bool,
    pub before: String,
    /// Something was typed.
    pub typed: bool,
}

pub struct Editor {
    pub doc: Doc,
    pub view: View,
    pub w: f32,
    pub h: f32,
    pub dpr: f32,
    pub opts: Opts,
    pub dark: bool,
    pub rtl: bool,
    action: Action,
    space: bool,
    canvas: Canvas,
    /// The view the shown picture was drawn for.
    shown: View,
    /// Its canvas has its size.
    laid_out: bool,
    /// Overlays wait for the picture of this request before they go.
    clear_at: u64,
    /// Items drawn apart (being moved or resized) and their box at the start.
    lifted: HashSet<String>,
    lift_bb: Rect,
    lift_pad: Rect,
    /// While resizing: the lifted picture was drawn again at the new size.
    lift_fresh: bool,
    /// Lines fastened to what is being moved (drawn live, as they follow).
    follow: Vec<String>,
    /// The item whose connection points show.
    hover: Option<String>,
    pub editing: Option<Edit>,
    snap: (u64, Arc<Vec<Item>>),
    assets: (usize, Arc<HashMap<String, Arc<str>>>),
    last_down: (Instant, f32, f32),
    pub pointer_world: Option<(f32, f32)>,
    laser: VecDeque<(f32, f32, Instant, bool)>,
    /// What Ctrl+C copied, if the system clipboard can't be read back.
    clip: Option<Payload>,
    pub last_render_ms: f32,
    /// Changes since the last save, for the save timer.
    pub save_due: bool,
    pub view_due: bool,
}

fn cmds(pts: &[(f32, f32)], close: bool) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(pts.len() * 14);
    for (i, p) in pts.iter().enumerate() {
        let _ = write!(s, "{}{:.1} {:.1} ", if i == 0 { "M" } else { "L" }, p.0, p.1);
    }
    if close {
        s.push('Z');
    }
    s
}

/// Smooth path commands through the points (the board's own smoothing).
/// The items of a resize, scaled from box `bb` to `nb` (`k`: the handle).
fn resized(orig: &[Item], bb: Rect, nb: Rect, k: &str) -> Vec<Item> {
    orig.iter()
        .map(|o| {
            let mut fresh = o.clone();
            scale_item(&mut fresh, bb, nb);
            // Side handles on text change its width only: the text wraps again.
            if let (Kind::Text(t), Kind::Text(ot)) = (&mut fresh.kind, &o.kind)
                && (k == "e" || k == "w")
            {
                t.font_size = ot.font_size;
                t.h = measure_height(&t.text, t.w, t.font_size, t.bold);
            }
            fresh
        })
        .collect()
}

fn smooth_cmds(pts: &[(f32, f32, f32)]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(pts.len() * 24);
    let Some(f) = pts.first() else { return s };
    let _ = write!(s, "M{:.1} {:.1} ", f.0, f.1);
    if pts.len() < 3 {
        for p in pts.iter().skip(1) {
            let _ = write!(s, "L{:.1} {:.1} ", p.0, p.1);
        }
        if pts.len() == 1 {
            let _ = write!(s, "L{:.1} {:.1} ", f.0 + 0.1, f.1);
        }
        return s;
    }
    for i in 1..pts.len() - 1 {
        let (mx, my) = ((pts[i].0 + pts[i + 1].0) / 2.0, (pts[i].1 + pts[i + 1].1) / 2.0);
        let _ = write!(s, "Q{:.1} {:.1} {mx:.1} {my:.1} ", pts[i].0, pts[i].1);
    }
    let l = pts[pts.len() - 1];
    let _ = write!(s, "L{:.1} {:.1}", l.0, l.1);
    s
}

/// A pressure stroke's outline (screen points, width in pixels per point).
fn pressure_cmds(pts: &[(f32, f32, f32)], size: f32) -> String {
    let p: Vec<Pt> = pts.iter().map(|q| Pt { x: q.0, y: q.1, p: q.2 }).collect();
    let n = p.len();
    if n < 2 {
        return String::new();
    }
    let width = |pr: f32| (size * (0.35 + pr * 1.3)).max(0.5);
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    for i in 0..n {
        let a = p[i.saturating_sub(1)];
        let b = p[(i + 1).min(n - 1)];
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
        let (nx, ny) = (-dy / len, dx / len);
        let r = width(p[i].p) / 2.0;
        left.push((p[i].x + nx * r, p[i].y + ny * r));
        right.push((p[i].x - nx * r, p[i].y - ny * r));
    }
    right.reverse();
    left.extend(right);
    cmds(&left, true)
}

fn ink_color(c: &str, dark: bool) -> slint::Color {
    let col = if dark {
        match c.to_ascii_lowercase().as_str() {
            "#1f1f1f" | "#000000" | "#000" | "#212529" => "#f1f3f5".to_string(),
            "#ffffff" | "#fff" => "#1f1f1f".to_string(),
            _ => c.to_string(),
        }
    } else {
        c.to_string()
    };
    to_slint(&col)
}

pub fn to_slint(c: &str) -> slint::Color {
    match render::parse_color(c) {
        Some(k) => {
            let u = k.to_color_u8();
            slint::Color::from_argb_u8(u.alpha(), u.red(), u.green(), u.blue())
        }
        None => slint::Color::from_argb_u8(0, 0, 0, 0),
    }
}

fn image_of(buf: slint::SharedPixelBuffer<slint::Rgba8Pixel>) -> Image {
    Image::from_rgba8_premultiplied(buf)
}

impl Editor {
    pub fn new(board: Board, opts: Opts, dark: bool, rtl: bool, done: impl Fn(super::canvas::Done) + Send + 'static) -> Self {
        let view = board.view.unwrap_or_default();
        Editor {
            doc: Doc::new(board),
            view,
            w: 1000.0,
            h: 700.0,
            dpr: 1.0,
            opts,
            dark,
            rtl,
            action: Action::None,
            space: false,
            canvas: Canvas::new(done),
            shown: view,
            laid_out: false,
            clear_at: 0,
            lifted: HashSet::new(),
            lift_bb: Rect::default(),
            lift_pad: Rect::default(),
            lift_fresh: false,
            follow: Vec::new(),
            hover: None,
            editing: None,
            snap: (0, Arc::new(Vec::new())),
            assets: (usize::MAX, Arc::new(HashMap::new())),
            last_down: (Instant::now(), -100.0, -100.0),
            pointer_world: None,
            laser: VecDeque::new(),
            clip: None,
            last_render_ms: 0.0,
            save_due: false,
            view_due: false,
        }
    }

    fn st<'a>(&self, ui: &'a AppWindow) -> super::State<'a> {
        ui.global::<super::State>()
    }

    fn dark_board(&self) -> bool {
        let c = self.doc.board.bg_color.to_ascii_lowercase();
        self.dark && (c.is_empty() || c == "#ffffff")
    }

    fn to_screen(&self, x: f32, y: f32) -> (f32, f32) {
        self.view.to_screen(x, y)
    }
    fn to_world(&self, x: f32, y: f32) -> (f32, f32) {
        self.view.to_world(x, y)
    }

    // ------------------------------------------------------------ picture

    /// Asks the worker for a fresh picture of the view.
    pub fn request(&mut self) -> u64 {
        if self.snap.0 != self.doc.rev {
            self.snap = (self.doc.rev, Arc::new(self.doc.board.items.clone()));
        }
        if self.assets.0 != self.doc.board.assets.len() {
            self.assets = (self.doc.board.assets.len(), Arc::new(self.doc.board.assets.clone()));
        }
        let editing = self.editing.as_ref().map(|e| (e.id.clone(), e.cell));
        self.canvas.request(Request {
            seq: 0,
            items: self.snap.1.clone(),
            assets: self.assets.1.clone(),
            skip: Arc::new(self.lifted.clone()),
            editing,
            view: self.view,
            w: self.w,
            h: self.h,
            dpr: self.dpr,
            bg: self.doc.board.bg.clone(),
            bg_color: self.doc.board.bg_color.clone(),
            dark: self.dark_board(),
        })
    }

    /// The board changed: a new picture, and the overlays go when it's here.
    pub fn refresh(&mut self, ui: &AppWindow) {
        self.clear_at = self.request();
        self.sync(ui);
        self.show_saved(ui);
    }

    /// Whether it's saved, for the bar.
    pub fn show_saved(&self, ui: &AppWindow) {
        self.st(ui).set_save_state(if self.doc.unsaved { 3 } else if self.doc.on_disk { 0 } else { 4 });
    }

    /// A picture from the worker.
    pub fn picture(&mut self, ui: &AppWindow, d: super::canvas::Done) {
        if d.seq < self.canvas.seq.saturating_sub(64) {
            return;
        }
        self.last_render_ms = d.ms;
        self.shown = d.view;
        let s = self.st(ui);
        s.set_base(image_of(d.buf));
        if d.seq >= self.clear_at && self.clear_at > 0 {
            self.clear_at = 0;
            if !matches!(self.action, Action::Draw { .. }) {
                s.set_ink(ModelRc::default());
            }
            if !matches!(self.action, Action::Move { .. } | Action::Resize { .. }) {
                s.set_lift_on(false);
            }
            if !matches!(self.action, Action::CreateShape { .. } | Action::CreateLine { .. } | Action::Endpoint { .. } | Action::Move { .. } | Action::Resize { .. }) {
                s.set_live_on(false);
            }
        }
        self.place_base(ui);
    }

    /// Puts the last picture where the view is now.
    fn place_base(&self, ui: &AppWindow) {
        let s = self.st(ui);
        let k = self.view.z / self.shown.z;
        s.set_base_x(((-MARGIN - self.shown.x) * k + self.view.x).into());
        s.set_base_y(((-MARGIN - self.shown.y) * k + self.view.y).into());
        s.set_base_w(((self.w + 2.0 * MARGIN) * k).into());
        s.set_base_h(((self.h + 2.0 * MARGIN) * k).into());
    }

    /// The view moved: move the picture now, draw it again soon.
    pub fn view_changed(&mut self, ui: &AppWindow) {
        self.place_base(ui);
        self.request();
        self.place_lift(ui);
        self.sync_sel(ui);
        self.sync_edit(ui);
        if matches!(self.action, Action::None) {
            self.set_ports(ui, None, None);
        }
        let s = self.st(ui);
        s.set_zoom_text(format!("{}%", (self.view.z * 100.0).round()).into());
        self.view_due = true;
    }

    pub fn resized(&mut self, ui: &AppWindow, w: f32, h: f32, dpr: f32) {
        if w < 2.0 || h < 2.0 {
            return;
        }
        let first = !std::mem::replace(&mut self.laid_out, true);
        if !first {
            // What was in the middle stays there (the side list came or went).
            self.view.x += (w - self.w) / 2.0;
            self.view.y += (h - self.h) / 2.0;
        }
        self.w = w;
        self.h = h;
        self.dpr = dpr;
        if first && (self.doc.board.view.is_none() || self.off_screen()) {
            self.fit_content(false);
        }
        self.view_changed(ui);
    }

    // ------------------------------------------------------------ view

    pub fn zoom_at(&mut self, ui: &AppWindow, sx: f32, sy: f32, z: f32) {
        let z = clamp(z, MIN_Z, MAX_Z);
        let (wx, wy) = self.to_world(sx, sy);
        self.view = View { z, x: sx - wx * z, y: sy - wy * z };
        self.view_changed(ui);
    }

    fn fit_content(&mut self, keep_small: bool) {
        let Some(bb) = crate::board::geom::union_bb(&self.doc.board.items) else {
            self.view = View { x: self.w / 2.0, y: self.h / 2.0, z: 1.0 };
            return;
        };
        const EDGE: f32 = 24.0;
        let (w, h) = ((self.w - 2.0 * EDGE).max(100.0), (self.h - 2.0 * EDGE).max(100.0));
        let mut z = (w / bb.w.max(1.0)).min(h / bb.h.max(1.0));
        if keep_small {
            z = z.min(1.0);
        }
        z = clamp(z.min(2.0), MIN_Z, MAX_Z);
        self.view = View { z, x: self.w / 2.0 - bb.cx() * z, y: self.h / 2.0 - bb.cy() * z };
    }

    /// Whether what's on the board is mostly out of the window: it was last
    /// looked at in a bigger one, or elsewhere.
    fn off_screen(&self) -> bool {
        let Some(bb) = crate::board::geom::union_bb(&self.doc.board.items) else { return false };
        let ((x1, y1), (x2, y2)) = (self.to_screen(bb.x, bb.y), self.to_screen(bb.right(), bb.bottom()));
        let seen = (x2.min(self.w) - x1.max(0.0)).max(0.0) * (y2.min(self.h) - y1.max(0.0)).max(0.0);
        let most = ((x2 - x1).max(1.0) * (y2 - y1).max(1.0)).min(self.w * self.h);
        seen < most * 0.35
    }

    pub fn fit(&mut self, ui: &AppWindow) {
        self.fit_content(false);
        self.view_changed(ui);
    }

    pub fn center(&self) -> (f32, f32) {
        self.to_world(self.w / 2.0, self.h / 2.0)
    }

    pub fn wheel(&mut self, ui: &AppWindow, dx: f32, dy: f32, sx: f32, sy: f32, mods: i32) {
        if self.editing.is_some() {
            self.commit_edit(ui);
        }
        if mods & 1 != 0 {
            self.zoom_at(ui, sx, sy, self.view.z * (dy * 0.0035).exp());
            return;
        }
        if mods & 2 != 0 && dx == 0.0 {
            self.view.x += dy;
        } else {
            self.view.x += dx;
            self.view.y += dy;
        }
        self.view_changed(ui);
    }

    // ------------------------------------------------------------ overlays

    /// Everything the window shows about the board besides its picture.
    pub fn sync(&mut self, ui: &AppWindow) {
        let s = self.st(ui);
        s.set_can_undo(self.doc.can_undo());
        s.set_can_redo(self.doc.can_redo());
        s.set_board_name(self.doc.board.name.clone().into());
        s.set_board_bg(self.doc.board.bg.clone().into());
        s.set_board_bg_color(self.doc.board.bg_color.clone().into());
        s.set_board_color(to_slint(&format!("{}", hex_of(render::board_bg(&self.doc.board.bg_color, self.dark)))));
        s.set_has_sel(!self.doc.sel.is_empty());
        s.set_blank(self.doc.board.items.is_empty());
        self.sync_sel(ui);
        self.sync_edit(ui);
        if matches!(self.action, Action::None) {
            self.set_ports(ui, None, None);
        }
    }

    fn sync_sel(&self, ui: &AppWindow) {
        let s = self.st(ui);
        let sel = self.doc.selected();
        let busy = matches!(self.action, Action::Move { moved: true, .. } | Action::Resize { .. } | Action::Endpoint { .. });
        let Some(mut bb) = crate::board::geom::union_bb(sel.iter().copied()) else {
            s.set_sel_on(false);
            s.set_bar_on(false);
            if !s.get_bar_pop().is_empty() {
                s.set_bar_pop("".into());
            }
            return;
        };
        if let Action::Move { dx, dy, moved: true, .. } = self.action {
            bb.x += dx;
            bb.y += dy;
        }
        if let Action::Resize { nb, .. } = self.action {
            bb = nb;
        }
        let (x1, y1) = self.to_screen(bb.x, bb.y);
        let (x2, y2) = self.to_screen(bb.right(), bb.bottom());
        s.set_sel_on(true);
        s.set_sel_x(x1.into());
        s.set_sel_y(y1.into());
        s.set_sel_w((x2 - x1).into());
        s.set_sel_h((y2 - y1).into());
        let locked = sel.iter().all(|i| i.locked);
        s.set_sel_locked(locked);
        // Typing in an item still shows its handles (not in a table's cell).
        s.set_sel_handles(!locked && self.editing.as_ref().is_none_or(|e| e.cell.is_none()));
        let line = (sel.len() == 1).then(|| match &sel[0].kind {
            Kind::Line(l) => Some(l.clone()),
            _ => None,
        });
        if let Some(Some(l)) = line {
            let (a, b) = (self.to_screen(l.x1, l.y1), self.to_screen(l.x2, l.y2));
            s.set_sel_line(true);
            s.set_p1_x(a.0.into());
            s.set_p1_y(a.1.into());
            s.set_p2_x(b.0.into());
            s.set_p2_y(b.1.into());
        } else {
            s.set_sel_line(false);
        }
        s.set_bar_on(!busy && self.editing.is_none() && matches!(self.action, Action::None));
        s.set_bar_x(((x1 + x2) / 2.0).into());
        // Above the top pull handle of what can have lines fastened to it.
        let up = if sel.iter().all(|i| linkable(i)) { GRAB_OUT + 6.0 } else { 0.0 };
        s.set_bar_y((y1 - up).into());
        let first = sel[0];
        let kind = if sel.iter().all(|i| i.type_name() == first.type_name()) { first.type_name() } else { "multi" };
        s.set_sel_kind(kind.into());
        s.set_sel_count(sel.len() as i32);
        s.set_sel_grouped(sel.iter().any(|i| i.group.is_some()));
        let (color, fill, size, bold, dash, a1, a2, shape, center) = match &first.kind {
            Kind::Stroke(k) => (k.color.clone(), String::new(), k.size, false, false, false, false, String::new(), false),
            Kind::Line(k) => (k.stroke.clone(), String::new(), k.sw, false, k.dash, k.arrow_start, k.arrow_end, String::new(), false),
            Kind::Shape(k) => (k.stroke.clone(), k.fill.clone(), k.sw, k.bold, k.dash, false, false, k.shape.clone(), false),
            Kind::Sticky(k) => (k.color.clone(), String::new(), 0.0, false, false, false, false, String::new(), false),
            Kind::Text(k) => (k.color.clone(), String::new(), 0.0, k.bold, false, false, false, String::new(), k.align.as_deref() == Some("center")),
            Kind::Table(k) => (k.header_color.clone(), String::new(), 0.0, false, false, false, false, String::new(), false),
            Kind::Frame(k) => (k.stroke.clone(), String::new(), 0.0, false, false, false, false, String::new(), false),
            _ => (String::new(), String::new(), 0.0, false, false, false, false, String::new(), false),
        };
        s.set_sel_color(color.into());
        s.set_sel_fill(fill.into());
        s.set_sel_size(size);
        s.set_sel_bold(bold);
        s.set_sel_dash(dash);
        s.set_sel_arrow_start(a1);
        s.set_sel_arrow_end(a2);
        s.set_sel_shape(shape.into());
        s.set_sel_center(center);
    }

    fn place_lift(&self, ui: &AppWindow) {
        if self.lifted.is_empty() {
            return;
        }
        let s = self.st(ui);
        let pad = self.lift_pad;
        let (bb, dx, dy) = match self.action {
            Action::Move { dx, dy, .. } => (self.lift_bb, dx, dy),
            Action::Resize { .. } if self.lift_fresh => (self.lift_bb, 0.0, 0.0),
            Action::Resize { nb, bb, .. } => {
                // Stretch the picture from the old box to the new one.
                let sx = nb.w / bb.w.max(0.01);
                let sy = nb.h / bb.h.max(0.01);
                let p = Rect::new(nb.x + (pad.x - bb.x) * sx, nb.y + (pad.y - bb.y) * sy, pad.w * sx, pad.h * sy);
                let (x1, y1) = self.to_screen(p.x, p.y);
                s.set_lift_x(x1.into());
                s.set_lift_y(y1.into());
                s.set_lift_w((p.w * self.view.z).into());
                s.set_lift_h((p.h * self.view.z).into());
                return;
            }
            _ => (self.lift_bb, 0.0, 0.0),
        };
        let _ = bb;
        let (x1, y1) = self.to_screen(pad.x + dx, pad.y + dy);
        s.set_lift_x(x1.into());
        s.set_lift_y(y1.into());
        s.set_lift_w((pad.w * self.view.z).into());
        s.set_lift_h((pad.h * self.view.z).into());
    }

    /// Draws the selection apart, so moving it doesn't draw the whole board.
    fn lift(&mut self, ui: &AppWindow) {
        let items: Vec<Item> = self.doc.selected().into_iter().filter(|i| !i.locked).cloned().collect();
        let ed = self.edit_id();
        let Some((buf, pad)) = super::canvas::draw_apart(&items, &self.doc.board.assets, self.dark_board(), self.view.z * self.dpr, ed.as_deref()) else { return };
        self.lifted = items.iter().map(|i| i.id.clone()).collect();
        // Lines fastened to these follow them: they're drawn apart too.
        self.follow = links::followers(&self.doc.board.items, &self.lifted);
        self.lifted.extend(self.follow.iter().cloned());
        self.lift_bb = crate::board::geom::union_bb(&items).unwrap_or_default();
        self.lift_pad = pad;
        self.lift_fresh = false;
        let s = self.st(ui);
        s.set_lift(image_of(buf));
        s.set_lift_on(true);
        self.place_lift(ui);
        self.request();
    }

    /// A new line from (wx, wy), or from where `from` is.
    fn start_line(&mut self, ui: &AppWindow, from: Option<Link>, wx: f32, wy: f32) {
        let (x, y) = from.as_ref().and_then(|l| self.doc.get(&l.id).and_then(|i| port(i, &l.side))).unwrap_or((wx, wy));
        let o = &self.opts;
        let item = Item::new(Kind::Line(Line { x1: x, y1: y, x2: x, y2: y, stroke: o.line_color.clone(), sw: o.line_sw, arrow_end: o.line_end, arrow_start: o.line_start, dash: o.line_dash, from, to: None }));
        self.action = Action::CreateLine { item };
        self.hover = None;
        self.set_ports(ui, None, None);
    }

    fn start_resize(&mut self, h: &'static str) {
        let sel: Vec<Item> = self.doc.selected().into_iter().cloned().collect();
        let bb = crate::board::geom::union_bb(&sel).unwrap_or_default();
        let keep = sel.len() > 1 || sel.iter().any(|i| matches!(i.kind, Kind::Image(_) | Kind::Sticky(_) | Kind::Stamp(_) | Kind::Chart(_)));
        self.action = Action::Resize { k: h, bb, orig: sel, keep, cp: false, nb: bb };
    }

    /// The id of the item being typed in (its text is drawn by the text box).
    fn edit_id(&self) -> Option<String> {
        self.editing.as_ref().map(|e| e.id.clone())
    }

    /// Resizing things with text in them: stretching their picture would squash
    /// the letters, so they are drawn again as they will be (when there are few).
    fn redraw_resized(&mut self, ui: &AppWindow) {
        let Action::Resize { k, bb, orig, nb, .. } = &self.action else { return };
        let texty = orig.iter().any(|i| !matches!(i.kind, Kind::Stroke(_) | Kind::Image(_) | Kind::Stamp(_)));
        if !texty || orig.len() > 24 {
            return;
        }
        let items: Vec<Item> = resized(orig, *bb, *nb, k).into_iter().filter(|i| !i.locked).collect();
        let ed = self.edit_id();
        let Some((buf, pad)) = super::canvas::draw_apart(&items, &self.doc.board.assets, self.dark_board(), self.view.z * self.dpr, ed.as_deref()) else { return };
        self.lift_pad = pad;
        self.lift_fresh = true;
        self.st(ui).set_lift(image_of(buf));
    }

    fn drop_lift(&mut self) {
        self.lifted.clear();
        self.follow.clear();
    }

    /// Lines fastened to what is being moved or resized, where they'd be now.
    fn show_followers(&self, ui: &AppWindow) {
        if self.follow.is_empty() {
            return;
        }
        let mut work: Vec<Item> = match &self.action {
            Action::Move { dx, dy, .. } => {
                let ids: HashSet<String> = self.doc.selected().iter().filter(|i| !i.locked).map(|i| i.id.clone()).collect();
                let mut v: Vec<Item> = self.doc.board.items.iter().filter(|i| ids.contains(&i.id)).cloned().collect();
                for i in &mut v {
                    move_item(i, *dx, *dy);
                }
                links::detach(&mut v, &ids);
                v
            }
            Action::Resize { k, bb, orig, nb, .. } => resized(orig, *bb, *nb, k),
            _ => return,
        };
        let n = work.len();
        work.extend(self.follow.iter().filter_map(|id| self.doc.get(id).cloned()));
        let doc = &self.doc;
        links::relink(&mut work, &|id, side| Some(doc.get(id).and_then(|it| port(it, side))), false);
        self.show_live_many(ui, &work[n..]);
    }

    /// The item being drawn (shape, line), drawn as it is now.
    fn show_live(&self, ui: &AppWindow, it: &Item) {
        self.show_live_many(ui, std::slice::from_ref(it));
    }

    fn show_live_many(&self, ui: &AppWindow, items: &[Item]) {
        let s = self.st(ui);
        if let Some((buf, pad)) = super::canvas::draw_apart(items, &self.doc.board.assets, self.dark_board(), self.view.z * self.dpr, None) {
            let (x, y) = self.to_screen(pad.x, pad.y);
            s.set_live(image_of(buf));
            s.set_live_x(x.into());
            s.set_live_y(y.into());
            s.set_live_w((pad.w * self.view.z).into());
            s.set_live_h((pad.h * self.view.z).into());
            s.set_live_on(true);
        }
    }

    // ------------------------------------------------------------ pointer

    /// Where a line end at (wx, wy) fastens: a side's middle or another line's
    /// end close by, or else the nearest side of the item it's over.
    fn snap_port(&self, wx: f32, wy: f32, me: &str) -> Option<(Link, (f32, f32))> {
        let tol = 14.0 / self.view.z;
        let mut best: Option<(Link, (f32, f32))> = None;
        let mut bd = tol;
        for it in self.doc.board.items.iter().rev() {
            if it.id == me || it.locked {
                continue;
            }
            let sides: &[&str] = match &it.kind {
                Kind::Line(_) => {
                    // Not a line that hangs on this one (it would go round).
                    let (a, b) = links::links(it);
                    if a.is_some_and(|l| l.id == me) || b.is_some_and(|l| l.id == me) {
                        continue;
                    }
                    &["a", "b"]
                }
                _ if linkable(it) => &SIDES,
                _ => continue,
            };
            for side in sides {
                if let Some(p) = port(it, side) {
                    let d = (p.0 - wx).hypot(p.1 - wy);
                    if d < bd {
                        bd = d;
                        best = Some((Link { id: it.id.clone(), side: side.to_string() }, p));
                    }
                }
            }
        }
        if best.is_some() {
            return best;
        }
        // Over an item (not a frame: lines are drawn inside those): its nearest side.
        let it = self.doc.board.items.iter().rev().find(|i| {
            i.id != me && !i.locked && linkable(i) && !matches!(i.kind, Kind::Frame(_)) && bbox(i).contains(wx, wy, 0.0)
        })?;
        SIDES
            .iter()
            .filter_map(|side| port(it, side).map(|p| (side, p)))
            .min_by(|a, b| (a.1.0 - wx).hypot(a.1.1 - wy).total_cmp(&(b.1.0 - wx).hypot(b.1.1 - wy)))
            .map(|(side, p)| (Link { id: it.id.clone(), side: side.to_string() }, p))
    }

    /// The handles just outside the hovered item to pull a new line from.
    fn grab_at(&self, sx: f32, sy: f32) -> Option<Link> {
        let it = self.doc.get(self.hover.as_deref()?)?;
        SIDES.iter().find_map(|side| {
            let (x, y) = self.grab_point(it, side)?;
            ((x - sx).hypot(y - sy) <= 9.0).then(|| Link { id: it.id.clone(), side: side.to_string() })
        })
    }

    fn grab_point(&self, it: &Item, side: &str) -> Option<(f32, f32)> {
        let p = port(it, side)?;
        let (x, y) = self.to_screen(p.0, p.1);
        let (ox, oy) = links::outward(side);
        Some((x + ox * GRAB_OUT, y + oy * GRAB_OUT))
    }

    /// Shows the points of `target` (`hot`: where the line fastens), or the
    /// pull handles of the hovered item.
    fn set_ports(&self, ui: &AppWindow, target: Option<&str>, hot: Option<&Link>) {
        let mut v: Vec<Port> = Vec::new();
        let dot = |x: f32, y: f32, hot: bool, grab: bool| Port { x: x.into(), y: y.into(), hot, grab };
        if let Some(it) = target.and_then(|id| self.doc.get(id)) {
            if linkable(it) {
                for side in SIDES {
                    if let Some(p) = port(it, side) {
                        let (x, y) = self.to_screen(p.0, p.1);
                        v.push(dot(x, y, hot.is_some_and(|h| h.id == it.id && h.side == side), false));
                    }
                }
            }
        }
        if let Some(h) = hot
            && let Some(p) = self.doc.get(&h.id).filter(|i| matches!(i.kind, Kind::Line(_))).and_then(|i| port(i, &h.side))
        {
            let (x, y) = self.to_screen(p.0, p.1);
            v.push(dot(x, y, true, false));
        }
        if target.is_none()
            && hot.is_none()
            && let Some(it) = self.hover.as_deref().and_then(|id| self.doc.get(id))
        {
            for side in SIDES {
                if let Some((x, y)) = self.grab_point(it, side) {
                    v.push(dot(x, y, false, true));
                }
            }
        }
        let s = self.st(ui);
        if v.is_empty() && s.get_ports().row_count() == 0 {
            return;
        }
        s.set_ports(ModelRc::new(VecModel::from(v)));
    }

    /// Which item shows its pull handles: the one under the pointer, kept
    /// while the pointer goes out to its handles.
    fn update_hover(&mut self, ui: &AppWindow, sx: f32, sy: f32) {
        let on = self.opts.tool == "select" && !self.space && self.editing.is_none();
        let (wx, wy) = self.to_world(sx, sy);
        let z = self.view.z;
        let under = on
            .then(|| self.doc.top_at(wx, wy, 6.0 / z))
            .flatten()
            .filter(|i| linkable(i) && !i.locked)
            .map(|i| i.id.clone());
        let keep = on
            .then(|| self.hover.as_deref().and_then(|id| self.doc.get(id)))
            .flatten()
            .filter(|i| bbox(i).inflate((GRAB_OUT + 12.0) / z).contains(wx, wy, 0.0))
            .map(|i| i.id.clone());
        let new = under.or(keep);
        if new != self.hover {
            self.hover = new;
            self.set_ports(ui, None, None);
        }
        // The line tool shows the points of what it's over.
        if self.opts.tool == "line" {
            let t = self.doc.top_at(wx, wy, 6.0 / z).filter(|i| linkable(i) && !i.locked).map(|i| i.id.clone());
            let hot = self.snap_port(wx, wy, "").map(|(l, _)| l);
            self.set_ports(ui, t.as_deref().or(hot.as_ref().map(|h| h.id.as_str())), hot.as_ref());
        }
    }

    fn handle_at(&self, sx: f32, sy: f32) -> Option<&'static str> {
        let sel = self.doc.selected();
        if sel.is_empty() || sel.iter().all(|i| i.locked) {
            return None;
        }
        if sel.len() == 1
            && let Kind::Line(l) = &sel[0].kind
        {
            let (a, b) = (self.to_screen(l.x1, l.y1), self.to_screen(l.x2, l.y2));
            if (sx - a.0).hypot(sy - a.1) < 9.0 {
                return Some("p1");
            }
            if (sx - b.0).hypot(sy - b.1) < 9.0 {
                return Some("p2");
            }
            return None;
        }
        let bb = self.doc.selection_bb()?;
        let (x1, y1) = self.to_screen(bb.x, bb.y);
        let (x2, y2) = self.to_screen(bb.right(), bb.bottom());
        let (mx, my) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0);
        for (k, hx, hy) in [("nw", x1, y1), ("n", mx, y1), ("ne", x2, y1), ("e", x2, my), ("se", x2, y2), ("s", mx, y2), ("sw", x1, y2), ("w", x1, my)] {
            if (sx - hx).abs() <= 7.0 && (sy - hy).abs() <= 7.0 {
                return Some(k);
            }
        }
        None
    }

    pub fn cursor(&self, sx: f32, sy: f32) -> &'static str {
        if self.space || self.opts.tool == "pan" {
            return if matches!(self.action, Action::Pan { .. }) { "grabbing" } else { "grab" };
        }
        match self.opts.tool.as_str() {
            "select" => {
                if let Action::Pan { .. } = self.action {
                    return "grabbing";
                }
                if self.grab_at(sx, sy).is_some() {
                    return "crosshair";
                }
                match self.handle_at(sx, sy) {
                    Some("nw" | "se") => "nwse",
                    Some("ne" | "sw") => "nesw",
                    Some("e" | "w") => "ew",
                    Some("n" | "s") => "ns",
                    Some(_) => "pointer",
                    None => {
                        let (wx, wy) = self.to_world(sx, sy);
                        match self.doc.top_at(wx, wy, 6.0 / self.view.z) {
                            Some(i) if !i.locked => "move",
                            _ => "default",
                        }
                    }
                }
            }
            "text" => "text",
            "laser" => "none",
            "eraser" | "pen" | "highlighter" | "shape" | "line" | "lasso" => "crosshair",
            _ => "default",
        }
    }

    pub fn pointer(&mut self, ui: &AppWindow, kind: i32, button: i32, sx: f32, sy: f32, mods: i32) {
        let (wx, wy) = self.to_world(sx, sy);
        match kind {
            0 => self.down(ui, button, sx, sy, wx, wy, mods),
            2 => {
                self.pointer_world = Some((wx, wy));
                if matches!(self.action, Action::None) {
                    self.update_hover(ui, sx, sy);
                }
                self.moved(ui, sx, sy, wx, wy, mods);
                if matches!(self.action, Action::None) || matches!(self.action, Action::Pan { .. }) {
                    let c = self.cursor(sx, sy);
                    let s = self.st(ui);
                    if s.get_cursor() != c {
                        s.set_cursor(c.into());
                    }
                }
            }
            1 | 3 => self.up(ui, sx, sy, wx, wy, mods),
            _ => {}
        }
    }

    fn down(&mut self, ui: &AppWindow, button: i32, sx: f32, sy: f32, wx: f32, wy: f32, mods: i32) {
        let s = self.st(ui);
        s.set_ctx_on(false);
        if !s.get_fly().is_empty() {
            s.set_fly("".into());
        }
        if !s.get_bar_pop().is_empty() {
            s.set_bar_pop("".into());
        }
        // A handle of the item being typed in: resize it and keep typing.
        if button == 1
            && matches!(self.action, Action::None)
            && self.editing.as_ref().is_some_and(|e| e.cell.is_none())
            && let Some(h) = self.handle_at(sx, sy)
            && h != "p1"
            && h != "p2"
        {
            self.start_resize(h);
            return;
        }
        if self.editing.is_some() {
            self.commit_edit(ui);
            if button == 1 {
                return;
            }
        }
        if !matches!(self.action, Action::None) {
            return;
        }
        let shift = mods & 2 != 0;
        let ctrl = mods & 1 != 0;
        if button == 2 {
            if let Some(it) = self.doc.top_at(wx, wy, 6.0 / self.view.z)
                && !self.doc.sel.contains(&it.id)
            {
                let id = it.id.clone();
                self.doc.set_selection([id]);
            }
            self.pointer_world = Some((wx, wy));
            s.set_ctx_sel(!self.doc.sel.is_empty());
            s.set_ctx_paste(self.clip.is_some() || crate::board::clip::any());
            s.set_ctx_x(sx.into());
            s.set_ctx_y(sy.into());
            s.set_ctx_on(true);
            self.sync_sel(ui);
            return;
        }
        if button == 3 || self.opts.tool == "pan" || self.space {
            self.action = Action::Pan { sx, sy, v0: self.view };
            s.set_cursor("grabbing".into());
            return;
        }
        // Double click.
        let dbl = self.last_down.0.elapsed().as_millis() < 420 && (sx - self.last_down.1).hypot(sy - self.last_down.2) < 6.0;
        self.last_down = (Instant::now(), sx, sy);
        let mut tool = self.opts.tool.clone();
        if crate::board::pen::is_pen() && crate::board::pen::eraser() {
            tool = "eraser".into();
        }
        if dbl && tool == "select" {
            self.double_click(ui, wx, wy);
            return;
        }
        let pressure = if crate::board::pen::is_pen() { crate::board::pen::pressure() } else { 0.5 };
        match tool.as_str() {
            "select" => {
                // Pull a new line out of an item's handle.
                if let Some(l) = self.grab_at(sx, sy) {
                    self.start_line(ui, Some(l), wx, wy);
                    return;
                }
                if let Some(h) = self.handle_at(sx, sy) {
                    if h == "p1" || h == "p2" {
                        let id = self.doc.selected()[0].id.clone();
                        self.action = Action::Endpoint { id, p1: h == "p1", cp: false };
                        return;
                    }
                    self.start_resize(h);
                    return;
                }
                let hit = self.doc.top_at(wx, wy, 6.0 / self.view.z).map(|i| i.id.clone());
                if let Some(id) = hit {
                    if shift || ctrl {
                        if self.doc.sel.contains(&id) {
                            self.doc.sel.remove(&id);
                            self.sync_sel(ui);
                            return;
                        }
                        self.doc.sel.insert(id);
                        self.doc.expand_groups();
                    } else if !self.doc.sel.contains(&id) {
                        self.doc.set_selection([id]);
                    }
                    self.sync_sel(ui);
                    if !self.doc.selected().iter().all(|i| i.locked) {
                        self.action = Action::Move { lx: wx, ly: wy, sx, sy, cp: false, moved: false, dx: 0.0, dy: 0.0 };
                    }
                    return;
                }
                if !shift {
                    self.doc.sel.clear();
                }
                self.action = Action::Marquee { x0: wx, y0: wy, x1: wx, y1: wy, add: shift };
                self.sync_sel(ui);
            }
            "pen" | "highlighter" => {
                let hl = tool == "highlighter";
                let pr = !hl && crate::board::pen::is_pen();
                self.action = Action::Draw { screen: vec![(sx, sy, pressure)], world: vec![Pt { x: wx, y: wy, p: pressure }], hl, pr };
                let (c, size) = if hl { (&self.opts.hl_color, self.opts.hl_size) } else { (&self.opts.pen_color, self.opts.pen_size) };
                let mut col = if hl { to_slint(c) } else { ink_color(c, self.dark_board()) };
                if hl {
                    col = col.with_alpha(0.4);
                }
                s.set_ink_color(col);
                s.set_ink_width((size * self.view.z).into());
                s.set_ink_fill(pr);
                s.set_ink_butt(hl);
                self.update_ink(ui, true);
            }
            "eraser" => {
                let mut cp = false;
                if self.doc.erase_at(wx, wy, 10.0 / self.view.z, &mut cp) {
                    self.refresh(ui);
                }
                self.action = Action::Erase { cp };
            }
            "lasso" => {
                self.doc.sel.clear();
                self.sync_sel(ui);
                self.action = Action::Lasso { poly: vec![(wx, wy)] };
            }
            "shape" => {
                let o = &self.opts;
                let item = Item::new(Kind::Shape(Shape {
                    shape: o.shape.clone(),
                    x: wx,
                    y: wy,
                    w: 1.0,
                    h: 1.0,
                    fill: o.shape_fill.clone(),
                    stroke: o.shape_stroke.clone(),
                    sw: o.shape_sw,
                    text: String::new(),
                    font_size: 20.0,
                    text_color: "#1f1f1f".into(),
                    bold: false,
                    dash: false,
                }));
                self.action = Action::CreateShape { x0: wx, y0: wy, item };
            }
            "line" => {
                let from = self.snap_port(wx, wy, "").map(|(l, _)| l);
                self.start_line(ui, from, wx, wy);
            }
            "sticky" => {
                self.new_sticky(ui, wx, wy);
                self.set_tool(ui, "select");
            }
            "text" => {
                self.doc.checkpoint();
                let o = &self.opts;
                let w = 360.0;
                let mut x = wx;
                if self.rtl {
                    x = wx - w;
                }
                let it = Item::new(Kind::Text(Text {
                    x,
                    y: wy - o.text_size * 0.8,
                    w,
                    h: measure_height("", w, o.text_size, o.text_bold),
                    text: String::new(),
                    font_size: o.text_size,
                    color: o.text_color.clone(),
                    bold: o.text_bold,
                    align: None,
                    bg: None,
                }));
                let id = it.id.clone();
                self.doc.add_items(vec![it], true);
                self.set_tool(ui, "select");
                self.start_edit(ui, &id, None, true);
            }
            "stamp" => {
                self.doc.checkpoint();
                let sz = 72.0;
                let it = Item::new(Kind::Stamp(Stamp { x: wx - sz / 2.0, y: wy - sz / 2.0, w: sz, h: sz, emoji: self.opts.emoji.clone() }));
                self.doc.add_items(vec![it], false);
                self.refresh(ui);
            }
            "laser" => {
                self.action = Action::Laser;
                self.laser.push_back((wx, wy, Instant::now(), true));
            }
            _ => {}
        }
    }

    fn update_ink(&self, ui: &AppWindow, all: bool) {
        let Action::Draw { screen, hl, pr, .. } = &self.action else { return };
        let s = self.st(ui);
        let size = if *hl { self.opts.hl_size } else { self.opts.pen_size } * self.view.z;
        let chunk = if *hl { usize::MAX } else { CHUNK };
        let n = screen.len();
        let chunks = if chunk == usize::MAX { 1 } else { (n.max(2) - 2) / chunk + 1 };
        let make = |i: usize| -> SharedString {
            let a = if chunk == usize::MAX { 0 } else { i * chunk };
            let b = if chunk == usize::MAX { n } else { ((i + 1) * chunk + 1).min(n) };
            let part = &screen[a..b];
            if *pr { pressure_cmds(part, size).into() } else { smooth_cmds(part).into() }
        };
        let model = s.get_ink();
        let vm = model.as_any().downcast_ref::<VecModel<SharedString>>();
        match vm {
            Some(vm) if !all => {
                // Only the last piece changes; a new one starts every CHUNK points.
                while vm.row_count() < chunks {
                    vm.push(SharedString::new());
                }
                let last = chunks - 1;
                if last > 0 && vm.row_count() == chunks {
                    let prev = make(last - 1);
                    if vm.row_data(last - 1).as_ref() != Some(&prev) {
                        vm.set_row_data(last - 1, prev);
                    }
                }
                vm.set_row_data(last, make(last));
            }
            _ => {
                let v: Vec<SharedString> = (0..chunks).map(make).collect();
                s.set_ink(ModelRc::new(VecModel::from(v)));
            }
        }
    }

    fn moved(&mut self, ui: &AppWindow, sx: f32, sy: f32, wx: f32, wy: f32, mods: i32) {
        let shift = mods & 2 != 0;
        let alt = mods & 4 != 0;
        let z = self.view.z;
        if self.opts.tool == "laser" && matches!(self.action, Action::None) {
            let brk = self.laser.is_empty();
            self.laser.push_back((wx, wy, Instant::now(), brk));
            self.update_laser(ui);
        }
        match &mut self.action {
            Action::None => {}
            Action::Pan { sx: x0, sy: y0, v0 } => {
                self.view.x = v0.x + sx - *x0;
                self.view.y = v0.y + sy - *y0;
                self.view_changed(ui);
            }
            Action::Draw { screen, world, pr, .. } => {
                let p = if *pr { crate::board::pen::pressure() } else { 0.5 };
                if shift && world.len() > 1 {
                    let (a, b) = (world[0], screen[0]);
                    *world = vec![a, Pt { x: wx, y: wy, p: 0.5 }];
                    *screen = vec![b, (sx, sy, 0.5)];
                    self.update_ink(ui, true);
                    return;
                }
                let last = *screen.last().unwrap();
                if (sx - last.0).hypot(sy - last.1) < 1.2 {
                    return;
                }
                screen.push((sx, sy, p));
                world.push(Pt { x: wx, y: wy, p });
                self.update_ink(ui, false);
            }
            Action::Erase { cp } => {
                let mut c = *cp;
                if self.doc.erase_at(wx, wy, 10.0 / z, &mut c) {
                    if let Action::Erase { cp } = &mut self.action {
                        *cp = c;
                    }
                    self.refresh(ui);
                }
            }
            Action::Lasso { poly } => {
                poly.push((wx, wy));
                let pts: Vec<(f32, f32)> = poly.iter().map(|p| self.view.to_screen(p.0, p.1)).collect();
                self.st(ui).set_lasso(cmds(&pts, false).into());
            }
            Action::Marquee { x0, y0, x1, y1, .. } => {
                *x1 = wx;
                *y1 = wy;
                let r = Rect::from_points(*x0, *y0, *x1, *y1);
                let (a, b) = (self.view.to_screen(r.x, r.y), self.view.to_screen(r.right(), r.bottom()));
                let s = self.st(ui);
                s.set_marquee_on(true);
                s.set_mq_x(a.0.into());
                s.set_mq_y(a.1.into());
                s.set_mq_w((b.0 - a.0).into());
                s.set_mq_h((b.1 - a.1).into());
            }
            Action::Move { lx, ly, sx: x0, sy: y0, cp, moved, dx, dy } => {
                if !*moved && (sx - *x0).hypot(sy - *y0) < 3.0 {
                    return;
                }
                let first = !*cp;
                *dx += wx - *lx;
                *dy += wy - *ly;
                *lx = wx;
                *ly = wy;
                *moved = true;
                if first {
                    *cp = true;
                    self.doc.checkpoint();
                    if alt {
                        self.doc.duplicate(0.0);
                    }
                    self.lift(ui);
                    self.st(ui).set_bar_on(false);
                    self.hover = None;
                    self.set_ports(ui, None, None);
                }
                self.place_lift(ui);
                self.show_followers(ui);
                self.sync_sel(ui);
            }
            Action::Resize { cp, .. } => {
                if !*cp {
                    *cp = true;
                    match &mut self.editing {
                        // Typing already made an undo step: the resize joins it.
                        Some(e) => e.before = "\u{1}".into(),
                        None => self.doc.checkpoint(),
                    }
                    self.lift(ui);
                }
                let Action::Resize { k, bb, keep, nb, .. } = &mut self.action else { return };
                let b = *bb;
                let (mut x1, mut y1, mut x2, mut y2) = (b.x, b.y, b.right(), b.bottom());
                if k.contains('w') {
                    x1 = wx.min(x2 - 10.0);
                }
                if k.contains('e') {
                    x2 = wx.max(x1 + 10.0);
                }
                if k.contains('n') {
                    y1 = wy.min(y2 - 10.0);
                }
                if k.contains('s') {
                    y2 = wy.max(y1 + 10.0);
                }
                if (*keep || shift) && k.len() == 2 {
                    let r = b.w / b.h.max(0.01);
                    let (nw, nh) = (x2 - x1, y2 - y1);
                    if nw / nh > r {
                        let w2 = nh * r;
                        if k.contains('w') {
                            x1 = x2 - w2;
                        } else {
                            x2 = x1 + w2;
                        }
                    } else {
                        let h2 = nw / r;
                        if k.contains('n') {
                            y1 = y2 - h2;
                        } else {
                            y2 = y1 + h2;
                        }
                    }
                }
                *nb = Rect::new(x1, y1, x2 - x1, y2 - y1);
                self.st(ui).set_bar_on(false);
                self.redraw_resized(ui);
                self.place_lift(ui);
                self.show_followers(ui);
                self.sync_edit(ui);
                self.sync_sel(ui);
            }
            Action::Endpoint { id, p1, cp } => {
                let first = !*cp;
                *cp = true;
                let (id, p1) = (id.clone(), *p1);
                if first {
                    self.doc.checkpoint();
                    self.lifted = [id.clone()].into_iter().collect();
                    // Lines hanging on this one's ends follow it.
                    self.follow = links::followers(&self.doc.board.items, &self.lifted);
                    self.lifted.extend(self.follow.iter().cloned());
                    self.request();
                }
                // Fastens to a point close by (Shift: straight angles, loose).
                let snap = if shift { None } else { self.snap_port(wx, wy, &id) };
                if let Some(it) = self.doc.get_mut(&id)
                    && let Kind::Line(l) = &mut it.kind
                {
                    let (mut px, mut py) = (wx, wy);
                    if shift {
                        let (ox, oy) = if p1 { (l.x2, l.y2) } else { (l.x1, l.y1) };
                        (px, py) = snap45(ox, oy, wx, wy);
                    }
                    if let Some((_, p)) = &snap {
                        (px, py) = *p;
                    }
                    let link = snap.as_ref().map(|(k, _)| k.clone());
                    if p1 {
                        (l.x1, l.y1, l.from) = (px, py, link);
                    } else {
                        (l.x2, l.y2, l.to) = (px, py, link);
                    }
                }
                self.doc.changed();
                let mut shown: Vec<Item> = self.doc.get(&id).cloned().into_iter().collect();
                shown.extend(self.follow.iter().filter_map(|f| self.doc.get(f).cloned()));
                self.show_live_many(ui, &shown);
                let hot = snap.map(|(k, _)| k);
                let target = hot.as_ref().map(|h| h.id.clone()).or_else(|| self.doc.top_at(wx, wy, 6.0 / z).filter(|i| linkable(i)).map(|i| i.id.clone()));
                self.set_ports(ui, target.as_deref(), hot.as_ref());
                self.sync_sel(ui);
            }
            Action::CreateShape { x0, y0, item } => {
                let (mut x2, mut y2) = (wx, wy);
                if shift {
                    let s = (x2 - *x0).abs().max((y2 - *y0).abs());
                    x2 = *x0 + (x2 - *x0).signum() * s;
                    y2 = *y0 + (y2 - *y0).signum() * s;
                }
                if let Kind::Shape(sh) = &mut item.kind {
                    let r = Rect::from_points(*x0, *y0, x2, y2);
                    (sh.x, sh.y, sh.w, sh.h) = (r.x, r.y, r.w.max(1.0), r.h.max(1.0));
                }
                let it = item.clone();
                self.show_live(ui, &it);
            }
            Action::CreateLine { item } => {
                let me = item.id.clone();
                let from_id = match &item.kind {
                    Kind::Line(l) => l.from.as_ref().map(|f| f.id.clone()),
                    _ => None,
                };
                let mut snap = if shift { None } else { self.snap_port(wx, wy, &me) };
                // Not back onto the item it starts from.
                if snap.as_ref().is_some_and(|(k, _)| Some(&k.id) == from_id.as_ref()) {
                    snap = None;
                }
                let Action::CreateLine { item } = &mut self.action else { return };
                if let Kind::Line(l) = &mut item.kind {
                    let (mut px, mut py) = (wx, wy);
                    if shift {
                        (px, py) = snap45(l.x1, l.y1, wx, wy);
                    }
                    if let Some((_, p)) = &snap {
                        (px, py) = *p;
                    }
                    l.x2 = px;
                    l.y2 = py;
                    l.to = snap.as_ref().map(|(k, _)| k.clone());
                }
                let it = item.clone();
                self.show_live(ui, &it);
                let hot = snap.map(|(k, _)| k);
                let target = hot.as_ref().map(|h| h.id.clone()).or_else(|| {
                    self.doc.top_at(wx, wy, 6.0 / z).filter(|i| linkable(i) && Some(&i.id) != from_id.as_ref()).map(|i| i.id.clone())
                });
                self.set_ports(ui, target.as_deref(), hot.as_ref());
            }
            Action::Laser => {
                self.laser.push_back((wx, wy, Instant::now(), false));
                self.update_laser(ui);
            }
        }
    }

    fn up(&mut self, ui: &AppWindow, sx: f32, sy: f32, _wx: f32, _wy: f32, _mods: i32) {
        let action = std::mem::replace(&mut self.action, Action::None);
        let s = self.st(ui);
        match action {
            Action::None => {}
            Action::Pan { .. } => {
                s.set_cursor(self.cursor(sx, sy).into());
            }
            Action::Draw { world, hl, pr, .. } => {
                let (color, size) = if hl { (self.opts.hl_color.clone(), self.opts.hl_size) } else { (self.opts.pen_color.clone(), self.opts.pen_size) };
                let pts: Vec<Pt> = world.into_iter().map(|p| Pt { x: (p.x * 100.0).round() / 100.0, y: (p.y * 100.0).round() / 100.0, p: if pr { (p.p * 100.0).round() / 100.0 } else { 0.5 } }).collect();
                let mut st = Stroke { pts: Pts(Arc::new(pts)), color, size, hl, pr, bb: Rect::default() };
                st.refresh();
                let kind = if self.opts.ink_shape && !hl { crate::board::recognize::recognize(&st).unwrap_or(Kind::Stroke(st)) } else { Kind::Stroke(st) };
                self.doc.checkpoint();
                self.doc.add_items(vec![Item::new(kind)], false);
                self.refresh(ui);
            }
            Action::Erase { .. } => {}
            Action::Lasso { poly } => {
                s.set_lasso("".into());
                if poly.len() > 2 {
                    let ids = self.doc.ids_in_poly(&poly);
                    let any = !ids.is_empty();
                    self.doc.set_selection(ids);
                    if any {
                        self.set_tool(ui, "select");
                    }
                }
                self.sync_sel(ui);
            }
            Action::Marquee { x0, y0, x1, y1, add } => {
                s.set_marquee_on(false);
                let r = Rect::from_points(x0, y0, x1, y1);
                if r.w * self.view.z > 3.0 || r.h * self.view.z > 3.0 {
                    let mut ids = self.doc.ids_in_rect(r);
                    if add {
                        ids.extend(self.doc.sel.iter().cloned());
                    }
                    self.doc.set_selection(ids);
                }
                self.sync_sel(ui);
            }
            Action::Move { cp, dx, dy, .. } => {
                if cp {
                    let sel = self.doc.sel.clone();
                    for i in self.doc.board.items.iter_mut().filter(|i| sel.contains(&i.id) && !i.locked) {
                        move_item(i, dx, dy);
                    }
                    // A line moved without what it's fastened to comes loose.
                    links::detach(&mut self.doc.board.items, &sel);
                    self.doc.changed();
                    self.drop_lift();
                    self.refresh(ui);
                } else {
                    self.sync_sel(ui);
                }
            }
            Action::Resize { k, bb, orig, cp, nb, .. } => {
                if cp {
                    for fresh in resized(&orig, bb, nb, k) {
                        let Some(i) = self.doc.board.items.iter().position(|x| x.id == fresh.id) else { continue };
                        self.doc.board.items[i] = fresh;
                    }
                    self.doc.changed();
                    self.drop_lift();
                    if self.editing.is_some() {
                        // The text typed so far sets a text box's height.
                        let t = s.get_edit_text().to_string();
                        self.edit_changed(ui, &t);
                    }
                    self.refresh(ui);
                }
            }
            Action::Endpoint { cp, .. } => {
                self.set_ports(ui, None, None);
                if cp {
                    self.drop_lift();
                    self.refresh(ui);
                }
            }
            Action::CreateShape { mut item, .. } => {
                if let Kind::Shape(sh) = &mut item.kind
                    && sh.w * self.view.z < 6.0
                    && sh.h * self.view.z < 6.0
                {
                    sh.w = 180.0;
                    sh.h = if matches!(sh.shape.as_str(), "ellipse" | "star" | "hexagon") { 180.0 } else { 120.0 };
                    sh.x -= sh.w / 2.0;
                    sh.y -= sh.h / 2.0;
                }
                self.doc.checkpoint();
                self.doc.add_items(vec![item], true);
                self.set_tool(ui, "select");
                self.refresh(ui);
            }
            Action::CreateLine { mut item } => {
                self.set_ports(ui, None, None);
                if let Kind::Line(l) = &mut item.kind
                    && l.to.is_none()
                    && (l.x2 - l.x1).hypot(l.y2 - l.y1) * self.view.z < 6.0
                {
                    // A click: a line of a set length, out the way of the side it starts on.
                    let (ox, oy) = l.from.as_ref().map(|f| links::outward(&f.side)).filter(|_| l.from.as_ref().is_some_and(|f| f.side.len() == 1 && "nesw".contains(f.side.as_str()))).unwrap_or((1.0, 0.0));
                    l.x2 = l.x1 + 200.0 * ox;
                    l.y2 = l.y1 + 200.0 * oy;
                }
                self.doc.checkpoint();
                self.doc.add_items(vec![item], true);
                self.set_tool(ui, "select");
                self.refresh(ui);
            }
            Action::Laser => {
                self.laser.push_back((0.0, 0.0, Instant::now(), true));
            }
        }
        self.save_due |= self.doc.dirty;
    }

    /// Fades the laser's trail; true while there's some left.
    pub fn update_laser(&mut self, ui: &AppWindow) -> bool {
        let now = Instant::now();
        while self.laser.front().is_some_and(|p| now.duration_since(p.2).as_millis() > 700) {
            self.laser.pop_front();
        }
        let mut glow = String::new();
        let mut line = String::new();
        use std::fmt::Write;
        let mut start = true;
        for p in &self.laser {
            if p.3 {
                start = true;
                if p.0 == 0.0 && p.1 == 0.0 {
                    continue;
                }
            }
            let (x, y) = self.view.to_screen(p.0, p.1);
            let c = if start { 'M' } else { 'L' };
            let _ = write!(line, "{c}{x:.1} {y:.1} ");
            let _ = write!(glow, "{c}{x:.1} {y:.1} ");
            start = false;
        }
        let s = self.st(ui);
        s.set_laser(line.clone().into());
        s.set_laser_glow(glow.into());
        !self.laser.is_empty()
    }

    fn double_click(&mut self, ui: &AppWindow, wx: f32, wy: f32) {
        let hit = self.doc.top_at(wx, wy, 6.0 / self.view.z).cloned();
        match hit {
            None => self.new_sticky(ui, wx, wy),
            Some(it) if it.locked => {}
            Some(it) => match &it.kind {
                Kind::Chart(_) => super::later(move |u| u.open_chart_editor(Some(it.id.clone()))),
                Kind::Table(t) => {
                    let cell = table_cell_at(t, wx, wy);
                    self.start_edit(ui, &it.id, Some(cell), false);
                }
                _ if it.editable() => self.start_edit(ui, &it.id, None, false),
                _ => {}
            },
        }
    }

    pub fn new_sticky(&mut self, ui: &AppWindow, wx: f32, wy: f32) {
        self.doc.checkpoint();
        let s = 220.0;
        let it = Item::new(Kind::Sticky(Sticky { x: wx - s / 2.0, y: wy - s / 2.0, w: s, h: s, color: self.opts.sticky_color.clone(), text: String::new(), font_size: 24.0, author: None }));
        let id = it.id.clone();
        self.doc.add_items(vec![it], true);
        self.start_edit(ui, &id, None, true);
    }

    // ------------------------------------------------------------ typing in items

    pub fn start_edit(&mut self, ui: &AppWindow, id: &str, cell: Option<(usize, usize)>, is_new: bool) {
        if self.editing.is_some() {
            self.commit_edit(ui);
        }
        let Some(it) = self.doc.get(id) else { return };
        let val = match (&it.kind, cell) {
            (Kind::Table(t), Some((r, c))) => t.cell(r, c).to_string(),
            (Kind::Frame(f), _) => f.title.clone(),
            (Kind::Shape(s), _) => s.text.clone(),
            (Kind::Sticky(s), _) => s.text.clone(),
            (Kind::Text(s), _) => s.text.clone(),
            _ => return,
        };
        if !is_new {
            self.doc.checkpoint();
        }
        self.editing = Some(Edit { id: id.to_string(), cell, is_new, before: val.clone(), typed: false });
        let s = self.st(ui);
        s.set_edit_text(val.into());
        s.set_edit_on(true);
        s.set_edit_focus(s.get_edit_focus() + 1);
        self.sync_edit(ui);
        self.sync_sel(ui);
        // The item's own text isn't drawn while it's typed in.
        self.request();
    }

    fn sync_edit(&self, ui: &AppWindow) {
        let Some(e) = &self.editing else { return };
        // While its box is resized, the text box follows the new size.
        let during: Option<Item> = match &self.action {
            Action::Resize { k, bb, orig, nb, cp: true, .. } => {
                let mine: Vec<Item> = orig.iter().filter(|i| i.id == e.id).cloned().collect();
                resized(&mine, *bb, *nb, k).pop()
            }
            _ => None,
        };
        let Some(it) = during.as_ref().or_else(|| self.doc.get(&e.id)) else { return };
        let s = self.st(ui);
        let z = self.view.z;
        let text = s.get_edit_text();
        let (r, fs, bold, center, middle, color, pad) = match &it.kind {
            Kind::Table(t) => {
                let c = e.cell.unwrap_or((0, 0));
                let head = c.0 == 0 && t.header;
                (table_cell_rect(t, c.0, c.1), t.font_size, head, true, true, if head { "#ffffff".to_string() } else { "#1f1f1f".to_string() }, 6.0)
            }
            Kind::Frame(f) => (Rect::new(f.x + 6.0, f.y + 4.0, f.w - 12.0, 40.0), f.font_size, true, false, false, if self.dark_board() { "#dde1e6".into() } else { "#343a40".into() }, 8.0),
            Kind::Sticky(k) => (Rect::new(k.x, k.y, k.w, k.h), k.font_size, false, true, true, "#1f1f1f".into(), 14.0),
            Kind::Shape(k) => (Rect::new(k.x, k.y, k.w, k.h), k.font_size, k.bold, true, true, if render::parse_color(&k.fill).is_some() { k.text_color.clone() } else { hex_of(ink_color_skia(&k.text_color, self.dark_board())) }, k.w.min(k.h) * 0.12),
            Kind::Text(k) => (Rect::new(k.x, k.y, k.w, k.h), k.font_size, k.bold, k.align.as_deref() == Some("center"), false, hex_of(ink_color_skia(&k.color, self.dark_board())), 8.0),
            _ => return,
        };
        let (x, y) = self.to_screen(r.x, r.y);
        s.set_edit_x(x.into());
        s.set_edit_y(y.into());
        s.set_edit_w((r.w * z).max(40.0).into());
        s.set_edit_h((r.h * z).max(24.0).into());
        s.set_edit_font((fs * z).into());
        s.set_edit_bold(bold);
        s.set_edit_center(center);
        s.set_edit_right(!center && is_rtl(&text));
        s.set_edit_middle(middle);
        s.set_edit_pad((pad * z).into());
        s.set_edit_color(to_slint(&color));
        s.set_edit_bg(slint::Brush::SolidColor(slint::Color::from_argb_u8(0, 0, 0, 0)));
    }

    pub fn edit_changed(&mut self, ui: &AppWindow, text: &str) {
        let Some(e) = &mut self.editing else { return };
        e.typed = true;
        let id = e.id.clone();
        if let Some(it) = self.doc.get_mut(&id)
            && let Kind::Text(t) = &mut it.kind
        {
            t.h = measure_height(if text.is_empty() { " " } else { text }, t.w, t.font_size, t.bold);
        }
        self.sync_edit(ui);
    }

    pub fn commit_edit(&mut self, ui: &AppWindow) {
        let Some(e) = self.editing.take() else { return };
        let s = self.st(ui);
        let v = s.get_edit_text().to_string();
        s.set_edit_on(false);
        let mut remove = false;
        if let Some(it) = self.doc.get_mut(&e.id) {
            match &mut it.kind {
                Kind::Table(t) => {
                    let (r, c) = e.cell.unwrap_or((0, 0));
                    t.set_cell(r, c, v.clone());
                }
                Kind::Frame(f) => f.title = v.clone(),
                Kind::Shape(k) => k.text = v.clone(),
                Kind::Sticky(k) => k.text = v.clone(),
                Kind::Text(k) => {
                    k.text = v.clone();
                    if v.trim().is_empty() {
                        remove = true;
                    } else {
                        k.h = measure_height(&v, k.w, k.font_size, k.bold);
                    }
                }
                _ => {}
            }
        }
        if remove {
            self.doc.board.items.retain(|i| i.id != e.id);
            self.doc.sel.remove(&e.id);
        }
        // (A text box left empty was never there.)
        let nothing = if e.is_new { remove } else { v == e.before && !remove };
        if nothing {
            self.doc.forget_checkpoint();
        }
        if !nothing || remove {
            self.doc.changed();
            self.doc.recheck();
            self.save_due = true;
        }
        self.refresh(ui);
    }

    /// Tab in a table: the next cell (or the one before).
    pub fn edit_next_cell(&mut self, ui: &AppWindow, dir: i32) {
        let Some(e) = &self.editing else { return };
        let (id, cell) = (e.id.clone(), e.cell);
        let Some((mut r, mut c)) = cell else {
            self.commit_edit(ui);
            return;
        };
        let (rows, cols) = match self.doc.get(&id).map(|i| &i.kind) {
            Some(Kind::Table(t)) => (t.rows.max(1), t.cols.max(1)),
            _ => return,
        };
        self.commit_edit(ui);
        if dir > 0 {
            c += 1;
            if c >= cols {
                c = 0;
                r = (r + 1) % rows;
            }
        } else if c == 0 {
            c = cols - 1;
            r = (r + rows - 1) % rows;
        } else {
            c -= 1;
        }
        self.start_edit(ui, &id, Some((r, c)), false);
    }

    // ------------------------------------------------------------ tools and commands

    pub fn set_tool(&mut self, ui: &AppWindow, t: &str) {
        self.opts.tool = t.to_string();
        let s = self.st(ui);
        s.set_tool(t.into());
        s.set_cursor(self.cursor(-100.0, -100.0).into());
        if t != "laser" {
            self.laser.clear();
            s.set_laser("".into());
        }
    }

    /// A key on the board; true if it did something.
    pub fn key(&mut self, ui: &AppWindow, text: &str, mods: i32) -> bool {
        let ctrl = mods & 1 != 0;
        let shift = mods & 2 != 0;
        let k = text.to_lowercase();
        if text == "space-up" {
            self.space = false;
            self.st(ui).set_cursor(self.cursor(-100.0, -100.0).into());
            return true;
        }
        if ctrl {
            match k.as_str() {
                "z" if !shift => self.undo(ui),
                "z" | "y" => self.redo(ui),
                "a" => {
                    self.set_tool(ui, "select");
                    self.doc.select_all();
                    self.sync_sel(ui);
                }
                "d" => {
                    self.doc.duplicate(30.0);
                    self.refresh(ui);
                }
                "g" => {
                    self.doc.group(!shift);
                    self.sync_sel(ui);
                }
                "c" => self.copy(ui, false),
                "x" => self.copy(ui, true),
                "v" => self.paste(None),
                "=" | "+" => self.zoom_at(ui, self.w / 2.0, self.h / 2.0, self.view.z * 1.2),
                "-" => self.zoom_at(ui, self.w / 2.0, self.h / 2.0, self.view.z / 1.2),
                "0" => self.fit(ui),
                "1" => self.zoom_at(ui, self.w / 2.0, self.h / 2.0, 1.0),
                _ => return false,
            }
            self.save_due |= self.doc.dirty;
            return true;
        }
        match text {
            "\u{7f}" | "\u{8}" => {
                if self.doc.delete_selected() {
                    self.refresh(ui);
                }
            }
            "\u{1b}" => {
                self.doc.sel.clear();
                let s = self.st(ui);
                s.set_fly("".into());
                s.set_ctx_on(false);
                s.set_bar_pop("".into());
                if self.opts.tool != "select" {
                    self.set_tool(ui, "select");
                }
                self.sync_sel(ui);
            }
            " " => {
                if !self.space {
                    self.space = true;
                    self.st(ui).set_cursor("grab".into());
                }
            }
            "\n" => {
                let sel = self.doc.selected();
                if sel.len() == 1 && sel[0].editable() && !sel[0].locked {
                    let id = sel[0].id.clone();
                    self.start_edit(ui, &id, None, false);
                }
            }
            "\u{F700}" | "\u{F701}" | "\u{F702}" | "\u{F703}" => {
                if self.doc.sel.is_empty() {
                    return false;
                }
                let d = if shift { 10.0 } else { 1.0 };
                let (dx, dy) = match text {
                    "\u{F702}" => (-d, 0.0),
                    "\u{F703}" => (d, 0.0),
                    "\u{F700}" => (0.0, -d),
                    _ => (0.0, d),
                };
                self.doc.nudge(dx, dy);
                self.refresh(ui);
            }
            "]" => {
                self.doc.reorder(true);
                self.refresh(ui);
            }
            "[" => {
                self.doc.reorder(false);
                self.refresh(ui);
            }
            _ => {
                let tool = match k.as_str() {
                    "v" => "select",
                    "h" => "pan",
                    "p" => "pen",
                    "i" => "highlighter",
                    "e" => "eraser",
                    "l" => "lasso",
                    "r" => "shape",
                    "a" => "line",
                    "n" => "sticky",
                    "t" => "text",
                    "k" => "laser",
                    _ => return false,
                };
                self.set_tool(ui, tool);
            }
        }
        self.save_due |= self.doc.dirty;
        true
    }

    /// Nothing was typed in the item that's open for typing.
    pub fn untouched(&self, ui: &AppWindow) -> bool {
        self.editing.as_ref().is_some_and(|e| !e.typed || self.st(ui).get_edit_text() == e.before.as_str())
    }

    pub fn undo(&mut self, ui: &AppWindow) {
        // (Not in the middle of a stroke or a move.)
        if !matches!(self.action, Action::None) {
            return;
        }
        if let Some(e) = &self.editing {
            let (id, is_new) = (e.id.clone(), e.is_new);
            self.commit_edit(ui);
            if is_new && self.doc.get(&id).is_none() {
                // An empty text box: it went, and that was the step.
                return;
            }
        }
        if self.doc.undo() {
            self.save_due = true;
        }
        self.refresh(ui);
    }

    pub fn redo(&mut self, ui: &AppWindow) {
        if !matches!(self.action, Action::None) {
            return;
        }
        if self.doc.redo() {
            self.save_due = true;
        }
        self.refresh(ui);
    }

    // ------------------------------------------------------------ clipboard

    pub fn copy(&mut self, ui: &AppWindow, cut: bool) {
        let Some(p) = self.doc.payload() else { return };
        if let Ok(json) = serde_json::to_string(&p) {
            crate::board::clip::put(&json, &words(&p.items));
        }
        self.clip = Some(p);
        if cut && self.doc.delete_selected() {
            self.save_due = true;
            self.refresh(ui);
        }
    }

    /// Pastes at `at`, or the pointer: items of a board, pictures, or text as
    /// a text item. The clipboard is read off the UI thread (a big picture
    /// takes a while).
    pub fn paste(&mut self, at: Option<(f32, f32)>) {
        let at = at.or(self.pointer_world);
        super::spawn(crate::board::clip::read, move |u, found| {
            if let Some(e) = u.ed.as_mut() {
                e.put(&u.win, found, at);
            }
        });
    }

    fn put(&mut self, ui: &AppWindow, found: crate::board::clip::Found, at: Option<(f32, f32)>) {
        // InkForge's and DWS Whiteboard's items come as text.
        let ours = found.items.as_deref().or_else(|| found.text.strip_prefix(CLIP_PREFIX)).or_else(|| found.text.strip_prefix(OLD_CLIP_PREFIX));
        if let Some(j) = ours {
            if let Ok(mut p) = serde_json::from_str::<Payload>(j) {
                for i in &mut p.items {
                    i.refresh();
                }
                self.doc.paste(p, at);
                self.save_due = true;
                self.refresh(ui);
            }
            return;
        }
        if let Some((w, h, bytes)) = found.image {
            super::images::insert_rgba(w, h, bytes, at);
            return;
        }
        if !found.files.is_empty() {
            super::images::insert_files(found.files, at);
            return;
        }
        let text = found.text;
        if !text.trim().is_empty() {
            self.doc.checkpoint();
            let (cx, cy) = at.unwrap_or_else(|| self.center());
            let w = 400.0;
            let it = Item::new(Kind::Text(Text { x: cx - w / 2.0, y: cy, w, h: measure_height(&text, w, 20.0, false), text, font_size: 20.0, color: "#1f1f1f".into(), bold: false, align: None, bg: None }));
            self.doc.add_items(vec![it], true);
            self.save_due = true;
            self.refresh(ui);
            return;
        }
        if let Some(p) = self.clip.clone() {
            self.doc.paste(p, at);
            self.save_due = true;
            self.refresh(ui);
        }
    }

    /// The selection's colors and sizes from the bar.
    pub fn sel_set(&mut self, ui: &AppWindow, what: &str, v: &str) {
        let num: f32 = v.parse().unwrap_or(0.0);
        let mut changed_text = false;
        self.doc.apply(|i| match (&mut i.kind, what) {
            (Kind::Stroke(k), "sel-color") => k.color = v.into(),
            (Kind::Stroke(k), "sel-size") => k.size = num,
            (Kind::Line(k), "sel-color") => k.stroke = v.into(),
            (Kind::Line(k), "sel-size") => k.sw = num,
            (Kind::Line(k), "sel-arrow-start") => k.arrow_start = !k.arrow_start,
            (Kind::Line(k), "sel-arrow-end") => k.arrow_end = !k.arrow_end,
            (Kind::Line(k), "sel-dash") => k.dash = !k.dash,
            (Kind::Shape(k), "sel-color") => k.stroke = v.into(),
            (Kind::Shape(k), "sel-fill") => k.fill = v.into(),
            (Kind::Shape(k), "sel-size") => k.sw = num,
            (Kind::Shape(k), "sel-shape") => k.shape = v.into(),
            (Kind::Shape(k), "sel-bold") => k.bold = !k.bold,
            (Kind::Shape(k), "sel-dash") => k.dash = !k.dash,
            (Kind::Shape(k), "sel-font") => k.font_size = step_font(k.font_size, v),
            (Kind::Sticky(k), "sel-color") => k.color = v.into(),
            (Kind::Sticky(k), "sel-font") => k.font_size = step_font(k.font_size, v),
            (Kind::Text(k), "sel-color") => k.color = v.into(),
            (Kind::Text(k), "sel-bold") => {
                k.bold = !k.bold;
                changed_text = true;
            }
            (Kind::Text(k), "sel-center") => k.align = if k.align.as_deref() == Some("center") { None } else { Some("center".into()) },
            (Kind::Text(k), "sel-font") => {
                k.font_size = step_font(k.font_size, v);
                changed_text = true;
            }
            (Kind::Table(k), "sel-color") => k.header_color = v.into(),
            (Kind::Table(k), "sel-font") => k.font_size = step_font(k.font_size, v),
            (Kind::Frame(k), "sel-color") => {
                k.stroke = v.into();
                let c = render::parse_color(v).map(|c| c.to_color_u8());
                if let Some(c) = c {
                    k.fill = format!("rgba({},{},{},.06)", c.red(), c.green(), c.blue());
                }
            }
            _ => {}
        });
        if changed_text {
            for i in self.doc.board.items.iter_mut().filter(|i| self.doc.sel.contains(&i.id)) {
                if let Kind::Text(t) = &mut i.kind {
                    t.h = measure_height(&t.text, t.w, t.font_size, t.bold);
                }
            }
        }
        self.save_due = true;
        self.refresh(ui);
    }

    pub fn table_op(&mut self, ui: &AppWindow, op: &str) {
        self.doc.apply(|i| {
            let Kind::Table(t) = &mut i.kind else { return };
            let (rh, cw) = (t.h / t.rows.max(1) as f32, t.w / t.cols.max(1) as f32);
            match op {
                "add-row" if t.rows < 60 => {
                    t.rows += 1;
                    t.cells.push(vec![String::new(); t.cols]);
                    t.h += rh;
                }
                "del-row" if t.rows > 1 => {
                    t.rows -= 1;
                    t.cells.truncate(t.rows);
                    t.h -= rh;
                }
                "add-col" if t.cols < 30 => {
                    t.cols += 1;
                    for r in &mut t.cells {
                        r.push(String::new());
                    }
                    t.w += cw;
                    if t.is_rtl() {
                        t.x -= cw;
                    }
                }
                "del-col" if t.cols > 1 => {
                    t.cols -= 1;
                    for r in &mut t.cells {
                        r.truncate(t.cols);
                    }
                    t.w -= cw;
                    if t.is_rtl() {
                        t.x += cw;
                    }
                }
                _ => {}
            }
        });
        self.save_due = true;
        self.refresh(ui);
    }

    pub fn add_centered(&mut self, ui: &AppWindow, mut items: Vec<Item>, at: Option<(f32, f32)>) {
        let Some(bb) = crate::board::geom::union_bb(&items) else { return };
        let (cx, cy) = at.unwrap_or_else(|| {
            let c = self.center();
            self.doc.free_spot(c.0, c.1, bb.w, bb.h, self.rtl)
        });
        for i in &mut items {
            move_item(i, cx - bb.cx(), cy - bb.cy());
        }
        self.doc.checkpoint();
        self.doc.add_items(items, true);
        self.set_tool(ui, "select");
        self.save_due = true;
        self.refresh(ui);
    }

    /// Makes sure the items' box is on screen (after a template, say).
    pub fn show_rect(&mut self, ui: &AppWindow, bb: Rect) {
        let (a, b) = (self.to_screen(bb.x, bb.y), self.to_screen(bb.right(), bb.bottom()));
        if a.0 >= 0.0 && a.1 >= 0.0 && b.0 <= self.w && b.1 <= self.h {
            return;
        }
        let pad = 80.0;
        let z = clamp(((self.w - pad * 2.0) / bb.w.max(1.0)).min((self.h - pad * 2.0) / bb.h.max(1.0)).min(self.view.z), MIN_Z, MAX_Z);
        self.view = View { z, x: self.w / 2.0 - bb.cx() * z, y: self.h / 2.0 - bb.cy() * z };
        self.view_changed(ui);
    }

    pub fn stats(&self) -> String {
        crate::trf!("Items: {}", self.doc.board.items.len())
    }

    pub fn bbox_of_selection(&self) -> Option<Rect> {
        self.doc.selection_bb()
    }

}

fn step_font(v: f32, dir: &str) -> f32 {
    let steps = [9.0, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0, 36.0, 44.0, 56.0, 72.0, 96.0, 128.0];
    if dir == "+" {
        steps.iter().copied().find(|s| *s > v + 0.1).unwrap_or(v)
    } else {
        steps.iter().rev().copied().find(|s| *s < v - 0.1).unwrap_or(v)
    }
}

fn ink_color_skia(c: &str, dark: bool) -> tiny_skia::Color {
    let k = ink_color(c, dark);
    tiny_skia::Color::from_rgba8(k.red(), k.green(), k.blue(), k.alpha())
}

pub fn hex_of(c: tiny_skia::Color) -> String {
    let u = c.to_color_u8();
    format!("#{:02x}{:02x}{:02x}", u.red(), u.green(), u.blue())
}

/// The words in some items, for pasting in other programs.
fn words(items: &[Item]) -> String {
    let mut out: Vec<String> = Vec::new();
    for i in items {
        match &i.kind {
            Kind::Text(t) => out.push(t.text.clone()),
            Kind::Sticky(s) => out.push(s.text.clone()),
            Kind::Shape(s) => out.push(s.text.clone()),
            Kind::Frame(f) => out.push(f.title.clone()),
            Kind::Table(t) => out.extend(t.cells.iter().map(|r| r.join("\t"))),
            _ => {}
        }
    }
    out.retain(|t| !t.trim().is_empty());
    out.join("\r\n")
}
