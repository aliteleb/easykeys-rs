//! Adding a game, as GOG Galaxy and Playnite do: find it online (Steam's
//! store, no key), say where you have it (a store, where it's added as
//! owned, or its exe on this PC), choose its cover, background and logo,
//! then a last look before it's added. "Find it online" on a game's page
//! runs the same steps for that game, without the where step.

use super::{Api, FindHit, PicChoice, StoreRow, Ui, spawn, with};
use crate::i18n::tr;
use crate::library::{self, Pick, Source, art, epicstore, gogstore, igdb, steamstore};
use crate::trf;
use slint::{Image, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};
use std::path::Path;

/// The stores offered, in order; the last row is "On this PC".
const STORES: [Source; 9] = [Source::Steam, Source::Epic, Source::Gog, Source::Xbox, Source::Ea, Source::Ubisoft, Source::BattleNet, Source::Rockstar, Source::Amazon];

type Rgb = SharedPixelBuffer<Rgb8Pixel>;

#[derive(Default)]
pub struct State {
    /// The game being found again ("Find it online"); none when adding.
    edit: Option<String>,
    job: u64,
    hits: Vec<steamstore::Item>,
    hit_covers: Vec<Option<Image>>,
    item: Option<steamstore::Item>,
    cover_img: Option<Image>,
    store: Option<Source>,
    exe: String,
    /// The pictures to choose from: (full size link or file, its small copy).
    covers: Vec<(String, Image)>,
    heroes: Vec<(String, Image)>,
    /// Each background at its own shape (for framing it), in the same order.
    hero_wide: Vec<Image>,
    logo: Option<(String, Image)>,
    /// Each picture's full size (width, height), in the same order.
    cover_sizes: Vec<(u32, u32)>,
    hero_sizes: Vec<(u32, u32)>,
    logo_size: (u32, u32),
    /// Its full details from the store (for the preview, and saved with it).
    details: Option<steamstore::Details>,
    cover: usize,
    hero: usize,
    logo_on: bool,
    adding: bool,
    /// Screenshots: the step to walk to by itself.
    auto: i32,
}

pub fn wire(api: &Api) {
    api.on_game_find_open(|| with(|u| open_edit(u, &u.arg.clone())));
    api.on_ag_search(|| with(search));
    api.on_ag_typed(|| with(typed));
    api.on_ag_pick(|i| with(move |u| pick(u, i.max(0) as usize)));
    api.on_ag_store(|i| with(move |u| store(u, i.max(0) as usize)));
    api.on_ag_file_only(|| with(file_only));
    api.on_ag_file_plain(|| with(file_plain));
    api.on_ag_cover(|i| {
        with(move |u| {
            u.ag.cover = i.max(0) as usize;
            render_pictures(u);
        })
    });
    api.on_ag_hero(|i| {
        with(move |u| {
            let i = i.max(0) as usize;
            if i != u.ag.hero {
                set_frame(u, (1.0, 0.5, 0.5));
            }
            u.ag.hero = i;
            render_pictures(u);
        })
    });
    api.on_ag_logo(|on| {
        with(move |u| {
            u.ag.logo_on = on;
            render_pictures(u);
        })
    });
    api.on_ag_own_picture(|kind| with(move |u| own_picture(u, kind)));
    api.on_ag_next(|| with(next));
    api.on_ag_back(|| with(back));
    api.on_ag_add(|| with(add));
    api.on_ag_open(|id| {
        let id = id.to_string();
        with(move |u| {
            u.close_modal();
            u.go("game", &id);
        })
    });
    api.on_ag_restart(|| {
        with(|u| {
            u.ag.job += 1;
            u.st().set_ag_pics_busy(false);
            step(u, 0);
        })
    });
}

/// Games found online for this one: all but a launcher's own and console games.
pub fn findable(g: &library::Game) -> bool {
    !matches!(g.source, Source::Steam | Source::Emulated)
}

/// "Add a game".
pub fn open_new(u: &mut Ui) {
    u.ag = State::default();
    let s = u.st();
    s.set_ag_edit(false);
    s.set_ag_file("".into());
    s.set_ag_query("".into());
    clear_results(u);
    step(u, 0);
    u.set_modal("add-game");
}

/// For screenshots: "step:name" walks to that step with the first game found (on Steam).
pub fn shot(u: &mut Ui, arg: &str) {
    let (n, query) = arg.split_once(':').unwrap_or(("0", arg));
    open_new(u);
    // "step:name|file.exe": started from a game file.
    let query = match query.split_once('|') {
        Some((q, exe)) => {
            u.ag.exe = exe.to_string();
            u.st().set_ag_file(exe.into());
            q
        }
        None => query,
    };
    u.ag.auto = n.parse().unwrap_or(0);
    u.st().set_ag_query(query.into());
    search(u);
}

/// "Find it online" on a game's page.
pub fn open_edit(u: &mut Ui, id: &str) {
    let Some(g) = library::get(id) else { return };
    u.ag = State { edit: Some(id.to_string()), ..Default::default() };
    let s = u.st();
    s.set_ag_edit(true);
    s.set_ag_file("".into());
    s.set_ag_query(g.name.as_str().into());
    clear_results(u);
    step(u, 0);
    u.set_modal("add-game");
    search(u);
}

/// A game's pictures straight away: the store game it was found as already
/// (its Steam id), else a search for it.
pub fn open_pictures(u: &mut Ui, id: &str) {
    let Some(g) = library::get(id) else { return };
    if g.steam_id.is_empty() {
        open_edit(u, id);
        return;
    }
    open_edit_quiet(u, id);
    step(u, 2);
    u.st().set_ag_pics_busy(true);
    u.ag.job += 1;
    let job = u.ag.job;
    let appid = g.steam_id.clone();
    spawn(
        move || steamstore::items(std::slice::from_ref(&appid)).ok().and_then(|v| v.into_iter().next()),
        move |u, it| {
            if u.ag.job != job {
                return;
            }
            match it {
                Some(it) => {
                    u.ag.hits = vec![it];
                    u.ag.hit_covers = vec![None];
                    pick(u, 0);
                }
                None => {
                    u.st().set_ag_pics_busy(false);
                    step(u, 0);
                    search(u);
                }
            }
        },
    );
}

/// "Find it online" without searching yet.
fn open_edit_quiet(u: &mut Ui, id: &str) {
    let Some(g) = library::get(id) else { return };
    u.ag = State { edit: Some(id.to_string()), ..Default::default() };
    let s = u.st();
    s.set_ag_edit(true);
    s.set_ag_file("".into());
    s.set_ag_query(g.name.as_str().into());
    clear_results(u);
    u.set_modal("add-game");
}

fn clear_results(u: &mut Ui) {
    let s = u.st();
    s.set_ag_store_on(-1);
    s.set_ag_exe_name("".into());
    s.set_ag_hits(super::model(Vec::new()));
    s.set_ag_note("".into());
    s.set_ag_busy(false);
    s.set_ag_adding(false);
}

fn step(u: &mut Ui, n: i32) {
    u.st().set_ag_step(n);
}

// ---------------------------------------------------------------- 0: search

/// The user's IGDB key, from the settings ("" when not given).
pub fn igdb_key(u: &Ui) -> igdb::Key {
    let s = &u.doc["settings"];
    igdb::Key { id: s["IgdbId"].as_str().unwrap_or("").to_string(), secret: s["IgdbSecret"].as_str().unwrap_or("").to_string() }
}

/// A result from Steam (its app id is a number), not Epic's or IGDB's.
fn on_steam(it: &steamstore::Item) -> bool {
    it.appid.parse::<u64>().is_ok()
}

fn search(u: &mut Ui) {
    let query = u.st().get_ag_query().trim().to_string();
    if query.is_empty() {
        return;
    }
    let key = igdb_key(u);
    u.ag.job += 1;
    let job = u.ag.job;
    let s = u.st();
    s.set_ag_busy(true);
    s.set_ag_note("".into());
    spawn(
        move || {
            // Steam first, then Epic's store and GOG's, then IGDB (with the
            // user's key): a game found twice shows once, from the first.
            let steam = steamstore::find(&query);
            let mut items = steam.clone().unwrap_or_default();
            let mut add = |more: Vec<steamstore::Item>| {
                for m in more {
                    if !items.iter().any(|i| library::same_name(&i.name, &m.name)) {
                        items.push(m);
                    }
                }
            };
            add(epicstore::find(&query).into_iter().collect());
            add(gogstore::find(&query).into_iter().collect());
            if key.set()
                && let Ok(more) = igdb::find(&key, &query)
            {
                add(more);
            }
            if items.is_empty() {
                steam?;
            }
            let covers = all(items.iter().map(|it| it.capsule.clone()).collect(), |url| small_rgb(&url, 200, 300));
            Ok::<_, String>((items, covers))
        },
        move |u, r| {
            if u.ag.job != job {
                return;
            }
            let s = u.st();
            s.set_ag_busy(false);
            match r {
                Ok((items, covers)) => {
                    let images: Vec<Option<Image>> = covers.into_iter().map(|c| c.map(|c| Image::from_rgb8(c.0))).collect();
                    // Games already in the library are marked, as GOG Galaxy does.
                    let games = library::games();
                    let owned = |it: &steamstore::Item| {
                        games
                            .iter()
                            .find(|g| g.listed() && ((on_steam(it) && g.steam_id == it.appid) || library::same_name(&g.name, &it.name)))
                            .map(|g| g.id.clone())
                    };
                    let typed = u.st().get_ag_query().trim().to_string();
                    let hits: Vec<FindHit> = items
                        .iter()
                        .zip(&images)
                        .map(|(it, c)| {
                            let (pre, mid, post) = lit(&it.name, &typed);
                            let owned_id = owned(it);
                            FindHit {
                                name: it.name.as_str().into(),
                                year: year(it).into(),
                                has_cover: c.is_some(),
                                cover: c.clone().unwrap_or_default(),
                                owned: owned_id.is_some(),
                                owned_id: owned_id.unwrap_or_default().into(),
                                meta: meta(it).into(),
                                pre: pre.into(),
                                mid: mid.into(),
                                post: post.into(),
                            }
                        })
                        .collect();
                    if hits.is_empty() {
                        s.set_ag_note(tr("Nothing found with that name. Try a shorter one, or how the store writes it.").into());
                    }
                    s.set_ag_hits(super::model(hits));
                    u.ag.hits = items;
                    u.ag.hit_covers = images;
                    if u.ag.auto >= 1 && !u.ag.hits.is_empty() {
                        pick(u, 0);
                        if u.ag.auto >= 2 && u.st().get_ag_step() == 1 {
                            store(u, 0);
                            pictures(u);
                        }
                    }
                }
                Err(_) => {
                    s.set_ag_hits(super::model(Vec::new()));
                    s.set_ag_note(tr("Can't reach the store. Check the internet connection, then search again.").into());
                }
            }
        },
    );
}

/// Typing: searches once the user stops for a moment (each key would be too many calls).
fn typed(u: &mut Ui) {
    u.ag.job += 1;
    let job = u.ag.job;
    if u.st().get_ag_query().trim().chars().count() < 2 {
        clear_results(u);
        return;
    }
    spawn(
        || std::thread::sleep(std::time::Duration::from_millis(350)),
        move |u, _| {
            if u.ag.job == job && u.st().get_ag_step() == 0 {
                search(u);
            }
        },
    );
}

fn year(it: &steamstore::Item) -> String {
    if it.year > 0 { it.year.to_string() } else { String::new() }
}

/// "2018 · Rockstar Games".
fn meta(it: &steamstore::Item) -> String {
    let dev = it.developer.split(',').next().unwrap_or("").trim();
    [year(it), dev.to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// A name around what was typed: before, the part typed (lit), after.
fn lit(name: &str, typed: &str) -> (String, String, String) {
    let low = name.to_lowercase();
    let q = typed.to_lowercase();
    // Only when lower-casing kept the same byte positions (it does for most names).
    if q.is_empty() || low.len() != name.len() {
        return (name.to_string(), String::new(), String::new());
    }
    match low.find(&q) {
        Some(i) if name.is_char_boundary(i) && name.is_char_boundary(i + q.len()) => {
            (name[..i].to_string(), name[i..i + q.len()].to_string(), name[i + q.len()..].to_string())
        }
        _ => (name.to_string(), String::new(), String::new()),
    }
}

fn pick(u: &mut Ui, i: usize) {
    let Some(it) = u.ag.hits.get(i).cloned() else { return };
    u.ag.cover_img = u.ag.hit_covers.get(i).cloned().flatten();
    let s = u.st();
    s.set_ag_name(library::clean_name(&it.name).into());
    s.set_ag_year(year(&it).into());
    s.set_ag_meta(meta(&it).into());
    s.set_ag_store_on(-1);
    s.set_ag_exe_name("".into());
    s.set_ag_has_cover(u.ag.cover_img.is_some());
    s.set_ag_cover(u.ag.cover_img.clone().unwrap_or_default());
    u.ag.item = Some(it);
    // Its file chosen already (or a game being found again): no where step.
    if u.ag.edit.is_some() || !u.ag.exe.is_empty() {
        pictures(u);
    } else {
        render_stores(u);
        step(u, 1);
    }
}

/// Started from the game's file: it's searched for by the file's name, then
/// its pictures as for any game.
fn file_only(u: &mut Ui) {
    let _ = u;
    spawn(
        || {
            let exe = crate::sysinfo::browse_file(&tr("Programs (*.exe)"), "*.exe")?;
            let name = library::sources::manual::from_file(&exe).map(|f| f.name).unwrap_or_default();
            Some((exe, name))
        },
        |u, r| {
            let Some((exe, name)) = r else { return };
            let file = Path::new(&exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            u.ag.exe = exe;
            u.ag.store = None;
            let s = u.st();
            s.set_ag_file(file.into());
            s.set_ag_query(name.into());
            search(u);
        },
    );
}

/// The file alone, without its pictures and details.
fn file_plain(u: &mut Ui) {
    let exe = u.ag.exe.clone();
    spawn(
        move || library::add_file(&exe),
        |u, r| match r {
            Ok(id) => {
                u.close_modal();
                u.toast(&tr("Game added"), 1);
                u.go("game", &id);
            }
            Err(e) => u.toast(&e, 2),
        },
    );
}

// ---------------------------------------------------------------- 1: where

fn render_stores(u: &mut Ui) {
    let Some(it) = &u.ag.item else { return };
    let games = library::games();
    let same = |a: &str, b: &str| {
        let n = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        !n(a).is_empty() && n(a) == n(b)
    };
    let mut rows: Vec<StoreRow> = STORES
        .iter()
        .map(|s| {
            let had = games.iter().find(|g| g.source == *s && (same(&g.name, &it.name) || (on_steam(&it) && g.steam_id == it.appid)));
            let note = match had {
                Some(g) if g.installed => tr("On this PC"),
                Some(_) => tr("In your library"),
                None => String::new(),
            };
            let (letter, tint) = super::games::store_look(s.name());
            StoreRow { name: s.name().into(), note: note.into(), exe: false, letter: letter.into(), tint }
        })
        .collect();
    rows.push(StoreRow { name: tr("On this PC, without a store").into(), note: "".into(), exe: true, letter: "".into(), tint: Default::default() });
    u.st().set_ag_stores(super::model(rows));
}

/// Chooses where the game is owned (Next goes on); the last row asks for its file.
fn store(u: &mut Ui, i: usize) {
    if let Some(s) = STORES.get(i) {
        u.ag.store = Some(*s);
        u.ag.exe.clear();
        let st = u.st();
        st.set_ag_store_on(i as i32);
        st.set_ag_exe_name("".into());
        return;
    }
    spawn(
        || crate::sysinfo::browse_file(&tr("Programs (*.exe)"), "*.exe"),
        move |u, exe| {
            let Some(exe) = exe else { return };
            let file = Path::new(&exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            u.ag.store = None;
            u.ag.exe = exe;
            let st = u.st();
            st.set_ag_store_on(i as i32);
            st.set_ag_exe_name(file.into());
        },
    );
}

/// Next: from where it's owned to its pictures, then to a last look.
fn next(u: &mut Ui) {
    match u.st().get_ag_step() {
        1 if u.ag.store.is_some() || !u.ag.exe.is_empty() => pictures(u),
        2 => review(u),
        3 => step(u, 4),
        _ => {}
    }
}

// ---------------------------------------------------------------- 2: pictures

/// Fetches the pictures to choose from, with their small copies.
fn pictures(u: &mut Ui) {
    let Some(it) = u.ag.item.clone() else { return };
    let key = igdb_key(u);
    step(u, 2);
    u.st().set_ag_pics_busy(true);
    u.ag.job += 1;
    let job = u.ag.job;
    spawn(
        move || {
            let p = if let Some(slug) = it.appid.strip_prefix("epic:") {
                epicstore::pictures(slug).unwrap_or_default()
            } else if let Some(id) = it.appid.strip_prefix("gog:") {
                gogstore::pictures(id).unwrap_or_default()
            } else if let Some(id) = it.appid.strip_prefix("igdb:") {
                igdb::pictures(&key, id).unwrap_or_default()
            } else {
                steamstore::pictures(&it.appid).unwrap_or_default()
            };
            let covers = all(p.covers.iter().map(|c| c.1.clone()).collect(), |url| small_rgb(&url, 208, 312));
            let heroes = all(p.heroes.iter().map(|c| c.1.clone()).collect(), |url| small_hero(&url));
            let logo = small_rgba(&p.logo, 440, 140);
            let covers: Vec<(String, Sized)> = p.covers.iter().zip(covers).filter_map(|(c, img)| Some((c.0.clone(), img?))).collect();
            let heroes: Vec<(String, (Sized, Rgb))> = p.heroes.iter().zip(heroes).filter_map(|(c, img)| Some((c.0.clone(), img?))).collect();
            (covers, heroes, logo.map(|l| (p.logo.clone(), l)))
        },
        move |u, (covers, heroes, logo)| {
            if u.ag.job != job {
                return;
            }
            u.ag.cover_sizes = covers.iter().map(|c| (c.1.1, c.1.2)).collect();
            u.ag.hero_sizes = heroes.iter().map(|c| (c.1.0.1, c.1.0.2)).collect();
            u.ag.logo_size = logo.as_ref().map(|l| (l.1.1, l.1.2)).unwrap_or((0, 0));
            u.ag.covers = covers.into_iter().map(|(s, b)| (s, Image::from_rgb8(b.0))).collect();
            u.ag.hero_wide = heroes.iter().map(|(_, (_, w))| Image::from_rgb8(w.clone())).collect();
            u.ag.heroes = heroes.into_iter().map(|(s, (b, _))| (s, Image::from_rgb8(b.0))).collect();
            // Editing a game: its background starts framed as it was.
            let frame = u.ag.edit.as_deref().and_then(library::get).map_or((1.0, 0.5, 0.5), |g| library::hero_frame(&g));
            set_frame(u, frame);
            // Pictures for checking: INPUTFORGE_AG_TAB=1 on backgrounds,
            // INPUTFORGE_FRAME=zoom,x,y framed so.
            if let Some(t) = std::env::var("INPUTFORGE_AG_TAB").ok().and_then(|t| t.parse().ok()) {
                u.st().set_ag_tab(t);
            }
            if let Some(f) = std::env::var("INPUTFORGE_FRAME").ok() {
                let v: Vec<f32> = f.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if v.len() == 3 {
                    set_frame(u, (v[0], v[1], v[2]));
                }
            }
            u.ag.logo = logo.map(|(s, b)| (s, Image::from_rgba8(b.0)));
            u.ag.cover = 0;
            u.ag.hero = 0;
            u.ag.logo_on = u.ag.logo.is_some();
            u.st().set_ag_pics_busy(false);
            render_pictures(u);
            if u.ag.auto >= 3 {
                review(u);
            }
            if u.ag.auto >= 4 {
                step(u, 4);
            }
        },
    );
}

fn render_pictures(u: &mut Ui) {
    let s = u.st();
    let list = |v: &[(String, Image)], sizes: &[(u32, u32)], on: usize, kind: Kind| {
        super::model(
            v.iter()
                .enumerate()
                .map(|(i, (_, img))| {
                    let (w, h) = sizes.get(i).copied().unwrap_or((0, 0));
                    let (size, grade, note) = judge(kind, w, h);
                    PicChoice { img: img.clone(), on: i == on, size: size.into(), grade, note: note.into() }
                })
                .collect(),
        )
    };
    s.set_ag_covers(list(&u.ag.covers, &u.ag.cover_sizes, u.ag.cover, Kind::Cover));
    s.set_ag_heroes(list(&u.ag.heroes, &u.ag.hero_sizes, u.ag.hero, Kind::Hero));
    let (lsize, lgrade, _) = judge(Kind::Logo, u.ag.logo_size.0, u.ag.logo_size.1);
    s.set_ag_logo_size(lsize.into());
    s.set_ag_logo_grade(lgrade);
    s.set_ag_has_logo(u.ag.logo.is_some());
    s.set_ag_logo(u.ag.logo.as_ref().map(|l| l.1.clone()).unwrap_or_default());
    s.set_ag_logo_on(u.ag.logo_on);
    // The chosen cover shows above the steps too.
    if let Some((_, img)) = u.ag.covers.get(u.ag.cover) {
        s.set_ag_cover(img.clone());
        s.set_ag_has_cover(true);
    }
    // And the background, in how the page will look.
    let hero = u.ag.heroes.get(u.ag.hero).map(|h| h.1.clone());
    s.set_ag_has_hero(hero.is_some());
    s.set_ag_hero(hero.unwrap_or_default());
    s.set_ag_hero_wide(u.ag.hero_wide.get(u.ag.hero).cloned().unwrap_or_default());
}

/// How the chosen background is framed (see library::hero_frame).
fn set_frame(u: &mut Ui, f: (f32, f32, f32)) {
    let s = u.st();
    s.set_ag_frame_z(f.0);
    s.set_ag_frame_x(f.1);
    s.set_ag_frame_y(f.2);
}

/// A picture of the user's own: 0 a cover, 1 a background.
fn own_picture(u: &mut Ui, kind: i32) {
    let _ = u;
    spawn(
        move || {
            let path = crate::sysinfo::browse_file(&tr("Pictures (*.jpg, *.png)"), "*.jpg;*.jpeg;*.png;*.webp;*.bmp")?;
            let (small, wide) = if kind == 0 { (small_rgb(&path, 208, 312)?, None) } else { small_hero(&path).map(|(s, w)| (s, Some(w)))? };
            Some((path, small, wide))
        },
        move |u, r| {
            let Some((path, small, wide)) = r else { return };
            if let Some(w) = wide {
                u.ag.hero_wide.push(Image::from_rgb8(w));
                set_frame(u, (1.0, 0.5, 0.5));
            }
            if kind == 0 { &mut u.ag.cover_sizes } else { &mut u.ag.hero_sizes }.push((small.1, small.2));
            let list = if kind == 0 { &mut u.ag.covers } else { &mut u.ag.heroes };
            list.push((path, Image::from_rgb8(small.0)));
            let last = list.len() - 1;
            if kind == 0 {
                u.ag.cover = last;
            } else {
                u.ag.hero = last;
            }
            render_pictures(u);
        },
    );
}

// ---------------------------------------------------------------- 3: a last look

fn review(u: &mut Ui) {
    let Some(it) = u.ag.item.clone() else { return };
    let it = &it;
    let from = if !u.ag.exe.is_empty() {
        Path::new(&u.ag.exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    } else if let Some(s) = u.ag.store {
        trf!("{} (yours there)", s.name())
    } else if let Some(g) = u.ag.edit.as_deref().and_then(library::get) {
        super::games::source_name(&g)
    } else {
        String::new()
    };
    let desc = if crate::i18n::is_arabic() && !it.description_ar.is_empty() { it.description_ar.clone() } else { it.description.clone() };
    let s = u.st();
    s.set_ag_from(from.into());
    s.set_ag_desc(desc.into());
    s.set_ag_developer(it.developer.as_str().into());
    s.set_ag_publisher("".into());
    s.set_ag_genres(super::model(Vec::new()));
    step(u, 3);
    // Its full details, for how its page will look and saved with it.
    if on_steam(it) && u.ag.details.as_ref().is_none_or(|d| d.appid != it.appid) {
        let appid = it.appid.clone();
        let job = u.ag.job;
        spawn(
            move || steamstore::details(&appid).ok(),
            move |u, d| {
                if u.ag.job == job {
                    u.ag.details = d;
                    show_details(u);
                }
            },
        );
    } else {
        show_details(u);
    }
}

/// The full details, once in: genres, publisher (and a better description).
fn show_details(u: &mut Ui) {
    let Some(d) = u.ag.details.clone() else { return };
    let genres: Vec<slint::SharedString> = d.genres.split(", ").filter(|g| !g.is_empty()).take(4).map(|g| tr(g).into()).collect();
    let s = u.st();
    s.set_ag_genres(super::model(genres));
    s.set_ag_publisher(d.publisher.as_str().into());
    if !d.developer.is_empty() {
        s.set_ag_developer(d.developer.as_str().into());
    }
    if s.get_ag_desc().is_empty() {
        let desc = if crate::i18n::is_arabic() && !d.description_ar.is_empty() { d.description_ar } else { d.description };
        s.set_ag_desc(desc.into());
    }
}

/// What a picture is for.
#[derive(Clone, Copy)]
enum Kind {
    Cover,
    Hero,
    Logo,
}

/// A picture's size, how sharp it will look, and how much of it the page
/// shows (covers are 2:3; the page's background is about 3.8 times as wide
/// as it is tall on a 1920-wide screen).
fn judge(kind: Kind, w: u32, h: u32) -> (String, i32, String) {
    if w == 0 || h == 0 {
        return (String::new(), 2, String::new());
    }
    let size = format!("{w} × {h}");
    let (good, fair) = match kind {
        Kind::Cover => (600, 400),
        Kind::Hero => (1920, 1280),
        Kind::Logo => (600, 300),
    };
    let grade = if w >= good { 2 } else if w >= fair { 1 } else { 0 };
    let ratio = w as f32 / h as f32;
    let shown = match kind {
        Kind::Cover => (ratio / (2.0 / 3.0)).min((2.0 / 3.0) / ratio),
        // The page's top takes its shape, 360 to 580 px high on a 1840 px
        // wide page (HeroShape in games.slint): cut only past those.
        Kind::Hero => {
            let top = (1840.0 / ratio).clamp(360.0, 580.0);
            let shape = 1840.0 / top;
            (ratio / shape).min(shape / ratio)
        }
        Kind::Logo => 1.0,
    };
    let note = if shown < 0.9 { trf!("{}% shows", (shown * 100.0).round() as i32) } else { String::new() };
    (size, grade, note)
}

fn back(u: &mut Ui) {
    let now = u.st().get_ag_step();
    let to = match now {
        4 => 3,
        3 => 2,
        2 if u.ag.edit.is_some() || u.st().get_ag_file() != "" => 0,
        2 => 1,
        _ => 0,
    };
    u.ag.job += 1;
    u.st().set_ag_pics_busy(false);
    step(u, to);
}

fn add(u: &mut Ui) {
    let Some(it) = u.ag.item.clone() else { return };
    if u.ag.adding {
        return;
    }
    u.ag.adding = true;
    u.st().set_ag_adding(true);
    let name = u.st().get_ag_name().trim().to_string();
    let edit = u.ag.edit.clone();
    // Only a Steam result has a Steam id (Epic's and IGDB's keep their details only).
    let steam = on_steam(&it);
    let appid = if steam { it.appid.clone() } else { String::new() };
    let pick = Pick { appid: appid.clone(), name: name.clone(), store: u.ag.store, exe: u.ag.exe.clone() };
    let cover = u.ag.covers.get(u.ag.cover).map(|c| c.0.clone()).unwrap_or_default();
    let hero = u.ag.heroes.get(u.ag.hero).map(|c| c.0.clone()).unwrap_or_default();
    let logo = if u.ag.logo_on { u.ag.logo.as_ref().map(|l| l.0.clone()).unwrap_or_default() } else { String::new() };
    let details = u.ag.details.clone().filter(|d| d.appid == appid);
    let frame = (u.st().get_ag_frame_z(), u.st().get_ag_frame_x(), u.st().get_ag_frame_y());
    spawn(
        move || {
            let id = match edit {
                Some(id) => id,
                None => library::add_picked(&pick)?,
            };
            let genres = if steam { steamstore::genres(&appid).unwrap_or_default() } else { String::new() };
            // Its Arabic description too.
            let item = if steam { steamstore::items(std::slice::from_ref(&appid)).ok().and_then(|v| v.into_iter().next()).unwrap_or(it.clone()) } else { it.clone() };
            library::set_details(&id, &appid, &name, &item, &genres, true);
            if let Some(d) = &details {
                library::set_full(&id, d);
                // The name the user chose stays.
                library::set_name(&id, &name);
            }
            let got = art::put(&id, &cover, &hero, &logo);
            library::set_art(&id, got);
            if !hero.is_empty() {
                library::set_hero_frame(&id, frame);
            }
            Ok::<_, String>(id)
        },
        |u, r| {
            u.ag.adding = false;
            u.st().set_ag_adding(false);
            match r {
                Ok(id) => {
                    let editing = u.ag.edit.is_some();
                    u.close_modal();
                    super::games::forget_pictures(u, &id);
                    u.toast(&if editing { tr("Saved") } else { tr("Added to your library") }, 1);
                    u.go("game", &id);
                    super::games::changed(u);
                }
                Err(e) => u.toast(&e, 2),
            }
        },
    );
}

// ---------------------------------------------------------------- pictures, small

/// The same work on each, at once (pictures load in parallel).
fn all<T: Send>(urls: Vec<String>, f: impl Fn(String) -> Option<T> + Sync) -> Vec<Option<T>> {
    std::thread::scope(|sc| {
        let f = &f;
        let jobs: Vec<_> = urls.into_iter().map(|u| sc.spawn(move || f(u))).collect();
        jobs.into_iter().map(|j| j.join().ok().flatten()).collect()
    })
}

fn load(src: &str) -> Option<image::DynamicImage> {
    if src.is_empty() {
        return None;
    }
    let bytes = if src.starts_with("http") { crate::update::get(src).ok()? } else { std::fs::read(src).ok()? };
    image::load_from_memory(&bytes).ok()
}

/// A small copy, with the picture's full width and height.
type Sized = (Rgb, u32, u32);

fn small_rgb(src: &str, w: u32, h: u32) -> Option<Sized> {
    let img = load(src)?;
    let rgb = art::boxed(&img, w, h);
    Some((SharedPixelBuffer::clone_from_slice(rgb.as_raw(), rgb.width(), rgb.height()), img.width(), img.height()))
}

/// A background: its small copy for the list, and one at its own shape
/// (960 px wide at most) for framing it.
fn small_hero(src: &str) -> Option<(Sized, Rgb)> {
    let img = load(src)?;
    let tile = art::boxed(&img, 384, 216);
    let wide = if img.width() > 960 { img.resize(960, 960 * 4, image::imageops::FilterType::Triangle) } else { img.clone() }.to_rgb8();
    Some((
        (SharedPixelBuffer::clone_from_slice(tile.as_raw(), tile.width(), tile.height()), img.width(), img.height()),
        SharedPixelBuffer::clone_from_slice(wide.as_raw(), wide.width(), wide.height()),
    ))
}

fn small_rgba(src: &str, w: u32, h: u32) -> Option<(SharedPixelBuffer<Rgba8Pixel>, u32, u32)> {
    let full = load(src)?;
    let (fw, fh) = (full.width(), full.height());
    let img = full.resize(w, h, image::imageops::FilterType::Triangle).to_rgba8();
    Some((SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height()), fw, fh))
}
