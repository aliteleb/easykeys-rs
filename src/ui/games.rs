//! The Games page: the library as a grid of covers, and one game's page.
//!
//! Speed: the grid only has the cards on screen (games.slint), and only their
//! covers (and a few rows around) are decoded, on one worker thread, newest
//! request first. At most `KEEP_COVERS` stay in memory.

use super::{Api, CollRow, GameCard, LinkRow, OwnedOn, PickRow, TimeRow, HeadStat, ShelfCard, SideRow, Ui, color_hex, spawn, with};
use crate::i18n::tr;
use crate::library::{self, Game, Source, art};
use crate::trf;
use serde_json::json;
use slint::{ComponentHandle, Image, Model, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, SharedString};
use std::collections::{HashMap, HashSet};

/// Covers kept decoded (about 400 KB each).
const KEEP_COVERS: usize = 96;
/// Covers read ahead of the ones on screen, on each side.
const AHEAD: usize = 12;

#[derive(Default)]
pub struct State {
    filter: i32,
    sort: i32,
    query: String,
    /// The collection shown ("" for all).
    coll: String,
    /// The "Edit play time" window's rows.
    times: Vec<TimeEdit>,
    /// Where the games shown are from ("" for all): a store's or launcher's name.
    source: String,
    /// The spotlight ("Continue playing"): each game's pictures, and those being read.
    shelf: HashMap<String, ShelfPics>,
    shelf_reading: HashSet<String>,
    shelf_ids: Vec<String>,
    /// The grid's games, in order.
    shown: Vec<String>,
    /// The cards on screen: from, to.
    view: (usize, usize),
    covers: HashMap<String, (Image, u64)>,
    /// The covers in grey, for games that aren't installed.
    grays: HashMap<String, Image>,
    /// Each card's name and line under it, drawn once as pictures (what they
    /// say, the name, the line, when last wanted), so scrolling doesn't lay
    /// out text.
    labels: HashMap<String, (String, Image, Image, u64)>,
    /// Each store's mark drawn once (by store and scale).
    marks: HashMap<String, Image>,
    /// Each card's copies shown (by the card's id, its best copy's).
    groups: HashMap<String, Vec<String>>,
    /// Each game folder's size, worked out once (None while counting).
    sizes: HashMap<String, Option<u64>>,
    /// Games whose full details were asked for this run (asked once).
    full_tried: HashSet<String>,
    /// Choosing several games, and the cards ticked.
    selecting: bool,
    picked: HashSet<String>,
    /// A game owned on several stores shows as one card: its best copy's id,
    /// the copies as one game (all their time played), and their stores.
    merged: HashMap<String, (Game, Vec<String>)>,
    tick: u64,
    /// Covers that couldn't be read (not tried again).
    broken: HashSet<String>,
    scanned: bool,
    // The game page.
    detail: String,
    hero: Option<Image>,
    logo: Option<Image>,
    /// Its backgrounds (the hero, then screenshots), each one's mirror, and
    /// its cover with cut corners.
    slides: Vec<Image>,
    mirrors: Vec<Image>,
    cover_cut: Option<Image>,
    /// The game shown's cover blurred.
    blur: Option<(String, Image)>,
    error: String,
    /// The signed-in account's statistics.
    pub(super) acc: super::account::State,
}

/// A game's pictures in the spotlight: its background, a small copy with cut
/// corners for the strip, and its logo.
#[derive(Clone, Default)]
pub struct ShelfPics {
    hero: Option<Image>,
    thumb: Option<Image>,
    logo: Option<Image>,
}

pub fn wire(api: &Api) {
    api.on_game_search(|q| {
        let q = q.to_string();
        with(move |u| {
            u.g.query = q;
            render_list(u);
        })
    });
    api.on_game_filter(|i| {
        with(move |u| {
            u.g.filter = i;
            render_list(u);
        })
    });
    api.on_game_sort(|i| {
        with(move |u| {
            u.g.sort = i;
            render_list(u);
        })
    });
    api.on_games_view(|a, b| {
        with(move |u| {
            u.g.view = (a.max(0) as usize, b.max(0) as usize);
            want_covers(u);
        })
    });
    api.on_game_play(|id| {
        let id = id.to_string();
        with(move |u| play(u, id))
    });
    api.on_game_pick(|id| {
        let id = id.to_string();
        with(move |u| {
            u.set_modal("");
            launch(u, id);
        })
    });
    api.on_game_pick_ask(|on| {
        with(move |u| {
            u.st().set_pk_ask(on);
            super::settings::set(u, "AskStoreToPlay".into(), json!(on));
        })
    });
    api.on_game_add(|| with(add));
    api.on_game_big(|| with(super::big::open));
    api.on_game_coll(|name| {
        let name = name.to_string();
        with(move |u| {
            u.g.coll = if u.g.coll == name { String::new() } else { name };
            render_list(u);
        })
    });
    api.on_game_source(|name| {
        let name = name.to_string();
        with(move |u| {
            u.g.source = if u.g.source == name { String::new() } else { name };
            render_list(u);
        })
    });
    api.on_game_colls_open(|| {
        with(|u| {
            u.st().set_cd_new("".into());
            u.set_modal("collections");
            render_colls(u);
        })
    });
    api.on_game_coll_toggle(|name| {
        let name = name.to_string();
        with(move |u| {
            if let Some(g) = library::get(&u.arg) {
                library::set_in_collection(&g.id, &name, !g.in_collection(&name));
            }
            render_colls(u);
        })
    });
    api.on_game_coll_new(|| {
        with(|u| {
            let name = u.st().get_cd_new().trim().to_string();
            if !name.is_empty() && library::set_in_collection(&u.arg, &name, true) {
                u.st().set_cd_new("".into());
            }
            render_colls(u);
        })
    });
    api.on_game_link_exe(|id| {
        let id = id.to_string();
        with(move |u| link_exe(u, id))
    });
    api.on_game_unlink(|id| {
        let id = id.to_string();
        with(move |u| unlink(u, id))
    });
    api.on_game_scan(|| {
        with(|u| {
            u.g.scanned = true;
            library::scan_in_background();
            u.st().set_gm_scanning(true);
        })
    });
    api.on_game_fav(|id| {
        let id = id.to_string();
        with(move |_| {
            if let Some(g) = library::get(&id) {
                library::set_favorite(&id, !g.favorite);
            }
        })
    });
    api.on_game_hide(|id| {
        let id = id.to_string();
        with(move |u| hide(u, id))
    });
    api.on_game_select(|on| with(move |u| select_mode(u, on)));
    api.on_game_edit_open(|| with(edit_open));
    api.on_game_edit_save(|| with(edit_save));
    api.on_game_time_open(|| with(time_open));
    api.on_game_time_typed(|i, part, t| with(move |u| time_typed(u, i.max(0) as usize, part, t.as_str())));
    api.on_game_time_back(|i| with(move |u| time_back(u, i.max(0) as usize)));
    api.on_game_time_save(|| with(time_save));
    api.on_game_full(|| {
        with(|u| {
            let id = u.arg.clone();
            match library::get(&id) {
                Some(g) if !g.steam_id.is_empty() => fetch_full(u, &id, true),
                Some(_) => super::addgame::open_edit(u, &id),
                None => {}
            }
        })
    });
    api.on_game_link(|url| {
        let url = url.to_string();
        with(move |_| {
            if url.starts_with("http") || std::path::Path::new(&url).exists() {
                crate::sysinfo::open_path(std::path::Path::new(&url));
            }
        })
    });
    api.on_game_pictures_open(|| with(|u| super::addgame::open_pictures(u, &u.arg.clone())));
    api.on_game_slides_auto(|on| {
        with(move |u| {
            super::settings::set(u, "GameSlidesAuto".into(), json!(on));
            u.st().set_gd_auto(on);
        })
    });
    api.on_game_tick(|id| {
        let id = id.to_string();
        with(move |u| {
            if !u.g.picked.remove(&id) {
                u.g.picked.insert(id);
            }
            sync_picks(u);
        })
    });
    api.on_game_pick_all(|| {
        with(|u| {
            if !u.g.shown.is_empty() && u.g.shown.iter().all(|id| u.g.picked.contains(id)) {
                u.g.picked.clear();
            } else {
                u.g.picked = u.g.shown.iter().cloned().collect();
            }
            sync_picks(u);
        })
    });
    api.on_game_hide_picked(|| with(hide_picked));
    api.on_game_hide_store(|store| {
        let store = store.to_string();
        with(move |u| hide_store(u, &store))
    });
    api.on_game_folder(|id| {
        let id = id.to_string();
        with(move |_| {
            if let Some(g) = library::get(&id)
                && !g.dir.is_empty()
            {
                crate::sysinfo::open_path(std::path::Path::new(&g.dir));
            }
        })
    });
    api.on_game_profile(|id| {
        let id = id.to_string();
        with(move |u| profile(u, id))
    });
}

// ---------------------------------------------------------------- the grid

/// The library was emptied: the pictures drawn from it go, and the next
/// visit doesn't look for games by itself.
pub fn forget(u: &mut Ui) {
    u.g.covers.clear();
    u.g.grays.clear();
    u.g.labels.clear();
    u.g.merged.clear();
    u.g.broken.clear();
    u.g.shelf.clear();
    u.g.shelf_ids.clear();
    u.g.shown.clear();
    u.g.blur = None;
    u.g.detail.clear();
    u.g.scanned = false;
}

/// The page opens: look for new games once a session (quietly, in the
/// background), once the user has looked for them the first time.
pub fn open(u: &mut Ui) {
    if !u.g.scanned && library::set_up() {
        u.g.scanned = true;
        library::scan_in_background();
    }
}

pub fn render_list(u: &mut Ui) {
    let all = library::games();
    let running = library::track::running();
    let q = u.g.query.trim().to_lowercase();
    let filter = u.g.filter;
    let colls = library::collections();
    if !u.g.coll.is_empty() && !colls.contains(&u.g.coll) {
        u.g.coll.clear();
    }
    let coll = u.g.coll.clone();
    // Each game's "from" name, worked out once.
    let from: HashMap<&str, String> = all.iter().filter(|g| g.listed() && !g.hidden).map(|g| (g.id.as_str(), source_name(g))).collect();
    if !u.g.source.is_empty() && !from.values().any(|f| *f == u.g.source) {
        u.g.source.clear();
    }
    let source = u.g.source.clone();
    let mut v: Vec<&Game> = all
        .iter()
        .filter(|g| g.listed())
        .filter(|g| match filter {
            1 => g.installed && !g.hidden,
            2 => g.favorite && !g.hidden,
            3 => g.hidden,
            _ => !g.hidden,
        })
        .filter(|g| coll.is_empty() || g.in_collection(&coll))
        .filter(|g| source.is_empty() || from.get(g.id.as_str()).is_some_and(|f| *f == source))
        .filter(|g| q.is_empty() || g.sort.contains(&q) || g.name.to_lowercase().contains(&q))
        .collect();
    let is_running = |g: &Game| running.iter().any(|r| *r == g.id);
    // A game owned on several stores: one card, its best copy's, with all
    // their time played and every store's logo.
    let groups = group(&v, &running);
    u.g.merged = groups.iter().map(|c| (c[0].id.clone(), (merged(c), stores_of(c)))).collect();
    u.g.groups = groups.iter().map(|c| (c[0].id.clone(), c.iter().map(|g| g.id.clone()).collect())).collect();
    let mut v: Vec<Game> = groups.iter().map(|c| merged(c)).collect();
    match u.g.sort {
        1 => v.sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.sort.cmp(&b.sort))),
        2 => v.sort_by(|a, b| b.installed.cmp(&a.installed).then(b.playtime.cmp(&a.playtime)).then_with(|| a.sort.cmp(&b.sort))),
        _ => v.sort_by(|a, b| {
            is_running(b)
                .cmp(&is_running(a))
                .then(b.installed.cmp(&a.installed))
                .then(b.last_played.cmp(&a.last_played))
                .then(b.added.cmp(&a.added))
                .then_with(|| a.sort.cmp(&b.sort))
        }),
    }
    let rows: Vec<GameCard> = v
        .iter()
        .map(|g| {
            let stores = u.g.merged.get(&g.id).map(|m| m.1.clone()).unwrap_or_default();
            card_with(u, g, is_running(g), &stores)
        })
        .collect();
    u.g.shown = v.iter().map(|g| g.id.clone()).collect();
    // Ticked cards no longer shown (another filter, hidden) aren't ticked.
    let shown: HashSet<&String> = u.g.shown.iter().collect();
    u.g.picked.retain(|id| shown.contains(id));

    let library_games: Vec<&Game> = all.iter().filter(|g| !g.hidden && g.listed()).collect();
    // Counted as games, not copies.
    let lib_groups = group(&library_games, &running);
    let total = lib_groups.len();
    let installed = lib_groups.iter().filter(|c| c.iter().any(|g| g.installed)).count();
    let played: i64 = all.iter().filter(|g| g.listed()).map(|g| g.playtime).sum();
    let mut stats = vec![head_stat(0, &trf!("{} games in your library", total))];
    if installed < total {
        stats.push(head_stat(1, &trf!("{} installed", installed)));
    }
    if played >= 60 {
        stats.push(head_stat(2, &trf!("{} played", hours(played))));
    }
    let scanning = library::scanning();
    let empty = if total == 0 && filter != 3 {
        if scanning { tr("Looking for your games…") } else { tr("Your library is empty. Find the games installed on this PC, from Steam, Epic, GOG and other launchers, or add one by its .exe file.") }
    } else if !q.is_empty() {
        tr("Nothing matches your search.")
    } else {
        match filter {
            1 => tr("No installed games."),
            2 => tr("No favorites yet. Open a game and add it to your favorites."),
            3 => tr("No hidden games."),
            _ => String::new(),
        }
    };
    // The side column: shelves, where games are from, collections, with counts.
    let shelf_names = [tr("All games"), tr("Installed"), tr("Favorites"), tr("Hidden")];
    let counts = [
        total,
        installed,
        lib_groups.iter().filter(|c| c.iter().any(|g| g.favorite)).count(),
        all.iter().filter(|g| g.listed() && g.hidden).count(),
    ];
    let side = |key: String, name: String, count: usize, on: bool| {
        let (letter, tint) = store_look(&name);
        SideRow { key: key.into(), name: name.into(), count: count as i32, on, letter: letter.into(), tint }
    };
    let shelves: Vec<SideRow> = shelf_names
        .iter()
        .zip(counts)
        .enumerate()
        .map(|(i, (n, c))| side(i.to_string(), n.clone(), c, filter == i as i32 && source.is_empty() && coll.is_empty()))
        .collect();
    let mut by_source: Vec<(String, usize)> = Vec::new();
    for f in from.values() {
        match by_source.iter_mut().find(|(n, _)| n == f) {
            Some(e) => e.1 += 1,
            None => by_source.push((f.clone(), 1)),
        }
    }
    by_source.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let sources: Vec<SideRow> = by_source.into_iter().map(|(n, c)| side(n.clone(), n.clone(), c, n == source)).collect();
    let coll_rows: Vec<SideRow> = colls
        .iter()
        .map(|c| side(c.clone(), c.clone(), library_games.iter().filter(|g| g.in_collection(c)).count(), *c == coll))
        .collect();
    let title = if !coll.is_empty() {
        coll.clone()
    } else if !source.is_empty() {
        source.clone()
    } else {
        shelf_names[filter.clamp(0, 3) as usize].clone()
    };
    let title = if title == shelf_names[0] { tr("Games") } else { title };
    // "Continue playing": the last games played, whatever tab or filter is
    // chosen (it stays put while switching).
    let mut recent: Vec<Game> = lib_groups.iter().map(|c| merged(c)).filter(|g| g.last_played > 0).collect();
    recent.sort_by(|a, b| is_running(b).cmp(&is_running(a)).then(b.last_played.cmp(&a.last_played)));
    recent.truncate(3);
    let shelf: Vec<ShelfCard> = recent.iter().map(|g| shelf_card(u, g, is_running(g))).collect();
    let shelf_ids: Vec<String> = recent.iter().map(|g| g.id.clone()).collect();
    let all_title = trf!("Your games ({})", u.g.shown.len());

    let s = u.st();
    s.set_gm_shelves(super::model(shelves));
    s.set_gm_sources(super::model(sources));
    s.set_gm_coll_rows(super::model(coll_rows));
    s.set_gm_title(title.into());
    s.set_gm_all_title(all_title.into());
    s.set_gm_continue(super::model(shelf));
    s.set_gm_filter(filter);
    s.set_gm_sort(u.g.sort);
    s.set_gm_stats(super::model(stats));
    s.set_gm_empty(empty.into());
    s.set_gm_scanning(scanning);
    s.set_gm_total(total as i32);
    s.set_gm_colls(super::model(colls.into_iter().map(SharedString::from).collect()));
    s.set_gm_coll(coll.as_str().into());
    s.set_gm_source_name(source.as_str().into());
    u.lists.games.set(rows);
    sync_picks(u);
    u.g.shelf_ids = shelf_ids.clone();
    want_covers(u);
    want_shelf(u, shelf_ids);
}

fn shelf_card(u: &Ui, g: &Game, running: bool) -> ShelfCard {
    let pics = u.g.shelf.get(&g.id).cloned().unwrap_or_default();
    let hero = pics.hero.clone();
    let cover = u.g.covers.get(&g.id).map(|c| c.0.clone());
    let sub = if running {
        tr("Playing now")
    } else {
        let mut t = trf!("Played {}", ago(g.last_played));
        if g.playtime >= 60 {
            t = format!("{t}  ·  {}", duration(g.playtime));
        }
        t
    };
    ShelfCard {
        id: g.id.as_str().into(),
        name: g.name.as_str().into(),
        sub: sub.into(),
        tint: tint(&g.id),
        has_hero: hero.is_some(),
        hero: hero.unwrap_or_default(),
        has_cover: cover.is_some(),
        cover: cover.unwrap_or_default(),
        running,
        has_thumb: pics.thumb.is_some(),
        thumb: pics.thumb.unwrap_or_default(),
        has_logo: pics.logo.is_some(),
        logo: pics.logo.unwrap_or_default(),
        installed: g.installed,
        last: if g.last_played > 0 { ago(g.last_played) } else { tr("Never") }.into(),
        time: if g.playtime >= 60 { duration(g.playtime) } else { String::new() }.into(),
        store: g.store_name().into(),
    }
}

/// The games part of the home page: the last games played (the first one
/// big), the library's numbers, the week's play time, and how many installed
/// games have no profile yet.
pub fn home(u: &mut Ui) {
    let all = library::games();
    let running = library::track::running();
    let is_running = |g: &Game| running.iter().any(|r| *r == g.id);
    let listed: Vec<&Game> = all.iter().filter(|g| !g.hidden && g.listed()).collect();
    let groups = group(&listed, &running);
    let total = groups.len();
    let installed = groups.iter().filter(|c| c.iter().any(|g| g.installed)).count();
    let played: i64 = listed.iter().map(|g| g.playtime).sum();
    let mut recent: Vec<Game> = groups.iter().map(|c| merged(c)).filter(|g| g.last_played > 0).collect();
    recent.sort_by(|a, b| is_running(b).cmp(&is_running(a)).then(b.last_played.cmp(&a.last_played)));
    recent.truncate(4);
    let cards: Vec<ShelfCard> = recent.iter().map(|g| shelf_card(u, g, is_running(g))).collect();
    let ids: Vec<String> = recent.iter().map(|g| g.id.clone()).collect();
    // Installed games whose program no profile follows.
    let followed: HashSet<String> = u.profiles().iter().filter_map(|p| p["AppLocation"].as_str()).map(|a| a.to_lowercase()).collect();
    let bare = groups
        .iter()
        .filter_map(|c| c.iter().find(|g| g.installed && !g.exe.is_empty()))
        .filter(|g| !followed.contains(&g.exe.to_lowercase()))
        .count();
    let week = library::days::week();
    let names = [tr("Sun"), tr("Mon"), tr("Tue"), tr("Wed"), tr("Thu"), tr("Fri"), tr("Sat")];
    let most = week.iter().map(|d| d.1).max().unwrap_or(0).max(1);
    let days: Vec<super::WeekDay> = week
        .iter()
        .enumerate()
        .map(|(i, (d, secs))| super::WeekDay {
            name: names[library::days::weekday(*d) as usize].clone().into(),
            part: *secs as f32 / most as f32,
            today: i == 6,
            time: if *secs >= 60 { duration(*secs) } else { String::new() }.into(),
        })
        .collect();
    let week_total: i64 = week.iter().map(|d| d.1).sum();
    let s = u.st();
    s.set_hm_games(super::model(cards));
    s.set_hm_total(total as i32);
    s.set_hm_installed(installed as i32);
    s.set_hm_hours(head_stat(2, &format!("{}", played / 3600)).num);
    s.set_hm_week(super::model(days));
    s.set_hm_week_total(if week_total >= 60 { duration(week_total) } else { String::new() }.into());
    s.set_hm_bare(bare as i32);
    want_shelf(u, ids);
}

/// Makes a profile for each installed game that has none (the home page's
/// suggestion), named after the game and following its program.
pub fn make_profiles(u: &mut Ui) {
    let all = library::games();
    let listed: Vec<&Game> = all.iter().filter(|g| !g.hidden && g.listed()).collect();
    let groups = group(&listed, &[]);
    let mut made = 0;
    for c in &groups {
        let Some(g) = c.iter().find(|g| g.installed && !g.exe.is_empty()) else { continue };
        let profiles = u.profiles();
        if profiles.iter().any(|p| p["AppLocation"].as_str().unwrap_or("").eq_ignore_ascii_case(&g.exe)) {
            continue;
        }
        let mut name = g.name.clone();
        if profiles.iter().any(|p| p["Name"].as_str().unwrap_or("").eq_ignore_ascii_case(&name)) {
            name = format!("{name} ({})", super::stem(&g.exe));
        }
        let profile = json!({
            "Name": name, "Group": "", "Default": "False", "AppLocation": g.exe, "AppName": name,
            "Image": "", "Icon": "", "DetectionMethod": "Location",
            "Color": color_hex(tint(&g.id)), "Configurations": [],
        });
        if u.call("saveProfile", json!({ "profile": profile }), "").is_some() {
            made += 1;
        }
    }
    if made > 0 {
        u.toast(&trf!("{} profiles made", made), 1);
    }
    u.render();
}

/// Reads the spotlight's pictures: each game's background (big, and small
/// with cut corners for the strip) and its logo.
fn want_shelf(u: &mut Ui, ids: Vec<String>) {
    let todo: Vec<Game> = ids
        .iter()
        .filter(|id| !u.g.shelf.contains_key(*id) && !u.g.shelf_reading.contains(*id))
        .filter_map(|id| library::get(id))
        .filter(|g| g.art & (library::ART_HERO | library::ART_LOGO) != 0)
        .collect();
    if todo.is_empty() {
        return;
    }
    for g in &todo {
        u.g.shelf_reading.insert(g.id.clone());
    }
    spawn(
        move || {
            use image::imageops::FilterType;
            todo.iter()
                .map(|g| {
                    let hero = art::path(g, art::Pic::Hero).and_then(|p| art::open(&p));
                    let big = hero.as_ref().map(|i| rgb_px(&i.resize_to_fill(1280, 360, FilterType::Triangle).to_rgb8()));
                    let thumb = hero.as_ref().map(|i| rgba_px(&cut_rgba(&i.resize_to_fill(280, 160, FilterType::Triangle).to_rgb8(), 20.0, 0.0, [0; 4])));
                    let logo = art::path(g, art::Pic::Logo).and_then(|p| art::open(&p)).map(|i| rgba_px(&i.resize(660, 220, FilterType::Triangle).to_rgba8()));
                    (g.id.clone(), big, thumb, logo)
                })
                .collect::<Vec<_>>()
        },
        |u, got| {
            for (id, big, thumb, logo) in got {
                u.g.shelf_reading.remove(&id);
                u.g.shelf.insert(id, ShelfPics { hero: big.map(Image::from_rgb8), thumb: thumb.map(Image::from_rgba8), logo: logo.map(Image::from_rgba8) });
            }
            if u.page == "games" {
                refresh_shelf(u);
            } else if u.page == "home" {
                home(u);
            }
        },
    );
}

/// Puts new pictures into "Continue playing" without redoing the list.
fn refresh_shelf(u: &mut Ui) {
    let m = u.st().get_gm_continue();
    for i in 0..m.row_count() {
        let Some(mut r) = m.row_data(i) else { continue };
        let pics = u.g.shelf.get(r.id.as_str()).cloned().unwrap_or_default();
        let cover = u.g.covers.get(r.id.as_str()).map(|c| c.0.clone());
        if pics.hero.is_some() != r.has_hero || cover.is_some() != r.has_cover || pics.thumb.is_some() != r.has_thumb || pics.logo.is_some() != r.has_logo {
            r.has_hero = pics.hero.is_some();
            r.hero = pics.hero.unwrap_or_default();
            r.has_thumb = pics.thumb.is_some();
            r.thumb = pics.thumb.unwrap_or_default();
            r.has_logo = pics.logo.is_some();
            r.logo = pics.logo.unwrap_or_default();
            r.has_cover = cover.is_some();
            r.cover = cover.unwrap_or_default();
            m.set_row_data(i, r);
        }
    }
}

pub fn card(u: &mut Ui, g: &Game, running: bool) -> GameCard {
    let stores: Vec<String> = mark_store(g).into_iter().collect();
    card_with(u, g, running, &stores)
}

/// A card with only what the full screen draws of it.
pub fn big_card(u: &Ui, g: &Game, running: bool) -> GameCard {
    let cover = u.g.covers.get(&g.id).map(|c| c.0.clone());
    let gray = if g.installed { None } else { u.g.grays.get(&g.id).cloned() };
    GameCard {
        id: g.id.as_str().into(),
        name: g.name.as_str().into(),
        tint: tint(&g.id),
        has_cover: cover.is_some(),
        cover: cover.unwrap_or_default(),
        installed: g.installed,
        running,
        favorite: g.favorite,
        has_gray: gray.is_some(),
        gray: gray.unwrap_or_default(),
        ..Default::default()
    }
}

/// A card with these stores' logos at the end of its line.
fn card_with(u: &mut Ui, g: &Game, running: bool, stores: &[String]) -> GameCard {
    let cover = u.g.covers.get(&g.id).map(|c| c.0.clone());
    let gray = if g.installed { None } else { u.g.grays.get(&g.id).cloned() };
    let sub = sub_line(g, running);
    let timed = timed(g, running);
    let key = label_key(u, g, &sub, timed);
    let store = (!stores.is_empty()).then(|| marks_pic(u, stores));
    let label = u.g.labels.get(&g.id).filter(|l| l.0 == key).map(|l| (l.1.clone(), l.2.clone()));
    GameCard {
        id: g.id.as_str().into(),
        name: g.name.as_str().into(),
        sub: sub.into(),
        tint: tint(&g.id),
        has_cover: cover.is_some(),
        cover: cover.unwrap_or_default(),
        installed: g.installed,
        running,
        favorite: g.favorite,
        has_gray: gray.is_some(),
        gray: gray.unwrap_or_default(),
        has_label: label.is_some(),
        name_pic: label.as_ref().map(|l| l.0.clone()).unwrap_or_default(),
        sub_pic: label.map(|l| l.1).unwrap_or_default(),
        timed,
        name_rtl: crate::overlay::rtl_first(&g.name),
        has_store: store.is_some(),
        store_pic: store.unwrap_or_default(),
        loading: g.meta == library::META_TODO && library::art::busy(),
        picked: u.g.picked.contains(&g.id),
    }
}

// ---------------------------------------------------------------- choosing several

/// Choosing several games on or off (off: nothing ticked).
pub fn select_mode(u: &mut Ui, on: bool) {
    if u.g.selecting == on {
        return;
    }
    u.g.selecting = on;
    if !on {
        u.g.picked.clear();
    }
    sync_picks(u);
}

/// The cards' ticks, the count and the stores the ticked games come from.
fn sync_picks(u: &mut Ui) {
    let m = u.lists.games.model();
    for i in 0..m.row_count() {
        if let Some(mut r) = m.row_data(i) {
            let p = u.g.picked.contains(r.id.as_str());
            if r.picked != p {
                r.picked = p;
                m.set_row_data(i, r);
            }
        }
    }
    // Games from each store, in the order first met.
    let mut stores: Vec<(String, i32)> = Vec::new();
    for id in u.g.shown.iter().filter(|id| u.g.picked.contains(*id)) {
        let mut seen: HashSet<String> = HashSet::new();
        for c in u.g.groups.get(id).into_iter().flatten() {
            let Some(store) = library::get(c).and_then(|g| mark_store(&g)) else { continue };
            if seen.insert(store.clone()) {
                match stores.iter_mut().find(|s| s.0 == store) {
                    Some(s) => s.1 += 1,
                    None => stores.push((store, 1)),
                }
            }
        }
    }
    let rows: Vec<SideRow> = stores
        .into_iter()
        .map(|(name, n)| {
            let (letter, tint) = store_look(&name);
            SideRow { key: name.as_str().into(), name: name.as_str().into(), count: n, on: false, letter: letter.into(), tint }
        })
        .collect();
    let all = !u.g.shown.is_empty() && u.g.shown.iter().all(|id| u.g.picked.contains(id));
    let s = u.st();
    s.set_gm_selecting(u.g.selecting);
    s.set_gm_picked(u.g.picked.len() as i32);
    s.set_gm_all_picked(all);
    s.set_gm_pick_stores(super::model(rows));
}

/// Hides every copy of the ticked games (shows them again under Hidden).
fn hide_picked(u: &mut Ui) {
    let back = u.g.filter == 3;
    let n = u.g.picked.len();
    let ids: Vec<String> = u.g.picked.iter().flat_map(|id| u.g.groups.get(id).cloned().unwrap_or_else(|| vec![id.clone()])).collect();
    if ids.is_empty() {
        return;
    }
    library::set_hidden_many(&ids, !back);
    select_mode(u, false);
    let text = match (back, n) {
        (true, 1) => tr("The game is back in your library."),
        (true, _) => trf!("{} games are back in your library.", n),
        (false, 1) => tr("Hidden. You can find it under Hidden."),
        (false, _) => trf!("{} games hidden. You can find them under Hidden.", n),
    };
    u.toast(&text, 0);
}

/// Hides the ticked games' copies from one store (their other copies stay).
fn hide_store(u: &mut Ui, store: &str) {
    let mut ids: Vec<String> = Vec::new();
    let mut games = 0;
    for id in u.g.shown.iter().filter(|id| u.g.picked.contains(*id)) {
        let from: Vec<String> = u.g.groups.get(id).into_iter().flatten().filter(|c| library::get(c).and_then(|g| mark_store(&g)).is_some_and(|s| s == store)).cloned().collect();
        if !from.is_empty() {
            games += 1;
            ids.extend(from);
        }
    }
    if ids.is_empty() {
        return;
    }
    library::set_hidden_many(&ids, true);
    select_mode(u, false);
    u.toast(&trf!("Hid the {} copies of {} games.", store, games), 0);
}

/// Its play time shows with a timer: installed, played, not running now.
fn timed(g: &Game, running: bool) -> bool {
    !running && g.installed && g.playtime >= 60
}

/// The store whose mark ends the line under a card (none for a game added by
/// hand without one, or a console's).
fn mark_store(g: &Game) -> Option<String> {
    match g.source {
        Source::Manual if !g.store.is_empty() => Some(g.store_name().to_string()),
        Source::Manual | Source::Emulated => None,
        _ => Some(g.source.name().to_string()),
    }
}

/// A copy's mark where its copies are listed (the game's page, the window
/// asking which to play): its store, or "PC" for its exe on this PC.
fn own_mark(g: &Game) -> Option<String> {
    mark_store(g).or_else(|| (g.source == Source::Manual).then(|| tr("This PC")))
}

/// The stores' marks drawn once, as round badges overlapping each other:
/// each logo (or letter) in white on its store's colour.
fn marks_pic(u: &mut Ui, names: &[String]) -> Image {
    let scale = u.win.window().scale_factor();
    let key = format!("{}\u{1}{scale}", names.join("\u{2}"));
    if let Some(i) = u.g.marks.get(&key) {
        return i.clone();
    }
    let d = (18.0 * scale).round().max(1.0);
    let step = (12.0 * scale).round().max(1.0);
    let ring = (1.5 * scale).max(1.0);
    let n = names.len().max(1);
    let w = d + step * (n - 1) as f32;
    let mut pm = tiny_skia::Pixmap::new(w.ceil() as u32, d as u32).expect("marks size");
    // The last one first: each one sits over the next, with a see-through
    // ring around it.
    for (k, name) in names.iter().enumerate().rev() {
        let cx = d / 2.0 + step * k as f32;
        let cy = d / 2.0;
        let (letter, tint) = store_look(name);
        if let Some(c) = tiny_skia::PathBuilder::from_circle(cx, cy, d / 2.0) {
            let mut clear = tiny_skia::Paint::default();
            clear.blend_mode = tiny_skia::BlendMode::Clear;
            pm.fill_path(&c, &clear, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
        }
        if let Some(c) = tiny_skia::PathBuilder::from_circle(cx, cy, d / 2.0 - ring) {
            // A little lighter, so a dark store colour still shows on black.
            let lift = |v: u8| (v as f32 + (255.0 - v as f32) * 0.12) as u8;
            let fill = crate::overlay::paint(crate::overlay::rgba((lift(tint.red()), lift(tint.green()), lift(tint.blue())), 255));
            pm.fill_path(&c, &fill, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
        }
        match super::storelogo::logo(name) {
            Some(path) => {
                let s = (10.0 * scale).round();
                crate::overlay::icon(&mut pm, path, cx - s / 2.0, cy - s / 2.0, s, tiny_skia::Color::WHITE);
            }
            None => {
                let px = ((if letter.chars().count() > 1 { 7.0 } else { 9.0 }) * scale).round() as i32;
                let mask = crate::overlay::text_mask_in(&letter, px, 800, "Segoe UI");
                let x = (cx - mask.0 as f32 / 2.0).round() as i32;
                let y = (cy - mask.1 as f32 / 2.0).round() as i32;
                crate::overlay::blit_text_color(&mut pm, &mask, x, y, (255, 255, 255));
            }
        }
    }
    let img = Image::from_rgba8_premultiplied(pixmap_px(&pm));
    u.g.marks.insert(key, img.clone());
    img
}

/// Words only: copies of one game from different stores share them.
fn name_key(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// A game's copies, the best first: running, then installed, then the most
/// played, then the last played.
fn rank(copies: &mut [&Game], running: &[String]) {
    let on = |g: &Game| running.iter().any(|r| *r == g.id);
    copies.sort_by(|a, b| on(b).cmp(&on(a)).then(b.installed.cmp(&a.installed)).then(b.playtime.cmp(&a.playtime)).then(b.last_played.cmp(&a.last_played)));
}

/// These games with each game's copies together (in the order first met),
/// each group best first.
pub fn group<'a>(games: &[&'a Game], running: &[String]) -> Vec<Vec<&'a Game>> {
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Vec<&'a Game>> = Vec::new();
    for g in games {
        let k = name_key(&g.name);
        match at.get(&k) {
            Some(&i) if !k.is_empty() => out[i].push(g),
            _ => {
                at.insert(k, out.len());
                out.push(vec![g]);
            }
        }
    }
    for c in &mut out {
        rank(c, running);
    }
    out
}

/// The copies as one game: the best one, with all their time played.
pub fn merged(copies: &[&Game]) -> Game {
    let mut g = copies[0].clone();
    g.playtime = copies.iter().map(|c| c.playtime).sum();
    g.plays = copies.iter().map(|c| c.plays).sum();
    g.last_played = copies.iter().map(|c| c.last_played).max().unwrap_or(0);
    g.favorite = copies.iter().any(|c| c.favorite);
    g.installed = copies.iter().any(|c| c.installed);
    g
}

/// Where the copies are from, once each.
fn stores_of(copies: &[&Game]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in copies.iter().filter_map(|c| mark_store(c)) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// A game's copies in the library (shown, not hidden), the best first.
pub fn copies_of(id: &str) -> Vec<Game> {
    let all = library::games();
    let running = library::track::running();
    let Some(g) = all.iter().find(|g| g.id == id) else { return Vec::new() };
    let k = name_key(&g.name);
    let mut c: Vec<&Game> = all.iter().filter(|o| o.id == id || (!k.is_empty() && o.listed() && !o.hidden && name_key(&o.name) == k)).collect();
    rank(&mut c, &running);
    c.into_iter().cloned().collect()
}

/// Play asks which copy to open (a game owned on more than one store).
pub fn ask_store(u: &Ui) -> bool {
    let v = &u.doc["settings"]["AskStoreToPlay"];
    v.is_null() || super::truthy(v)
}

/// A tiny-skia picture (premultiplied RGBA) as Slint's pixels.
pub fn pixmap_px(pm: &tiny_skia::Pixmap) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(pm.width(), pm.height());
    for (o, p) in out.make_mut_slice().iter_mut().zip(pm.data().chunks_exact(4)) {
        *o = Rgba8Pixel { r: p[0], g: p[1], b: p[2], a: p[3] };
    }
    out
}

/// What the label's pictures are drawn from: when it changes, they're drawn again.
fn label_key(u: &Ui, g: &Game, sub: &str, timed: bool) -> String {
    format!("{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}", g.name, sub, timed, u.win.window().scale_factor(), label_face(u))
}

fn label_face(u: &Ui) -> String {
    u.win.global::<super::Theme>().get_font().to_string()
}

/// The line under a card: "12 h played · Steam".
fn sub_line(g: &Game, running: bool) -> String {
    let state = if running {
        tr("Playing now")
    } else if !g.installed {
        tr("Not installed")
    } else if g.playtime >= 60 {
        duration(g.playtime)
    } else {
        tr("Installed")
    };
    // The store shows as its mark; a console's name or "Added by you" in words.
    let from = source_name(g);
    if running || from.is_empty() || mark_store(g).is_some() { state } else { format!("{state} · {from}") }
}

/// A store's letter and colour, for its mark ("S" on Steam's blue).
pub fn store_look(name: &str) -> (String, slint::Color) {
    if name == tr("This PC") {
        return ("PC".into(), slint::Color::from_rgb_u8(0x2c, 0x66, 0x57));
    }
    let (l, c) = match name {
        "Steam" => ("S", 0x1b2838),
        "Epic Games" => ("E", 0x313131),
        "GOG" => ("G", 0x7b32c9),
        "Xbox" => ("X", 0x107c10),
        "EA" => ("EA", 0xe8423f),
        "Ubisoft Connect" => ("U", 0x0a6cff),
        "Battle.net" => ("B", 0x148eff),
        "Rockstar Games" => ("R", 0xe3a20b),
        "Amazon Games" => ("a", 0xff9900),
        "Riot Games" => ("R", 0xd13639),
        _ => {
            let l: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "•".into());
            return (l, slint::Color::from_rgb_u8(0x44, 0x45, 0x4b));
        }
    };
    (l.to_string(), slint::Color::from_argb_encoded(0xff000000 | c))
}

fn rgb_px(img: &image::RgbImage) -> SharedPixelBuffer<Rgb8Pixel> {
    SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height())
}

fn rgba_px(img: &image::RgbaImage) -> SharedPixelBuffer<Rgba8Pixel> {
    SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height())
}

/// A picture with its top-left and bottom-right corners cut off (see-through,
/// smooth edges), as the page's cut shapes; `frame` px of `edge` around it.
pub fn cut_rgba(img: &image::RgbImage, cut: f32, frame: f32, edge: [u8; 4]) -> image::RgbaImage {
    let (w, h) = img.dimensions();
    let (wf, hf) = (w as f32, h as f32);
    let s2 = std::f32::consts::SQRT_2;
    image::RgbaImage::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y).0;
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        // How far inside each cut, across it.
        let d1 = (px + py - cut) / s2;
        let d2 = ((wf - px) + (hf - py) - cut) / s2;
        let cover = (d1.min(d2) + 0.5).clamp(0.0, 1.0);
        let inside_edge = px.min(py).min(wf - px).min(hf - py).min(d1).min(d2);
        if frame > 0.0 && inside_edge < frame {
            image::Rgba([edge[0], edge[1], edge[2], (edge[3] as f32 * cover) as u8])
        } else {
            image::Rgba([p[0], p[1], p[2], (255.0 * cover) as u8])
        }
    })
}

/// The background as a glowing mirror under the page: flipped, blurred,
/// richer in colour, fading out downwards (the page is black under it).
fn mirror(img: &image::DynamicImage) -> image::RgbImage {
    let small = img.resize_to_fill(160, 60, image::imageops::FilterType::Triangle).to_rgb8();
    let flipped = image::imageops::flip_vertical(&small);
    let mut m = image::imageops::blur(&flipped, 4.8);
    let h = m.height() as f32;
    for (_, y, p) in m.enumerate_pixels_mut() {
        let fade = 0.55 * (1.0 - (y as f32 + 0.5) / (0.88 * h)).max(0.0);
        let [r, g, b] = p.0.map(|c| c as f32);
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        p.0 = [r, g, b].map(|c| ((lum + (c - lum) * 1.35).clamp(0.0, 255.0) * fade) as u8);
    }
    m
}

/// A cover in grey (not installed): the page lights it up on hover.
fn gray_px(img: &image::RgbImage) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut g = img.clone();
    for p in g.pixels_mut() {
        let [r, gg, b] = p.0.map(|c| c as f32);
        let lum = 0.2126 * r + 0.7152 * gg + 0.0722 * b;
        // 55% grey, and half as bright (the card's darkening baked in).
        p.0 = [r, gg, b].map(|c| ((c + (lum - c) * 0.55) * 0.49) as u8);
    }
    rgb_px(&g)
}

pub fn source_name(g: &Game) -> String {
    match g.source {
        Source::Manual if !g.store.is_empty() => g.store_name().to_string(),
        // Its exe on this PC: shown as one more place to play it from.
        Source::Manual => tr("This PC"),
        // The console it's for.
        Source::Emulated => library::emu::platform_of(&g.game_id).map(|p| p.name.to_string()).unwrap_or_else(|| tr("Emulator")),
        _ => g.source.name().to_string(),
    }
}

/// A color of its own for a game without its picture yet.
pub fn tint(id: &str) -> slint::Color {
    const COLORS: [u32; 8] = [0x34497a, 0x5b3a7c, 0x2c6657, 0x7a4a2c, 0x2c5a7a, 0x6c2f4c, 0x4a682c, 0x6e5f28];
    let h = id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    slint::Color::from_argb_encoded(0xff000000 | COLORS[(h % 8) as usize])
}

/// A game's cover shrunk and blurred, for its page while the backgrounds
/// are read (kept for the game shown).
fn blur_of(u: &mut Ui, id: &str) -> Option<Image> {
    if let Some((bid, img)) = &u.g.blur
        && bid == id
    {
        return Some(img.clone());
    }
    let px = u.g.covers.get(id)?.0.to_rgb8()?;
    let img = image::RgbImage::from_raw(px.width(), px.height(), px.as_bytes().to_vec())?;
    let small = image::imageops::resize(&img, 64, 96, image::imageops::FilterType::Triangle);
    let mut soft = image::imageops::blur(&small, 4.0);
    for p in soft.pixels_mut() {
        p.0 = p.0.map(|c| (c as f32 * 0.75) as u8);
    }
    let out = Image::from_rgb8(rgb_px(&soft));
    u.g.blur = Some((id.to_string(), out.clone()));
    Some(out)
}

/// A part of the line under the library title, with its first number apart
/// (grouped by thousands) so it shows bold: "1470 h played" is "", "1,470", " h played".
fn head_stat(kind: i32, text: &str) -> HeadStat {
    let start = text.find(|c: char| c.is_ascii_digit()).unwrap_or(text.len());
    let end = text[start..].find(|c: char| !(c.is_ascii_digit() || c == '.')).map_or(text.len(), |e| start + e);
    let num = &text[start..end];
    let (whole, frac) = num.split_once('.').map_or((num, ""), |(w, f)| (w, f));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if !frac.is_empty() {
        grouped.push('.');
        grouped.push_str(frac);
    }
    HeadStat { kind, pre: text[..start].into(), num: grouped.into(), post: text[end..].into() }
}

/// "45m", "3h 45m", "12h": hours and minutes, as Steam and Playnite show them.
pub fn duration(secs: i64) -> String {
    if secs < 60 {
        return tr("Under a minute");
    }
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, m) => trf!("{}m", m),
        (h, 0) => trf!("{}h", thousands(h)),
        (h, m) => trf!("{}h {}m", thousands(h), m),
    }
}

/// "1,234" (the header's totals can run to thousands of hours).
fn thousands(n: i64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The header's total: whole hours only, so its number stands out ("12 h").
fn hours(secs: i64) -> String {
    if secs < 3600 {
        return duration(secs);
    }
    let h = secs as f64 / 3600.0;
    let text = if h < 10.0 { format!("{:.1}", h).trim_end_matches(".0").to_string() } else { format!("{}", h.round() as i64) };
    trf!("{} h", text)
}

pub fn ago(t: i64) -> String {
    let days = (library::now() - t).max(0) / 86400;
    match days {
        0 => tr("Today"),
        1 => tr("Yesterday"),
        2..=59 => trf!("{} days ago", days),
        _ => {
            let d = days_to_date(t / 86400);
            format!("{}-{:02}-{:02}", d.0, d.1, d.2)
        }
    }
}

/// Days since 1970 → (year, month, day).
fn days_to_date(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

// ---------------------------------------------------------------- covers

/// Reads the covers on screen (and a few rows around) and forgets far ones.
fn want_covers(u: &mut Ui) {
    // Big Picture is on top: it asks for its own.
    if u.bp.is_some() {
        return;
    }
    let n = u.g.shown.len();
    let b = u.g.view.1.min(n);
    let a = u.g.view.0.min(b);
    u.g.tick += 1;
    let t = u.g.tick;
    for id in &u.g.shown[a..b] {
        if let Some(c) = u.g.covers.get_mut(id) {
            c.1 = t;
        }
    }
    let lo = a.saturating_sub(AHEAD);
    let hi = (b + AHEAD).min(n);
    // "Continue playing" first: it's at the top.
    let mut order: Vec<String> = u.g.shelf_ids.clone();
    order.extend((a..b).chain(b..hi).chain((lo..a).rev()).map(|i| u.g.shown[i].clone()));
    want_ids(u, order);
}

/// Reads these covers (in this order) when they aren't in memory, and
/// forgets the oldest others past `KEEP_COVERS`.
pub fn want_ids(u: &mut Ui, order: Vec<String>) {
    want_pictures(u, &order);
    let t = u.g.tick;
    want_labels(u, &order, t);
}

/// `want_ids` without the cards' names (the full screen shows none).
pub fn want_pictures(u: &mut Ui, order: &[String]) {
    u.g.tick += 1;
    let t = u.g.tick;
    for id in order {
        if let Some(c) = u.g.covers.get_mut(id) {
            c.1 = t;
        }
    }
    let mut todo = Vec::new();
    for id in order {
        if u.g.covers.contains_key(id) || u.g.broken.contains(id) {
            continue;
        }
        if let Some(g) = library::get(id)
            && g.art & library::ART_COVER != 0
        {
            todo.push((id.clone(), art::dir_of(id), !g.installed));
        }
    }
    loader::request(todo);

    if u.g.covers.len() > KEEP_COVERS {
        let near: HashSet<&String> = order.iter().collect();
        let mut old: Vec<(u64, String)> = u.g.covers.iter().filter(|(id, _)| !near.contains(id)).map(|(id, c)| (c.1, id.clone())).collect();
        old.sort();
        let extra = u.g.covers.len() - KEEP_COVERS;
        for (_, id) in old.into_iter().take(extra) {
            u.g.covers.remove(&id);
            u.g.grays.remove(&id);
            refresh_row(u, &id);
            super::big::cover_changed(u, &id);
        }
    }
}

/// Draws the labels of these cards (in this order) that aren't drawn yet, or
/// say something else now, and forgets the oldest others past `KEEP_COVERS`.
fn want_labels(u: &mut Ui, order: &[String], t: u64) {
    let scale = u.win.window().scale_factor();
    let face = label_face(u);
    let mut todo = Vec::new();
    for id in order {
        let g = match u.g.merged.get(id) {
            Some(m) => m.0.clone(),
            None => match library::get(id) {
                Some(g) => g,
                None => continue,
            },
        };
        let running = library::track::is_running(id);
        let sub = sub_line(&g, running);
        let timed = timed(&g, running);
        let key = label_key(u, &g, &sub, timed);
        match u.g.labels.get_mut(id) {
            Some(l) if l.0 == key => l.3 = t,
            _ => todo.push(labels::Job { id: id.clone(), key, name: g.name.clone(), sub, timed, scale, face: face.clone() }),
        }
    }
    labels::request(todo);
    if u.g.labels.len() > KEEP_COVERS {
        let near: HashSet<&String> = order.iter().collect();
        let mut old: Vec<(u64, String)> = u.g.labels.iter().filter(|(id, _)| !near.contains(id)).map(|(id, l)| (l.3, id.clone())).collect();
        old.sort();
        let extra = u.g.labels.len() - KEEP_COVERS;
        for (_, id) in old.into_iter().take(extra) {
            u.g.labels.remove(&id);
            refresh_row(u, &id);
        }
    }
}

fn label_drawn(u: &mut Ui, id: String, key: String, name: SharedPixelBuffer<Rgba8Pixel>, sub: SharedPixelBuffer<Rgba8Pixel>) {
    let t = u.g.tick;
    u.g.labels.insert(id.clone(), (key, Image::from_rgba8_premultiplied(name), Image::from_rgba8_premultiplied(sub), t));
    refresh_row(u, &id);
}

fn cover_loaded(u: &mut Ui, id: String, px: Option<(SharedPixelBuffer<Rgb8Pixel>, Option<SharedPixelBuffer<Rgb8Pixel>>)>) {
    match px {
        Some((px, gray)) => {
            u.g.covers.insert(id.clone(), (Image::from_rgb8(px), u.g.tick));
            if let Some(gray) = gray {
                u.g.grays.insert(id.clone(), Image::from_rgb8(gray));
            }
            // Only the full screen is open: this window catches up after it.
            if super::big::alone(u) {
                super::big::cover_changed(u, &id);
                return;
            }
            refresh_row(u, &id);
            if u.page == "games" {
                refresh_shelf(u);
            } else if u.page == "home" {
                home(u);
            }
            if u.page == "game" && u.arg == id {
                render_detail(u);
            }
            super::big::cover_changed(u, &id);
        }
        None => {
            u.g.broken.insert(id);
        }
    }
}

/// Puts a card's cover in (or takes it out) without redoing the list.
fn refresh_row(u: &mut Ui, id: &str) {
    let Some(i) = u.g.shown.iter().position(|s| s == id) else { return };
    let m = u.lists.games.model();
    if let Some(mut r) = m.row_data(i) {
        let c = u.g.covers.get(id).map(|c| c.0.clone());
        let gray = u.g.grays.get(id).cloned();
        r.has_cover = c.is_some();
        r.cover = c.unwrap_or_default();
        r.has_gray = gray.is_some() && !r.installed;
        r.gray = gray.unwrap_or_default();
        let label = u.g.labels.get(id).filter(|l| l.0 == label_key_of(u, &r)).map(|l| (l.1.clone(), l.2.clone()));
        r.has_label = label.is_some();
        r.name_pic = label.as_ref().map(|l| l.0.clone()).unwrap_or_default();
        r.sub_pic = label.map(|l| l.1).unwrap_or_default();
        m.set_row_data(i, r);
    }
}

fn label_key_of(u: &Ui, r: &GameCard) -> String {
    format!("{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}", r.name, r.sub, r.timed, u.win.window().scale_factor(), label_face(u))
}

/// What the worker threads finish (covers read, labels drawn), handed to the
/// UI thread in batches: one message waits at a time, and each batch stops
/// after a few ms. Windows paints only when no message is waiting, so a
/// message per cover would hold the page's first frames back.
mod inbox {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    type Job = Box<dyn FnOnce(&mut Ui) + Send>;
    static ITEMS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
    static WAITING: AtomicBool = AtomicBool::new(false);

    pub fn post(f: impl FnOnce(&mut Ui) + Send + 'static) {
        ITEMS.lock().unwrap_or_else(|e| e.into_inner()).push_back(Box::new(f));
        wake();
    }

    fn wake() {
        if !WAITING.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| slint::Timer::single_shot(Duration::from_millis(8), drain));
        }
    }

    fn drain() {
        WAITING.store(false, Ordering::Release);
        let start = Instant::now();
        with(move |u| {
            while start.elapsed() < Duration::from_millis(4) {
                let next = ITEMS.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                match next {
                    Some(f) => f(u),
                    None => return,
                }
            }
        });
        if !ITEMS.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            wake();
        }
    }
}

/// One thread draws the cards' labels: white text the card tints, the
/// newest request first.
mod labels {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub struct Job {
        pub id: String,
        pub key: String,
        pub name: String,
        pub sub: String,
        /// The line starts with a timer.
        pub timed: bool,
        pub scale: f32,
        pub face: String,
    }

    static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());
    static BUSY: AtomicBool = AtomicBool::new(false);

    pub fn request(mut jobs: Vec<Job>) {
        jobs.reverse();
        let empty = jobs.is_empty();
        *QUEUE.lock().unwrap_or_else(|e| e.into_inner()) = jobs;
        if empty || BUSY.swap(true, Ordering::AcqRel) {
            return;
        }
        if std::thread::Builder::new().name("card labels".into()).spawn(work).is_err() {
            BUSY.store(false, Ordering::Release);
        }
    }

    fn work() {
        loop {
            let next = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop();
            match next {
                Some(j) => {
                    let face = if j.face == "Vazirmatn" { crate::overlay::arabic_face().to_string() } else { j.face.clone() };
                    // GDI makes weight 600 of a variable font a fake bold: its
                    // own semibold is what the app shows.
                    let (bold, w) = if face.starts_with("Segoe UI Variable") { (format!("{face} Semibold"), 400) } else { (face.clone(), 600) };
                    let name = pic(&j.name, (13.0 * j.scale).round() as i32, w, &bold);
                    let sub = pic(&j.sub, (11.5 * j.scale).round() as i32, 400, &face);
                    let sub = if j.timed { with_timer(sub, j.scale, j.face == "Vazirmatn") } else { sub };
                    let (id, key) = (j.id, j.key);
                    super::inbox::post(move |u| label_drawn(u, id, key, name, sub));
                }
                None => {
                    BUSY.store(false, Ordering::Release);
                    if QUEUE.lock().unwrap_or_else(|e| e.into_inner()).is_empty() || BUSY.swap(true, Ordering::AcqRel) {
                        return;
                    }
                }
            }
        }
    }

    /// The timer icon before the text (on its right, right to left).
    fn with_timer(text: SharedPixelBuffer<Rgba8Pixel>, scale: f32, rtl: bool) -> SharedPixelBuffer<Rgba8Pixel> {
        let size = (12.0 * scale).round();
        let gap = (4.0 * scale).round() as u32;
        let (tw, th) = (text.width(), text.height());
        let w = size as u32 + gap + tw;
        let h = th.max(size as u32);
        let Some(mut pm) = tiny_skia::Pixmap::new(w, h) else { return text };
        let ix = if rtl { (tw + gap) as f32 } else { 0.0 };
        crate::overlay::icon(&mut pm, TIMER, ix, (h as f32 - size) / 2.0, size, tiny_skia::Color::WHITE);
        let tx = if rtl { 0 } else { size as u32 + gap };
        let ty = (h - th) / 2;
        let data = pm.data_mut();
        for (i, p) in text.as_slice().iter().enumerate() {
            let (x, y) = (tx + i as u32 % tw, ty + i as u32 / tw);
            let o = ((y * w + x) * 4) as usize;
            let a = p.a.max(data[o + 3]);
            data[o..o + 4].copy_from_slice(&[a, a, a, a]);
        }
        super::pixmap_px(&pm)
    }

    /// Icons.timer.
    const TIMER: &str = "M12,20A7,7 0 0,1 5,13A7,7 0 0,1 12,6A7,7 0 0,1 19,13A7,7 0 0,1 12,20M19.03,7.39L20.45,5.97C20,5.46 19.55,5 19.04,4.56L17.62,6C16.07,4.74 14.12,4 12,4A9,9 0 0,0 3,13A9,9 0 0,0 12,22C17,22 21,17.97 21,13C21,10.88 20.26,8.93 19.03,7.39M11,14H13V8H11M15,1H9V3H15V1Z";

    /// Text in white, its coverage as alpha (premultiplied).
    fn pic(text: &str, px: i32, weight: i32, face: &str) -> SharedPixelBuffer<Rgba8Pixel> {
        let (w, h, cov) = crate::overlay::text_mask_in(text, px.max(1), weight, face);
        let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        for (p, c) in out.make_mut_slice().iter_mut().zip(cov) {
            *p = Rgba8Pixel { r: c, g: c, b: c, a: c };
        }
        out
    }
}

/// One thread reads covers, the newest request first; a new request
/// replaces what wasn't read yet (those scrolled past).
mod loader {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    static QUEUE: Mutex<Vec<(String, PathBuf, bool)>> = Mutex::new(Vec::new());
    static BUSY: AtomicBool = AtomicBool::new(false);

    pub fn request(mut items: Vec<(String, PathBuf, bool)>) {
        items.reverse();
        let empty = items.is_empty();
        *QUEUE.lock().unwrap_or_else(|e| e.into_inner()) = items;
        if empty || BUSY.swap(true, Ordering::AcqRel) {
            return;
        }
        if std::thread::Builder::new().name("covers".into()).spawn(work).is_err() {
            BUSY.store(false, Ordering::Release);
        }
    }

    fn work() {
        loop {
            let next = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop();
            match next {
                Some((id, dir, gray)) => {
                    let px = decode(&dir, gray);
                    super::inbox::post(move |u| cover_loaded(u, id, px));
                }
                None => {
                    BUSY.store(false, Ordering::Release);
                    // A request may have come in just now.
                    if QUEUE.lock().unwrap_or_else(|e| e.into_inner()).is_empty() || BUSY.swap(true, Ordering::AcqRel) {
                        return;
                    }
                }
            }
        }
    }

    /// The cover, and its grey copy when asked.
    fn decode(dir: &Path, gray: bool) -> Option<(SharedPixelBuffer<Rgb8Pixel>, Option<SharedPixelBuffer<Rgb8Pixel>>)> {
        let thumb = dir.join(art::Pic::Thumb.file());
        let img = match art::open(&thumb).ok_or(()) {
            Ok(i) => i,
            Err(_) => art::open(&dir.join(art::Pic::Cover.file()))?.resize_to_fill(art::THUMB_W, art::THUMB_H, image::imageops::FilterType::Triangle),
        };
        let rgb = img.to_rgb8();
        Some((rgb_px(&rgb), gray.then(|| gray_px(&rgb))))
    }
}

// ---------------------------------------------------------------- one game

fn drop_pictures(u: &mut Ui) {
    u.g.hero = None;
    u.g.logo = None;
    u.g.slides.clear();
    u.g.mirrors.clear();
    u.g.cover_cut = None;
}

/// Lets go of the game page's pictures, also on the page itself (nobody sees
/// it); `open_detail` reads them again.
pub fn put_away(u: &mut Ui) {
    u.g.detail.clear();
    drop_pictures(u);
    let s = u.st();
    s.set_gd_slides(super::model(Vec::new()));
    s.set_gd_mirrors(super::model(Vec::new()));
    s.set_gd_hero(Image::default());
    s.set_gd_logo(Image::default());
    s.set_gd_cover_cut(Image::default());
}

pub fn open_detail(u: &mut Ui, id: &str) {
    if u.g.detail == id {
        return;
    }
    u.g.detail = id.to_string();
    drop_pictures(u);
    u.g.error.clear();
    load_detail(id);
    if let Some(g) = library::get(id) {
        if !g.steam_id.is_empty() && library::extra(&g).get("full").is_none() {
            fetch_full(u, id, false);
        }
        want_size(u, &g);
        super::account::open(u, &g);
    }
    // Not looked up yet: this game first, ahead of the others waiting.
    let want = id.to_string();
    spawn(
        move || library::art::lookup_now(&want).then_some(want),
        |u, done| {
            if let Some(id) = done
                && u.g.detail == id
            {
                load_detail(&id);
                if u.page == "game" {
                    render_detail(u);
                }
            }
        },
    );
}

/// Reads the game page's pictures: its backgrounds (with their mirrors), its
/// logo and its cover. The page keeps what it shows until they're in. The
/// store's screenshots are fetched once, the first time the page opens.
fn load_detail(id: &str) {
    let Some(g) = library::get(id) else { return };
    let id = id.to_string();
    {
        let id = id.clone();
        art::want_shots(&g, move || {
            let _ = slint::invoke_from_event_loop(move || {
                with(move |u| {
                    if u.g.detail == id {
                        load_detail(&id);
                    }
                })
            });
        });
    }
    spawn(
        move || {
            use image::imageops::FilterType;
            let fit = |i: image::DynamicImage| if i.width() > 1600 { i.resize(1600, 1600, FilterType::Triangle) } else { i };
            let mut backs: Vec<image::DynamicImage> = Vec::new();
            if let Some(i) = art::path(&g, art::Pic::Hero).and_then(|p| art::open(&p)) {
                backs.push(fit(i));
            }
            for p in art::shots(&g) {
                if let Some(i) = art::open(&p) {
                    backs.push(fit(i));
                }
            }
            let mirrors: Vec<_> = backs.iter().map(|i| rgb_px(&mirror(i))).collect();
            let slides: Vec<_> = backs.iter().map(|i| rgb_px(&i.to_rgb8())).collect();
            let logo = art::path(&g, art::Pic::Logo).and_then(|p| art::open(&p)).map(|i| {
                let i = if i.width() > 800 { i.resize(800, 800, FilterType::Triangle) } else { i };
                rgba_px(&i.to_rgba8())
            });
            let cover = art::path(&g, art::Pic::Cover)
                .and_then(|p| art::open(&p))
                .map(|i| rgba_px(&cut_rgba(&i.resize_to_fill(264, 396, FilterType::Triangle).to_rgb8(), 28.0, 4.0, [255, 255, 255, 0x26])));
            (slides, mirrors, logo, cover)
        },
        move |u, (slides, mirrors, logo, cover)| {
            if u.g.detail == id {
                u.g.slides = slides.into_iter().map(Image::from_rgb8).collect();
                u.g.mirrors = mirrors.into_iter().map(Image::from_rgb8).collect();
                u.g.hero = u.g.slides.first().cloned();
                u.g.logo = logo.map(Image::from_rgba8);
                u.g.cover_cut = cover.map(Image::from_rgba8);
                if u.page == "game" {
                    render_detail(u);
                }
            }
        },
    );
}

pub fn render_detail(u: &mut Ui) {
    let Some(g) = library::get(&u.arg) else {
        u.go("games", "");
        return;
    };
    u.st().set_gd_auto(super::truthy(&u.doc["settings"]["GameSlidesAuto"]));
    // The same game from other stores or launchers: the page shows all their
    // time played together, and each one's on its store.
    let copies = copies_of(&g.id);
    let refs: Vec<&Game> = copies.iter().collect();
    let mut all = if refs.is_empty() { g.clone() } else { merged(&refs) };
    let running = copies.iter().any(|c| library::track::is_running(&c.id));
    all.id = g.id.clone();
    all.exe = g.exe.clone();
    all.dir = g.dir.clone();
    let stores = stores_of(&refs);
    let row = card_with(u, &all, running, &stores);
    let genres: Vec<SharedString> = genres(&g).into_iter().map(SharedString::from).collect();
    let mut owned: Vec<OwnedOn> = copies
        .iter()
        .map(|o| {
            let name = source_name(o);
            let (letter, tint) = store_look(&name);
            let logo = marks_pic(u, &own_mark(o).into_iter().collect::<Vec<_>>());
            let time = if copies.len() > 1 && o.playtime >= 60 { duration(o.playtime) } else { String::new() };
            OwnedOn { id: o.id.as_str().into(), name: name.into(), on: o.id == g.id, letter: letter.into(), tint, logo, time: time.into() }
        })
        .collect();
    let many = copies.len() > 1;
    // A copy on this PC linked to it (its exe), or one can be linked.
    let is_local = |c: &Game| c.source == Source::Manual && c.store.is_empty();
    let local = copies.iter().find(|c| c.id != g.id && is_local(c)).map(|c| c.id.clone()).unwrap_or_default();
    let can_link = local.is_empty() && !is_local(&g) && g.source != Source::Emulated;
    let has_keys = !g.exe.is_empty()
        && u.doc["profiles"].as_array().is_some_and(|ps| ps.iter().any(|p| p["AppLocation"].as_str().unwrap_or("").eq_ignore_ascii_case(&g.exe)));
    let studio = g.developer.split(',').next().unwrap_or("").trim().to_string();
    owned.sort_by_key(|o| !o.on);
    let blur = blur_of(u, &g.id);
    let s = u.st();
    s.set_gd_owned(super::model(owned));
    s.set_gd(row);
    s.set_gd_slides(super::model(u.g.slides.clone()));
    let frame = library::hero_frame(&g);
    s.set_gd_framed(art::path(&g, art::Pic::Hero).is_some());
    s.set_gd_frame_z(frame.0);
    s.set_gd_frame_x(frame.1);
    s.set_gd_frame_y(frame.2);
    s.set_gd_mirrors(super::model(u.g.mirrors.clone()));
    s.set_gd_has_blur(blur.is_some());
    s.set_gd_blur(blur.unwrap_or_default());
    s.set_gd_has_cover_cut(u.g.cover_cut.is_some());
    s.set_gd_cover_cut(u.g.cover_cut.clone().unwrap_or_default());
    s.set_gd_store(g.store_name().into());
    s.set_gd_studio(studio.into());
    s.set_gd_has_keys(has_keys);
    s.set_gd_has_hero(u.g.hero.is_some());
    s.set_gd_hero(u.g.hero.clone().unwrap_or_default());
    s.set_gd_has_logo(u.g.logo.is_some());
    s.set_gd_logo(u.g.logo.clone().unwrap_or_default());
    s.set_gd_source(source_name(&g).into());
    s.set_gd_playtime(if all.playtime > 0 { duration(all.playtime) } else { tr("Not yet") }.into());
    s.set_gd_playtime_label(if many { tr("Total play time") } else { tr("Play time") }.into());
    s.set_gd_last(if running { tr("Now") } else if all.last_played > 0 { ago(all.last_played) } else { tr("Never") }.into());
    s.set_gd_plays(all.plays.to_string().into());
    s.set_gd_desc(description(&g).into());
    let sep = if crate::i18n::is_arabic() { "، " } else { ", " };
    s.set_gd_genres_line(genres.iter().map(|g| g.as_str()).collect::<Vec<_>>().join(sep).into());
    s.set_gd_genres(super::model(genres));
    s.set_gd_developer(g.developer.as_str().into());
    s.set_gd_year(if g.year > 0 { g.year.to_string() } else { String::new() }.into());
    s.set_gd_dir(g.dir.as_str().into());
    s.set_gd_hidden(g.hidden);
    s.set_gd_manual(g.source == Source::Manual);
    s.set_gd_local(local.into());
    s.set_gd_can_link(can_link);
    s.set_gd_findable(super::addgame::findable(&g));
    s.set_gd_error(u.g.error.as_str().into());
    s.set_gd_colls(super::model(g.collections().map(SharedString::from).collect()));
    let e = library::extra(&g);
    let es = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let features: Vec<SharedString> = e.get("features").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()).map(|f| SharedString::from(tr(f))).fold(Vec::new(), |mut v: Vec<SharedString>, f| {
        if !v.contains(&f) {
            v.push(f);
        }
        v
    });
    s.set_gd_publisher(es("publisher").into());
    s.set_gd_release(es("release").into());
    s.set_gd_features(super::model(features));
    s.set_gd_links(super::model(links(&g, &es("website"))));
    let size = match u.g.sizes.get(&g.id) {
        Some(Some(b)) if *b > 0 => size_text(*b),
        Some(None) => tr("Counting…"),
        _ => String::new(),
    };
    s.set_gd_size(size.into());
    super::account::render(u, &g);
    let s = u.st();
    if s.get_modal() == "collections" {
        render_colls(u);
    }
}

// ---------------------------------------------------------------- full details

/// Fetches a game's full details from its store page (once a run unless asked).
fn fetch_full(u: &mut Ui, id: &str, asked: bool) {
    let Some(g) = library::get(id) else { return };
    if g.steam_id.is_empty() || (!asked && !u.g.full_tried.insert(id.to_string())) {
        return;
    }
    u.st().set_gd_fetching(true);
    let (id, appid) = (id.to_string(), g.steam_id.clone());
    spawn(
        move || library::steamstore::details(&appid).map(|d| library::set_full(&id, &d)).map(|_| id),
        move |u, r| {
            u.st().set_gd_fetching(false);
            match r {
                Ok(id) => {
                    if asked {
                        u.toast(&tr("Its details are up to date."), 1);
                    }
                    if u.page == "game" && u.arg == id {
                        render_detail(u);
                    }
                }
                Err(e) if asked => u.toast(&trf!("Couldn't get its details: {}", e), 2),
                Err(_) => {}
            }
        },
    );
}

/// Where to read more about a game.
fn links(g: &Game, website: &str) -> Vec<LinkRow> {
    let mut v = Vec::new();
    let mut add = |name: String, url: String| v.push(LinkRow { name: name.into(), url: url.into() });
    if !g.steam_id.is_empty() {
        add("Steam".into(), format!("https://store.steampowered.com/app/{}", g.steam_id));
    }
    if !website.is_empty() {
        add(tr("Official website"), website.to_string());
    }
    if !g.steam_id.is_empty() {
        add("PCGamingWiki".into(), format!("https://pcgamingwiki.com/api/appid.php?appid={}", g.steam_id));
        add("SteamDB".into(), format!("https://steamdb.info/app/{}/", g.steam_id));
    }
    let q: String = g.name.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    add("YouTube".into(), format!("https://www.youtube.com/results?search_query={q}+gameplay"));
    v
}

/// "3.6 GB".
fn size_text(b: u64) -> String {
    let gb = b as f64 / 1_073_741_824.0;
    if gb >= 1.0 { format!("{gb:.1} GB") } else { format!("{:.0} MB", b as f64 / 1_048_576.0) }
}

/// Counts the game folder's size, away from the window (once a run).
fn want_size(u: &mut Ui, g: &Game) {
    if g.dir.is_empty() || !g.installed || u.g.sizes.contains_key(&g.id) {
        return;
    }
    u.g.sizes.insert(g.id.clone(), None);
    let (id, dir) = (g.id.clone(), g.dir.clone());
    spawn(
        move || {
            fn walk(p: &std::path::Path) -> u64 {
                let Ok(rd) = std::fs::read_dir(p) else { return 0 };
                rd.flatten()
                    .map(|e| match e.file_type() {
                        Ok(t) if t.is_dir() => walk(&e.path()),
                        Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
                        _ => 0,
                    })
                    .sum()
            }
            (id.clone(), walk(std::path::Path::new(&dir)))
        },
        |u, (id, n)| {
            u.g.sizes.insert(id.clone(), Some(n));
            if u.page == "game" && u.arg == id {
                render_detail(u);
            }
        },
    );
}

/// For screenshots: choosing several games, the first three ticked.
pub fn select_shot(u: &mut Ui) {
    render_list(u);
    select_mode(u, true);
    u.g.picked = u.g.shown.iter().take(3).cloned().collect();
    sync_picks(u);
}

/// For screenshots: the edit window.
pub fn edit_shot(u: &mut Ui) {
    edit_open(u);
}

/// The edit window, filled with the game's details.
fn edit_open(u: &mut Ui) {
    let Some(g) = library::get(&u.arg) else { return };
    let e = library::extra(&g);
    let es = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let s = u.st();
    s.set_ge_name(g.name.as_str().into());
    s.set_ge_developer(g.developer.as_str().into());
    s.set_ge_publisher(es("publisher").into());
    s.set_ge_release(es("release").into());
    s.set_ge_year(if g.year > 0 { g.year.to_string() } else { String::new() }.into());
    s.set_ge_genres(g.genres.as_str().into());
    s.set_ge_website(es("website").into());
    s.set_ge_desc(description(&g).into());
    u.set_modal("game-edit");
}

fn edit_save(u: &mut Ui) {
    let s = u.st();
    let year = s.get_ge_year().trim().parse().unwrap_or(0);
    let ed = library::Edits {
        name: s.get_ge_name().trim().to_string(),
        developer: s.get_ge_developer().trim().to_string(),
        publisher: s.get_ge_publisher().trim().to_string(),
        release: s.get_ge_release().trim().to_string(),
        year,
        genres: s.get_ge_genres().trim().to_string(),
        website: s.get_ge_website().trim().to_string(),
        description: s.get_ge_desc().trim().to_string(),
    };
    if ed.name.is_empty() {
        return;
    }
    let id = u.arg.clone();
    if library::set_edits(&id, &ed, crate::i18n::is_arabic()) {
        u.close_modal();
        u.toast(&tr("Saved"), 1);
        render_detail(u);
    }
}

/// One copy of the game in the "Edit play time" window, as typed so far.
struct TimeEdit {
    id: String,
    hours: String,
    minutes: String,
    /// What the fields said at first: untouched, its seconds stay too.
    was: (String, String),
    /// What was counted, when the user changed it before.
    counted: Option<i64>,
}

/// Seconds as the window's two fields.
fn time_fields(secs: i64) -> (String, String) {
    ((secs / 3600).to_string(), (secs % 3600 / 60).to_string())
}

/// The two fields in seconds: digits as any keyboard types them, "12.5"
/// hours too, nothing for 0. None when it isn't a time.
fn typed_time(hours: &str, minutes: &str) -> Option<i64> {
    let num = |s: &str| -> Option<f64> {
        let mut out = String::new();
        for c in s.trim().chars() {
            match c {
                '0'..='9' => out.push(c),
                '٠'..='٩' => out.push((b'0' + (c as u32 - '٠' as u32) as u8) as char),
                '۰'..='۹' => out.push((b'0' + (c as u32 - '۰' as u32) as u8) as char),
                '.' | '٫' => out.push('.'),
                ',' | '٬' => {}
                _ => return None,
            }
        }
        if out.is_empty() { Some(0.0) } else { out.parse().ok() }
    };
    let secs = (num(hours)? * 60.0).round() * 60.0 + num(minutes)?.round() * 60.0;
    (secs <= 99_999.0 * 3600.0 + 59.0 * 60.0).then_some(secs as i64)
}

/// The window for changing how long a game was played: a row for each store
/// it's on, as each has its own time.
pub fn time_open(u: &mut Ui) {
    let mut copies = copies_of(&u.arg);
    // The one on the page first.
    copies.sort_by_key(|c| c.id != u.arg);
    u.g.times = copies
        .iter()
        .map(|c| {
            let (hours, minutes) = time_fields(c.playtime);
            TimeEdit { id: c.id.clone(), was: (hours.clone(), minutes.clone()), hours, minutes, counted: library::counted_time(c) }
        })
        .collect();
    if u.g.times.is_empty() {
        return;
    }
    render_times(u);
    u.set_modal("game-time");
}

fn render_times(u: &mut Ui) {
    let times = std::mem::take(&mut u.g.times);
    let rows: Vec<TimeRow> = times
        .iter()
        .filter_map(|t| {
            let g = library::get(&t.id)?;
            let logo = marks_pic(u, &own_mark(&g).into_iter().collect::<Vec<_>>());
            let counted = t.counted.map(|c| trf!("Counted: {}", duration(c))).unwrap_or_default();
            Some(TimeRow { id: t.id.as_str().into(), name: source_name(&g).into(), logo, hours: t.hours.as_str().into(), minutes: t.minutes.as_str().into(), counted: counted.into() })
        })
        .collect();
    u.g.times = times;
    let s = u.st();
    s.set_gt_ok(u.g.times.iter().all(|t| typed_time(&t.hours, &t.minutes).is_some()));
    s.set_gt_rows(super::model(rows));
}

fn time_typed(u: &mut Ui, i: usize, part: i32, text: &str) {
    if let Some(t) = u.g.times.get_mut(i) {
        *(if part == 0 { &mut t.hours } else { &mut t.minutes }) = text.to_string();
    }
    // The rows stay as they are: remade, the field would lose the keyboard.
    u.st().set_gt_ok(u.g.times.iter().all(|t| typed_time(&t.hours, &t.minutes).is_some()));
}

/// Back to what was counted (saved with the rest).
fn time_back(u: &mut Ui, i: usize) {
    if let Some(t) = u.g.times.get_mut(i)
        && let Some(c) = t.counted
    {
        (t.hours, t.minutes) = time_fields(c);
        render_times(u);
    }
}

fn time_save(u: &mut Ui) {
    let times = std::mem::take(&mut u.g.times);
    let new: Option<Vec<(String, i64)>> = times
        .iter()
        .filter(|t| t.was != (t.hours.clone(), t.minutes.clone()))
        .map(|t| {
            let secs = typed_time(&t.hours, &t.minutes)?;
            // The very time that was counted: with its seconds, so it's no change of the user's.
            Some((t.id.clone(), t.counted.filter(|c| c / 60 == secs / 60).unwrap_or(secs)))
        })
        .collect();
    let Some(new) = new else {
        u.g.times = times;
        return;
    };
    u.close_modal();
    if new.is_empty() {
        return;
    }
    for (id, secs) in &new {
        library::set_playtime(id, *secs);
    }
    u.toast(&tr("Saved"), 1);
    render_detail(u);
}

/// `--shot time <png> [ar] <id>`: the "Edit play time" window; `counted`:
/// as if the time had been changed before (nothing is saved).
pub fn time_shot(u: &mut Ui, counted: bool) {
    time_open(u);
    if counted {
        if let Some(t) = u.g.times.first_mut() {
            t.counted = Some(178_860);
            (t.hours, t.minutes) = ("120".into(), "x".into());
        }
        render_times(u);
    }
}

/// The collections window: every collection, and whether this game is in it.
fn render_colls(u: &mut Ui) {
    let Some(g) = library::get(&u.arg) else { return };
    let rows: Vec<CollRow> = library::collections().into_iter().map(|c| CollRow { on: g.in_collection(&c), name: c.into() }).collect();
    u.st().set_cd_rows(super::model(rows));
}

/// Steam's genre names, so they show in the app's language.
const GENRES: [&str; 13] = [
    crate::i18n::mark("Action"),
    crate::i18n::mark("Adventure"),
    crate::i18n::mark("Casual"),
    crate::i18n::mark("Indie"),
    crate::i18n::mark("Massively Multiplayer"),
    crate::i18n::mark("Racing"),
    crate::i18n::mark("RPG"),
    crate::i18n::mark("Simulation"),
    crate::i18n::mark("Sports"),
    crate::i18n::mark("Strategy"),
    crate::i18n::mark("Free to Play"),
    crate::i18n::mark("Early Access"),
    crate::i18n::mark("Violent"),
];

/// A game's genres, in the app's language.
pub fn genres(g: &Game) -> Vec<String> {
    g.genres
        .split([',', '،'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(5)
        .map(|s| if GENRES.contains(&s) { tr(s) } else { s.to_string() })
        .collect()
}

/// Its description in the app's language (none rather than the other language).
pub fn description(g: &Game) -> String {
    if crate::i18n::is_arabic() && !g.description_ar.is_empty() {
        return g.description_ar.clone();
    }
    // English is shown in Arabic too when Steam has no Arabic text.
    if crate::i18n::is_arabic() || !g.description.is_empty() {
        return g.description.clone();
    }
    String::new()
}

/// The name shown in the title bar on a game's page.
pub fn crumb(id: &str) -> String {
    library::get(id).map(|g| g.name).unwrap_or_default()
}

/// Something changed in the library (a scan, play time, a picture).
pub fn changed(u: &mut Ui) {
    match u.page.as_str() {
        "games" => render_list(u),
        "game" => {
            // New pictures may have come in.
            if u.g.hero.is_none() {
                let id = std::mem::take(&mut u.g.detail);
                open_detail(u, &id);
            }
            render_detail(u);
            super::account::changed(u);
        }
        _ => {}
    }
}

/// A game's pictures are about to change: the ones kept are dropped.
pub fn forget_pictures(u: &mut Ui, id: &str) {
    u.g.covers.remove(id);
    u.g.broken.remove(id);
    u.g.shelf.remove(id);
    u.g.grays.remove(id);
    u.g.blur = None;
    if u.g.detail == id {
        u.g.hero = None;
        u.g.logo = None;
        u.g.slides.clear();
        u.g.mirrors.clear();
        u.g.cover_cut = None;
        // Read again when the page shows.
        u.g.detail.clear();
    }
}

// ---------------------------------------------------------------- actions

/// Play: a game owned on more than one store opens its best copy, or asks
/// which one (the best suggested).
fn play(u: &mut Ui, id: String) {
    let copies = copies_of(&id);
    if copies.len() > 1 {
        if ask_store(u) {
            open_pick(u, &copies);
            return;
        }
        return launch(u, copies[0].id.clone());
    }
    launch(u, id);
}

/// `--shot pick <png> [ar] <id>`: the window asking which store.
pub fn pick_shot(u: &mut Ui, id: &str) {
    let copies = copies_of(id);
    if !copies.is_empty() {
        open_pick(u, &copies);
    }
}

/// The window asking which copy to play: each store with how it stands.
fn open_pick(u: &mut Ui, copies: &[Game]) {
    let rows: Vec<PickRow> = copies
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let name = source_name(c);
            let logo = marks_pic(u, &own_mark(c).into_iter().collect::<Vec<_>>());
            let state = if library::track::is_running(&c.id) {
                tr("Playing now")
            } else if c.installed {
                tr("Installed")
            } else {
                tr("Not installed")
            };
            let sub = if c.playtime >= 60 { format!("{state} · {}", duration(c.playtime)) } else { state };
            PickRow { id: c.id.as_str().into(), name: name.into(), sub: sub.into(), logo, best: i == 0, installed: c.installed }
        })
        .collect();
    let ask = ask_store(u);
    let s = u.st();
    s.set_pk_name(copies[0].name.as_str().into());
    s.set_pk_rows(super::model(rows));
    s.set_pk_ask(ask);
    u.set_modal("pick-store");
}

fn launch(u: &mut Ui, id: String) {
    let Some(g) = library::get(&id) else { return };
    u.toast(&starting_text(&g), 0);
    u.g.error.clear();
    spawn(
        move || library::play(&id).err().map(|e| (id, e)),
        |u, err| {
            if let Some((id, e)) = err {
                u.toast(&e, 2);
                if u.page == "game" && u.arg == id {
                    u.g.error = e;
                    render_detail(u);
                }
            }
        },
    );
}

/// What happens on Play: the game starts, or its launcher opens to install it.
pub fn starting_text(g: &Game) -> String {
    if g.installed { trf!("Starting {}…", g.name) } else { trf!("Opening {} to install {}…", g.store_name(), g.name) }
}

/// Links the game's copy on this PC: the user picks its exe. Play then asks
/// which copy to start, the store's or this one.
fn link_exe(u: &mut Ui, id: String) {
    u.toast(&tr("Pick the game's .exe file"), 0);
    spawn(
        || crate::sysinfo::browse_file(&tr("Programs (*.exe)"), "*.exe"),
        move |u, path| {
            let Some(path) = path else { return };
            match library::link_exe(&id, &path) {
                Ok(_) => {
                    u.toast(&tr("Linked. Play now asks which copy to start."), 1);
                    if u.page == "game" {
                        render_detail(u);
                    }
                }
                Err(e) => u.toast(&e, 2),
            }
        },
    );
}

/// Takes the linked copy on this PC away (the game stays, from its store).
fn unlink(u: &mut Ui, local: String) {
    u.ask(&tr("Unlink the copy on this PC? The game stays in your library, and the time played on that copy is lost."), &tr("Unlink"), move |u| {
        library::remove(&local);
        if u.page == "game" {
            render_detail(u);
        }
    });
}

fn add(u: &mut Ui) {
    super::addgame::open_new(u);
}

fn hide(u: &mut Ui, id: String) {
    let Some(g) = library::get(&id) else { return };
    if g.source == Source::Manual {
        let text = trf!("Take {} out of your library? Its play time is lost.", g.name);
        u.ask(&text, &tr("Remove"), move |u| {
            library::remove(&id);
            u.go("games", "");
        });
        return;
    }
    library::set_hidden(&id, !g.hidden);
    if !g.hidden {
        u.toast(&tr("Hidden. You can find it under Hidden."), 0);
    }
}

/// The game's own keys: its profile, made now if it has none.
fn profile(u: &mut Ui, id: String) {
    let Some(g) = library::get(&id) else { return };
    if !g.exe.is_empty() {
        return open_profile(u, &g, &g.exe);
    }
    // The launcher didn't say which file is the game: ask.
    u.toast(&tr("Pick the game's .exe file"), 0);
    spawn(
        || crate::sysinfo::browse_file(&tr("Programs (*.exe)"), "*.exe"),
        move |u, path| {
            if let Some(path) = path {
                open_profile(u, &g, &path);
            }
        },
    );
}

fn open_profile(u: &mut Ui, g: &Game, exe: &str) {
    let profiles = u.profiles();
    if let Some(p) = profiles.iter().find(|p| p["AppLocation"].as_str().unwrap_or("").eq_ignore_ascii_case(exe)) {
        let name = p["Name"].as_str().unwrap_or("").to_string();
        return u.go("profile", &name);
    }
    let mut name = g.name.clone();
    if profiles.iter().any(|p| p["Name"].as_str().unwrap_or("").eq_ignore_ascii_case(&name)) {
        name = format!("{name} ({})", super::stem(exe));
    }
    let profile = json!({
        "Name": name, "Group": "", "Default": "False", "AppLocation": exe, "AppName": name,
        "Image": "", "Icon": "", "DetectionMethod": "Location",
        "Color": color_hex(tint(&g.id)), "Configurations": [],
    });
    if u.call("saveProfile", json!({ "profile": profile }), &tr("Profile created")).is_some() {
        u.go("profile", &name);
    }
}

#[cfg(test)]
mod tests {
    use super::typed_time;

    #[test]
    fn a_play_time_as_typed() {
        assert_eq!(typed_time("49", "41"), Some(49 * 3600 + 41 * 60));
        assert_eq!(typed_time("", ""), Some(0));
        assert_eq!(typed_time(" 1,250 ", ""), Some(1250 * 3600));
        assert_eq!(typed_time("12.5", ""), Some(12 * 3600 + 30 * 60));
        assert_eq!(typed_time("٤٩", "٤١"), typed_time("49", "41"));
        assert_eq!(typed_time("0", "90"), Some(90 * 60));
        assert_eq!(typed_time("99999", "59"), Some(99_999 * 3600 + 59 * 60));
        for (h, m) in [("ten", ""), ("-5", ""), ("5", "x"), ("1.2.3", ""), ("100000", ""), ("nan", ""), ("1e9", "")] {
            assert_eq!(typed_time(h, m), None, "{h} {m}");
        }
    }
}
