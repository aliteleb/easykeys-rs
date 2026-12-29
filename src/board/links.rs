//! Lines fastened to items: a line end can sit on the middle of an item's
//! side, or on another line's end, and follows it when it moves.

use super::geom::bbox;
use super::model::{Item, Kind, Link};
use std::collections::HashMap;

pub const SIDES: [&str; 4] = ["n", "e", "s", "w"];

/// Items with sides to fasten lines to (not ink and not lines).
pub fn linkable(it: &Item) -> bool {
    !matches!(it.kind, Kind::Stroke(_) | Kind::Line(_))
}

/// Where `side` of an item is: a side's middle, or a line's end ("a", "b").
pub fn port(it: &Item, side: &str) -> Option<(f32, f32)> {
    if let Kind::Line(l) = &it.kind {
        return match side {
            "a" => Some((l.x1, l.y1)),
            "b" => Some((l.x2, l.y2)),
            _ => None,
        };
    }
    if !linkable(it) {
        return None;
    }
    let b = bbox(it);
    Some(match side {
        "n" => (b.cx(), b.y),
        "s" => (b.cx(), b.bottom()),
        "e" => (b.right(), b.cy()),
        "w" => (b.x, b.cy()),
        _ => return None,
    })
}

/// Which way a side faces (to put a handle just outside it).
pub fn outward(side: &str) -> (f32, f32) {
    match side {
        "n" => (0.0, -1.0),
        "s" => (0.0, 1.0),
        "e" => (1.0, 0.0),
        _ => (-1.0, 0.0),
    }
}

/// The links of a line: (start, end).
pub fn links(it: &Item) -> (Option<&Link>, Option<&Link>) {
    match &it.kind {
        Kind::Line(l) => (l.from.as_ref(), l.to.as_ref()),
        _ => (None, None),
    }
}

fn has_links(it: &Item) -> bool {
    matches!(links(it), (Some(_), _) | (_, Some(_)))
}

/// Puts the linked ends of the lines in `items` where they're fastened.
/// A link is looked up in `items` first, then with `outside`. Links whose
/// item is gone are dropped when `drop_missing`.
pub fn relink(items: &mut [Item], outside: &dyn Fn(&str, &str) -> Option<Option<(f32, f32)>>, drop_missing: bool) {
    if !items.iter().any(has_links) {
        return;
    }
    let at: HashMap<String, usize> = items.iter().enumerate().map(|(i, it)| (it.id.clone(), i)).collect();
    // A line may hang on a line that hangs on a box: a few rounds settle it.
    for _ in 0..6 {
        let mut moves: Vec<(usize, bool, Option<(f32, f32)>)> = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let (a, b) = links(it);
            for (start, l) in [(true, a), (false, b)] {
                let Some(l) = l else { continue };
                let p = match at.get(&l.id) {
                    Some(&j) if j != i => Some(port(&items[j], &l.side)),
                    Some(_) => Some(None),
                    None => outside(&l.id, &l.side),
                };
                match p {
                    Some(Some(p)) => moves.push((i, start, Some(p))),
                    Some(None) | None if drop_missing => moves.push((i, start, None)),
                    _ => {}
                }
            }
        }
        let mut changed = false;
        for (i, start, p) in moves {
            let Kind::Line(l) = &mut items[i].kind else { continue };
            match (p, start) {
                (Some((x, y)), true) if (l.x1, l.y1) != (x, y) => (l.x1, l.y1, changed) = (x, y, true),
                (Some((x, y)), false) if (l.x2, l.y2) != (x, y) => (l.x2, l.y2, changed) = (x, y, true),
                (None, true) => l.from = None,
                (None, false) => l.to = None,
                _ => {}
            }
        }
        if !changed {
            break;
        }
    }
}

/// Lines (not in `moving`) fastened to `moving`, or to lines that are.
pub fn followers(items: &[Item], moving: &std::collections::HashSet<String>) -> Vec<String> {
    let mut set = moving.clone();
    let mut out = Vec::new();
    loop {
        let mut grew = false;
        for it in items {
            if set.contains(&it.id) {
                continue;
            }
            let (a, b) = links(it);
            if a.is_some_and(|l| set.contains(&l.id)) || b.is_some_and(|l| set.contains(&l.id)) {
                set.insert(it.id.clone());
                out.push(it.id.clone());
                grew = true;
            }
        }
        if !grew {
            return out;
        }
    }
}

/// Drops the links of lines in `ids` to things outside `ids` (a line moved
/// on its own comes loose).
pub fn detach(items: &mut [Item], ids: &std::collections::HashSet<String>) {
    for it in items.iter_mut().filter(|i| ids.contains(&i.id)) {
        if let Kind::Line(l) = &mut it.kind {
            if l.from.as_ref().is_some_and(|k| !ids.contains(&k.id)) {
                l.from = None;
            }
            if l.to.as_ref().is_some_and(|k| !ids.contains(&k.id)) {
                l.to = None;
            }
        }
    }
}

/// After copying: links point at the copies (by the old -> new ids), and
/// links to things not copied are dropped.
pub fn remap(items: &mut [Item], ids: &HashMap<String, String>) {
    for it in items.iter_mut() {
        if let Kind::Line(l) = &mut it.kind {
            for k in [&mut l.from, &mut l.to] {
                *k = k.take().and_then(|mut x| ids.get(&x.id).map(|n| {
                    x.id = n.clone();
                    x
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::model::{Line, Shape};

    fn shape(x: f32, y: f32) -> Item {
        Item::new(Kind::Shape(Shape {
            shape: "rect".into(),
            x,
            y,
            w: 100.0,
            h: 50.0,
            fill: "transparent".into(),
            stroke: "#000".into(),
            sw: 2.0,
            text: String::new(),
            font_size: 20.0,
            text_color: "#000".into(),
            bold: false,
            dash: false,
        }))
    }
    fn line(from: Option<Link>, to: Option<Link>) -> Item {
        Item::new(Kind::Line(Line { x1: 0.0, y1: 0.0, x2: 1.0, y2: 1.0, stroke: "#000".into(), sw: 2.0, arrow_end: true, arrow_start: false, dash: false, from, to }))
    }
    fn link(id: &str, side: &str) -> Option<Link> {
        Some(Link { id: id.into(), side: side.into() })
    }

    #[test]
    fn ends_follow_items_and_lines() {
        let a = shape(0.0, 0.0);
        let b = shape(300.0, 0.0);
        let l1 = line(link(&a.id, "e"), None);
        let l2 = line(link(&b.id, "w"), link(&l1.id, "b"));
        let mut items = vec![a, b, l1, l2];
        relink(&mut items, &|_, _| None, true);
        let Kind::Line(l) = &items[2].kind else { panic!() };
        assert_eq!((l.x1, l.y1), (100.0, 25.0));
        let Kind::Line(m) = &items[3].kind else { panic!() };
        assert_eq!((m.x1, m.y1), (300.0, 25.0));
        assert_eq!((m.x2, m.y2), (l.x2, l.y2), "the second line hangs on the first one's end");
        // The box goes: its links go, the line stays where it was.
        items.remove(0);
        relink(&mut items, &|_, _| None, true);
        let Kind::Line(l) = &items[1].kind else { panic!() };
        assert!(l.from.is_none());
        assert_eq!((l.x1, l.y1), (100.0, 25.0));
    }
}
