//! An open board and what's done to it: selection, undo and redo, and the
//! editing commands. No UI here.

use super::geom::{Rect, bbox, contains_center, hit_item, move_item, union_bb};
use super::model::{Board, Item, Kind, uid};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const UNDO_STEPS: usize = 150;

/// The board as it was: what's on it and its background.
#[derive(Clone)]
struct Snap {
    items: Vec<Item>,
    bg: String,
    bg_color: String,
}

pub struct Doc {
    pub board: Board,
    /// Selected item ids, in board order when asked for.
    pub sel: HashSet<String>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// Bumped on every change to the items (renderers compare it).
    pub rev: u64,
    /// Changed since it was last written, to its file or apart from it.
    pub dirty: bool,
    /// There's something on it that isn't in its file.
    pub unsaved: bool,
    /// It has a file (a new board gets one when it's saved).
    pub on_disk: bool,
    /// What's in the file (none: not known).
    saved: Option<Snap>,
}

/// What gets copied: items and the pictures they show.
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct Payload {
    pub items: Vec<Item>,
    #[serde(default)]
    pub assets: HashMap<String, Arc<str>>,
}

pub const CLIP_PREFIX: &str = "INKFORGE::";
pub const OLD_CLIP_PREFIX: &str = "DWSWB::";

impl Doc {
    pub fn new(board: Board) -> Self {
        let mut d = Doc { board, sel: HashSet::new(), undo: Vec::new(), redo: Vec::new(), rev: 1, dirty: false, unsaved: false, on_disk: true, saved: None };
        d.mark_saved();
        d
    }

    /// What's on it is what's in its file now.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.snap());
        self.unsaved = false;
    }

    /// It isn't in its file as it is, and what the file has isn't known.
    pub fn mark_unsaved(&mut self) {
        self.saved = None;
        self.unsaved = true;
    }

    /// Changed, apart from the items.
    pub fn touch(&mut self) {
        self.dirty = true;
        self.unsaved = true;
    }

    /// Back to what's in the file (by undoing, say): nothing to save.
    pub fn recheck(&mut self) {
        if self.saved.as_ref().is_some_and(|s| self.is(s)) {
            self.unsaved = false;
        }
    }

    pub fn changed(&mut self) {
        // Lines fastened to things go where those things are now.
        super::links::relink(&mut self.board.items, &|_, _| None, true);
        self.rev += 1;
        self.touch();
    }

    // ------------------------------------------------------------ history

    fn snap(&self) -> Snap {
        Snap { items: self.board.items.clone(), bg: self.board.bg.clone(), bg_color: self.board.bg_color.clone() }
    }

    fn is(&self, s: &Snap) -> bool {
        s.bg == self.board.bg && s.bg_color == self.board.bg_color && s.items == self.board.items
    }

    /// Remember the board as it is, before a change.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.snap());
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        self.step(true)
    }

    pub fn redo(&mut self) -> bool {
        self.step(false)
    }

    fn step(&mut self, back: bool) -> bool {
        loop {
            let Some(s) = (if back { &mut self.undo } else { &mut self.redo }).pop() else { return false };
            // A step that changed nothing isn't one: each undo shows.
            if self.is(&s) {
                continue;
            }
            let now = self.snap();
            if back { &mut self.redo } else { &mut self.undo }.push(now);
            (self.board.items, self.board.bg, self.board.bg_color) = (s.items, s.bg, s.bg_color);
            self.sel.clear();
            self.changed();
            self.recheck();
            return true;
        }
    }

    /// Drops the last checkpoint (a change that turned out to change nothing).
    pub fn forget_checkpoint(&mut self) {
        self.undo.pop();
    }

    // ------------------------------------------------------------ lookup

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.board.items.iter().find(|i| i.id == id)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Item> {
        self.board.items.iter_mut().find(|i| i.id == id)
    }

    pub fn selected(&self) -> Vec<&Item> {
        self.board.items.iter().filter(|i| self.sel.contains(&i.id)).collect()
    }
    pub fn selection_bb(&self) -> Option<Rect> {
        union_bb(self.board.items.iter().filter(|i| self.sel.contains(&i.id)))
    }

    /// The topmost item at a board point (`tol` in board units).
    pub fn top_at(&self, x: f32, y: f32, tol: f32) -> Option<&Item> {
        self.board.items.iter().rev().find(|it| hit_item(it, x, y, tol))
    }

    // ------------------------------------------------------------ selection

    /// Adds every item that shares a group with a selected one.
    pub fn expand_groups(&mut self) {
        let groups: HashSet<String> = self.board.items.iter().filter(|i| self.sel.contains(&i.id)).filter_map(|i| i.group.clone()).collect();
        if groups.is_empty() {
            return;
        }
        for i in &self.board.items {
            if i.group.as_ref().is_some_and(|g| groups.contains(g)) {
                self.sel.insert(i.id.clone());
            }
        }
    }

    pub fn set_selection(&mut self, ids: impl IntoIterator<Item = String>) {
        self.sel = ids.into_iter().collect();
        self.expand_groups();
    }

    pub fn select_all(&mut self) {
        let ids: Vec<String> = self.board.items.iter().filter(|i| !i.locked).map(|i| i.id.clone()).collect();
        self.set_selection(ids);
    }

    /// Items wholly inside the box (marquee).
    pub fn ids_in_rect(&self, r: Rect) -> Vec<String> {
        self.board.items.iter().filter(|i| !i.locked && r.contains_rect(&bbox(i))).map(|i| i.id.clone()).collect()
    }

    /// Items whose middle is inside the lasso.
    pub fn ids_in_poly(&self, poly: &[(f32, f32)]) -> Vec<String> {
        self.board.items.iter().filter(|i| !i.locked && contains_center(i, poly)).map(|i| i.id.clone()).collect()
    }

    // ------------------------------------------------------------ editing

    pub fn add_items(&mut self, items: Vec<Item>, select: bool) {
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        self.board.items.extend(items);
        if select {
            self.set_selection(ids);
        }
        self.changed();
    }

    /// Deletes the selection (locked items stay).
    pub fn delete_selected(&mut self) -> bool {
        if self.sel.is_empty() {
            return false;
        }
        self.checkpoint();
        let sel = std::mem::take(&mut self.sel);
        self.board.items.retain(|i| !sel.contains(&i.id) || i.locked);
        self.changed();
        true
    }

    pub fn payload(&self) -> Option<Payload> {
        let items: Vec<Item> = self.selected().into_iter().cloned().collect();
        if items.is_empty() {
            return None;
        }
        let mut assets = HashMap::new();
        for i in &items {
            if let Kind::Image(im) = &i.kind
                && let Some(a) = self.board.assets.get(&im.asset)
            {
                assets.insert(im.asset.clone(), a.clone());
            }
        }
        Some(Payload { items, assets })
    }

    /// Fresh ids (and groups) for copies.
    fn fresh(items: &mut [Item]) {
        let mut groups: HashMap<String, String> = HashMap::new();
        let mut ids: HashMap<String, String> = HashMap::new();
        for i in items.iter_mut() {
            let id = uid();
            ids.insert(std::mem::replace(&mut i.id, id.clone()), id);
            i.locked = false;
            if let Some(g) = &i.group {
                let ng = groups.entry(g.clone()).or_insert_with(uid).clone();
                i.group = Some(ng);
            }
        }
        super::links::remap(items, &ids);
    }

    /// Pastes centered on `at` (or 30 below-right of where they were).
    pub fn paste(&mut self, mut p: Payload, at: Option<(f32, f32)>) {
        if p.items.is_empty() {
            return;
        }
        self.checkpoint();
        for (k, v) in p.assets.drain() {
            self.board.assets.entry(k).or_insert(v);
        }
        Self::fresh(&mut p.items);
        let bb = union_bb(&p.items).unwrap_or_default();
        let (cx, cy) = at.unwrap_or((bb.cx() + 30.0, bb.cy() + 30.0));
        for i in &mut p.items {
            move_item(i, cx - bb.cx(), cy - bb.cy());
        }
        self.add_items(p.items, true);
    }

    /// Copies of the selection, `offset` away; with 0 (Alt+drag) the copies
    /// stay where they are and the originals stay selected.
    pub fn duplicate(&mut self, offset: f32) {
        let Some(mut p) = self.payload() else { return };
        Self::fresh(&mut p.items);
        if offset != 0.0 {
            self.checkpoint();
            for i in &mut p.items {
                move_item(i, offset, offset);
            }
            self.add_items(p.items, true);
        } else {
            // Under the originals, so these keep their place in the stack.
            let first = self.board.items.iter().position(|i| self.sel.contains(&i.id)).unwrap_or(self.board.items.len());
            self.board.items.splice(first..first, p.items);
            self.changed();
        }
    }

    pub fn reorder(&mut self, front: bool) {
        if self.sel.is_empty() {
            return;
        }
        self.checkpoint();
        let (sel, rest): (Vec<Item>, Vec<Item>) = std::mem::take(&mut self.board.items).into_iter().partition(|i| self.sel.contains(&i.id));
        self.board.items = if front { rest.into_iter().chain(sel).collect() } else { sel.into_iter().chain(rest).collect() };
        self.changed();
    }

    pub fn toggle_lock(&mut self) {
        if self.sel.is_empty() {
            return;
        }
        self.checkpoint();
        let lock = !self.selected().iter().all(|i| i.locked);
        let sel = self.sel.clone();
        for i in self.board.items.iter_mut().filter(|i| sel.contains(&i.id)) {
            i.locked = lock;
        }
        self.changed();
    }

    pub fn group(&mut self, on: bool) {
        if self.sel.is_empty() {
            return;
        }
        self.checkpoint();
        let g = on.then(uid);
        let sel = self.sel.clone();
        for i in self.board.items.iter_mut().filter(|i| sel.contains(&i.id)) {
            i.group = g.clone();
        }
        self.changed();
    }

    pub fn nudge(&mut self, dx: f32, dy: f32) {
        if self.sel.is_empty() {
            return;
        }
        self.checkpoint();
        let sel = self.sel.clone();
        for i in self.board.items.iter_mut().filter(|i| sel.contains(&i.id) && !i.locked) {
            move_item(i, dx, dy);
        }
        super::links::detach(&mut self.board.items, &sel);
        self.changed();
    }

    /// Changes every selected item (one undo step).
    pub fn apply(&mut self, mut f: impl FnMut(&mut Item)) {
        if self.sel.is_empty() {
            return;
        }
        self.checkpoint();
        let sel = self.sel.clone();
        for i in self.board.items.iter_mut().filter(|i| sel.contains(&i.id)) {
            f(i);
        }
        self.changed();
    }

    /// The eraser: removes strokes under the point; true if any went.
    pub fn erase_at(&mut self, x: f32, y: f32, tol: f32, checkpointed: &mut bool) -> bool {
        let hit = self.board.items.iter().any(|i| matches!(i.kind, Kind::Stroke(_)) && !i.locked && hit_item(i, x, y, tol));
        if !hit {
            return false;
        }
        if !*checkpointed {
            self.checkpoint();
            *checkpointed = true;
        }
        self.board.items.retain(|i| !(matches!(i.kind, Kind::Stroke(_)) && !i.locked && hit_item(i, x, y, tol)));
        self.changed();
        true
    }

    pub fn clear_ink(&mut self) -> bool {
        if !self.board.items.iter().any(|i| matches!(i.kind, Kind::Stroke(_)) && !i.locked) {
            return false;
        }
        self.checkpoint();
        self.board.items.retain(|i| !(matches!(i.kind, Kind::Stroke(_)) && !i.locked));
        self.sel.clear();
        self.changed();
        true
    }

    /// A spot near (cx, cy) where a w×h item doesn't cover others.
    pub fn free_spot(&self, cx: f32, cy: f32, w: f32, h: f32, rtl: bool) -> (f32, f32) {
        let dir = if rtl { -1.0 } else { 1.0 };
        for i in 0..60 {
            let ox = cx + dir * (i % 10) as f32 * (w / 3.0 + 40.0);
            let oy = cy + (i / 10) as f32 * (h / 2.0 + 40.0);
            let r = Rect::new(ox - w / 2.0 - 10.0, oy - h / 2.0 - 10.0, w + 20.0, h + 20.0);
            if !self.board.items.iter().any(|it| !matches!(it.kind, Kind::Frame(_)) && bbox(it).intersects(&r)) {
                return (ox, oy);
            }
        }
        (cx + 40.0, cy + 40.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::model::*;

    fn sticky(x: f32) -> Item {
        Item::new(Kind::Sticky(Sticky { x, y: 0.0, w: 100.0, h: 100.0, color: "#fff".into(), text: String::new(), font_size: 24.0, author: None }))
    }

    #[test]
    fn every_undo_shows_and_saving_is_known() {
        let mut d = Doc::new(Board::new("t"));
        assert!(!d.unsaved);
        d.checkpoint();
        d.add_items(vec![sticky(0.0)], true);
        assert!(d.unsaved && d.dirty);
        // The background is a step like the others.
        d.checkpoint();
        d.board.bg = "dots".into();
        d.touch();
        // Steps that change nothing: the same color again, no change at all.
        d.checkpoint();
        d.apply(|_| {});
        assert!(d.undo());
        assert_eq!((d.board.bg.as_str(), d.board.items.len()), ("grid", 1), "one undo goes past them");
        d.mark_saved();
        assert!(d.undo());
        assert!(d.board.items.is_empty() && d.unsaved);
        assert!(!d.undo());
        // Back to what was saved.
        assert!(d.redo());
        assert!(!d.unsaved);
        assert!(d.redo());
        assert!(d.board.bg == "dots" && d.unsaved);
        // Opened with changes that were never saved: undoing doesn't make them so.
        let mut d = Doc::new(Board::new("t"));
        d.mark_unsaved();
        d.checkpoint();
        d.add_items(vec![sticky(0.0)], true);
        d.undo();
        assert!(d.unsaved);
    }

    #[test]
    fn undo_redo_group_paste() {
        let mut d = Doc::new(Board::new("t"));
        d.checkpoint();
        d.add_items(vec![sticky(0.0), sticky(200.0)], true);
        assert_eq!(d.sel.len(), 2);
        d.group(true);
        let first = d.board.items[0].id.clone();
        d.set_selection([first]);
        assert_eq!(d.sel.len(), 2, "group selects together");
        let p = d.payload().unwrap();
        d.paste(p, Some((1000.0, 1000.0)));
        assert_eq!(d.board.items.len(), 4);
        assert_ne!(d.board.items[2].group, d.board.items[0].group);
        d.undo();
        assert_eq!(d.board.items.len(), 2);
        d.redo();
        assert_eq!(d.board.items.len(), 4);
        d.select_all();
        d.delete_selected();
        assert!(d.board.items.is_empty());
        assert!(d.ids_in_rect(Rect::new(-10.0, -10.0, 500.0, 500.0)).is_empty());
    }
}
