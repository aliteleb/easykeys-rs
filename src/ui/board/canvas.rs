//! The board's picture, drawn on a worker thread. The UI asks for a picture of
//! the view (plus a margin); only the newest request is drawn. Until it
//! arrives, the last picture is moved and scaled to where the view is now.

use crate::board::model::{Item, View};
use crate::board::render::{self, Ctx};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use tiny_skia::{Pixmap, Transform};

/// Extra board drawn around the window (logical pixels), so a pan shows it at once.
pub const MARGIN: f32 = 160.0;

#[derive(Clone)]
pub struct Request {
    pub seq: u64,
    pub items: Arc<Vec<Item>>,
    pub assets: Arc<HashMap<String, Arc<str>>>,
    /// Items left out (being moved, or drawn apart).
    pub skip: Arc<HashSet<String>>,
    pub editing: Option<(String, Option<(usize, usize)>)>,
    pub view: View,
    pub w: f32,
    pub h: f32,
    pub dpr: f32,
    pub bg: String,
    pub bg_color: String,
    pub dark: bool,
}

pub struct Done {
    pub seq: u64,
    pub view: View,
    pub buf: SharedPixelBuffer<Rgba8Pixel>,
    pub ms: f32,
}

pub struct Canvas {
    tx: Sender<Request>,
    pub seq: u64,
}

impl Canvas {
    /// `done` runs on the worker; it hands the picture to the UI.
    pub fn new(done: impl Fn(Done) + Send + 'static) -> Self {
        let (tx, rx) = channel::<Request>();
        std::thread::Builder::new().name("board-render".into()).spawn(move || worker(rx, done)).ok();
        Canvas { tx, seq: 0 }
    }

    pub fn request(&mut self, mut r: Request) -> u64 {
        self.seq += 1;
        r.seq = self.seq;
        let _ = self.tx.send(r);
        self.seq
    }
}

/// A pixel rectangle of the picture.
#[derive(Clone, Copy, Debug)]
struct Area {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Area {
    fn clip(self, pw: i32, ph: i32) -> Option<Area> {
        let (x1, y1) = (self.x.max(0), self.y.max(0));
        let (x2, y2) = ((self.x + self.w).min(pw), (self.y + self.h).min(ph));
        (x2 > x1 && y2 > y1).then_some(Area { x: x1, y: y1, w: x2 - x1, h: y2 - y1 })
    }
    fn size(&self) -> i64 {
        self.w as i64 * self.h as i64
    }
    fn union(&self, o: &Area) -> Area {
        let (x1, y1) = (self.x.min(o.x), self.y.min(o.y));
        let (x2, y2) = ((self.x + self.w).max(o.x + o.w), (self.y + self.h).max(o.y + o.h));
        Area { x: x1, y: y1, w: x2 - x1, h: y2 - y1 }
    }
    fn touches(&self, o: &Area) -> bool {
        self.x <= o.x + o.w && o.x <= self.x + self.w && self.y <= o.y + o.h && o.y <= self.y + self.h
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// Threads that draw parts of a picture at the same time. They stay, so
/// each keeps its text caches warm.
struct Pool {
    txs: Vec<Sender<Job>>,
}

impl Pool {
    fn new() -> Self {
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).saturating_sub(1).clamp(2, 8);
        let txs = (0..n)
            .map(|i| {
                let (tx, rx) = channel::<Job>();
                let _ = std::thread::Builder::new().name(format!("board-draw-{i}")).spawn(move || {
                    while let Ok(j) = rx.recv() {
                        j();
                    }
                });
                tx
            })
            .collect();
        Pool { txs }
    }
}

/// What the last picture was drawn from, to draw only what changed.
struct Last {
    pm: Pixmap,
    r: Request,
}

fn worker(rx: Receiver<Request>, done: impl Fn(Done)) {
    let pool = Pool::new();
    let mut last: Option<Last> = None;
    while let Ok(mut r) = rx.recv() {
        // Only the newest.
        while let Ok(n) = rx.try_recv() {
            r = n;
        }
        let t = std::time::Instant::now();
        // Whole pixels, so a moved picture lines up with the old one.
        r.view.x = (r.view.x * r.dpr).round() / r.dpr;
        r.view.y = (r.view.y * r.dpr).round() / r.dpr;
        let (pw, ph) = (((r.w + 2.0 * MARGIN) * r.dpr).ceil().max(1.0) as u32, ((r.h + 2.0 * MARGIN) * r.dpr).ceil().max(1.0) as u32);
        let whole = Area { x: 0, y: 0, w: pw as i32, h: ph as i32 };
        let mut areas: Vec<Area> = Vec::new();
        let mut pm = match last.take() {
            Some(l) if l.pm.width() == pw && l.pm.height() == ph && same_look(&l.r, &r) => {
                let (dx, dy) = (((r.view.x - l.r.view.x) * r.dpr).round() as i32, ((r.view.y - l.r.view.y) * r.dpr).round() as i32);
                let mut pm = l.pm;
                match changed(&l.r, &r) {
                    Some(dirty) if dx.abs() < pw as i32 && dy.abs() < ph as i32 => {
                        shift(&mut pm, dx, dy);
                        // What came into view…
                        if dx > 0 {
                            areas.push(Area { x: 0, y: 0, w: dx, h: ph as i32 });
                        } else if dx < 0 {
                            areas.push(Area { x: pw as i32 + dx, y: 0, w: -dx, h: ph as i32 });
                        }
                        if dy > 0 {
                            areas.push(Area { x: 0, y: 0, w: pw as i32, h: dy });
                        } else if dy < 0 {
                            areas.push(Area { x: 0, y: ph as i32 + dy, w: pw as i32, h: -dy });
                        }
                        // …and where items changed.
                        let k = r.dpr * r.view.z;
                        for d in dirty {
                            let x = ((d.x * r.view.z + r.view.x + MARGIN) * r.dpr).floor() as i32 - 3;
                            let y = ((d.y * r.view.z + r.view.y + MARGIN) * r.dpr).floor() as i32 - 3;
                            if let Some(a) = (Area { x, y, w: (d.w * k).ceil() as i32 + 7, h: (d.h * k).ceil() as i32 + 7 }).clip(pw as i32, ph as i32) {
                                areas.push(a);
                            }
                        }
                    }
                    _ => areas.push(whole),
                }
                pm
            }
            Some(l) if l.pm.width() == pw && l.pm.height() == ph => {
                areas.push(whole);
                l.pm
            }
            _ => match Pixmap::new(pw, ph) {
                Some(p) => {
                    areas.push(whole);
                    p
                }
                None => continue,
            },
        };
        let areas = merge(areas, whole);
        if !areas.is_empty() {
            draw_areas(&pool, &mut pm, &r, &areas);
        }
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pw, ph);
        buf.make_mut_bytes().copy_from_slice(pm.data());
        let view = r.view;
        let seq = r.seq;
        last = Some(Last { pm, r });
        done(Done { seq, view, buf, ms: t.elapsed().as_secs_f32() * 1000.0 });
    }
}

/// Everything but the view's place and the items is the same.
fn same_look(a: &Request, b: &Request) -> bool {
    a.view.z == b.view.z && a.dpr == b.dpr && a.bg == b.bg && a.bg_color == b.bg_color && a.dark == b.dark && a.w == b.w && a.h == b.h
}

/// The board areas that look different between two requests; None when
/// everything has to be drawn again (items changed order).
fn changed(a: &Request, b: &Request) -> Option<Vec<crate::board::geom::Rect>> {
    use crate::board::geom::paint_bbox;
    if Arc::ptr_eq(&a.items, &b.items) && a.skip == b.skip && a.editing == b.editing {
        return Some(Vec::new());
    }
    let old: HashMap<&str, (usize, &Item)> = a.items.iter().enumerate().map(|(i, it)| (it.id.as_str(), (i, it))).collect();
    let mut dirty = Vec::new();
    let mut seen = HashSet::with_capacity(b.items.len());
    let mut last_index = 0usize;
    let edit_of = |r: &Request, id: &str| r.editing.as_ref().filter(|e| e.0 == id).map(|e| e.1);
    for it in b.items.iter() {
        seen.insert(it.id.as_str());
        match old.get(it.id.as_str()) {
            None => dirty.push(paint_bbox(it)),
            Some((i, o)) => {
                if *i < last_index {
                    return None;
                }
                last_index = *i;
                if *o != it || a.skip.contains(&it.id) != b.skip.contains(&it.id) || edit_of(a, &it.id) != edit_of(b, &it.id) {
                    dirty.push(paint_bbox(o));
                    dirty.push(paint_bbox(it));
                }
            }
        }
    }
    for it in a.items.iter() {
        if !seen.contains(it.id.as_str()) {
            dirty.push(paint_bbox(it));
        }
    }
    if dirty.len() > 400 {
        return None;
    }
    Some(dirty)
}

/// Joins touching areas; draws the lot when that's most of the picture.
fn merge(mut list: Vec<Area>, whole: Area) -> Vec<Area> {
    let mut joined = true;
    while joined && list.len() > 1 {
        joined = false;
        'outer: for i in 0..list.len() {
            for j in i + 1..list.len() {
                if list[i].touches(&list[j]) {
                    list[i] = list[i].union(&list[j]);
                    list.swap_remove(j);
                    joined = true;
                    break 'outer;
                }
            }
        }
    }
    let total: i64 = list.iter().map(Area::size).sum();
    if list.len() > 16 || total * 10 > whole.size() * 7 {
        return vec![whole];
    }
    list
}

/// Moves the pixels by (dx, dy); what comes in is drawn after.
fn shift(pm: &mut Pixmap, dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    let len = ((pw - dx.abs()) * 4) as usize;
    let rows: Box<dyn Iterator<Item = i32>> = if dy > 0 { Box::new((dy..ph).rev()) } else { Box::new(0..ph + dy) };
    for y in rows {
        let src = (((y - dy) * pw + (-dx).max(0)) * 4) as usize;
        let dst = ((y * pw + dx.max(0)) * 4) as usize;
        data.copy_within(src..src + len, dst);
    }
}

/// Draws the areas, each cut in bands for the pool's threads.
fn draw_areas(pool: &Pool, pm: &mut Pixmap, r: &Request, areas: &[Area]) {
    let n = pool.txs.len() as i32;
    let mut bands = Vec::new();
    for a in areas {
        // Small areas in one go; big ones in a band per thread.
        let parts = if a.size() < 120_000 { 1 } else { n.min(a.h / 16).max(1) };
        let bh = (a.h + parts - 1) / parts;
        let mut y = a.y;
        while y < a.y + a.h {
            let h = bh.min(a.y + a.h - y);
            bands.push(Area { x: a.x, y, w: a.w, h });
            y += h;
        }
    }
    let (tx, rx) = channel::<(Area, Option<Pixmap>)>();
    let count = bands.len();
    for (i, b) in bands.into_iter().enumerate() {
        let tx = tx.clone();
        let r = r.clone();
        let job: Job = Box::new(move || {
            let pm = Pixmap::new(b.w as u32, b.h as u32).map(|mut p| {
                draw_at(&mut p, &r, b.x, b.y);
                p
            });
            let _ = tx.send((b, pm));
        });
        let _ = pool.txs[i % pool.txs.len()].send(job);
    }
    drop(tx);
    let pw = pm.width() as usize;
    let data = pm.data_mut();
    for _ in 0..count {
        let Ok((b, Some(part))) = rx.recv() else { continue };
        let row = b.w as usize * 4;
        for y in 0..b.h as usize {
            let dst = ((b.y as usize + y) * pw + b.x as usize) * 4;
            data[dst..dst + row].copy_from_slice(&part.data()[y * row..(y + 1) * row]);
        }
    }
}

/// Draws the part of the view's picture that starts at pixel (px, py).
fn draw_at(pm: &mut Pixmap, r: &Request, px: i32, py: i32) {
    let (fx, fy) = (px as f32, py as f32);
    let (w, h) = (pm.width() as f32 / r.dpr, pm.height() as f32 / r.dpr);
    let origin = (-MARGIN + fx / r.dpr, -MARGIN + fy / r.dpr);
    render::draw_background(&mut pm.as_mut(), r.view, origin, w, h, r.dpr, &r.bg, &r.bg_color, r.dark);
    let k = r.dpr * r.view.z;
    let tf = Transform::from_row(k, 0.0, 0.0, k, (r.view.x + MARGIN) * r.dpr - fx, (r.view.y + MARGIN) * r.dpr - fy);
    let area = render::visible_area(View { x: r.view.x - origin.0, y: r.view.y - origin.1, z: r.view.z }, w, h).inflate(2.0 / r.view.z);
    let cx = Ctx { dark: r.dark, assets: &r.assets, editing: r.editing.as_ref().map(|e| e.0.as_str()), edit_cell: r.editing.as_ref().and_then(|e| e.1), scale: k };
    let mut pmm = pm.as_mut();
    for it in r.items.iter() {
        if r.skip.contains(&it.id) {
            continue;
        }
        if crate::board::geom::paint_bbox(it).intersects(&area) {
            render::draw_item(&mut pmm, tf, it, &cx);
        }
    }
}

/// Items drawn on their own picture (moved or drawn items): the picture and
/// its board-unit box. Drawn at `k` pixels a board unit (smaller if huge).
pub fn draw_apart(items: &[Item], assets: &HashMap<String, Arc<str>>, dark: bool, k: f32, editing: Option<&str>) -> Option<(SharedPixelBuffer<Rgba8Pixel>, crate::board::geom::Rect)> {
    let bb = crate::board::geom::union_bb(items.iter().map(|i| i))?;
    let pad_bb = items.iter().map(crate::board::geom::paint_bbox).fold(bb, |a, b| a.union(&b)).inflate(2.0);
    let mut k = k;
    // At most about 16 million pixels.
    let area = pad_bb.w * pad_bb.h * k * k;
    if area > 16.0e6 {
        k *= (16.0e6 / area).sqrt();
    }
    let (pw, ph) = ((pad_bb.w * k).ceil().max(1.0) as u32, (pad_bb.h * k).ceil().max(1.0) as u32);
    let mut pm = Pixmap::new(pw, ph)?;
    let tf = Transform::from_row(k, 0.0, 0.0, k, -pad_bb.x * k, -pad_bb.y * k);
    let cx = Ctx { dark, assets, editing, edit_cell: None, scale: k };
    let mut pmm = pm.as_mut();
    for it in items {
        render::draw_item(&mut pmm, tf, it, &cx);
    }
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pw, ph);
    buf.make_mut_bytes().copy_from_slice(pm.data());
    Some((buf, pad_bb))
}
