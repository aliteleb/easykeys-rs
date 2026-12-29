//! "Search the disks" on the Games page: which disks (or a folder), what was
//! found while it looks, and the games ticked go into the library. The search
//! itself is library/deep.rs; it goes on with this window closed.

use super::{Api, DeepDrive, DeepRow, Ui, emulation, spawn, with};
use crate::i18n::tr;
use crate::library::{self, deep, emu};
use crate::trf;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Default)]
pub struct State {
    /// Where to look: (folder, its name, a note, how full, ticked).
    roots: Vec<(String, String, String, f32, bool)>,
    scan: Option<Arc<deep::Progress>>,
    tick: slint::Timer,
    started: Option<std::time::Instant>,
    /// Ticked by hand (or taken out): by the program's path.
    picked: HashMap<String, bool>,
    /// The same game found in a second place: not ticked by itself.
    again: Vec<String>,
    icons: HashMap<String, Option<Image>>,
    icons_loading: bool,
    /// What the rows on screen are, in order.
    rows: Vec<Row>,
    model: Rc<VecModel<DeepRow>>,
    adding: bool,
}

#[derive(Clone, PartialEq)]
enum Row {
    Head(String),
    Game(deep::Hit),
    Console(deep::Console),
}

pub fn wire(api: &Api) {
    api.on_deep_open(|| with(open));
    api.on_deep_root(|i| {
        with(move |u| {
            if let Some(r) = u.dp.roots.get_mut(i.max(0) as usize) {
                r.4 = !r.4;
            }
            render(u);
        })
    });
    api.on_deep_folder(|| with(pick_folder));
    api.on_deep_start(|| with(start));
    api.on_deep_stop(|| {
        with(|u| {
            if let Some(p) = &u.dp.scan {
                p.stop.store(true, Ordering::Relaxed);
            }
        })
    });
    api.on_deep_again(|| {
        with(|u| {
            u.dp.scan = None;
            u.dp.rows.clear();
            u.dp.model.set_vec(Vec::new());
            fill_roots(u);
            render(u);
        })
    });
    api.on_deep_row(|i| with(move |u| row(u, i.max(0) as usize)));
    api.on_deep_all(|on| {
        with(move |u| {
            for r in &u.dp.rows {
                if let Row::Game(h) = r {
                    u.dp.picked.insert(h.exe.clone(), on);
                }
            }
            render(u);
        })
    });
    api.on_deep_add(|| with(add));
}

fn busy(u: &Ui) -> bool {
    u.dp.scan.as_ref().is_some_and(|p| p.left.load(Ordering::Acquire) > 0)
}

pub fn open(u: &mut Ui) {
    // A search going on, or its games not added yet: shown as it was left.
    if u.dp.scan.is_none() {
        fill_roots(u);
    }
    let s = u.st();
    s.set_dp_rows(ModelRc::from(u.dp.model.clone()));
    render(u);
    u.set_modal("deep");
}

fn size(bytes: u64) -> String {
    let gb = bytes as f64 / (1u64 << 30) as f64;
    if gb >= 1000.0 { trf!("{} TB", format!("{:.1}", gb / 1024.0)) } else { trf!("{} GB", format!("{gb:.0}")) }
}

fn fill_roots(u: &mut Ui) {
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_uppercase();
    u.dp.roots = deep::drives()
        .into_iter()
        .map(|d| {
            let letter = d.root.trim_end_matches('\\').to_string();
            let name = if !d.label.is_empty() { d.label.clone() } else if d.removable { tr("Removable disk") } else { tr("Local disk") };
            let mut note = trf!("{} used of {}", size(d.used), size(d.total));
            if letter == system {
                note = format!("{note}  ·  {}", tr("Windows' disk"));
            }
            (d.root, format!("{name} ({letter})"), note, d.used as f32 / d.total.max(1) as f32, !d.removable)
        })
        .collect();
}

/// One folder instead of the disks.
fn pick_folder(u: &mut Ui) {
    let _ = u;
    spawn(
        || crate::sysinfo::browse_folder(&tr("Choose a folder to look for games in")),
        |u, dir| {
            let Some(dir) = dir else { return };
            for r in &mut u.dp.roots {
                r.4 = false;
            }
            match u.dp.roots.iter_mut().find(|r| r.0.eq_ignore_ascii_case(&dir)) {
                Some(r) => r.4 = true,
                None => u.dp.roots.push((dir.clone(), super::file_name(&dir), dir, 0.0, true)),
            }
            render(u);
        },
    );
}

fn start(u: &mut Ui) {
    let mut roots: Vec<String> = u.dp.roots.iter().filter(|r| r.4).map(|r| r.0.clone()).collect();
    // A folder on a disk that's ticked too: the disk covers it.
    let all = roots.clone();
    roots.retain(|r| !all.iter().any(|o| o != r && r.to_lowercase().starts_with(&format!("{}\\", o.trim_end_matches('\\').to_lowercase()))));
    if roots.is_empty() || busy(u) {
        return;
    }
    crate::log::info(&format!("deep scan: {} places", roots.len()));
    u.dp.picked.clear();
    u.dp.rows.clear();
    u.dp.model.set_vec(Vec::new());
    u.dp.started = Some(std::time::Instant::now());
    u.dp.scan = Some(deep::start(roots));
    u.dp.tick.start(slint::TimerMode::Repeated, Duration::from_millis(250), || with(look));
    render(u);
}

/// Four times a second while it looks.
fn look(u: &mut Ui) {
    let done = !busy(u);
    if done {
        u.dp.tick.stop();
        if let (Some(p), Some(t)) = (&u.dp.scan, u.dp.started.take()) {
            let n = p.hits.lock().unwrap().len();
            crate::log::info(&format!("deep scan: {n} games in {} folders, {:.0} s", p.folders.load(Ordering::Relaxed), t.elapsed().as_secs_f32()));
            // Closed meanwhile: said once, with the games kept for when it's opened.
            if u.st().get_modal() != "deep" && !p.stop.load(Ordering::Relaxed) {
                let text = if n == 0 { tr("The disks were searched: no other games.") } else { trf!("Games found on your disks: {}. Open the search to add them.", n) };
                u.toast(&text, 1);
            }
        }
    }
    if done || u.st().get_modal() == "deep" {
        render(u);
    }
}

fn ticked(u: &Ui, h: &deep::Hit) -> bool {
    u.dp.picked.get(&h.exe).copied().unwrap_or(h.sure && !u.dp.again.contains(&h.exe))
}

fn render(u: &mut Ui) {
    let s = u.win.global::<super::State>();
    s.set_dp_step(if u.dp.scan.is_some() { 1 } else { 0 });
    s.set_dp_adding(u.dp.adding);
    let roots: Vec<DeepDrive> = u
        .dp
        .roots
        .iter()
        .map(|(root, name, note, full, on)| DeepDrive { name: name.into(), note: note.into(), full: *full, folder: root.len() > 3, on: *on })
        .collect();
    s.set_dp_can(roots.iter().any(|r| r.on));
    s.set_dp_roots(super::model(roots));
    let Some(p) = u.dp.scan.clone() else { return };
    let looking = busy(u);
    s.set_dp_busy(looking);
    s.set_dp_at(p.at.lock().unwrap().as_str().into());

    // The rows: the games it's sure of, those it isn't, and console games.
    let hits = p.hits.lock().unwrap().clone();
    let consoles = p.consoles.lock().unwrap().clone();
    let (mut sure, mut maybe): (Vec<deep::Hit>, Vec<deep::Hit>) = hits.into_iter().partition(|h| h.sure);
    if !looking {
        // In order once nothing more comes in (no jumping about meanwhile).
        for v in [&mut sure, &mut maybe] {
            v.sort_by_key(|h| h.name.to_lowercase());
        }
    }
    let games = sure.len() + maybe.len();
    // The same game in a second place: shown, not ticked by itself.
    let mut names: Vec<String> = Vec::new();
    let mut again: Vec<String> = Vec::new();
    for h in &sure {
        let k = h.name.to_lowercase();
        if names.contains(&k) {
            again.push(h.exe.clone());
        } else {
            names.push(k);
        }
    }
    u.dp.again = again;
    let mut rows: Vec<Row> = Vec::new();
    rows.extend(sure.into_iter().map(Row::Game));
    if !consoles.is_empty() {
        rows.push(Row::Head(tr("Folders of console games")));
        rows.extend(consoles.into_iter().map(Row::Console));
    }
    if !maybe.is_empty() {
        rows.push(Row::Head(tr("Maybe games: tick those that are")));
        rows.extend(maybe.into_iter().map(Row::Game));
    }
    let known = p.known.load(Ordering::Relaxed);
    let folders = grouped(p.folders.load(Ordering::Relaxed));
    let head = if looking {
        trf!("Games found: {}  ·  folders looked at: {}", games, folders)
    } else if games == 0 && rows.is_empty() {
        if known > 0 { trf!("Nothing new: the games on these disks are in your library already ({}).", known) } else { tr("No games were found there.") }
    } else if known > 0 {
        trf!("Games found: {}  ·  and {} in your library already", games, known)
    } else {
        trf!("Games found: {}", games)
    };
    s.set_dp_head(head.into());
    let on = rows.iter().filter(|r| matches!(r, Row::Game(h) if ticked(u, h))).count();
    s.set_dp_on(on as i32);
    s.set_dp_all(games > 0 && on == games);
    s.set_dp_games(games as i32);
    let shown: Vec<DeepRow> = rows
        .iter()
        .map(|r| match r {
            Row::Head(t) => DeepRow { kind: 0, name: t.into(), ..Default::default() },
            Row::Game(h) => {
                let icon = u.dp.icons.get(&h.exe).cloned().flatten();
                DeepRow { kind: 1, name: h.name.as_str().into(), path: h.exe.as_str().into(), tag: if u.dp.again.contains(&h.exe) { tr("Another copy") } else { h.engine.to_string() }.into(), on: ticked(u, h), has_icon: icon.is_some(), icon: icon.unwrap_or_default() }
            }
            Row::Console(c) => {
                let name = emu::platform(c.platform).map(|p| p.name).unwrap_or("");
                DeepRow { kind: 2, name: name.into(), path: c.dir.as_str().into(), tag: trf!("Games: {}", c.count).into(), ..Default::default() }
            }
        })
        .collect();
    u.dp.rows = rows;
    let m = &u.dp.model;
    while m.row_count() > shown.len() {
        m.remove(m.row_count() - 1);
    }
    for (i, r) in shown.into_iter().enumerate() {
        if i >= m.row_count() {
            m.push(r);
        } else if m.row_data(i).as_ref() != Some(&r) {
            m.set_row_data(i, r);
        }
    }
    icons(u);
}

/// 12345 as "12,345".
fn grouped(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The programs' own icons, a few at a time (the disk is busy enough).
fn icons(u: &mut Ui) {
    if u.dp.icons_loading {
        return;
    }
    let want: Vec<String> = u
        .dp
        .rows
        .iter()
        .filter_map(|r| match r {
            Row::Game(h) if !u.dp.icons.contains_key(&h.exe) => Some(h.exe.clone()),
            _ => None,
        })
        .take(8)
        .collect();
    if want.is_empty() {
        return;
    }
    u.dp.icons_loading = true;
    spawn(
        move || want.into_iter().map(|p| (crate::sysinfo::icon_rgba(&p), p)).collect::<Vec<_>>(),
        |u, got| {
            u.dp.icons_loading = false;
            for (px, p) in got {
                let img = px.map(|(w, h, px)| Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&px, w, h)));
                u.dp.icons.insert(p, img);
            }
            if u.st().get_modal() == "deep" {
                render(u);
            }
        },
    );
}

/// A row pressed: a game is ticked or not; a console folder is set up.
fn row(u: &mut Ui, i: usize) {
    match u.dp.rows.get(i).cloned() {
        Some(Row::Game(h)) => {
            let on = ticked(u, &h);
            u.dp.picked.insert(h.exe, !on);
            render(u);
        }
        Some(Row::Console(c)) => emulation::set_up(u, c.dir, c.platform),
        _ => {}
    }
}

fn add(u: &mut Ui) {
    let hits: Vec<deep::Hit> = u.dp.rows.iter().filter_map(|r| if let Row::Game(h) = r { Some(h.clone()) } else { None }).filter(|h| ticked(u, h)).collect();
    if hits.is_empty() || u.dp.adding {
        return;
    }
    if let Some(p) = &u.dp.scan {
        p.stop.store(true, Ordering::Relaxed);
    }
    u.dp.adding = true;
    render(u);
    spawn(
        move || library::add_found(&hits),
        |u, n| {
            u.dp.adding = false;
            u.dp.scan = None;
            u.dp.tick.stop();
            u.dp.rows.clear();
            u.dp.model.set_vec(Vec::new());
            u.dp.icons.clear();
            u.close_modal();
            u.toast(&trf!("Games added: {}. Their pictures are on the way.", n), 1);
        },
    );
}

/// For screenshots: the disks, or ("run:folder") what's found in a folder.
pub fn shot(u: &mut Ui, arg: &str) {
    open(u);
    if let Some(dirs) = arg.strip_prefix("run:") {
        u.dp.roots = dirs.split(';').map(|d| (d.to_string(), super::file_name(d), d.to_string(), 0.0, true)).collect();
        start(u);
    }
}
