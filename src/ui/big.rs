//! Big Picture: the game library full screen, for the couch. A controller
//! drives it while it's in front (gamepad/mod.rs sends `Event::Nav`), and so
//! do the arrow keys, Enter and Esc, or the mouse.
//!
//! Speed: each row has only the cards on screen (and one either side), the
//! covers come from the Games page's cache, and a game's background is read
//! only once the pick stays on it a moment.

use super::{BigCard, BigRow, BigWindow, Theme, Ui, games, spawn, with};
use crate::i18n::tr;
use crate::library::{self, Game, art};
use crate::trf;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// Backgrounds kept for going back and forth (each a few MB).
const KEEP_PICTURES: usize = 6;

struct Row {
    title: String,
    ids: Vec<String>,
    focus: usize,
    scroll: usize,
    model: Rc<VecModel<BigCard>>,
}

pub struct Big {
    win: BigWindow,
    hwnd: isize,
    rows: Vec<Row>,
    row: usize,
    rows_model: Rc<VecModel<BigRow>>,
    /// The cards on screen, for covers coming in.
    visible: HashSet<String>,
    /// The game the background and logo are for.
    pictured: String,
    pictures: HashMap<String, (Option<Image>, Option<Image>)>,
    picture_order: Vec<String>,
    show_b: bool,
    wait: slint::Timer,
    clock: slint::Timer,
    toast: slint::Timer,
    was_running: bool,
}

// ---------------------------------------------------------------- opening

/// Opens Big Picture full screen (or brings it to the front).
pub fn open(u: &mut Ui) {
    open_as(u, true);
}

fn open_as(u: &mut Ui, full: bool) {
    if let Some(b) = &u.bp {
        front(b.hwnd);
        return;
    }
    let win = match BigWindow::new() {
        Ok(w) => w,
        Err(e) => {
            crate::log::warn(&format!("big picture: {e}"));
            return;
        }
    };
    let theme = win.global::<Theme>();
    theme.set_rtl(crate::i18n::is_arabic());
    theme.set_style(u.win.global::<Theme>().get_style());
    win.on_nav(|n| {
        let n = n.to_string();
        with(move |u| nav(u, &n))
    });
    win.on_click(|r, i| with(move |u| click(u, r.max(0) as usize, i.max(0) as usize)));
    win.window().on_close_requested(|| {
        with(close);
        slint::CloseRequestResponse::HideWindow
    });
    let rows_model = Rc::new(VecModel::default());
    win.set_rows(ModelRc::from(rows_model.clone()));
    win.set_clock(clock_text().into());
    win.set_empty(tr("No games yet. Add them from the Games page in InputForge.").into());
    let clock = slint::Timer::default();
    clock.start(slint::TimerMode::Repeated, Duration::from_secs(5), || {
        with(|u| {
            if let Some(b) = &u.bp {
                b.win.set_clock(clock_text().into());
            }
        })
    });
    if full {
        win.window().set_fullscreen(true);
    } else {
        win.window().set_size(slint::LogicalSize::new(1600.0, 900.0));
        win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
    }
    let _ = win.show();
    u.bp = Some(Big {
        win,
        hwnd: 0,
        rows: Vec::new(),
        row: 0,
        rows_model,
        visible: HashSet::new(),
        pictured: String::new(),
        pictures: HashMap::new(),
        picture_order: Vec::new(),
        show_b: false,
        wait: slint::Timer::default(),
        clock,
        toast: slint::Timer::default(),
        was_running: !library::track::running().is_empty(),
    });
    rebuild(u);
    // The native window exists once the event loop has run.
    slint::Timer::single_shot(Duration::from_millis(80), move || {
        with(move |u| {
            if let Some(b) = u.bp.as_mut() {
                b.hwnd = hwnd_of(&b.win);
                if full {
                    crate::gamepad::NAV_HWND.store(b.hwnd, std::sync::atomic::Ordering::Relaxed);
                    front(b.hwnd);
                }
            }
        })
    });
}

pub fn close(u: &mut Ui) {
    let Some(b) = u.bp.take() else { return };
    crate::gamepad::NAV_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    let _ = b.win.hide();
    // Not dropped inside its own callback.
    slint::Timer::single_shot(Duration::from_millis(10), move || drop(b));
    if u.page == "games" {
        games::render_list(u);
    }
}

// ---------------------------------------------------------------- the rows

/// Builds the rows from the library, keeping the picked game where it was.
fn rebuild(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let all = library::games();
    let vis: Vec<&Game> = all.iter().filter(|g| !g.hidden && g.listed()).collect();

    let mut recent: Vec<&Game> = vis.iter().copied().filter(|g| g.last_played > 0 && g.installed).collect();
    recent.sort_by(|a, b| b.last_played.cmp(&a.last_played));
    recent.truncate(15);
    let mut fav: Vec<&Game> = vis.iter().copied().filter(|g| g.favorite).collect();
    fav.sort_by(|a, b| a.sort.cmp(&b.sort));
    let mut every = vis.clone();
    every.sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.sort.cmp(&b.sort)));

    let mut lists: Vec<(String, Vec<String>)> = Vec::new();
    let ids = |v: &[&Game]| v.iter().map(|g| g.id.clone()).collect::<Vec<_>>();
    if !recent.is_empty() {
        lists.push((tr("Continue playing"), ids(&recent)));
    }
    if !fav.is_empty() {
        lists.push((tr("Favorites"), ids(&fav)));
    }
    for c in library::collections() {
        let mut v: Vec<&Game> = vis.iter().copied().filter(|g| g.in_collection(&c)).collect();
        v.sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.sort.cmp(&b.sort)));
        if !v.is_empty() {
            lists.push((c, ids(&v)));
        }
    }
    if !every.is_empty() {
        lists.push((trf!("All games ({})", every.len()), ids(&every)));
    }

    let picked_row_title = b.rows.get(b.row).map(|r| r.title.clone());
    let mut rows = Vec::new();
    for (i, (title, ids)) in lists.into_iter().enumerate() {
        // The same row as before (by its place): its pick stays on the same game.
        let (focus, scroll, model) = match b.rows.get(i) {
            Some(old) => {
                let id = old.ids.get(old.focus);
                let f = id.and_then(|id| ids.iter().position(|x| x == id)).unwrap_or(old.focus.min(ids.len().saturating_sub(1)));
                (f, old.scroll, old.model.clone())
            }
            None => (0, 0, Rc::new(VecModel::default())),
        };
        rows.push(Row { title, ids, focus, scroll, model });
    }
    b.row = picked_row_title.and_then(|t| rows.iter().position(|r| r.title == t)).unwrap_or(b.row).min(rows.len().saturating_sub(1));
    b.rows = rows;
    while b.rows_model.row_count() > b.rows.len() {
        b.rows_model.remove(b.rows_model.row_count() - 1);
    }
    render(u);
}

/// Draws the rows around the picked one and what's known about the pick.
fn render(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let size = b.win.window().size().to_logical(b.win.window().scale_factor());
    let s = (size.height / 1080.0).min(size.width / 1600.0).max(0.3);
    let fit = (((size.width - 90.0 * s) / (230.0 * s)).floor() as usize).max(3);
    let row = b.row;
    // What each row shows: (row, ids on screen with their place).
    let mut plan: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
    for (i, r) in b.rows.iter_mut().enumerate() {
        let len = r.ids.len();
        if r.focus < r.scroll + 1 {
            r.scroll = r.focus.saturating_sub(1);
        }
        if r.focus + 2 > r.scroll + fit {
            r.scroll = (r.focus + 2).saturating_sub(fit);
        }
        r.scroll = r.scroll.min(len.saturating_sub(fit.saturating_sub(1)));
        let near = i + 1 >= row && i <= row + 2;
        let cards = if near {
            let from = r.scroll.saturating_sub(1);
            let to = (r.scroll + fit + 1).min(len);
            (from..to).map(|k| (k, r.ids[k].clone())).collect()
        } else {
            Vec::new()
        };
        plan.push((i, cards));
    }
    let running = library::track::running();
    let mut built: Vec<(usize, Vec<BigCard>)> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    for (i, cards) in &plan {
        let mut v = Vec::new();
        for (k, id) in cards {
            if let Some(g) = library::get(id) {
                let on = running.iter().any(|r| r == id);
                v.push(BigCard { idx: *k as i32, g: games::card(u, &g, on) });
            }
        }
        built.push((*i, v));
    }
    // Covers: the picked row first, then the one below, then above.
    for want in [row, row + 1, row.wrapping_sub(1), row + 2] {
        if let Some((_, cards)) = plan.iter().find(|(i, _)| *i == want) {
            order.extend(cards.iter().map(|(_, id)| id.clone()));
        }
    }
    let cur_id = u.bp.as_ref().and_then(|b| b.rows.get(b.row)).and_then(|r| r.ids.get(r.focus)).cloned();
    let cur = cur_id.as_deref().and_then(library::get);
    let cur_card = cur.as_ref().map(|g| games::card(u, g, running.iter().any(|r| *r == g.id)));

    let Some(b) = u.bp.as_mut() else { return };
    b.visible = order.iter().cloned().collect();
    for (i, cards) in built {
        let r = &b.rows[i];
        set_rows(&r.model, cards);
        let br = BigRow {
            title: r.title.as_str().into(),
            cards: ModelRc::from(r.model.clone()),
            count: r.ids.len() as i32,
            focus: r.focus as i32,
            scroll: r.scroll as i32,
        };
        if i < b.rows_model.row_count() {
            b.rows_model.set_row_data(i, br);
        } else {
            b.rows_model.push(br);
        }
    }
    b.win.set_cur_row(row as i32);
    b.win.set_playstation(crate::gamepad::live().playstation);
    if let (Some(g), Some(c)) = (&cur, cur_card) {
        b.win.set_cur(c);
        b.win.set_meta(meta(g, running.iter().any(|r| *r == g.id)).into());
        let mut extra: Vec<String> = Vec::new();
        let gs = games::genres(g);
        if !gs.is_empty() {
            extra.push(gs.join(if crate::i18n::is_arabic() { "، " } else { ", " }));
        }
        if g.year > 0 {
            extra.push(g.year.to_string());
        }
        if !g.developer.is_empty() {
            extra.push(g.developer.clone());
        }
        b.win.set_genres(extra.join("  ·  ").into());
    }
    if let Some(id) = cur_id {
        picture(u, &id);
    }
    games::want_ids(u, order);
}

/// Changes a row's cards in place, so cards that stay keep their elements.
fn set_rows(m: &VecModel<BigCard>, rows: Vec<BigCard>) {
    while m.row_count() > rows.len() {
        m.remove(m.row_count() - 1);
    }
    let have = m.row_count();
    for (i, r) in rows.into_iter().enumerate() {
        if i >= have {
            m.push(r);
        } else if m.row_data(i).as_ref() != Some(&r) {
            m.set_row_data(i, r);
        }
    }
}

fn meta(g: &Game, running: bool) -> String {
    if running {
        return tr("Playing now");
    }
    let mut v = Vec::new();
    if !g.installed {
        v.push(tr("Not installed"));
    }
    if g.playtime >= 60 {
        v.push(trf!("Played {}", games::duration(g.playtime)));
    }
    if g.last_played > 0 {
        v.push(games::ago(g.last_played));
    }
    if v.is_empty() {
        v.push(games::source_name(g));
    }
    v.join("  ·  ")
}

// ---------------------------------------------------------------- backgrounds

/// The picked game's background and logo: at once when read before,
/// otherwise once the pick stays on it a moment (scrolling fast reads none).
fn picture(u: &mut Ui, id: &str) {
    let Some(b) = u.bp.as_mut() else { return };
    if b.pictured == id {
        return;
    }
    b.pictured = id.to_string();
    if let Some((hero, logo)) = b.pictures.get(id).cloned() {
        show_picture(b, hero, logo);
        return;
    }
    // The logo goes at once (the name shows meanwhile).
    b.win.set_has_logo(false);
    let id = id.to_string();
    b.wait.start(slint::TimerMode::SingleShot, Duration::from_millis(160), move || {
        let id = id.clone();
        with(move |u| load_picture(u, id))
    });
}

fn load_picture(u: &mut Ui, id: String) {
    let Some(g) = library::get(&id) else { return };
    let width = u.bp.as_ref().map(|b| b.win.window().size().width).unwrap_or(1920).clamp(640, 2560);
    spawn(
        move || {
            let hero = art::path(&g, art::Pic::Hero).and_then(|p| image::open(p).ok()).map(|i| {
                let i = if i.width() > width { i.resize(width, width, image::imageops::FilterType::Triangle) } else { i };
                let rgb = i.to_rgb8();
                let (w, h) = rgb.dimensions();
                SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(rgb.as_raw(), w, h)
            });
            let logo = art::path(&g, art::Pic::Logo).and_then(|p| image::open(p).ok()).map(|i| {
                let i = if i.width() > 1000 { i.resize(1000, 1000, image::imageops::FilterType::Triangle) } else { i };
                let rgba = i.to_rgba8();
                let (w, h) = rgba.dimensions();
                SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h)
            });
            (hero, logo)
        },
        move |u, (hero, logo)| {
            let Some(b) = u.bp.as_mut() else { return };
            let hero = hero.map(Image::from_rgb8);
            let logo = logo.map(Image::from_rgba8);
            b.pictures.insert(id.clone(), (hero.clone(), logo.clone()));
            b.picture_order.retain(|x| *x != id);
            b.picture_order.push(id.clone());
            if b.picture_order.len() > KEEP_PICTURES {
                let old = b.picture_order.remove(0);
                b.pictures.remove(&old);
            }
            if b.pictured == id {
                show_picture(b, hero, logo);
            }
        },
    );
}

/// The new background fades in over the last one.
fn show_picture(b: &mut Big, hero: Option<Image>, logo: Option<Image>) {
    let has = hero.is_some();
    let img = hero.unwrap_or_default();
    if b.show_b {
        b.win.set_bg_a(img);
        b.win.set_has_a(has);
    } else {
        b.win.set_bg_b(img);
        b.win.set_has_b(has);
    }
    b.show_b = !b.show_b;
    b.win.set_show_b(b.show_b);
    b.win.set_has_logo(logo.is_some());
    b.win.set_logo(logo.unwrap_or_default());
}

// ---------------------------------------------------------------- input

/// A controller button, or its key: Left, Right, Up, Down, LB, RB, A, B, Y.
pub fn nav(u: &mut Ui, name: &str) {
    let Some(b) = u.bp.as_mut() else { return };
    // Right to left, the first game is on the right.
    let name = match (name, crate::i18n::is_arabic()) {
        ("Left", true) => "Right",
        ("Right", true) => "Left",
        (n, _) => n,
    };
    let step: isize = match name {
        "Left" => -1,
        "Right" => 1,
        "LB" => -5,
        "RB" => 5,
        _ => 0,
    };
    if step != 0 {
        if let Some(r) = b.rows.get_mut(b.row) {
            let f = (r.focus as isize + step).clamp(0, r.ids.len() as isize - 1).max(0) as usize;
            if f == r.focus {
                return;
            }
            r.focus = f;
        }
        return render(u);
    }
    match name {
        "Up" | "Down" => {
            let to = if name == "Up" { b.row.checked_sub(1) } else { Some(b.row + 1).filter(|r| *r < b.rows.len()) };
            let Some(to) = to else { return };
            // The same place on screen in the new row.
            let col = b.rows[b.row].focus.saturating_sub(b.rows[b.row].scroll);
            let r = &mut b.rows[to];
            r.focus = (r.scroll + col).min(r.ids.len().saturating_sub(1));
            b.row = to;
            render(u);
        }
        "A" => play(u),
        "Y" => {
            if let Some(id) = current(b) {
                let fav = library::get(&id).is_some_and(|g| g.favorite);
                library::set_favorite(&id, !fav);
            }
        }
        "B" => close(u),
        _ => {}
    }
}

fn click(u: &mut Ui, row: usize, idx: usize) {
    let Some(b) = u.bp.as_mut() else { return };
    if row == b.row && b.rows.get(row).is_some_and(|r| r.focus == idx) {
        return play(u);
    }
    if let Some(r) = b.rows.get_mut(row) {
        r.focus = idx.min(r.ids.len().saturating_sub(1));
        b.row = row;
    }
    render(u);
}

fn current(b: &Big) -> Option<String> {
    b.rows.get(b.row).and_then(|r| r.ids.get(r.focus)).cloned()
}

fn play(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let Some(id) = current(b) else { return };
    if library::track::is_running(&id) {
        return;
    }
    let Some(g) = library::get(&id) else { return };
    toast(b, &games::starting_text(&g), 4000);
    spawn(
        move || library::play(&id).err(),
        |u, err| {
            if let (Some(e), Some(b)) = (err, u.bp.as_mut()) {
                toast(b, &e, 5000);
            }
        },
    );
}

fn toast(b: &mut Big, text: &str, ms: u64) {
    b.win.set_toast(text.into());
    b.toast.start(slint::TimerMode::SingleShot, Duration::from_millis(ms), || {
        with(|u| {
            if let Some(b) = &u.bp {
                b.win.set_toast("".into());
            }
        })
    });
}

// ---------------------------------------------------------------- from elsewhere

/// The library changed: new rows; a game that just closed brings Big Picture back.
pub fn changed(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let running = !library::track::running().is_empty();
    if b.was_running && !running {
        front(b.hwnd);
    }
    b.was_running = running;
    rebuild(u);
}

/// A cover came in (or was let go): redraw if it's on screen.
pub fn cover_changed(u: &mut Ui, id: &str) {
    if u.bp.as_ref().is_some_and(|b| b.visible.contains(id)) {
        render(u);
    }
}

fn clock_text() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{}:{:02}", t.wHour, t.wMinute)
}

fn hwnd_of(win: &BigWindow) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match win.window().window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Brings the window to the front, even when another app has it (Windows
/// only lets the app in front do that, so for a moment this thread joins its input).
fn front(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SW_RESTORE, SetForegroundWindow, ShowWindow};
    unsafe {
        let h = windows::Win32::Foundation::HWND(hwnd as _);
        let fg = GetForegroundWindow();
        let them = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let joined = them != 0 && them != me && AttachThreadInput(me, them, true).as_bool();
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if joined {
            let _ = AttachThreadInput(me, them, false);
        }
    }
}

/// A development picture of it (`--shot big <png> ar|en`).
pub fn shot(out: String) {
    with(|u| open_as(u, false));
    slint::Timer::single_shot(Duration::from_millis(1800), move || {
        with(move |u| {
            render(u);
            if let Some(b) = &u.bp {
                match b.win.window().take_snapshot() {
                    Ok(img) => {
                        let png = crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes());
                        let _ = std::fs::write(&out, png);
                    }
                    Err(e) => eprintln!("snapshot: {e}"),
                }
            }
            std::process::exit(0);
        })
    });
}
