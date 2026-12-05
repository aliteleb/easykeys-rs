//! Pressing keys on the Shortcut guide or a profile page: InputForge's bindings
//! don't fire there, the shortcuts the keys make light up instead (each key
//! as it goes down, then the arrow and the result once all are held), and the
//! page scrolls to the one being pressed.

use super::{BindingRow, Ui};
use slint::{Model, VecModel};
use std::rc::Rc;
use std::time::{Duration, Instant};

type K = (String, String);

/// A binding on the page: its list and row there, its keys, whether it's a
/// double tap, and whether its profile is the one in front.
struct Row {
    model: Rc<VecModel<BindingRow>>,
    at: usize,
    keys: Vec<K>,
    double: bool,
    front: bool,
}

#[derive(Default)]
pub struct Lit {
    rows: Vec<Row>,
    held: Vec<K>,
    /// The last key let go with nothing else held (a first tap), and when.
    last_up: Option<(K, Instant)>,
    /// A key tapped twice, lit until it's let go.
    double: Option<K>,
}

/// Left and right Ctrl (Shift, Alt, Win) are one key for double taps.
fn plain(k: &K) -> K {
    let p = match k.1.as_str() {
        "160" | "161" => "16",
        "162" | "163" => "17",
        "164" | "165" => "18",
        "92" => "91",
        o => o,
    };
    (k.0.clone(), p.to_string())
}

impl Lit {
    /// The page is drawn again: its rows are about to be added anew.
    pub fn clear(&mut self) {
        self.rows.clear();
    }

    pub fn add(&mut self, model: Rc<VecModel<BindingRow>>, at: usize, keys: Vec<K>, double: bool, front: bool) {
        self.rows.push(Row { model, at, keys, double, front });
    }

    /// Nothing held (the page was left).
    pub fn reset(&mut self) {
        self.held.clear();
        self.last_up = None;
        self.double = None;
    }
}

/// A key or button changed while the page is open.
pub fn input(u: &mut Ui, device: String, key: String, down: bool) {
    let k = (device, key);
    let wheel = k.1.starts_with("Wheel");
    let l = &mut u.lit;
    if down {
        if l.held.contains(&k) {
            return; // the key repeating
        }
        let p = plain(&k);
        l.double = match &l.last_up {
            Some((lk, t)) if *lk == p && l.held.is_empty() && t.elapsed() <= Duration::from_millis(350) => Some(p),
            _ => None,
        };
        l.last_up = None;
        l.held.push(k.clone());
    } else {
        if !l.held.contains(&k) {
            return;
        }
        l.held.retain(|h| *h != k);
        let p = plain(&k);
        if l.double.as_ref() == Some(&p) {
            l.double = None;
        }
        l.last_up = if l.held.is_empty() { Some((p, Instant::now())) } else { None };
    }
    show(u, down);
    // A wheel notch has no release: it's held for a moment.
    if wheel && down {
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            super::with(move |u| {
                u.lit.held.retain(|h| *h != k);
                show(u, false);
            })
        });
    }
}

/// Lights the rows for what is held now. `refocus`: also pick the row to
/// scroll to (on a press, not on a release).
pub fn show(u: &mut Ui, refocus: bool) {
    let l = &u.lit;
    // A click on its own is just using the page.
    let only_click = l.held.len() == 1 && l.held[0] == ("Mouse".to_string(), "LButton".to_string());
    let held: &[K] = if only_click { &[] } else { &l.held };
    let mut states = Vec::with_capacity(l.rows.len());
    let mut best: Option<(usize, (bool, u32, bool))> = None;
    for (i, r) in l.rows.iter().enumerate() {
        let mut mask = 0;
        let mut n = 0u32;
        for (j, k) in r.keys.iter().enumerate() {
            let on = if r.double { held.iter().any(|h| plain(h) == plain(k)) } else { held.contains(k) };
            if on {
                mask |= 1 << j;
                n += 1;
            }
        }
        let done = if r.double {
            r.keys.first().is_some_and(|k| l.double.as_ref() == Some(&plain(k)))
        } else {
            n > 0 && n as usize == r.keys.len()
        };
        if n > 0 {
            let score = (done, n, r.front);
            if best.as_ref().is_none_or(|(_, s)| score > *s) {
                best = Some((i, score));
            }
        }
        states.push((mask, done));
    }
    let focus = best.map(|b| b.0);
    for (i, (r, (mask, done))) in l.rows.iter().zip(states).enumerate() {
        let Some(mut row) = r.model.row_data(r.at) else { continue };
        let f = if refocus && focus.is_some() { focus == Some(i) } else if held.is_empty() { false } else { row.focus };
        if row.held != mask || row.done != done || row.focus != f {
            row.held = mask;
            row.done = done;
            row.focus = f;
            r.model.set_row_data(r.at, row);
        }
    }
}
