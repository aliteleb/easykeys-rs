//! A board and its items, in the same JSON as DWS Whiteboard's boards and
//! `.wboard` files (so both open here, and ours open there).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::sync::Arc;

use super::geom::Rect;

fn is_false(b: &bool) -> bool {
    !*b
}
fn yes() -> bool {
    true
}
fn dark_ink() -> String {
    "#1f1f1f".into()
}

/// A new id: time and randomness, like the original's (base 36).
pub fn uid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut x = t ^ (n.wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ (std::process::id() as u64).rotate_left(17);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 29;
    format!("{}{}", base36(t), &base36(x)[..6.min(base36(x).len())])
}

fn base36(mut n: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut s = Vec::new();
    while n > 0 {
        s.push(D[(n % 36) as usize]);
        n /= 36;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A point of a stroke; `p` is the pen's pressure (0.5 without a pen).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
    pub p: f32,
}

/// A stroke's points, shared between undo steps until one of them changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pts(pub Arc<Vec<Pt>>);

impl Serialize for Pts {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(self.0.len()))?;
        let r = |v: f32| (v * 100.0).round() / 100.0;
        for p in self.0.iter() {
            if (p.p - 0.5).abs() > 1e-4 {
                seq.serialize_element(&[r(p.x), r(p.y), r(p.p)])?;
            } else {
                seq.serialize_element(&[r(p.x), r(p.y)])?;
            }
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Pts {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw: Vec<Vec<f32>> = Vec::deserialize(d)?;
        Ok(Pts(Arc::new(
            raw.into_iter()
                .filter(|v| v.len() >= 2)
                .map(|v| Pt { x: v[0], y: v[1], p: v.get(2).copied().unwrap_or(0.5) })
                .collect(),
        )))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Stroke {
    pub pts: Pts,
    #[serde(default = "dark_ink")]
    pub color: String,
    #[serde(default = "four")]
    pub size: f32,
    /// Highlighter: see-through.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hl: bool,
    /// Drawn with a pen: its width follows the pressure.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pr: bool,
    /// Bounds of the points (without the width); kept up to date by `refresh`.
    #[serde(skip)]
    pub bb: Rect,
}
fn four() -> f32 {
    4.0
}
fn three() -> f32 {
    3.0
}

impl Stroke {
    pub fn refresh(&mut self) {
        self.bb = super::geom::points_bb(&self.pts.0);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Line {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    #[serde(default = "dark_ink")]
    pub stroke: String,
    #[serde(default = "three")]
    pub sw: f32,
    #[serde(default, rename = "arrowEnd")]
    pub arrow_end: bool,
    #[serde(default, rename = "arrowStart")]
    pub arrow_start: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dash: bool,
    /// What the start is fastened to (a side of an item, or another line's end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Link>,
    /// What the end is fastened to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Link>,
}

/// A line end fastened to `id`: side "n", "e", "s" or "w" of an item, or
/// end "a" (start) or "b" (end) of another line.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Link {
    pub id: String,
    pub side: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Shape {
    #[serde(default = "rect_name")]
    pub shape: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default = "transparent")]
    pub fill: String,
    #[serde(default = "dark_ink")]
    pub stroke: String,
    #[serde(default = "three")]
    pub sw: f32,
    #[serde(default)]
    pub text: String,
    #[serde(default = "eighteen", rename = "fontSize")]
    pub font_size: f32,
    #[serde(default = "dark_ink", rename = "textColor")]
    pub text_color: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dash: bool,
}
fn rect_name() -> String {
    "rect".into()
}
fn transparent() -> String {
    "transparent".into()
}
fn eighteen() -> f32 {
    18.0
}
fn twenty() -> f32 {
    20.0
}
fn twenty_four() -> f32 {
    24.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sticky {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default = "sticky_yellow")]
    pub color: String,
    #[serde(default)]
    pub text: String,
    #[serde(default = "twenty_four", rename = "fontSize")]
    pub font_size: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}
fn sticky_yellow() -> String {
    "#fff3a0".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Text {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub text: String,
    #[serde(default = "twenty", rename = "fontSize")]
    pub font_size: f32,
    #[serde(default = "dark_ink")]
    pub color: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    /// "center", or nothing (the text's own direction).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ImageItem {
    #[serde(default)]
    pub asset: String,
    /// Older files keep the picture here instead of in the board's assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub title: String,
    #[serde(default = "frame_fill")]
    pub fill: String,
    #[serde(default = "frame_stroke")]
    pub stroke: String,
    #[serde(default = "twenty", rename = "fontSize")]
    pub font_size: f32,
    #[serde(default, rename = "titleColor", skip_serializing_if = "Option::is_none")]
    pub title_color: Option<String>,
}
fn frame_fill() -> String {
    "rgba(79,107,237,.06)".into()
}
fn frame_stroke() -> String {
    "rgba(79,107,237,.35)".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Table {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub rows: usize,
    pub cols: usize,
    #[serde(default)]
    pub cells: Vec<Vec<String>>,
    #[serde(default = "yes")]
    pub header: bool,
    #[serde(default = "accent_hex", rename = "headerColor")]
    pub header_color: String,
    #[serde(default = "fifteen", rename = "fontSize")]
    pub font_size: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtl: Option<bool>,
}
fn accent_hex() -> String {
    "#4f6bed".into()
}
fn fifteen() -> f32 {
    15.0
}

impl Table {
    pub fn cell(&self, r: usize, c: usize) -> &str {
        self.cells.get(r).and_then(|row| row.get(c)).map(String::as_str).unwrap_or("")
    }
    pub fn set_cell(&mut self, r: usize, c: usize, v: String) {
        while self.cells.len() <= r {
            self.cells.push(vec![String::new(); self.cols]);
        }
        let row = &mut self.cells[r];
        while row.len() <= c {
            row.push(String::new());
        }
        row[c] = v;
    }
    /// Right to left: set when made, else when any cell is Arabic.
    pub fn is_rtl(&self) -> bool {
        self.rtl.unwrap_or_else(|| self.cells.iter().flatten().any(|s| super::text::is_rtl(s)))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Series {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub values: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Chart {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// bar, hbar, line, area, pie, donut.
    #[serde(default = "bar_name", rename = "chartType")]
    pub chart_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub series: Vec<Series>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<Vec<String>>,
}
fn bar_name() -> String {
    "bar".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Stamp {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub emoji: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Stroke(Stroke),
    Line(Line),
    Shape(Shape),
    Sticky(Sticky),
    Text(Text),
    Image(ImageItem),
    Frame(Frame),
    Table(Table),
    Chart(Chart),
    Stamp(Stamp),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(flatten)]
    pub kind: Kind,
}

impl Item {
    pub fn new(kind: Kind) -> Self {
        let mut it = Item { id: uid(), locked: false, group: None, kind };
        it.refresh();
        it
    }
    /// After the points of a stroke changed (or it was read from a file).
    pub fn refresh(&mut self) {
        if let Kind::Stroke(s) = &mut self.kind {
            s.refresh();
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self.kind {
            Kind::Stroke(_) => "stroke",
            Kind::Line(_) => "line",
            Kind::Shape(_) => "shape",
            Kind::Sticky(_) => "sticky",
            Kind::Text(_) => "text",
            Kind::Image(_) => "image",
            Kind::Frame(_) => "frame",
            Kind::Table(_) => "table",
            Kind::Chart(_) => "chart",
            Kind::Stamp(_) => "stamp",
        }
    }
    /// Its text can be typed in (double click, Enter).
    pub fn editable(&self) -> bool {
        matches!(self.kind, Kind::Shape(_) | Kind::Sticky(_) | Kind::Text(_) | Kind::Frame(_))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct View {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Default for View {
    fn default() -> Self {
        View { x: 0.0, y: 0.0, z: 1.0 }
    }
}

impl View {
    pub fn to_world(&self, sx: f32, sy: f32) -> (f32, f32) {
        ((sx - self.x) / self.z, (sy - self.y) / self.z)
    }
    pub fn to_screen(&self, wx: f32, wy: f32) -> (f32, f32) {
        (wx * self.z + self.x, wy * self.z + self.y)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Board {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub updated: i64,
    #[serde(default)]
    pub items: Vec<Item>,
    /// Pictures as data URLs ("data:image/png;base64,…"), by asset id.
    #[serde(default)]
    pub assets: HashMap<String, Arc<str>>,
    /// grid, dots, lines or plain.
    #[serde(default = "grid_name")]
    pub bg: String,
    #[serde(default = "white", rename = "bgColor")]
    pub bg_color: String,
    #[serde(default)]
    pub view: Option<View>,
    /// The original kept a small picture in the file; we keep ours apart.
    #[serde(default, skip_serializing)]
    pub thumb: Option<serde_json::Value>,
}
fn grid_name() -> String {
    "grid".into()
}
fn white() -> String {
    "#ffffff".into()
}

impl Board {
    pub fn new(name: &str) -> Self {
        let t = now_ms();
        Board {
            id: uid(),
            name: name.to_string(),
            created: t,
            updated: t,
            items: Vec::new(),
            assets: HashMap::new(),
            bg: grid_name(),
            bg_color: white(),
            view: None,
            thumb: None,
        }
    }

    /// Reads a board, or a `.wboard` / `.inkb` file ({format, board}).
    pub fn from_json(text: &str) -> Result<Board, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let inner = if v.get("board").is_some_and(|b| b.is_object()) { v["board"].clone() } else { v };
        if !inner.get("items").is_some_and(|i| i.is_array()) {
            return Err("not a board".into());
        }
        // Items one by one: one this version doesn't know doesn't lose the rest.
        let mut items_v = inner.get("items").cloned().unwrap_or_default();
        let mut obj = inner;
        if let Some(o) = obj.as_object_mut() {
            o.insert("items".into(), serde_json::Value::Array(Vec::new()));
        }
        let mut b: Board = serde_json::from_value(obj).map_err(|e| e.to_string())?;
        if b.id.is_empty() {
            b.id = uid();
        }
        if let Some(arr) = items_v.as_array_mut() {
            for raw in arr.drain(..) {
                if let Ok(mut it) = serde_json::from_value::<Item>(raw) {
                    it.refresh();
                    b.items.push(it);
                }
            }
        }
        b.prune_assets();
        Ok(b)
    }

    /// The file shared with others: `{format, version, board}`.
    pub fn to_file_json(&self) -> String {
        serde_json::json!({ "format": "dws-whiteboard", "version": 1, "app": "InputForge", "board": self }).to_string()
    }

    /// Drops pictures no item shows any more.
    pub fn prune_assets(&mut self) {
        let used: std::collections::HashSet<&str> = self
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                Kind::Image(im) => Some(im.asset.as_str()),
                _ => None,
            })
            .collect();
        self.assets.retain(|k, _| used.contains(k.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_original_board() {
        let j = r##"{"format":"dws-whiteboard","version":1,"board":{"id":"abc","name":"Test","items":[
            {"id":"1","type":"stroke","pts":[[1,2],[3,4.5,0.7]],"color":"#e03131","size":4},
            {"id":"2","type":"sticky","x":0,"y":0,"w":220,"h":220,"color":"#fff3a0","text":"hi","fontSize":24,"locked":true},
            {"id":"3","type":"line","x1":0,"y1":0,"x2":10,"y2":0,"stroke":"#000","sw":3,"arrowEnd":true,"arrowStart":false},
            {"id":"4","type":"mystery","x":1},
            {"id":"5","type":"table","x":0,"y":0,"w":100,"h":50,"rows":2,"cols":2,"cells":[["a","b"],["c","d"]],"header":true,"headerColor":"#4f6bed","fontSize":16,"rtl":false},
            {"id":"6","type":"chart","x":0,"y":0,"w":10,"h":10,"chartType":"pie","title":"t","labels":["a"],"series":[{"name":"","values":[1]}]}
        ],"assets":{},"bg":"dots","bgColor":"#ffffff","view":{"x":1,"y":2,"z":1.5},"thumb":"data:xx"}}"##;
        let b = Board::from_json(j).unwrap();
        assert_eq!(b.items.len(), 5);
        assert!(b.items[1].locked);
        match &b.items[0].kind {
            Kind::Stroke(s) => {
                assert_eq!(s.pts.0.len(), 2);
                assert!((s.pts.0[1].p - 0.7).abs() < 1e-6);
                assert_eq!(s.bb.w, 2.0);
            }
            _ => panic!(),
        }
        let back = b.to_file_json();
        let again = Board::from_json(&back).unwrap();
        assert_eq!(again.items, b.items);
        assert!(!back.contains("data:xx"));
    }

    #[test]
    fn ids_differ() {
        assert_ne!(uid(), uid());
    }
}
