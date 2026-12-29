//! Big Picture: the game library full screen, for the couch. A controller
//! drives it while it's in front (gamepad/mod.rs sends `Event::Nav`), and so
//! do the keyboard and the mouse.
//!
//! Three views (rows, the library's grid, a game's page) with menus, a
//! search with its own keyboard, and screenshots over them.
//!
//! Speed: a row or the grid has a fixed number of places for cards. Game `i`
//! goes in place `i % places` and stays there while it's near the screen, so
//! moving along sets only the cards that come in; the window moves what holds
//! them (big.slint). Covers come from the Games page's cache, and a game's
//! background is read only once the pick stays on it a moment.

use super::{BigCard, BigFact, BigFrames, BigHint, BigItem, BigKey, BigRow, BigWindow, Icons, Theme, Ui, games, spawn, with};
use crate::i18n::tr;
use crate::library::{self, Game, art, track};
use crate::trf;
use serde_json::json;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Backgrounds kept for going back and forth (each a few MB).
const KEEP_PICTURES: usize = 6;
/// Cards kept past each end of what shows (the list glides after the pick).
const SPARE: usize = 3;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Home,
    Library,
    Game,
}

/// The tabs at the top: the rows, then ways to look at the whole library.
#[derive(Clone, PartialEq)]
enum Tab {
    Home,
    All,
    Installed,
    Favorites,
    From(String),
    Collection(String),
    Hidden,
}

/// Cards in places of their own (see the top).
struct Places {
    model: Rc<VecModel<BigCard>>,
    /// Which game is in each place (-1 none).
    has: Vec<i64>,
}

impl Places {
    fn new() -> Places {
        Places { model: Rc::new(VecModel::default()), has: Vec::new() }
    }

    /// Puts games `range` of `ids` in their places: only those not there
    /// already, or all of them when `all`.
    fn fill(&mut self, u: &Lists, ids: &[String], range: std::ops::Range<usize>, places: usize, all: bool, card: &dyn Fn(&Game) -> super::GameCard) {
        let mut all = all;
        if self.has.len() != places {
            self.has = vec![-1; places];
            self.model.set_vec(vec![BigCard { idx: -1, ..Default::default() }; places]);
            all = true;
        }
        if all {
            for k in 0..places {
                let there = self.has[k];
                if there >= 0 && !range.contains(&(there as usize)) {
                    self.has[k] = -1;
                    self.model.set_row_data(k, BigCard { idx: -1, ..Default::default() });
                }
            }
        }
        for i in range {
            let k = i % places;
            if (all || self.has[k] != i as i64)
                && let Some(g) = u.get(&ids[i])
            {
                self.has[k] = i as i64;
                let new = BigCard { idx: i as i32, g: card(g) };
                if self.model.row_data(k).as_ref() != Some(&new) {
                    self.model.set_row_data(k, new);
                }
            }
        }
    }
}

struct Row {
    title: String,
    ids: Vec<String>,
    focus: usize,
    scroll: usize,
    cards: Places,
}

/// The library as the full screen shows it: each game once, with its copies.
#[derive(Default)]
struct Lists {
    all: Vec<Entry>,
    at: HashMap<String, usize>,
}

struct Entry {
    g: Game,
    from: Vec<String>,
}

impl Lists {
    fn get(&self, id: &str) -> Option<&Game> {
        self.at.get(id).map(|i| &self.all[*i].g)
    }
}

/// What a menu's line does.
#[derive(Clone, PartialEq)]
enum Act {
    Close,
    Open(Kind),
    Page(String),
    Play(String),
    Copy(String),
    Favorite(String),
    Hide(String),
    InCollection(String, String),
    Desktop(String),
    Search,
    Random,
    Scan,
    Minimize,
    Exit,
    Sort(i64),
    Size,
    Screen,
    Sound,
    Swap,
    Do(Power),
}

#[derive(Clone, Copy, PartialEq)]
enum Power {
    Sleep,
    Restart,
    Off,
    SignOut,
    Lock,
}

#[derive(Clone, PartialEq)]
enum Kind {
    Main,
    Settings,
    Power,
    Ask(Power),
    Sort,
    Game(String),
    Copies(String),
    Collections(String),
}

struct Menu {
    kind: Kind,
    title: String,
    note: String,
    items: Vec<(BigItem, Act)>,
    at: usize,
}

/// A key on screen: what it types, or what it does.
#[derive(Clone, PartialEq)]
enum KeyDoes {
    Type(char),
    Language,
    Erase,
    Done,
}

pub struct Big {
    win: BigWindow,
    hwnd: isize,
    view: View,
    lists: Lists,
    // The rows.
    rows: Vec<Row>,
    row: usize,
    rows_model: Rc<VecModel<BigRow>>,
    // The library.
    tabs: Vec<(Tab, usize)>,
    tab: Tab,
    ids: Vec<String>,
    at: usize,
    top: usize,
    grid: Places,
    jump: i32,
    searching: bool,
    typing: bool,
    query: String,
    keys: Vec<(BigKey, KeyDoes)>,
    key: usize,
    arabic_keys: bool,
    /// Where the pick was before searching or opening a page.
    before: (View, Tab, usize),
    // A game's page.
    game: String,
    button: usize,
    buttons: Vec<Act>,
    shots: Vec<std::path::PathBuf>,
    shots_of: String,
    shot: Option<usize>,
    viewing: bool,
    menu: Vec<Menu>,
    /// The game the background and logo are for.
    pictured: String,
    pictures: HashMap<String, (Option<Image>, Option<Image>)>,
    picture_order: Vec<String>,
    show_b: bool,
    /// 0 an Xbox controller, 1 a PlayStation one, 2 the keyboard.
    pad: i32,
    /// The size the cards' frames were drawn for (a row's, the grid's).
    framed: [(u32, u32); 2],
    wait: slint::Timer,
    again: slint::Timer,
    _clock: slint::Timer,
    _frames: Option<slint::Timer>,
    toast: slint::Timer,
    was_running: bool,
    /// The main window was open: it comes back after this one.
    main: bool,
}

/// Sizes on screen, worked out here and in big.slint the same way.
struct Sizes {
    /// One design pixel, in the screen's.
    px: f32,
    /// Cards on a row that show whole.
    fit: usize,
    step: f32,
    cols: usize,
    card: f32,
    line: f32,
    /// The grid's rows that show whole.
    lines: usize,
}

fn sizes(b: &Big, size: i64) -> Sizes {
    let w = b.win.window().size().to_logical(b.win.window().scale_factor());
    let s = (w.height / 1080.0).min(w.width / 1600.0).max(0.3);
    let inner = w.width - 180.0 * s;
    let gap = 26.0 * s;
    let want = [170.0, 215.0, 280.0][size.clamp(0, 2) as usize] * s;
    let cols = (((inner + gap) / (want + gap)).floor() as usize).max(3);
    let card = (inner - (cols - 1) as f32 * gap) / cols as f32;
    let line = card * 1.5 + gap;
    let tall = w.height - 116.0 * s - if b.typing { 440.0 } else { 72.0 } * s;
    Sizes {
        px: s * b.win.window().scale_factor(),
        fit: (((w.width - 90.0 * s) / (230.0 * s)).floor() as usize).max(3),
        step: 230.0 * s,
        cols,
        card,
        line,
        lines: (((tall + gap - 14.0 * s) / line).floor() as usize).max(1),
    }
}

fn setting(u: &Ui, key: &str, or: i64) -> i64 {
    let v = &u.doc["settings"][key];
    v.as_i64().or_else(|| v.as_bool().map(i64::from)).unwrap_or(or)
}

fn keep(u: &mut Ui, key: &'static str, value: serde_json::Value) {
    u.doc["settings"][key] = value.clone();
    spawn(move || crate::api::handle("setSetting", &json!({ "key": key, "value": value })), |_, _| {});
}

// ---------------------------------------------------------------- opening

/// Opens Big Picture full screen (or brings it to the front).
pub fn open(u: &mut Ui) {
    open_as(u, true);
}

fn open_as(u: &mut Ui, full: bool) {
    if let Some(b) = &u.bp {
        super::clips::bring_front(b.hwnd);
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
    win.on_key(|n, t| {
        let (n, t) = (n.to_string(), t.to_string());
        with(move |u| key(u, &n, &t))
    });
    win.on_click(|r, i| with(move |u| click(u, r.max(0) as usize, i.max(0) as usize)));
    win.on_click_grid(|i| with(move |u| click_grid(u, i.max(0) as usize)));
    win.on_right_click(|r, i| with(move |u| right_click(u, r, i.max(0) as usize)));
    win.on_pick_tab(|i| with(move |u| pick_tab(u, i.max(0) as usize)));
    win.on_pick_menu(|i| {
        with(move |u| {
            if let Some(m) = u.bp.as_mut().and_then(|b| b.menu.last_mut()) {
                m.at = i.max(0) as usize;
                act(u);
            }
        })
    });
    win.on_pick_button(|i| {
        with(move |u| {
            if let Some(b) = u.bp.as_mut() {
                (b.button, b.shot) = (i.max(0) as usize, None);
                press(u);
            }
        })
    });
    win.on_pick_shot(|i| {
        with(move |u| {
            if let Some(b) = u.bp.as_mut() {
                b.shot = Some(i.max(0) as usize);
                view_shot(u);
            }
        })
    });
    win.on_pick_key(|i| {
        with(move |u| {
            if let Some(b) = u.bp.as_mut() {
                b.key = i.max(0) as usize;
                press_key(u);
            }
        })
    });
    win.on_wheel(|d| with(move |u| wheel(u, d)));
    win.window().on_close_requested(|| {
        with(close);
        slint::CloseRequestResponse::HideWindow
    });
    let rows_model = Rc::new(VecModel::default());
    win.set_rows(ModelRc::from(rows_model.clone()));
    let clock = slint::Timer::default();
    clock.start(slint::TimerMode::Repeated, Duration::from_secs(5), || with(tick));
    if full {
        // The screen chosen in its settings: full screen fills the one it's on.
        let screens = crate::overlay::monitors();
        if let Some(r) = screens.get(setting(u, "BigScreen", 0).max(0) as usize).filter(|_| screens.len() > 1) {
            win.window().set_position(slint::PhysicalPosition::new(r.left + 50, r.top + 50));
        }
        win.window().set_fullscreen(true);
    } else {
        win.window().set_size(slint::LogicalSize::new(1600.0, 900.0));
        win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
    }
    let _ = win.show();
    // The main window goes away meanwhile: Slint draws every window it has on
    // screen for as long as anything moves, so behind this one it would take
    // half of its frames.
    let main = u.win.window().is_visible();
    if main {
        u.on_hide();
        let _ = u.win.hide();
    }
    let grid = Places::new();
    win.set_grid(ModelRc::from(grid.model.clone()));
    let live = crate::gamepad::live();
    let frames = if full { super::perf::note(win.window(), "the full screen") } else { None };
    u.bp = Some(Big {
        _frames: frames,
        win,
        hwnd: 0,
        view: View::Home,
        lists: Lists::default(),
        rows: Vec::new(),
        row: 0,
        rows_model,
        tabs: Vec::new(),
        tab: Tab::Home,
        ids: Vec::new(),
        at: 0,
        top: 0,
        grid,
        jump: 0,
        searching: false,
        typing: false,
        query: String::new(),
        keys: Vec::new(),
        key: 0,
        arabic_keys: false,
        before: (View::Home, Tab::Home, 0),
        game: String::new(),
        button: 0,
        buttons: Vec::new(),
        shots: Vec::new(),
        shots_of: String::new(),
        shot: None,
        viewing: false,
        menu: Vec::new(),
        pictured: String::new(),
        pictures: HashMap::new(),
        picture_order: Vec::new(),
        show_b: false,
        pad: if !live.connected { 2 } else { live.playstation as i32 },
        framed: [(0, 0); 2],
        wait: slint::Timer::default(),
        again: slint::Timer::default(),
        _clock: clock,
        toast: slint::Timer::default(),
        was_running: !track::running().is_empty(),
        main,
    });
    tick(u);
    rebuild(u);
    // The native window exists once the event loop has run.
    slint::Timer::single_shot(Duration::from_millis(80), move || {
        with(move |u| {
            if let Some(b) = u.bp.as_mut() {
                b.hwnd = hwnd_of(&b.win);
                if full {
                    crate::gamepad::NAV_HWND.store(b.hwnd, std::sync::atomic::Ordering::Relaxed);
                    super::clips::bring_front(b.hwnd);
                }
                // Its size is known now.
                render(u, true);
            }
        })
    });
}

pub fn close(u: &mut Ui) {
    let Some(b) = u.bp.take() else { return };
    crate::gamepad::NAV_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    let _ = b.win.hide();
    let main = b.main;
    // Not dropped inside its own callback.
    slint::Timer::single_shot(Duration::from_millis(10), move || drop(b));
    if main {
        u.show();
    }
}

/// It's open and the main window isn't: what's behind needn't keep up (it's
/// drawn again when it shows).
pub fn alone(u: &Ui) -> bool {
    u.bp.is_some() && !u.win.window().is_visible()
}

/// Every few seconds: the time and the batteries.
fn tick(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    b.win.set_clock(clock_text().into());
    let live = crate::gamepad::live();
    let text = match (live.connected, live.battery) {
        (true, 0) => tr("Empty"),
        (true, 1) => tr("Low"),
        (true, 2) => tr("Half"),
        (true, 3) => tr("Full"),
        _ => String::new(),
    };
    b.win.set_battery(text.into());
    let mut p = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    let ok = unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut p) }.is_ok();
    // 128: the PC has none.
    let pc = if ok && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100 { format!("{}%", p.BatteryLifePercent) } else { String::new() };
    b.win.set_pc_battery(pc.into());
}

// ---------------------------------------------------------------- the lists

/// Reads the library again, keeping the picked games where they were.
fn rebuild(u: &mut Ui) {
    let sort = setting(u, "BigSort", 0);
    let Some(b) = u.bp.as_mut() else { return };
    let all = library::games();
    let running = track::running();
    let mut lists = Lists::default();
    for hidden in [false, true] {
        let some: Vec<&Game> = all.iter().filter(|g| g.listed() && g.hidden == hidden).collect();
        for copies in games::group(&some, &running) {
            let mut from: Vec<String> = Vec::new();
            for c in &copies {
                let n = games::source_name(c);
                if !from.contains(&n) {
                    from.push(n);
                }
            }
            let g = games::merged(&copies);
            lists.at.insert(g.id.clone(), lists.all.len());
            lists.all.push(Entry { g, from });
        }
    }
    let shown: Vec<&Entry> = lists.all.iter().filter(|e| !e.g.hidden).collect();

    // The rows.
    let mut rows: Vec<(String, Vec<&Game>)> = Vec::new();
    let mut recent: Vec<&Game> = shown.iter().map(|e| &e.g).filter(|g| g.last_played > 0 && g.installed).collect();
    let on = |g: &Game| running.contains(&g.id);
    recent.sort_by(|a, b| on(b).cmp(&on(a)).then(b.last_played.cmp(&a.last_played)));
    recent.truncate(15);
    rows.push((tr("Continue playing"), recent));
    let since = library::now() - 30 * 86400;
    let mut new: Vec<&Game> = shown.iter().map(|e| &e.g).filter(|g| g.added > since && g.last_played == 0).collect();
    new.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| a.sort.cmp(&b.sort)));
    // A library just filled is all new: that says nothing.
    if new.len() < shown.len() / 2 {
        new.truncate(20);
        rows.push((tr("New in your library"), new));
    }
    let named = |mut v: Vec<&'_ Game>| {
        v.sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.sort.cmp(&b.sort)));
        v.into_iter().map(|g| g.id.clone()).collect::<Vec<_>>()
    };
    let mut ready: Vec<(String, Vec<String>)> = rows.into_iter().map(|(t, v)| (t, v.into_iter().map(|g| g.id.clone()).collect())).collect();
    ready.push((tr("Favorites"), named(shown.iter().map(|e| &e.g).filter(|g| g.favorite).collect())));
    ready.push((tr("Installed"), named(shown.iter().map(|e| &e.g).filter(|g| g.installed).collect())));
    let colls = library::collections();
    for c in &colls {
        ready.push((c.clone(), named(shown.iter().map(|e| &e.g).filter(|g| g.in_collection(c)).collect())));
    }
    ready.retain(|r| !r.1.is_empty());
    let was = b.rows.get(b.row).map(|r| r.title.clone());
    let mut old: Vec<Row> = std::mem::take(&mut b.rows);
    b.rows = ready
        .into_iter()
        .map(|(title, ids)| match old.iter().position(|r| r.title == title) {
            Some(i) => {
                let r = old.remove(i);
                let id = r.ids.get(r.focus);
                let focus = id.and_then(|id| ids.iter().position(|x| x == id)).unwrap_or(r.focus).min(ids.len() - 1);
                Row { title, ids, focus, scroll: r.scroll, cards: r.cards }
            }
            None => Row { title, ids, focus: 0, scroll: 0, cards: Places::new() },
        })
        .collect();
    b.row = was.and_then(|t| b.rows.iter().position(|r| r.title == t)).unwrap_or(b.row).min(b.rows.len().saturating_sub(1));

    // The tabs.
    let count = |f: &dyn Fn(&Entry) -> bool| shown.iter().filter(|e| f(e)).count();
    let mut tabs = vec![(Tab::Home, 0), (Tab::All, shown.len()), (Tab::Installed, count(&|e| e.g.installed)), (Tab::Favorites, count(&|e| e.g.favorite))];
    let mut from: Vec<(String, usize)> = Vec::new();
    for e in &shown {
        for f in &e.from {
            match from.iter_mut().find(|x| x.0 == *f) {
                Some(x) => x.1 += 1,
                None => from.push((f.clone(), 1)),
            }
        }
    }
    from.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if from.len() > 1 {
        tabs.extend(from.into_iter().map(|(n, c)| (Tab::From(n), c)));
    }
    tabs.extend(colls.iter().map(|c| (Tab::Collection(c.clone()), count(&|e| e.g.in_collection(c)))));
    tabs.push((Tab::Hidden, lists.all.len() - shown.len()));
    tabs.retain(|(t, n)| *n > 0 || matches!(t, Tab::Home | Tab::All) || *t == b.tab);
    b.tabs = tabs;
    b.lists = lists;
    let picked = b.ids.get(b.at).cloned();
    list(b, sort);
    if let Some(i) = picked.and_then(|id| b.ids.iter().position(|x| *x == id)) {
        b.at = i;
    }
    b.at = b.at.min(b.ids.len().saturating_sub(1));
    if b.view == View::Game && b.lists.get(&b.game).is_none() {
        b.view = b.before.0;
    }
    render(u, true);
    refresh_menu(u);
}

/// The grid's games: the tab's, or what the search finds.
fn list(b: &mut Big, sort: i64) {
    let q = b.query.trim().to_lowercase();
    let mut v: Vec<&Entry> = b
        .lists
        .all
        .iter()
        .filter(|e| {
            if b.searching {
                return !e.g.hidden && (q.is_empty() || e.g.sort.contains(&q) || e.g.name.to_lowercase().contains(&q));
            }
            e.g.hidden == (b.tab == Tab::Hidden)
                && match &b.tab {
                    Tab::Installed => e.g.installed,
                    Tab::Favorites => e.g.favorite,
                    Tab::From(f) => e.from.contains(f),
                    Tab::Collection(c) => e.g.in_collection(c),
                    _ => true,
                }
        })
        .collect();
    if b.searching && !q.is_empty() {
        // Names starting with it first.
        v.sort_by(|x, y| y.g.sort.starts_with(&q).cmp(&x.g.sort.starts_with(&q)).then(y.g.installed.cmp(&x.g.installed)).then_with(|| x.g.sort.cmp(&y.g.sort)));
    } else {
        v.sort_by(|x, y| {
            let (x, y) = (&x.g, &y.g);
            y.installed
                .cmp(&x.installed)
                .then_with(|| match sort {
                    0 => y.last_played.cmp(&x.last_played),
                    2 => y.playtime.cmp(&x.playtime),
                    3 => y.added.cmp(&x.added),
                    _ => std::cmp::Ordering::Equal,
                })
                .then_with(|| x.sort.cmp(&y.sort))
        });
    }
    b.ids = v.into_iter().map(|e| e.g.id.clone()).collect();
}

// ---------------------------------------------------------------- drawing

/// Puts what changed on screen. `all`: the games themselves may have changed,
/// not only the pick.
fn render(u: &mut Ui, all: bool) {
    let (size, sort) = (setting(u, "BigSize", 1), setting(u, "BigSort", 0));
    let swap = setting(u, "BigSwap", 0) != 0;
    // Out of `u` for a moment: its cards are made from the covers in there.
    let Some(mut b) = u.bp.take() else { return };
    let z = sizes(&b, size);
    let running = track::running();
    let mut order: Vec<String> = Vec::new();
    let scale = b.win.window().scale_factor();
    for (i, w) in [200.0 * z.px, z.card * scale].into_iter().enumerate() {
        let want = (w.round() as u32, (w * 1.5).round() as u32);
        if b.framed[i] != want {
            b.framed[i] = want;
            let f = frames(want.0, want.1, z.px, &b.win.global::<Icons>().get_star());
            if i == 0 { b.win.set_row_frames(f) } else { b.win.set_grid_frames(f) }
        }
    }
    {
        let card = |g: &Game| games::big_card(u, g, running.contains(&g.id));
        match b.view {
            View::Home => fill_rows(&mut b, &z, all, &card, &mut order),
            View::Library => fill_grid(&mut b, &z, all, &card, &mut order),
            View::Game => {}
        }
    }
    let id = current(&b);
    b.win.set_view(match b.view {
        View::Home => 0,
        View::Library => 1,
        View::Game => 2,
    });
    if let Some(g) = id.as_ref().and_then(|id| b.lists.get(id)) {
        let on = running.contains(&g.id);
        b.win.set_name(g.name.as_str().into());
        b.win.set_playing(on);
        b.win.set_meta(meta(g, on).into());
        b.win.set_tint(games::tint(&g.id));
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
        b.win.set_genres(if b.view == View::Game { String::new() } else { extra.join("  ·  ") }.into());
    } else {
        b.win.set_name("".into());
        b.win.set_meta("".into());
        b.win.set_genres("".into());
    }
    let nothing = match b.view {
        View::Home if b.rows.is_empty() => tr("No games yet. Add them from the Games page in InputForge."),
        View::Library if b.ids.is_empty() && b.searching => tr("Nothing matches your search."),
        View::Library if b.ids.is_empty() => tr("No games here yet."),
        _ => String::new(),
    };
    b.win.set_empty(nothing.into());
    b.win.set_scanning(library::scanning());
    b.win.set_pad(b.pad);
    b.win.set_swap(swap);
    b.win.set_searching(b.searching);
    b.win.set_typing(b.typing);
    b.win.set_query(b.query.as_str().into());
    b.win.set_found(if b.searching { trf!("{} games", b.ids.len()) } else { String::new() }.into());
    if all {
        show_tabs(&b);
    }
    if b.typing {
        show_keys(&mut b);
    }
    show_hints(&b, sort);
    let view = b.view;
    u.bp = Some(b);
    if let Some(id) = id
        && view != View::Library
    {
        picture(u, &id);
    }
    if view == View::Game {
        show_page(u);
    }
    if !order.is_empty() {
        games::want_pictures(u, &order);
    }
}

/// The cards' frames over their covers: black outside the cut corners, the
/// edge (grey, or red and thicker when picked), and the favorites' star.
fn frames(w: u32, h: u32, s: f32, star: &str) -> BigFrames {
    use tiny_skia::{FillRule, PathBuilder, Pixmap, Transform};
    let (fw, fh) = (w as f32, h as f32);
    let one = |on: bool, fav: bool| {
        let Some(mut pm) = Pixmap::new(w.max(1), h.max(1)) else { return Image::default() };
        let edge = if on { 6.0 } else { 3.0 } * s;
        let cut = 22.0 * s;
        let shape = |p: &mut PathBuilder, e: f32| {
            // Its cut corners go in by the same thickness as its sides.
            let c = cut - e * 0.586;
            p.move_to(e + c, e);
            p.line_to(fw - e, e);
            p.line_to(fw - e, fh - e - c);
            p.line_to(fw - e - c, fh - e);
            p.line_to(e, fh - e);
            p.line_to(e, e + c);
            p.close();
        };
        let mut fill = |rgb: (u8, u8, u8), draw: &dyn Fn(&mut PathBuilder)| {
            let mut p = PathBuilder::new();
            draw(&mut p);
            if let Some(p) = p.finish() {
                pm.fill_path(&p, &crate::overlay::paint(crate::overlay::rgba(rgb, 255)), FillRule::EvenOdd, Transform::identity(), None);
            }
        };
        fill(if on { (0xff, 0x2a, 0x45) } else { (0x24, 0x25, 0x2b) }, &|p| {
            shape(p, 0.0);
            shape(p, edge);
        });
        fill((0, 0, 0), &|p| {
            for (x, y, dx, dy) in [(-1.0, -1.0, 1.0, 1.0), (fw + 1.0, fh + 1.0, -1.0, -1.0)] {
                p.move_to(x, y);
                p.line_to(x + dx * (cut + 2.0), y);
                p.line_to(x, y + dy * (cut + 2.0));
                p.close();
            }
        });
        if fav {
            let (d, x, y) = (34.0 * s, fw - 48.0 * s, 14.0 * s);
            let mut p = PathBuilder::new();
            p.move_to(x + 7.0 * s, y);
            p.line_to(x + d, y);
            p.line_to(x + d, y + d - 7.0 * s);
            p.line_to(x + d - 7.0 * s, y + d);
            p.line_to(x, y + d);
            p.line_to(x, y + 7.0 * s);
            p.close();
            if let Some(p) = p.finish() {
                pm.fill_path(&p, &crate::overlay::paint(crate::overlay::rgba((0, 0, 0), 180)), FillRule::Winding, Transform::identity(), None);
            }
            crate::overlay::icon(&mut pm, star, x + 7.0 * s, y + 7.0 * s, 20.0 * s, tiny_skia::Color::from_rgba8(0xf6, 0xb9, 0x3b, 255));
        }
        Image::from_rgba8_premultiplied(games::pixmap_px(&pm))
    };
    BigFrames { plain: one(false, false), star: one(false, true), on: one(true, false), on_star: one(true, true) }
}

fn fill_rows(b: &mut Big, z: &Sizes, all: bool, card: &dyn Fn(&Game) -> super::GameCard, order: &mut Vec<String>) {
    let row = b.row;
    let mut near: Vec<(usize, Vec<String>)> = Vec::new();
    let places = z.fit + 2 * SPARE + 1;
    for (i, r) in b.rows.iter_mut().enumerate() {
        let len = r.ids.len();
        if r.focus < r.scroll + 1 {
            r.scroll = r.focus.saturating_sub(1);
        }
        if r.focus + 2 > r.scroll + z.fit {
            r.scroll = (r.focus + 2).saturating_sub(z.fit);
        }
        r.scroll = r.scroll.min(len.saturating_sub(z.fit.saturating_sub(1)));
        // The rows around the pick have cards; the others get theirs on the way.
        if i + 2 >= row && i <= row + 2 {
            let from = r.scroll.saturating_sub(SPARE);
            let to = (r.scroll + z.fit + SPARE).min(len);
            r.cards.fill(&b.lists, &r.ids, from..to, places, all, card);
            near.push((i, r.ids[from..to].to_vec()));
        }
        let shown = BigRow { title: r.title.as_str().into(), focus: r.focus as i32, at: r.scroll as f32 * z.step, cards: ModelRc::from(r.cards.model.clone()) };
        if i >= b.rows_model.row_count() {
            b.rows_model.push(shown);
        } else if b.rows_model.row_data(i).as_ref() != Some(&shown) {
            b.rows_model.set_row_data(i, shown);
        }
    }
    while b.rows_model.row_count() > b.rows.len() {
        b.rows_model.remove(b.rows_model.row_count() - 1);
    }
    b.win.set_cur_row(row as i32);
    // Covers: the picked row first, then the ones below, then above.
    for want in [row, row + 1, row + 2, row.wrapping_sub(1)] {
        if let Some((_, ids)) = near.iter().find(|(i, _)| *i == want) {
            order.extend(ids.iter().cloned());
        }
    }
}

fn fill_grid(b: &mut Big, z: &Sizes, all: bool, card: &dyn Fn(&Game) -> super::GameCard, order: &mut Vec<String>) {
    let len = b.ids.len();
    let line = b.at / z.cols;
    if line < b.top {
        b.top = line;
    }
    if line >= b.top + z.lines {
        b.top = line + 1 - z.lines;
    }
    b.top = b.top.min(len.div_ceil(z.cols).saturating_sub(z.lines));
    let from = (b.top.saturating_sub(SPARE) * z.cols).min(len);
    let to = ((b.top + z.lines + 1 + SPARE) * z.cols).min(len);
    let places = (z.lines + 1 + 2 * SPARE) * z.cols;
    b.grid.fill(&b.lists, &b.ids, from..to, places, all, card);
    b.win.set_grid_cols(z.cols as i32);
    b.win.set_grid_w(z.card);
    b.win.set_grid_step(z.line);
    b.win.set_grid_scroll(b.top as f32 * z.line);
    b.win.set_grid_at(b.at as i32);
    // Covers: what shows, then below it, then above.
    let first = (b.top * z.cols).min(to);
    order.extend(b.ids[first..to].iter().cloned());
    order.extend(b.ids[from..first].iter().rev().cloned());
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

fn item(icon: slint::SharedString, name: String) -> BigItem {
    BigItem { icon, name: name.into(), ..Default::default() }
}

/// The tabs, from a few before the picked one on (there can be many).
fn show_tabs(b: &Big) {
    let ic = b.win.global::<Icons>();
    let at = b.tabs.iter().position(|t| t.0 == b.tab).unwrap_or(0);
    let from = first_tab(b);
    let rows: Vec<BigItem> = b
        .tabs
        .iter()
        .enumerate()
        .skip(from)
        .take(7)
        .map(|(i, (t, n))| {
            let (icon, name) = match t {
                Tab::Home => (ic.get_home(), tr("Home")),
                Tab::All => (ic.get_grid(), tr("All games")),
                Tab::Installed => (ic.get_download(), tr("Installed")),
                Tab::Favorites => (ic.get_star(), tr("Favorites")),
                Tab::From(f) => (ic.get_tag(), f.clone()),
                Tab::Collection(c) => (ic.get_folder(), c.clone()),
                Tab::Hidden => (ic.get_eye_off(), tr("Hidden")),
            };
            BigItem { note: if *t == Tab::Home { String::new() } else { n.to_string() }.into(), on: i == at, ..item(icon, name) }
        })
        .collect();
    b.win.set_tabs(super::model(rows));
}

fn first_tab(b: &Big) -> usize {
    let at = b.tabs.iter().position(|t| t.0 == b.tab).unwrap_or(0);
    at.saturating_sub(4).min(b.tabs.len().saturating_sub(7))
}

fn show_hints(b: &Big, _sort: i64) {
    let h = |k: &str, t: String| BigHint { key: k.into(), text: t.into() };
    let v = if b.viewing {
        vec![h("B", tr("Close"))]
    } else if !b.menu.is_empty() {
        vec![h("A", tr("Choose")), h("B", tr("Back"))]
    } else if b.typing {
        vec![h("A", tr("Type")), h("X", tr("Erase")), h("Y", tr("Space")), h("Start", tr("Done")), h("B", tr("Back"))]
    } else {
        match b.view {
            View::Home => vec![h("A", tr("Open")), h("X", tr("Options")), h("Y", tr("Search")), h("Start", tr("Menu"))],
            View::Library => vec![h("A", tr("Open")), h("X", tr("Options")), h("Y", tr("Search")), h("Back", tr("Sort")), h("Start", tr("Menu")), h("B", tr("Back"))],
            View::Game => vec![h("A", tr("Choose")), h("X", tr("Options")), h("Start", tr("Menu")), h("B", tr("Back"))],
        }
    };
    let now = b.win.get_hints();
    if now.row_count() != v.len() || v.iter().enumerate().any(|(i, x)| now.row_data(i).as_ref() != Some(x)) {
        b.win.set_hints(super::model(v));
    }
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
    // The logo goes at once (the name shows meanwhile).
    b.win.set_has_logo(false);
    let id = id.to_string();
    b.wait.start(slint::TimerMode::SingleShot, Duration::from_millis(170), move || {
        let id = id.clone();
        with(move |u| {
            let Some(b) = u.bp.as_mut() else { return };
            match b.pictures.get(&id).cloned() {
                Some((hero, logo)) => show_picture(b, hero, logo),
                None => load_picture(u, id),
            }
        })
    });
}

fn load_picture(u: &mut Ui, id: String) {
    let Some(g) = library::get(&id) else { return };
    let width = u.bp.as_ref().map(|b| b.win.window().size().width).unwrap_or(1920).clamp(640, 2560);
    spawn(
        move || {
            let hero = art::path(&g, art::Pic::Hero).and_then(|p| art::open(&p)).map(|i| {
                let i = if i.width() > width { i.resize(width, width, image::imageops::FilterType::Triangle) } else { i };
                rgb(i)
            });
            let logo = art::path(&g, art::Pic::Logo).and_then(|p| art::open(&p)).map(|i| {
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

fn rgb(i: image::DynamicImage) -> SharedPixelBuffer<Rgb8Pixel> {
    let rgb = i.to_rgb8();
    let (w, h) = rgb.dimensions();
    SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(rgb.as_raw(), w, h)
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
    b.win.set_logo(logo.clone().unwrap_or_default());
    b.win.set_has_logo(logo.is_some());
}

// ---------------------------------------------------------------- a game's page

fn open_page(u: &mut Ui, id: String) {
    let Some(b) = u.bp.as_mut() else { return };
    if b.lists.get(&id).is_none() {
        return;
    }
    if b.view != View::Game {
        b.before = (b.view, b.tab.clone(), b.at);
    }
    b.menu.clear();
    b.win.set_menu(false);
    b.typing = false;
    b.game = id;
    (b.button, b.shot, b.view) = (0, None, View::Game);
    render(u, false);
}

/// The page's buttons, what's known about the game, and its screenshots.
fn show_page(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let id = b.game.clone();
    let Some(g) = b.lists.get(&id).cloned() else { return };
    let ic = b.win.global::<Icons>();
    let on = track::is_running(&id);
    let (play, kind) = if on {
        (item(ic.get_play(), tr("Playing now")), 3)
    } else if g.installed {
        (item(ic.get_play(), tr("Play")), 1)
    } else {
        (item(ic.get_download(), tr("Install")), 2)
    };
    let mut buttons = vec![(BigItem { kind, ..play }, Act::Play(id.clone()))];
    let star = if g.favorite { ic.get_star() } else { ic.get_star_outline() };
    buttons.push((BigItem { on: g.favorite, ..item(star, if g.favorite { tr("In favorites") } else { tr("Add to favorites") }) }, Act::Favorite(id.clone())));
    buttons.push((item(ic.get_dots(), tr("Options")), Act::Open(Kind::Game(id.clone()))));
    let mut facts: Vec<BigFact> = Vec::new();
    let mut fact = |icon: slint::SharedString, name: String, value: String| {
        if !value.is_empty() {
            facts.push(BigFact { icon, name: name.into(), value: value.into() });
        }
    };
    fact(ic.get_timer(), tr("Play time"), if g.playtime >= 60 { games::duration(g.playtime) } else { tr("Not yet") });
    fact(ic.get_history(), tr("Last played"), if g.last_played > 0 { games::ago(g.last_played) } else { tr("Never") });
    fact(ic.get_tag(), tr("Genres"), games::genres(&g).join(if crate::i18n::is_arabic() { "، " } else { ", " }));
    fact(ic.get_studio(), tr("Developer"), g.developer.clone());
    fact(ic.get_calendar(), tr("Released"), if g.year > 0 { g.year.to_string() } else { String::new() });
    let from = b.lists.at.get(&id).map(|i| b.lists.all[*i].from.join(if crate::i18n::is_arabic() { "، " } else { ", " })).unwrap_or_default();
    fact(ic.get_folder(), tr("Where it's from"), from);
    let (items, acts): (Vec<BigItem>, Vec<Act>) = buttons.into_iter().unzip();
    if !same(&b.win.get_buttons(), &items) {
        b.win.set_buttons(super::model(items));
    }
    b.buttons = acts;
    b.button = b.button.min(b.buttons.len() - 1);
    b.win.set_button_at(b.button as i32);
    b.win.set_about(games::description(&g).into());
    if !same(&b.win.get_facts(), &facts) {
        b.win.set_facts(super::model(facts));
    }
    b.win.set_shot_at(b.shot.map_or(-1, |s| s as i32));
    if b.shots_of != id {
        b.shots_of = id.clone();
        b.shots.clear();
        b.win.set_shots(super::model(Vec::new()));
        load_shots(&id);
        let again = id.clone();
        art::want_shots(&library::get(&id).unwrap_or(g), move || {
            let _ = slint::invoke_from_event_loop(move || load_shots(&again));
        });
    }
}

fn same<T: PartialEq + 'static>(m: &ModelRc<T>, v: &[T]) -> bool {
    m.row_count() == v.len() && v.iter().enumerate().all(|(i, x)| m.row_data(i).as_ref() == Some(x))
}

/// Its screenshots, small.
fn load_shots(id: &str) {
    let id = id.to_string();
    spawn(
        move || {
            let v: Vec<_> = library::get(&id)
                .map(|g| art::shots(&g))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|p| art::open(&p).map(|i| (rgb(i.resize_to_fill(640, 360, image::imageops::FilterType::Triangle)), p)))
                .collect();
            (id, v)
        },
        |u, (id, v)| {
            let Some(b) = u.bp.as_mut().filter(|b| b.shots_of == id) else { return };
            let (pics, paths): (Vec<_>, Vec<_>) = v.into_iter().unzip();
            b.shots = paths;
            b.win.set_shots(super::model(pics.into_iter().map(Image::from_rgb8).collect()));
        },
    );
}

/// The picked screenshot over the whole screen.
fn view_shot(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let Some(path) = b.shot.and_then(|i| b.shots.get(i)).cloned() else { return };
    b.viewing = true;
    b.win.set_viewing(true);
    b.win.set_shot_at(b.shot.map_or(-1, |s| s as i32));
    show_hints(b, 0);
    let asked = path.clone();
    spawn(
        move || art::open(&path).map(rgb),
        move |u, px| {
            let Some(b) = u.bp.as_mut() else { return };
            // Another one was picked meanwhile.
            if b.viewing && b.shot.and_then(|i| b.shots.get(i)) == Some(&asked) {
                b.win.set_has_photo(px.is_some());
                b.win.set_photo(px.map(Image::from_rgb8).unwrap_or_default());
            }
        },
    );
}

// ---------------------------------------------------------------- menus

fn open_menu(u: &mut Ui, kind: Kind) {
    let m = make_menu(u, kind);
    let Some(b) = u.bp.as_mut() else { return };
    b.menu.push(m);
    show_menu(b);
}

/// The menu open, made again (a setting changed, or the library).
fn refresh_menu(u: &mut Ui) {
    let Some((kind, at)) = u.bp.as_ref().and_then(|b| b.menu.last()).map(|m| (m.kind.clone(), m.at)) else { return };
    let mut m = make_menu(u, kind);
    m.at = at.min(m.items.len().saturating_sub(1));
    let Some(b) = u.bp.as_mut() else { return };
    *b.menu.last_mut().unwrap() = m;
    show_menu(b);
}

fn show_menu(b: &mut Big) {
    if let Some(m) = b.menu.last() {
        b.win.set_menu_title(m.title.as_str().into());
        b.win.set_menu_note(m.note.as_str().into());
        let items: Vec<BigItem> = m.items.iter().map(|i| i.0.clone()).collect();
        if !same(&b.win.get_menu_items(), &items) {
            b.win.set_menu_items(super::model(items));
        }
        b.win.set_menu_at(m.at as i32);
    }
    b.win.set_menu(!b.menu.is_empty());
    show_hints(b, 0);
}

fn make_menu(u: &Ui, kind: Kind) -> Menu {
    let b = u.bp.as_ref().expect("a menu needs the window");
    let ic = b.win.global::<Icons>();
    let mut items: Vec<(BigItem, Act)> = Vec::new();
    let mut at = 0;
    let (mut title, mut note) = (String::new(), String::new());
    let more = |i: BigItem| BigItem { more: true, ..i };
    let noted = |i: BigItem, n: String| BigItem { note: n.into(), ..i };
    let yes = |on: bool| if on { tr("On") } else { tr("Off") };
    match &kind {
        Kind::Main => {
            title = tr("Menu");
            items.push((item(ic.get_search(), tr("Search your games")), Act::Search));
            items.push((item(ic.get_dice(), tr("Pick a game for me")), Act::Random));
            items.push((item(ic.get_repeat(), tr("Look for new games")), Act::Scan));
            items.push((more(item(ic.get_settings(), tr("Settings"))), Act::Open(Kind::Settings)));
            items.push((more(item(ic.get_power(), tr("Turn off or sleep"))), Act::Open(Kind::Power)));
            items.push((item(ic.get_minimize(), tr("Go to the desktop")), Act::Minimize));
            items.push((item(ic.get_back(), tr("Leave the full screen")), Act::Exit));
        }
        Kind::Settings => {
            title = tr("Settings");
            let size = [tr("Small size"), tr("Medium"), tr("Large")][setting(u, "BigSize", 1).clamp(0, 2) as usize].clone();
            items.push((noted(item(ic.get_grid(), tr("Cover size")), size), Act::Size));
            items.push((noted(item(ic.get_volume(), tr("Sounds")), yes(setting(u, "BigSounds", 1) != 0)), Act::Sound));
            items.push((noted(item(ic.get_gamepad(), tr("Swap the A and B buttons")), yes(setting(u, "BigSwap", 0) != 0)), Act::Swap));
            let screens = crate::overlay::monitors().len();
            if screens > 1 {
                let n = setting(u, "BigScreen", 0).clamp(0, screens as i64 - 1) + 1;
                items.push((noted(item(ic.get_monitor(), tr("Screen to use")), n.to_string()), Act::Screen));
            }
        }
        Kind::Power => {
            title = tr("Turn off or sleep");
            for p in [Power::Sleep, Power::Restart, Power::Off, Power::Lock, Power::SignOut] {
                let act = if p == Power::Lock { Act::Do(p) } else { Act::Open(Kind::Ask(p)) };
                items.push((power_item(&ic, p), act));
            }
        }
        Kind::Ask(p) => {
            title = match p {
                Power::Sleep => tr("Put the PC to sleep?"),
                Power::Restart => tr("Restart the PC?"),
                Power::Off => tr("Shut down the PC?"),
                Power::SignOut => tr("Sign out of Windows?"),
                Power::Lock => tr("Lock the PC?"),
            };
            if *p != Power::Sleep {
                note = tr("Save your work in other programs first.");
            }
            items.push((item(ic.get_back(), tr("No, stay here")), Act::Close));
            items.push((BigItem { kind: 2, ..power_item(&ic, *p) }, Act::Do(*p)));
        }
        Kind::Sort => {
            title = tr("Sort");
            let now = setting(u, "BigSort", 0);
            let all = [(ic.get_history(), tr("Last played")), (ic.get_sort(), tr("Name")), (ic.get_timer(), tr("Play time")), (ic.get_calendar(), tr("Date added"))];
            for (i, (icon, name)) in all.into_iter().enumerate() {
                items.push((BigItem { on: now == i as i64, ..item(icon, name) }, Act::Sort(i as i64)));
            }
            at = now.clamp(0, 3) as usize;
        }
        Kind::Game(id) => {
            if let Some(g) = b.lists.get(id) {
                title = g.name.clone();
                note = meta(g, track::is_running(id));
                if !track::is_running(id) {
                    items.push(if g.installed { (item(ic.get_play(), tr("Play")), Act::Play(id.clone())) } else { (item(ic.get_download(), tr("Install")), Act::Play(id.clone())) });
                }
                if b.view != View::Game {
                    items.push((item(ic.get_info(), tr("Its page")), Act::Page(id.clone())));
                }
                if games::copies_of(id).len() > 1 {
                    items.push((more(item(ic.get_copy(), tr("Choose which copy to play"))), Act::Open(Kind::Copies(id.clone()))));
                }
                items.push(if g.favorite { (item(ic.get_star(), tr("Remove from favorites")), Act::Favorite(id.clone())) } else { (item(ic.get_star_outline(), tr("Add to favorites")), Act::Favorite(id.clone())) });
                if !library::collections().is_empty() {
                    items.push((more(item(ic.get_folder(), tr("Collections"))), Act::Open(Kind::Collections(id.clone()))));
                }
                items.push(if g.hidden { (item(ic.get_eye(), tr("Show again")), Act::Hide(id.clone())) } else { (item(ic.get_eye_off(), tr("Hide")), Act::Hide(id.clone())) });
                items.push((item(ic.get_edit(), tr("Edit it in InputForge's window")), Act::Desktop(id.clone())));
            }
        }
        Kind::Copies(id) => {
            title = tr("Choose which copy to play");
            for c in games::copies_of(id) {
                let state = if c.installed { tr("Installed") } else { tr("Not installed") };
                let icon = if c.installed { ic.get_play() } else { ic.get_download() };
                items.push((noted(item(icon, games::source_name(&c)), state), Act::Copy(c.id)));
            }
        }
        Kind::Collections(id) => {
            title = tr("Collections");
            for c in library::collections() {
                let on = b.lists.get(id).is_some_and(|g| g.in_collection(&c));
                items.push((BigItem { on, ..item(ic.get_folder(), c.clone()) }, Act::InCollection(id.clone(), c)));
            }
        }
    }
    Menu { kind, title, note, items, at }
}

fn power_item(ic: &Icons, p: Power) -> BigItem {
    match p {
        Power::Sleep => item(ic.get_sleep(), tr("Sleep")),
        Power::Restart => item(ic.get_repeat(), tr("Restart")),
        Power::Off => item(ic.get_power(), tr("Shut down")),
        Power::SignOut => item(ic.get_sign_out(), tr("Sign out")),
        Power::Lock => item(ic.get_lock(), tr("Lock")),
    }
}

/// Does the picked line of the menu.
fn act(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let Some(a) = b.menu.last().and_then(|m| m.items.get(m.at)).map(|i| i.1.clone()) else { return };
    match &a {
        Act::Open(_) | Act::Size | Act::Sound | Act::Swap | Act::Screen | Act::InCollection(..) => {}
        Act::Close => {
            b.menu.pop();
            return show_menu(b);
        }
        // The others are done with the menu.
        _ => {
            b.menu.clear();
            show_menu(b);
        }
    }
    run(u, a);
}

fn run(u: &mut Ui, a: Act) {
    match a {
        Act::Close => {}
        Act::Open(k) => open_menu(u, k),
        Act::Page(id) => open_page(u, id),
        Act::Play(id) => play(u, &id),
        Act::Copy(id) => launch(u, id),
        Act::Favorite(id) => {
            let fav = u.bp.as_ref().and_then(|b| b.lists.get(&id)).is_some_and(|g| g.favorite);
            // Every copy, or it would still count as one.
            for c in games::copies_of(&id) {
                library::set_favorite(&c.id, !fav);
            }
            rebuild(u);
        }
        Act::Hide(id) => {
            let hide = !library::get(&id).is_some_and(|g| g.hidden);
            let ids: Vec<String> = if hide { games::copies_of(&id).into_iter().map(|c| c.id).collect() } else { vec![id] };
            library::set_hidden_many(&ids, hide);
            if let Some(b) = u.bp.as_mut() {
                if b.view == View::Game {
                    b.view = b.before.0;
                }
                toast(b, &if hide { tr("Hidden. You can find it under Hidden.") } else { tr("The game is back in your library.") }, 4000);
            }
            rebuild(u);
        }
        Act::InCollection(id, c) => {
            let on = u.bp.as_ref().and_then(|b| b.lists.get(&id)).is_some_and(|g| g.in_collection(&c));
            library::set_in_collection(&id, &c, !on);
            rebuild(u);
        }
        Act::Desktop(id) => {
            u.go("game", &id);
            close(u);
            u.show();
        }
        Act::Search => search(u, ""),
        Act::Random => random(u),
        Act::Scan => {
            library::scan_in_background();
            render(u, false);
        }
        Act::Minimize => {
            if let Some(b) = &u.bp {
                use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, ShowWindow};
                let _ = unsafe { ShowWindow(windows::Win32::Foundation::HWND(b.hwnd as _), SW_MINIMIZE) };
            }
        }
        Act::Exit => close(u),
        Act::Sort(n) => {
            keep(u, "BigSort", json!(n));
            if let Some(b) = u.bp.as_mut() {
                (b.at, b.top) = (0, 0);
                list(b, n);
                jumped(b);
            }
            render(u, true);
        }
        Act::Size => {
            let n = (setting(u, "BigSize", 1) + 1) % 3;
            keep(u, "BigSize", json!(n));
            if let Some(b) = u.bp.as_mut() {
                jumped(b);
            }
            render(u, true);
            refresh_menu(u);
        }
        Act::Sound => {
            let on = setting(u, "BigSounds", 1) != 0;
            keep(u, "BigSounds", json!(!on));
            refresh_menu(u);
        }
        Act::Swap => {
            let on = setting(u, "BigSwap", 0) != 0;
            keep(u, "BigSwap", json!(!on));
            render(u, false);
            refresh_menu(u);
        }
        Act::Screen => {
            let all = crate::overlay::monitors();
            let n = (setting(u, "BigScreen", 0) + 1).rem_euclid(all.len().max(1) as i64);
            keep(u, "BigScreen", json!(n));
            if let (Some(b), Some(r)) = (&u.bp, all.get(n as usize)) {
                b.win.window().set_fullscreen(false);
                b.win.window().set_position(slint::PhysicalPosition::new(r.left + 50, r.top + 50));
                b.win.window().set_fullscreen(true);
            }
            slint::Timer::single_shot(Duration::from_millis(150), || with(|u| render(u, true)));
            refresh_menu(u);
        }
        Act::Do(p) => {
            crate::log::info("big picture: a power command was chosen");
            power(p);
        }
    }
}

/// Sleeps, restarts, shuts down, signs out or locks (asked first, but for locking).
fn power(p: Power) {
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        let dir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let run = |exe: &str, args: &[&str]| {
            // No console window flashing by.
            if let Err(e) = std::process::Command::new(format!("{dir}\\System32\\{exe}")).args(args).creation_flags(0x0800_0000).spawn() {
                crate::log::warn(&format!("big picture: {exe}: {e}"));
            }
        };
        match p {
            Power::Sleep => {
                let _ = unsafe { windows::Win32::System::Power::SetSuspendState(false, false, false) };
            }
            Power::Restart => run("shutdown.exe", &["/r", "/t", "0"]),
            Power::Off => run("shutdown.exe", &["/s", "/hybrid", "/t", "0"]),
            Power::SignOut => run("shutdown.exe", &["/l"]),
            Power::Lock => run("rundll32.exe", &["user32.dll,LockWorkStation"]),
        }
    });
}

/// Opens the page of an installed game picked by chance (one not played for
/// long, or never, comes up more).
fn random(u: &mut Ui) {
    let Some(b) = u.bp.as_ref() else { return };
    let now = library::now();
    let some: Vec<(&Game, u64)> = b.lists.all.iter().map(|e| &e.g).filter(|g| g.installed && !g.hidden && g.id != b.game).map(|g| (g, 1 + ((now - g.last_played).max(0) / 86400).min(30) as u64)).collect();
    let total: u64 = some.iter().map(|x| x.1).sum();
    if total == 0 {
        return;
    }
    let mut n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as u64 / 100) % total;
    for (g, w) in &some {
        if n < *w {
            let id = g.id.clone();
            return open_page(u, id);
        }
        n -= w;
    }
}

// ---------------------------------------------------------------- search

const ENGLISH: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm:-&"];
const ARABIC: [&str; 4] = ["1234567890", "ضصثقفغعهخح", "شسيبلاتنمك", "جدذرزوطظةء"];

/// The keyboard on screen, in rows of ten, and its last row.
fn keys_of(b: &Big) -> Vec<(BigKey, KeyDoes)> {
    let ic = b.win.global::<Icons>();
    let mut v = Vec::new();
    for (y, row) in if b.arabic_keys { ARABIC } else { ENGLISH }.iter().enumerate() {
        for (x, c) in row.chars().enumerate() {
            let label: String = if b.arabic_keys { c.to_string() } else { c.to_uppercase().collect() };
            v.push((BigKey { label: label.into(), icon: "".into(), x: x as f32, y: y as f32, w: 1.0 }, KeyDoes::Type(c)));
        }
    }
    let last = [
        (ic.get_keyboard(), if b.arabic_keys { "English".to_string() } else { "العربية".to_string() }, 0.0, 2.0, KeyDoes::Language),
        ("".into(), tr("Space"), 2.0, 4.0, KeyDoes::Type(' ')),
        (ic.get_erase(), tr("Erase"), 6.0, 2.0, KeyDoes::Erase),
        (ic.get_check(), tr("Done"), 8.0, 2.0, KeyDoes::Done),
    ];
    for (icon, label, x, w, does) in last {
        v.push((BigKey { label: label.into(), icon, x, y: 4.0, w }, does));
    }
    v
}

fn show_keys(b: &mut Big) {
    let keys = keys_of(b);
    if keys != b.keys || b.win.get_keys().row_count() == 0 {
        b.win.set_keys(super::model(keys.iter().map(|k| k.0.clone()).collect()));
        b.keys = keys;
    }
    b.key = b.key.min(b.keys.len() - 1);
    b.win.set_key_at(b.key as i32);
}

/// Opens the search, with what was typed already.
fn search(u: &mut Ui, typed: &str) {
    let sort = setting(u, "BigSort", 0);
    let Some(b) = u.bp.as_mut() else { return };
    if !b.searching {
        b.before = (if b.view == View::Game { b.before.0 } else { b.view }, b.tab.clone(), b.at);
        b.query.clear();
    }
    b.menu.clear();
    b.win.set_menu(false);
    b.query.push_str(typed);
    b.key = 10;
    (b.view, b.searching, b.typing, b.at, b.top) = (View::Library, true, true, 0, 0);
    list(b, sort);
    jumped(b);
    render(u, true);
}

/// What's typed changed: the games that match.
fn searched(u: &mut Ui) {
    let sort = setting(u, "BigSort", 0);
    let Some(b) = u.bp.as_mut() else { return };
    (b.at, b.top) = (0, 0);
    list(b, sort);
    jumped(b);
    render(u, true);
}

fn press_key(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    match b.keys.get(b.key).map(|k| k.1.clone()) {
        Some(KeyDoes::Type(c)) => {
            if c != ' ' || !b.query.is_empty() {
                b.query.push(c);
            }
            searched(u);
        }
        Some(KeyDoes::Erase) => erase(u),
        Some(KeyDoes::Language) => {
            b.arabic_keys = !b.arabic_keys;
            render(u, false);
        }
        Some(KeyDoes::Done) => {
            b.typing = false;
            render(u, true);
        }
        None => {}
    }
}

fn erase(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    if b.query.pop().is_some() {
        searched(u);
    }
}

/// The list is another one now: it doesn't glide from where the last one was.
fn jumped(b: &mut Big) {
    b.jump += 1;
    b.win.set_grid_jump(b.jump);
    b.win.set_rows_jump(b.jump);
}

// ---------------------------------------------------------------- input

/// A controller button.
pub fn pad(u: &mut Ui, name: &str) {
    let swap = setting(u, "BigSwap", 0) != 0;
    let name = match name {
        "A" if swap => "B",
        "B" if swap => "A",
        n => n,
    };
    went_by(u, crate::gamepad::live().playstation as i32);
    nav(u, name);
}

/// A key of the keyboard: a button's name, or what was typed.
fn key(u: &mut Ui, name: &str, text: &str) {
    went_by(u, 2);
    let Some(b) = u.bp.as_mut() else { return };
    let free = b.menu.is_empty() && !b.viewing;
    let typing = b.typing && free;
    match name {
        "Erase" if typing => erase(u),
        "Erase" => nav(u, "B"),
        // Enter ends the typing: the letters come from this keyboard.
        "A" if typing => {
            b.typing = false;
            render(u, true);
        }
        "" => {
            let t: String = text.chars().filter(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(c)).collect();
            if t.is_empty() || !free {
                return;
            }
            if b.typing {
                if t != " " || !b.query.is_empty() {
                    b.query.push_str(&t);
                    searched(u);
                }
            } else if t == " " {
                nav(u, "A");
            } else {
                // Typing a name starts a search, or goes on with it.
                search(u, &t);
            }
        }
        n => nav(u, n),
    }
}

/// What drives it now: its buttons' names show, the pointer goes, and the
/// screen stays on (a controller doesn't count as input for Windows).
fn went_by(u: &mut Ui, pad: i32) {
    use windows::Win32::System::Power::{ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    unsafe {
        SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        windows::Win32::UI::WindowsAndMessaging::SetCursor(None);
    }
    if let Some(b) = u.bp.as_mut()
        && b.pad != pad
    {
        b.pad = pad;
        b.win.set_pad(pad);
    }
}

/// Moves the pick or does what a button does where it's pressed.
fn nav(u: &mut Ui, name: &str) {
    let sort = setting(u, "BigSort", 0);
    let size = setting(u, "BigSize", 1);
    let sounds = setting(u, "BigSounds", 1) != 0;
    let Some(b) = u.bp.as_mut() else { return };
    let play = |s: Sound| {
        if sounds {
            sound(s)
        }
    };
    // Right to left, the first game is on the right (the keyboard on screen isn't turned).
    let plain = name;
    let name = match (name, crate::i18n::is_arabic()) {
        ("Left", true) => "Right",
        ("Right", true) => "Left",
        (n, _) => n,
    };
    if b.viewing {
        match name {
            "Left" | "Right" => {
                let n = b.shots.len().max(1);
                b.shot = b.shot.map(|s| if name == "Right" { (s + 1) % n } else { (s + n - 1) % n });
                play(Sound::Move);
                view_shot(u);
            }
            "A" | "B" => {
                b.viewing = false;
                b.win.set_viewing(false);
                b.win.set_has_photo(false);
                b.win.set_photo(Image::default());
                show_hints(b, sort);
                play(Sound::Back);
            }
            _ => {}
        }
        return;
    }
    if let Some(m) = b.menu.last_mut() {
        match name {
            "Up" | "Down" => {
                let n = m.items.len().max(1);
                m.at = if name == "Down" { (m.at + 1) % n } else { (m.at + n - 1) % n };
                b.win.set_menu_at(m.at as i32);
                play(Sound::Move);
            }
            "A" => {
                play(Sound::Pick);
                act(u);
            }
            "B" => {
                b.menu.pop();
                show_menu(b);
                play(Sound::Back);
            }
            "Start" => {
                b.menu.clear();
                show_menu(b);
                play(Sound::Back);
            }
            _ => {}
        }
        return;
    }
    if b.typing {
        match plain {
            "Left" | "Right" | "Up" | "Down" => {
                if move_key(b, plain) {
                    b.win.set_key_at(b.key as i32);
                    play(Sound::Move);
                }
            }
            "A" => {
                play(Sound::Pick);
                press_key(u);
            }
            "X" => erase(u),
            "Y" => {
                if !b.query.is_empty() {
                    b.query.push(' ');
                    searched(u);
                }
            }
            "LB" | "RB" => {
                b.arabic_keys = !b.arabic_keys;
                render(u, false);
            }
            "Start" => {
                b.typing = false;
                play(Sound::Pick);
                render(u, true);
            }
            "B" => {
                play(Sound::Back);
                back(u);
            }
            _ => {}
        }
        return;
    }
    match name {
        "Start" => {
            play(Sound::Pick);
            return open_menu(u, Kind::Main);
        }
        "Y" if b.view != View::Game => {
            play(Sound::Pick);
            return search(u, "");
        }
        "Back" if b.view == View::Library => {
            play(Sound::Pick);
            return open_menu(u, Kind::Sort);
        }
        "X" => {
            if let Some(id) = current(b) {
                play(Sound::Pick);
                open_menu(u, Kind::Game(id));
            }
            return;
        }
        "B" => {
            play(Sound::Back);
            return back(u);
        }
        "LB" | "RB" if b.view != View::Game && !b.searching => {
            let n = b.tabs.len();
            let at = b.tabs.iter().position(|t| t.0 == b.tab).unwrap_or(0);
            let to = if name == "RB" { (at + 1) % n } else { (at + n - 1) % n };
            let t = b.tabs[to].0.clone();
            play(Sound::Move);
            return go_tab(u, t, 0);
        }
        _ => {}
    }
    match b.view {
        View::Game => match name {
            "A" => {
                play(Sound::Pick);
                if b.shot.is_some() { view_shot(u) } else { press(u) }
            }
            "Left" | "Right" => {
                let step: isize = if name == "Right" { 1 } else { -1 };
                let (now, n) = match b.shot {
                    Some(s) => (s, b.shots.len()),
                    None => (b.button, b.buttons.len()),
                };
                let to = (now as isize + step).clamp(0, n as isize - 1) as usize;
                if to != now {
                    match &mut b.shot {
                        Some(s) => *s = to,
                        None => b.button = to,
                    }
                    play(Sound::Move);
                }
                b.win.set_button_at(b.button as i32);
                b.win.set_shot_at(b.shot.map_or(-1, |s| s as i32));
            }
            "Down" if b.shot.is_none() && !b.shots.is_empty() => {
                b.shot = Some(0);
                b.win.set_shot_at(0);
                play(Sound::Move);
            }
            "Up" if b.shot.is_some() => {
                b.shot = None;
                b.win.set_shot_at(-1);
                play(Sound::Move);
            }
            _ => {}
        },
        View::Library => {
            if name == "A" {
                if let Some(id) = current(b) {
                    play(Sound::Pick);
                    open_page(u, id);
                }
                return;
            }
            let z = sizes(b, size);
            let len = b.ids.len();
            if len == 0 {
                return;
            }
            let (at, cols) = (b.at, z.cols);
            let to = match name {
                "Left" => at.saturating_sub(1),
                "Right" => (at + 1).min(len - 1),
                "Up" if at >= cols => at - cols,
                // The last row can be short: its last game then.
                "Down" if at / cols < (len - 1) / cols => (at + cols).min(len - 1),
                "LT" | "RT" if sort == 1 && !b.searching => letter(b, name == "RT"),
                "LT" => at.saturating_sub(cols * z.lines),
                "RT" => (at + cols * z.lines).min(len - 1),
                _ => at,
            };
            if to != at {
                b.at = to;
                play(Sound::Move);
                render(u, false);
            }
        }
        View::Home => {
            if name == "A" {
                if let Some(id) = current(b) {
                    play(Sound::Pick);
                    open_page(u, id);
                }
                return;
            }
            let step: isize = match name {
                "Left" => -1,
                "Right" => 1,
                "LT" => -5,
                "RT" => 5,
                _ => 0,
            };
            if step != 0 {
                if let Some(r) = b.rows.get_mut(b.row) {
                    let f = (r.focus as isize + step).clamp(0, r.ids.len() as isize - 1).max(0) as usize;
                    if f != r.focus {
                        r.focus = f;
                        play(Sound::Move);
                        render(u, false);
                    }
                }
                return;
            }
            let to = match name {
                "Up" => b.row.checked_sub(1),
                "Down" => Some(b.row + 1).filter(|r| *r < b.rows.len()),
                _ => None,
            };
            if let Some(to) = to {
                // The same place on screen in the new row.
                let col = b.rows[b.row].focus.saturating_sub(b.rows[b.row].scroll);
                let r = &mut b.rows[to];
                r.focus = (r.scroll + col).min(r.ids.len().saturating_sub(1));
                b.row = to;
                play(Sound::Move);
                render(u, false);
            }
        }
    }
}

/// The first game of the next letter (or of this one, then the one before).
fn letter(b: &Big, next: bool) -> usize {
    let first = |i: usize| b.lists.get(&b.ids[i]).map(|g| (g.installed, g.sort.chars().next().filter(|c| c.is_alphabetic())));
    let now = first(b.at);
    if next {
        return (b.at + 1..b.ids.len()).find(|i| first(*i) != now).unwrap_or(b.ids.len() - 1);
    }
    let start = |at: usize| {
        let l = first(at);
        (0..=at).rev().take_while(|i| first(*i) == l).last().unwrap_or(at)
    };
    let s = start(b.at);
    if s < b.at || s == 0 { s } else { start(s - 1) }
}

/// To the key above, below or beside: the nearest by its middle.
fn move_key(b: &mut Big, name: &str) -> bool {
    let Some(k) = b.keys.get(b.key).map(|k| k.0.clone()) else { return false };
    let mid = |k: &BigKey| k.x + k.w / 2.0;
    let to = match name {
        "Left" | "Right" => {
            let row: Vec<usize> = (0..b.keys.len()).filter(|i| b.keys[*i].0.y == k.y).collect();
            let at = row.iter().position(|i| *i == b.key).unwrap_or(0);
            let n = row.len();
            row[if name == "Right" { (at + 1) % n } else { (at + n - 1) % n }]
        }
        _ => {
            let y = (k.y + if name == "Down" { 1.0 } else { 4.0 }) % 5.0;
            let near = |i: &usize| ((mid(&b.keys[*i].0) - mid(&k)).abs() * 100.0) as i32;
            let Some(i) = (0..b.keys.len()).filter(|i| b.keys[*i].0.y == y).min_by_key(near) else { return false };
            i
        }
    };
    let moved = to != b.key;
    b.key = to;
    moved
}

/// One step back: from typing, a page, the search, a tab; then the menu.
fn back(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    if b.view == View::Game {
        b.view = b.before.0;
        if !b.searching && b.view == View::Library {
            b.tab = b.before.1.clone();
        }
        return render(u, true);
    }
    if b.searching {
        // Typing over some results shows them whole first.
        if b.typing && !b.query.is_empty() {
            b.typing = false;
            return render(u, true);
        }
        let (view, tab, at) = b.before.clone();
        (b.searching, b.typing) = (false, false);
        b.query.clear();
        let _ = view;
        return go_tab(u, tab, at);
    }
    if b.view == View::Library {
        return go_tab(u, Tab::Home, 0);
    }
    open_menu(u, Kind::Main);
}

fn go_tab(u: &mut Ui, t: Tab, at: usize) {
    let sort = setting(u, "BigSort", 0);
    let Some(b) = u.bp.as_mut() else { return };
    (b.searching, b.typing) = (false, false);
    b.view = if t == Tab::Home { View::Home } else { View::Library };
    b.tab = t;
    b.top = 0;
    list(b, sort);
    b.at = at.min(b.ids.len().saturating_sub(1));
    jumped(b);
    render(u, true);
}

fn pick_tab(u: &mut Ui, i: usize) {
    let Some(b) = u.bp.as_ref() else { return };
    if let Some(t) = b.tabs.get(first_tab(b) + i).map(|t| t.0.clone()) {
        go_tab(u, t, 0);
    }
}

fn click(u: &mut Ui, row: usize, idx: usize) {
    let Some(b) = u.bp.as_mut() else { return };
    if let Some(r) = b.rows.get_mut(row) {
        r.focus = idx.min(r.ids.len().saturating_sub(1));
        b.row = row;
    }
    if let Some(id) = current(b) {
        render(u, false);
        open_page(u, id);
    }
}

fn click_grid(u: &mut Ui, idx: usize) {
    let Some(b) = u.bp.as_mut() else { return };
    b.at = idx.min(b.ids.len().saturating_sub(1));
    if let Some(id) = current(b) {
        open_page(u, id);
    }
}

fn right_click(u: &mut Ui, row: i32, idx: usize) {
    let Some(b) = u.bp.as_mut() else { return };
    if row < 0 {
        b.at = idx.min(b.ids.len().saturating_sub(1));
    } else if let Some(r) = b.rows.get_mut(row as usize) {
        r.focus = idx.min(r.ids.len().saturating_sub(1));
        b.row = row as usize;
    }
    let id = current(b);
    render(u, false);
    if let Some(id) = id {
        open_menu(u, Kind::Game(id));
    }
}

/// The mouse wheel: a row up or down.
fn wheel(u: &mut Ui, d: i32) {
    if u.bp.as_ref().is_some_and(|b| b.menu.is_empty() && !b.typing && !b.viewing) {
        nav(u, if d > 0 { "Down" } else { "Up" });
    }
}

/// The page's picked button.
fn press(u: &mut Ui) {
    if let Some(a) = u.bp.as_ref().and_then(|b| b.buttons.get(b.button)).cloned() {
        run(u, a);
    }
}

fn current(b: &Big) -> Option<String> {
    match b.view {
        View::Home => b.rows.get(b.row).and_then(|r| r.ids.get(r.focus)).cloned(),
        View::Library => b.ids.get(b.at).cloned(),
        View::Game => Some(b.game.clone()),
    }
}

// ---------------------------------------------------------------- playing

fn play(u: &mut Ui, id: &str) {
    if track::is_running(id) {
        return;
    }
    let copies = games::copies_of(id);
    if copies.len() > 1 && games::ask_store(u) {
        return open_menu(u, Kind::Copies(id.to_string()));
    }
    let id = copies.first().map_or_else(|| id.to_string(), |c| c.id.clone());
    launch(u, id);
}

fn launch(u: &mut Ui, id: String) {
    let Some(g) = library::get(&id) else { return };
    if let Some(b) = u.bp.as_mut() {
        toast(b, &games::starting_text(&g), 5000);
    }
    spawn(
        move || library::play(&id).err(),
        |u, err| {
            if let (Some(e), Some(b)) = (err, u.bp.as_mut()) {
                toast(b, &e, 6000);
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

// ---------------------------------------------------------------- sounds

#[derive(Clone, Copy)]
enum Sound {
    Move,
    Pick,
    Back,
}

/// Plays one of its short, quiet sounds (on a thread of its own: opening the
/// sound device can take a while).
fn sound(s: Sound) {
    use std::sync::{OnceLock, mpsc};
    static TO: OnceLock<mpsc::SyncSender<Sound>> = OnceLock::new();
    let to = TO.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Sound>(1);
        let _ = std::thread::Builder::new().name("big picture sounds".into()).spawn(move || {
            use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
            // (from Hz, to Hz, ms, how loud)
            let made = [wave(1150.0, 1150.0, 22, 0.05), wave(620.0, 980.0, 75, 0.07), wave(760.0, 470.0, 75, 0.06)];
            for s in rx {
                let w = &made[s as usize];
                let _ = unsafe { PlaySoundW(windows::core::PCWSTR(w.as_ptr() as _), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
            }
        });
        tx
    });
    // One waits at most: held down, the ticks don't pile up.
    let _ = to.try_send(s);
}

/// A tone gliding from one pitch to another, fading out, as a .wav.
fn wave(from: f32, to: f32, ms: u32, loud: f32) -> Vec<u8> {
    const RATE: u32 = 44100;
    let n = RATE * ms / 1000;
    let mut v: Vec<u8> = Vec::with_capacity(44 + n as usize * 2);
    v.extend(b"RIFF");
    v.extend((36 + n * 2).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    v.extend(1u16.to_le_bytes());
    v.extend(1u16.to_le_bytes());
    v.extend(RATE.to_le_bytes());
    v.extend((RATE * 2).to_le_bytes());
    v.extend(2u16.to_le_bytes());
    v.extend(16u16.to_le_bytes());
    v.extend(b"data");
    v.extend((n * 2).to_le_bytes());
    let mut turn = 0.0f32;
    for i in 0..n {
        let t = i as f32 / n as f32;
        turn += (from + (to - from) * t) / RATE as f32;
        // In over 2 ms, out to the end: no clicks.
        let soft = (i as f32 / (RATE as f32 * 0.002)).min(1.0) * (1.0 - t) * (1.0 - t);
        let y = (turn * std::f32::consts::TAU).sin() * loud * soft;
        v.extend(((y * 32767.0) as i16).to_le_bytes());
    }
    v
}

// ---------------------------------------------------------------- from elsewhere

/// The library changed: new lists (at most a few times a second); a game that
/// just closed brings Big Picture back.
pub fn changed(u: &mut Ui) {
    let Some(b) = u.bp.as_mut() else { return };
    let running = !track::running().is_empty();
    if b.was_running && !running {
        super::clips::bring_front(b.hwnd);
    }
    b.was_running = running;
    if !b.again.running() {
        b.again.start(slint::TimerMode::SingleShot, Duration::from_millis(150), || with(rebuild));
    }
}

/// A cover came in (or was let go): only its card is set.
pub fn cover_changed(u: &mut Ui, id: &str) {
    let Some(b) = u.bp.take() else { return };
    if let Some(g) = b.lists.get(id) {
        let running = track::is_running(id);
        let set = |p: &Places, ids: &[String]| {
            for (k, i) in p.has.iter().enumerate() {
                if *i >= 0 && ids.get(*i as usize).is_some_and(|x| x == id) {
                    p.model.set_row_data(k, BigCard { idx: *i as i32, g: games::big_card(u, g, running) });
                }
            }
        };
        for r in &b.rows {
            set(&r.cards, &r.ids);
        }
        set(&b.grid, &b.ids);
    }
    u.bp = Some(b);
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

// ---------------------------------------------------------------- development

/// A development picture of it (`--shot big <png> ar|en [steps]`): `steps` are
/// buttons pressed first, one every 350 ms ("RB,Down,A"; "wait"; "=text"
/// types). With a `.txt` out, how its frames went instead: `steps` then come
/// as a held direction does, one every 60 ms.
pub fn shot(out: String, steps: String) {
    let timed = out.ends_with(".txt");
    with(|u| open_as(u, false));
    let steps: Vec<String> = steps
        .split(',')
        .filter(|s| !s.is_empty())
        .flat_map(|s| match s.split_once('*') {
            Some((s, n)) => vec![s.to_string(); n.parse().unwrap_or(1)],
            None => vec![s.to_string()],
        })
        .collect();
    let frames: Rc<std::cell::RefCell<(Option<Instant>, Vec<(Instant, Duration)>)>> = Rc::default();
    let spent: Rc<std::cell::RefCell<Vec<(Instant, f64)>>> = Rc::default();
    if timed {
        let f = frames.clone();
        with(move |u| {
            let Some(b) = &u.bp else { return };
            let _ = b.win.window().set_rendering_notifier(move |state, _| {
                let mut f = f.borrow_mut();
                match state {
                    slint::RenderingState::BeforeRendering => f.0 = Some(Instant::now()),
                    slint::RenderingState::AfterRendering => {
                        if let Some(s) = f.0.take() {
                            f.1.push((s, s.elapsed()));
                        }
                    }
                    _ => {}
                }
            });
        });
    }
    let end = move |frames: Rc<std::cell::RefCell<(Option<Instant>, Vec<(Instant, Duration)>)>>, spent: Rc<std::cell::RefCell<Vec<(Instant, f64)>>>| {
        with(move |u| {
            if let Some(b) = &u.bp {
                if timed {
                    let from = spent.borrow().first().map_or_else(Instant::now, |x| x.0);
                    // When each step came and each frame was drawn, with how long it took.
                    let mut line: Vec<(Instant, String)> = spent.borrow().iter().map(|(t, ms)| (*t, format!("[{}:{ms:.1}]", (*t - from).as_millis()))).collect();
                    line.extend(frames.borrow().1.iter().filter(|f| f.0 >= from).map(|(t, d)| (*t, format!("{}+{:.1}", (*t - from).as_millis(), d.as_secs_f64() * 1000.0))));
                    line.sort();
                    let line: Vec<String> = line.into_iter().map(|x| x.1).collect();
                    let mut s: Vec<f64> = spent.borrow().iter().map(|x| x.1).collect();
                    s.sort_by(f64::total_cmp);
                    let at = |p: usize| s.get((s.len() * p / 100).min(s.len().saturating_sub(1))).copied().unwrap_or(0.0);
                    let text = format!("{}\nsteps: {}, each p50 {:.2} ms, p95 {:.2}, max {:.2}\n{}\n", super::perf::stats(&frames.borrow().1), s.len(), at(50), at(95), at(100), line.join(" "));
                    let _ = std::fs::write(&out, text);
                } else if let Ok(img) = b.win.window().take_snapshot() {
                    let _ = std::fs::write(&out, crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes()));
                }
            }
            crate::end();
        });
    };
    slint::Timer::single_shot(Duration::from_millis(1800), move || {
        frames.borrow_mut().1.clear();
        let every = Duration::from_millis(if timed { 60 } else { 350 });
        let timer = Rc::new(slint::Timer::default());
        let (t, mut i) = (timer.clone(), 0usize);
        let end = std::cell::Cell::new(Some(end));
        timer.start(slint::TimerMode::Repeated, every, move || {
            let Some(s) = steps.get(i).cloned() else {
                t.stop();
                if let Some(end) = end.take() {
                    let (f, s) = (frames.clone(), spent.clone());
                    slint::Timer::single_shot(Duration::from_millis(if timed { 300 } else { 1200 }), move || end(f, s));
                }
                return;
            };
            i += 1;
            let sp = spent.clone();
            with(move |u| {
                let from = Instant::now();
                match s.strip_prefix('=') {
                    Some(text) => key(u, "", text),
                    None if s == "wait" => {}
                    None => nav(u, &s),
                }
                sp.borrow_mut().push((from, from.elapsed().as_secs_f64() * 1000.0));
            });
        });
        std::mem::forget(timer);
    });
}
