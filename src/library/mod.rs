//! The game library: every game on this PC from every launcher (Steam, Epic,
//! GOG…) and the ones added by hand, in one list.
//!
//! How each launcher's games are found follows Playnite
//! (https://github.com/JosefNemec/Playnite, MIT), rewritten here.
//!
//! Speed rules: nothing is read until the library is first used; the list
//! lives in memory (an `Arc` snapshot, so the page never copies it); scans
//! run on their own thread and write only what changed, in one transaction.

// Favorites, hiding and removing are for the Games page (phase 4).
#![allow(dead_code)]

pub mod art;
pub mod emu;
pub mod epicstore;
pub mod gogstore;
pub mod igdb;
mod db;
pub mod deep;
mod launch;
pub(crate) mod reg;
pub mod sources;
pub mod steamstore;
pub mod track;
pub mod valorant;
pub mod valrecord;
mod vdf;

use crate::events::{Event, emit};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Where a game comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Steam,
    Epic,
    Gog,
    Ubisoft,
    BattleNet,
    Ea,
    Riot,
    Rockstar,
    Amazon,
    Xbox,
    /// Added by hand (an exe the user picked).
    Manual,
    /// A console game in a folder the user set up, started by an emulator (emu.rs).
    Emulated,
}

impl Source {
    pub const ALL: [Source; 12] = [Source::Steam, Source::Epic, Source::Gog, Source::Ubisoft, Source::BattleNet, Source::Ea, Source::Riot, Source::Rockstar, Source::Amazon, Source::Xbox, Source::Manual, Source::Emulated];

    /// Stored in library.db: never change these.
    pub fn id(self) -> &'static str {
        match self {
            Source::Steam => "steam",
            Source::Epic => "epic",
            Source::Gog => "gog",
            Source::Ubisoft => "ubisoft",
            Source::BattleNet => "battlenet",
            Source::Ea => "ea",
            Source::Riot => "riot",
            Source::Rockstar => "rockstar",
            Source::Amazon => "amazon",
            Source::Xbox => "xbox",
            Source::Manual => "manual",
            Source::Emulated => "emulated",
        }
    }

    pub fn from_id(s: &str) -> Option<Source> {
        Source::ALL.into_iter().find(|x| x.id() == s)
    }

    /// The launcher's own name (not translated: these are brand names).
    pub fn name(self) -> &'static str {
        match self {
            Source::Steam => "Steam",
            Source::Epic => "Epic Games",
            Source::Gog => "GOG",
            Source::Ubisoft => "Ubisoft Connect",
            Source::BattleNet => "Battle.net",
            Source::Ea => "EA",
            Source::Riot => "Riot Games",
            Source::Rockstar => "Rockstar Games",
            Source::Amazon => "Amazon Games",
            Source::Xbox => "Xbox",
            Source::Manual => "",
            Source::Emulated => "Emulator",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LaunchKind {
    /// Run a program.
    #[default]
    File,
    /// Open a link the launcher handles (steam://rungameid/…).
    Url,
}

/// How a game starts.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Launch {
    pub kind: LaunchKind,
    /// The program, or the link.
    pub target: String,
    pub args: String,
    /// Working folder ("" for the program's own).
    pub dir: String,
}

impl Launch {
    pub fn url(u: impl Into<String>) -> Launch {
        Launch { kind: LaunchKind::Url, target: u.into(), ..Default::default() }
    }

    pub fn file(path: impl Into<String>, args: impl Into<String>) -> Launch {
        Launch { kind: LaunchKind::File, target: path.into(), args: args.into(), dir: String::new() }
    }
}

/// A game in the library.
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    /// "steam:570", "manual:3f2a…": the source and its own id.
    pub id: String,
    pub source: Source,
    pub game_id: String,
    pub name: String,
    /// For sorting and searching: the name in lower case, without "The ".
    pub sort: String,
    pub dir: String,
    /// False when its launcher no longer has it (the play time stays).
    pub installed: bool,
    pub launch: Launch,
    /// The game's own exe when known (its icon; telling when it runs).
    pub exe: String,
    /// Unix seconds.
    pub added: i64,
    pub last_played: i64,
    /// Seconds.
    pub playtime: i64,
    pub plays: i64,
    pub favorite: bool,
    pub hidden: bool,
    // ---- learned from the Steam store (art.rs)
    /// The game's Steam app id ("" when not found there).
    pub steam_id: String,
    /// A short description, in English; and in Arabic when Steam has one.
    pub description: String,
    pub description_ar: String,
    /// The user's collections it's in, one name per line.
    pub collections: String,
    /// An emulated game's file (its exe is the emulator's).
    pub rom: String,
    /// Added by the user as owned on this store (a Source id; "" otherwise).
    pub store: String,
    /// Genres, as Steam names them (in Arabic), joined with "، ".
    pub genres: String,
    pub developer: String,
    pub year: i32,
    /// Which pictures it has: ART_COVER | ART_HERO | ART_LOGO.
    pub art: i32,
    /// META_TODO, META_DONE or META_NONE (looked for, nothing found).
    pub meta: i32,
    /// When it was last looked up (unix seconds).
    pub meta_at: i64,
    /// More about it, as JSON: publisher, release (its date), features,
    /// website, full (its full details fetched), and edited (fields the user
    /// changed, kept when details are fetched again).
    pub extra: String,
}

impl Game {
    /// Shown in the library: a game with a name (an owned one waits for its
    /// name from the store).
    pub fn listed(&self) -> bool {
        self.meta != META_NOT_GAME && !self.name.is_empty()
    }

    pub fn collections(&self) -> impl Iterator<Item = &str> {
        self.collections.lines().map(str::trim).filter(|c| !c.is_empty())
    }

    pub fn in_collection(&self, name: &str) -> bool {
        self.collections().any(|c| c == name)
    }

    /// The store or launcher it's from ("" for a game file added by hand).
    pub fn store_name(&self) -> &'static str {
        match Source::from_id(&self.store) {
            Some(s) => s.name(),
            None => self.source.name(),
        }
    }
}

pub const ART_COVER: i32 = 1;
pub const ART_HERO: i32 = 2;
pub const ART_LOGO: i32 = 4;
/// Its store screenshots, saved as extra backgrounds (art::want_shots).
pub const ART_SHOTS: i32 = 8;
pub const META_TODO: i32 = 0;
pub const META_DONE: i32 = 1;
pub const META_NONE: i32 = 2;
/// Not a game (a soundtrack, a tool, extra content): kept so it isn't added
/// again, never shown.
pub const META_NOT_GAME: i32 = 3;

/// A game as a launcher reports it.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub game_id: String,
    pub name: String,
    pub dir: String,
    pub launch: Launch,
    pub exe: String,
    /// An emulated game's file.
    pub rom: String,
    /// Owned on the launcher but not on this PC (`launch` installs it).
    pub not_installed: bool,
    /// Play time the launcher counted (seconds), and when it was last played.
    pub playtime: i64,
    pub last_played: i64,
}

impl Found {
    pub fn new(game_id: impl Into<String>, name: &str, dir: &str, launch: Launch) -> Found {
        Found { game_id: game_id.into(), name: clean_name(name), dir: reg::clean_dir(dir), launch, ..Default::default() }
    }

    /// A game owned on the launcher but not installed; its name may be
    /// unknown yet (the store lookup fills it in).
    pub fn owned(game_id: impl Into<String>, name: &str, launch: Launch) -> Found {
        Found { game_id: game_id.into(), name: clean_name(name), launch, not_installed: true, ..Default::default() }
    }

    pub fn with_exe(mut self, exe: &str) -> Found {
        self.exe = exe.replace('/', "\\");
        self
    }
}

/// Without ™ ® ©, extra spaces, or a launcher's "(Steam)"-like leftovers.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !matches!(c, '™' | '®' | '©')).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The name for sorting and searching.
pub fn sort_key(name: &str) -> String {
    let l = name.to_lowercase();
    l.strip_prefix("the ").map(str::to_string).unwrap_or(l)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------- the library in memory

struct Library {
    conn: Option<rusqlite::Connection>,
    games: Arc<Vec<Game>>,
    index: HashMap<String, usize>,
}

impl Library {
    fn reindex(&mut self) {
        self.index = self.games.iter().enumerate().map(|(i, g)| (g.id.clone(), i)).collect();
    }

    /// Writes changed games; logs (doesn't fail) when the file can't be written.
    fn save(&mut self, changed: &[&Game], gone: &[String]) {
        if let Some(c) = self.conn.as_mut()
            && let Err(e) = db::save(c, changed, gone)
        {
            crate::log::warn(&format!("library.db: can't save: {e}"));
        }
    }
}

pub fn db_path() -> std::path::PathBuf {
    match std::env::var_os("INPUTFORGE_LIBRARY") {
        Some(p) => p.into(),
        None => crate::data::data_dir().join("library.db"),
    }
}

fn lib() -> MutexGuard<'static, Library> {
    static LIB: OnceLock<Mutex<Library>> = OnceLock::new();
    LIB.get_or_init(|| {
        let path = db_path();
        let (conn, games) = match db::open(&path).and_then(|c| db::load(&c).map(|g| (c, g))) {
            Ok((c, g)) => (Some(c), g),
            Err(e) => {
                // Unreadable: set it aside (never overwrite it) and start empty.
                crate::log::warn(&format!("library.db can't be read ({e}); starting a new one"));
                let _ = std::fs::rename(&path, path.with_extension(format!("db.invalid.{}", now())));
                (db::open(&path).ok(), Vec::new())
            }
        };
        // A Steam game's store number is its own id: one that lost it gets it
        // back, and its pictures and details are looked up again.
        let mut games = games;
        let mut fixed: Vec<Game> = Vec::new();
        for g in games.iter_mut() {
            if g.source == Source::Steam && g.steam_id.is_empty() && !g.game_id.is_empty() {
                g.steam_id = g.game_id.clone();
                if g.meta == META_NONE {
                    g.meta = META_TODO;
                    g.meta_at = 0;
                }
                fixed.push(g.clone());
            }
        }
        let mut l = Library { conn, games: Arc::new(games), index: HashMap::new() };
        l.reindex();
        if !fixed.is_empty() {
            l.save(&fixed.iter().collect::<Vec<_>>(), &[]);
        }
        Mutex::new(l)
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

/// Every game, as it is now. Cheap: the same list until something changes.
pub fn games() -> Arc<Vec<Game>> {
    lib().games.clone()
}

pub fn get(id: &str) -> Option<Game> {
    let l = lib();
    l.index.get(id).map(|i| l.games[*i].clone())
}

/// Empties the library: every game, its play time and pictures go (for
/// starting again from nothing). The library as it was is copied first to
/// library-previous next to it, replacing the copy before.
pub fn clear() {
    let db = db_path();
    let keep = db.with_file_name("library-previous");
    let _ = std::fs::remove_dir_all(&keep);
    if std::fs::create_dir_all(&keep).is_ok() {
        for name in ["library.db", "library.db-wal", "playdays.json"] {
            let from = if name.starts_with("library.db") {
                let mut p = db.clone().into_os_string();
                p.push(&name["library.db".len()..]);
                std::path::PathBuf::from(p)
            } else {
                db.with_file_name(name)
            };
            let _ = std::fs::copy(&from, keep.join(name));
        }
    }
    {
        let mut l = lib();
        let gone: Vec<String> = l.games.iter().map(|g| g.id.clone()).collect();
        l.games = Arc::new(Vec::new());
        l.reindex();
        l.save(&[], &gone);
    }
    let _ = std::fs::remove_file(db.with_file_name("playdays.json"));
    let _ = std::fs::remove_dir_all(crate::data::data_dir().join("library").join("art"));
    crate::log::info("library: cleared");
    emit(Event::Library);
}

/// Changes one game and saves it.
fn update(id: &str, f: impl FnOnce(&mut Game)) -> bool {
    let mut l = lib();
    let Some(&i) = l.index.get(id) else { return false };
    let games = Arc::make_mut(&mut l.games);
    f(&mut games[i]);
    let g = games[i].clone();
    l.save(&[&g], &[]);
    drop(l);
    emit(Event::Library);
    true
}

/// A game the user found online and added.
pub struct Pick {
    /// Its Steam app id (its details and pictures).
    pub appid: String,
    pub name: String,
    /// Where the user has it: a store, or (None) the game's exe on this PC.
    pub store: Option<Source>,
    pub exe: String,
}

/// The store's web page that finds a game (where a game owned there is installed from).
fn store_page(store: Source, name: &str, appid: &str) -> String {
    let q: String = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    match store {
        Source::Steam => format!("steam://rungameid/{appid}"),
        Source::Epic => format!("https://store.epicgames.com/browse?q={q}"),
        Source::Gog => format!("https://www.gog.com/en/games?query={q}"),
        Source::Xbox => format!("https://www.xbox.com/search?q={q}"),
        Source::Ea => format!("https://www.ea.com/search?q={q}"),
        Source::Ubisoft => format!("https://store.ubisoft.com/search?q={q}"),
        Source::BattleNet => format!("https://shop.battle.net/search?q={q}"),
        Source::Rockstar => format!("https://store.rockstargames.com/search?q={q}"),
        Source::Amazon => format!("https://gaming.amazon.com/search?q={q}"),
        _ => format!("https://www.google.com/search?q={q}"),
    }
}

/// Words only, for telling two names are the same game.
pub fn same_name(a: &str, b: &str) -> bool {
    let n = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    !n(a).is_empty() && n(a) == n(b)
}

/// Puts a picked game in the library: the launcher's game when it's there
/// already, else a new one (owned on its store, or its exe). Returns its id.
pub fn add_picked(p: &Pick) -> Result<String, String> {
    if !p.exe.is_empty() {
        return add_file(&p.exe);
    }
    let store = p.store.ok_or_else(|| crate::i18n::tr("Choose where you have the game."))?;
    // The launcher has it already (on this PC, or owned): that game.
    let existing = {
        let l = lib();
        l.games
            .iter()
            .find(|g| {
                (store == Source::Steam && !p.appid.is_empty() && g.id == format!("steam:{}", p.appid))
                    || (g.source == store && (same_name(&g.name, &p.name) || (!p.appid.is_empty() && g.steam_id == p.appid)))
            })
            .map(|g| g.id.clone())
    };
    if let Some(id) = existing {
        set_hidden(&id, false);
        return Ok(id);
    }
    let (source, game_id) = if store == Source::Steam && !p.appid.is_empty() {
        (Source::Steam, p.appid.clone())
    } else {
        let key = format!("{}|{}", store.id(), if p.appid.is_empty() { p.name.to_lowercase() } else { p.appid.clone() });
        (Source::Manual, format!("{:016x}", key.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))))
    };
    let mut f = Found::new(game_id, &p.name, "", Launch::url(store_page(store, &p.name, &p.appid)));
    f.not_installed = true;
    let mut g = new_game(source, f);
    if source == Source::Manual {
        g.store = store.id().to_string();
    }
    let id = g.id.clone();
    {
        let mut l = lib();
        let games = Arc::make_mut(&mut l.games);
        if !games.iter().any(|x| x.id == id) {
            games.push(g.clone());
        }
        l.reindex();
        l.save(&[&g], &[]);
    }
    emit(Event::Library);
    Ok(id)
}

/// The details of the store game the user picked, on a game (pictures apart: art::put).
pub fn set_details(id: &str, appid: &str, name: &str, item: &steamstore::Item, genres: &str, rename: bool) {
    update(id, |x| {
        x.steam_id = appid.to_string();
        if rename && !name.is_empty() {
            x.name = clean_name(name);
            x.sort = sort_key(&x.name);
        }
        x.description = item.description.clone();
        x.description_ar = item.description_ar.clone();
        x.developer = item.developer.clone();
        x.year = item.year;
        x.genres = genres.to_string();
        x.meta = META_DONE;
        x.meta_at = now();
    });
}

/// A game's extra details (an empty object when none).
pub fn extra(g: &Game) -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(&g.extra).unwrap_or_default()
}

/// How much of a game's play time is the user's own correction, in seconds
/// (below zero when they lowered it); the rest was counted.
fn by_hand(g: &Game) -> i64 {
    if !g.extra.contains("play_by") {
        return 0;
    }
    extra(g).get("play_by").and_then(|v| v.as_i64()).unwrap_or(0)
}

/// The play time counted for it, when the user changed it.
pub fn counted_time(g: &Game) -> Option<i64> {
    Some(by_hand(g)).filter(|by| *by != 0).map(|by| (g.playtime - by).max(0))
}

/// Its play time as the user says. What's counted from now on is added to
/// it: only the difference is kept, next to the count.
pub fn set_playtime(id: &str, secs: i64) -> bool {
    update(id, |g| retime(g, secs))
}

fn retime(g: &mut Game, secs: i64) {
    let secs = secs.max(0);
    let by = secs - (g.playtime - by_hand(g));
    let mut e = extra(g);
    if by == 0 {
        e.remove("play_by");
    } else {
        e.insert("play_by".into(), by.into());
    }
    g.extra = if e.is_empty() { String::new() } else { serde_json::Value::Object(e).to_string() };
    g.playtime = secs;
}

/// The launcher's own count, when it has more than what was counted here
/// (played before InputForge, or on another PC). The user's correction stays.
fn recount(g: &mut Game, launcher: i64) {
    if launcher > 0 {
        let by = by_hand(g);
        g.playtime = ((g.playtime - by).max(launcher) + by).max(0);
    }
}

/// Its full details from the store. Fields the user edited are kept.
pub fn set_full(id: &str, d: &steamstore::Details) {
    update(id, |x| {
        let mut e = extra(x);
        let edited: Vec<String> = e.get("edited").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
        let mine = |k: &str| edited.iter().any(|s| s == k);
        if !mine("publisher") {
            e.insert("publisher".into(), d.publisher.clone().into());
        }
        if !mine("release") {
            e.insert("release".into(), d.release.clone().into());
        }
        if !mine("website") {
            e.insert("website".into(), d.website.clone().into());
        }
        e.insert("features".into(), d.features.clone().into());
        e.insert("full".into(), true.into());
        x.extra = serde_json::Value::Object(e).to_string();
        if !mine("developer") && !d.developer.is_empty() {
            x.developer = d.developer.clone();
        }
        if !mine("genres") && !d.genres.is_empty() {
            x.genres = d.genres.clone();
        }
        if !mine("year") && d.year > 0 {
            x.year = d.year;
        }
        if !mine("description") {
            if !d.description.is_empty() {
                x.description = d.description.clone();
            }
            if !d.description_ar.is_empty() {
                x.description_ar = d.description_ar.clone();
            }
        }
        if x.steam_id.is_empty() {
            x.steam_id = d.appid.clone();
        }
    });
}

/// How its background sits in the page's top: (zoom, x, y). Zoom 1 fills
/// the top (cut to its shape), 0 shows the picture whole, up to 3 zoomed in;
/// x and y are the point of the picture in the middle (0 to 1).
pub fn hero_frame(g: &Game) -> (f32, f32, f32) {
    let e = extra(g);
    let a = e.get("hero_frame").and_then(|v| v.as_array());
    let n = |i: usize, d: f32| a.and_then(|a| a.get(i)).and_then(|v| v.as_f64()).map_or(d, |v| v as f32);
    (n(0, 1.0), n(1, 0.5), n(2, 0.5))
}

/// Saves how its background is framed (see [`hero_frame`]).
pub fn set_hero_frame(id: &str, f: (f32, f32, f32)) {
    update(id, |x| {
        let mut e = extra(x);
        if (f.0 - 1.0).abs() < 0.001 && (f.1 - 0.5).abs() < 0.001 && (f.2 - 0.5).abs() < 0.001 {
            e.remove("hero_frame");
        } else {
            let r = |v: f32| ((v * 1000.0).round() / 1000.0) as f64;
            e.insert("hero_frame".into(), serde_json::json!([r(f.0), r(f.1), r(f.2)]));
        }
        x.extra = serde_json::Value::Object(e).to_string();
    });
}

/// Renames a game.
pub fn set_name(id: &str, name: &str) {
    if name.trim().is_empty() {
        return;
    }
    update(id, |x| {
        x.name = clean_name(name);
        x.sort = sort_key(&x.name);
    });
}

/// What the user typed for a game in its edit window.
pub struct Edits {
    pub name: String,
    pub developer: String,
    pub publisher: String,
    pub release: String,
    pub year: i32,
    pub genres: String,
    pub website: String,
    pub description: String,
}

/// Saves the user's own details for a game; those changed are marked so a
/// later fetch keeps them.
pub fn set_edits(id: &str, ed: &Edits, arabic: bool) -> bool {
    update(id, |x| {
        let mut e = extra(x);
        let mut edited: Vec<String> = e.get("edited").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
        let mut mark = |k: &str, changed: bool| {
            if changed && !edited.iter().any(|s| s == k) {
                edited.push(k.to_string());
            }
        };
        let s = |k: &str, e: &serde_json::Map<String, serde_json::Value>| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        mark("publisher", s("publisher", &e) != ed.publisher);
        mark("release", s("release", &e) != ed.release);
        mark("website", s("website", &e) != ed.website);
        mark("developer", x.developer != ed.developer);
        mark("genres", x.genres != ed.genres);
        mark("year", x.year != ed.year);
        let desc = if arabic && !x.description_ar.is_empty() { &x.description_ar } else { &x.description };
        mark("description", *desc != ed.description);
        if *desc != ed.description {
            if arabic && !x.description_ar.is_empty() {
                x.description_ar = ed.description.clone();
            } else {
                x.description = ed.description.clone();
            }
        }
        e.insert("publisher".into(), ed.publisher.clone().into());
        e.insert("release".into(), ed.release.clone().into());
        e.insert("website".into(), ed.website.clone().into());
        e.insert("edited".into(), edited.into());
        x.extra = serde_json::Value::Object(e).to_string();
        if !ed.name.trim().is_empty() {
            x.name = ed.name.trim().to_string();
            x.sort = sort_key(&x.name);
        }
        x.developer = ed.developer.clone();
        x.genres = ed.genres.clone();
        x.year = ed.year;
    })
}

/// Which pictures a game has now.
pub fn set_art(id: &str, art: i32) {
    update(id, |x| x.art = art);
}

/// The store game the user picked for a game: its name, and its pictures and
/// details are fetched again from it.
pub fn set_match(id: &str, appid: &str, name: &str) {
    let dir = art::dir_of(id);
    for p in [art::Pic::Cover, art::Pic::Thumb, art::Pic::Hero, art::Pic::HeroBlur, art::Pic::Logo] {
        let _ = std::fs::remove_file(dir.join(p.file()));
    }
    art::forget_shots(id);
    update(id, |x| {
        x.steam_id = appid.to_string();
        if !name.is_empty() {
            x.name = clean_name(name);
            x.sort = sort_key(&x.name);
        }
        x.art = 0;
        x.description.clear();
        x.description_ar.clear();
        x.genres.clear();
        x.meta = META_TODO;
        x.meta_at = 0;
    });
    art::start();
}

/// Starts a game and counts its play time until it closes. The error is
/// for the user.
pub fn play(id: &str) -> Result<(), String> {
    play_and_wait(id, false)
}

/// `play`, and with `wait` blocks until the game closes (for `--play`).
pub fn play_and_wait(id: &str, wait: bool) -> Result<(), String> {
    let g = get(id).ok_or_else(|| crate::i18n::tr("This game isn't in the library anymore."))?;
    let started = launch::start(&g)?;
    if !g.installed {
        // Its launcher opens to install it: nothing to follow yet.
        crate::log::info(&format!("library: asked to install {}", g.name));
        return Ok(());
    }
    crate::log::info(&format!("library: started {}", g.name));
    let h = track::follow(g, started);
    if wait && let Some(h) = h {
        let _ = h.join();
    }
    Ok(())
}

/// A game's process showed up: one more play, from now.
fn session_started(id: &str) {
    update(id, |g| {
        g.plays += 1;
        g.last_played = now();
    });
}

fn add_playtime(id: &str, secs: i64) {
    if secs > 0 {
        update(id, |g| g.playtime += secs);
        days::add(secs);
    }
}

/// A window came to the front (from the foreground watcher's thread): if it
/// belongs to a game, that game's play time counts, however it was started.
/// Does nothing until the library exists, and costs a few string checks.
pub fn on_foreground(path: &str) {
    static OPENED: OnceLock<()> = OnceLock::new();
    if path.is_empty() || (OPENED.get().is_none() && !db_path().exists()) {
        return;
    }
    let _ = OPENED.set(());
    let all = games();
    if let Some(g) = track::game_of(&all, path)
        && !track::is_followed(&g.id)
    {
        track::noticed(g.clone());
    }
}

pub fn set_favorite(id: &str, on: bool) -> bool {
    update(id, |g| g.favorite = on)
}

/// Forgets the emulated games of a folder taken out of the settings.
pub fn forget_folder(dir: &str) {
    let prefix = format!("{}\\", dir.trim_end_matches('\\').to_lowercase());
    let mut l = lib();
    let gone: Vec<String> = l.games.iter().filter(|g| g.source == Source::Emulated && g.rom.to_lowercase().starts_with(&prefix)).map(|g| g.id.clone()).collect();
    if gone.is_empty() {
        return;
    }
    let games = Arc::make_mut(&mut l.games);
    games.retain(|g| !gone.contains(&g.id));
    l.reindex();
    l.save(&[], &gone);
    drop(l);
    emit(Event::Library);
}

/// Every collection in use, by name.
pub fn collections() -> Vec<String> {
    let mut v: Vec<String> = games().iter().filter(|g| g.listed()).flat_map(|g| g.collections().map(str::to_string).collect::<Vec<_>>()).collect();
    v.sort_by_key(|c| c.to_lowercase());
    v.dedup();
    v
}

/// Puts a game in a collection, or takes it out.
pub fn set_in_collection(id: &str, name: &str, on: bool) -> bool {
    let name = name.trim().replace(['\r', '\n'], " ");
    if name.is_empty() {
        return false;
    }
    update(id, |g| {
        let mut v: Vec<String> = g.collections().filter(|c| *c != name).map(str::to_string).collect();
        if on {
            v.push(name.clone());
        }
        g.collections = v.join("\n");
    })
}

pub fn set_hidden(id: &str, on: bool) -> bool {
    update(id, |g| g.hidden = on)
}

/// Hides (or shows again) these games, saved at once. Returns how many there were.
pub fn set_hidden_many(ids: &[String], on: bool) -> usize {
    let mut l = lib();
    let at: Vec<usize> = ids.iter().filter_map(|id| l.index.get(id).copied()).collect();
    if at.is_empty() {
        return 0;
    }
    let games = Arc::make_mut(&mut l.games);
    for &i in &at {
        games[i].hidden = on;
    }
    let changed: Vec<Game> = at.iter().map(|&i| games[i].clone()).collect();
    let refs: Vec<&Game> = changed.iter().collect();
    l.save(&refs, &[]);
    drop(l);
    emit(Event::Library);
    at.len()
}

/// Takes a game out of the library. One a launcher has comes back on the
/// next scan, so it is hidden instead.
pub fn remove(id: &str) {
    let manual = get(id).is_some_and(|g| g.source == Source::Manual);
    if !manual {
        set_hidden(id, true);
        return;
    }
    let mut l = lib();
    let games = Arc::make_mut(&mut l.games);
    games.retain(|g| g.id != id);
    l.reindex();
    l.save(&[], &[id.to_string()]);
    drop(l);
    emit(Event::Library);
}

/// Adds a game by its exe (or brings it back if it was there). Returns its id.
pub fn add_file(path: &str) -> Result<String, String> {
    let found = sources::manual::from_file(path)?;
    let id = format!("{}:{}", Source::Manual.id(), found.game_id);
    let mut l = lib();
    // A launcher's game picked by its exe: that game, not a second copy.
    let low = found.exe.to_lowercase();
    let owner = l.games.iter().find(|g| g.source != Source::Manual && g.installed && !g.dir.is_empty() && low.starts_with(&format!("{}\\", g.dir.to_lowercase()))).map(|g| g.id.clone());
    if let Some(owner) = owner {
        drop(l);
        set_hidden(&owner, false);
        return Ok(owner);
    }
    let games = Arc::make_mut(&mut l.games);
    let g = match games.iter_mut().find(|g| g.id == id) {
        Some(g) => {
            g.hidden = false;
            g.installed = true;
            g.clone()
        }
        None => {
            let g = new_game(Source::Manual, found);
            games.push(g.clone());
            g
        }
    };
    l.reindex();
    l.save(&[&g], &[]);
    drop(l);
    emit(Event::Library);
    Ok(id)
}

/// Adds the games the deep scan found and the user ticked, all at once.
/// Returns how many are new.
pub fn add_found(hits: &[deep::Hit]) -> usize {
    let mut l = lib();
    let games = Arc::make_mut(&mut l.games);
    let mut fresh: Vec<Game> = Vec::new();
    let mut back: Vec<Game> = Vec::new();
    for h in hits {
        let Ok(mut found) = sources::manual::from_file(&h.exe) else { continue };
        found.name = clean_name(&h.name);
        // Its whole folder: its play time counts whichever of its programs runs.
        found.dir = h.dir.clone();
        let id = format!("{}:{}", Source::Manual.id(), found.game_id);
        match games.iter_mut().find(|g| g.id == id) {
            Some(g) => {
                g.hidden = false;
                g.installed = true;
                back.push(g.clone());
            }
            None => {
                let mut g = new_game(Source::Manual, found);
                if !h.appid.is_empty() {
                    // Known for sure by its own files: named as the store names it.
                    g.steam_id = h.appid.clone();
                    g.extra = serde_json::json!({ "store_name": true }).to_string();
                }
                games.push(g.clone());
                fresh.push(g);
            }
        }
    }
    let n = fresh.len();
    l.reindex();
    l.save(&fresh.iter().chain(&back).collect::<Vec<_>>(), &[]);
    drop(l);
    emit(Event::Library);
    art::start();
    n
}

/// Links a copy of a game the user has on this PC (its exe) to a game from a
/// store: a game of its own with the same name, so the two show as one game
/// with two places to play it from. It takes the store game's details and
/// pictures. Returns the local copy's id.
pub fn link_exe(of: &str, path: &str) -> Result<String, String> {
    let g = get(of).ok_or_else(|| crate::i18n::tr("This game isn't in the library anymore."))?;
    let id = add_file(path)?;
    if id == of {
        return Err(crate::i18n::tr("That file is this game's own already."));
    }
    let local = get(&id).ok_or_else(|| crate::i18n::tr("This game isn't in the library anymore."))?;
    if local.source != Source::Manual {
        return Err(crate::trf!("That file belongs to {}'s copy already.", local.store_name()));
    }
    // Its pictures, so the game looks the same whichever copy leads.
    let (from, to) = (art::dir_of(of), art::dir_of(&id));
    if let Ok(files) = std::fs::read_dir(&from) {
        let _ = std::fs::create_dir_all(&to);
        for f in files.flatten() {
            if f.path().is_file() {
                let _ = std::fs::copy(f.path(), to.join(f.file_name()));
            }
        }
    }
    update(&id, |x| {
        x.name = g.name.clone();
        x.sort = g.sort.clone();
        x.store.clear();
        x.steam_id = g.steam_id.clone();
        x.description = g.description.clone();
        x.description_ar = g.description_ar.clone();
        x.developer = g.developer.clone();
        x.year = g.year;
        x.genres = g.genres.clone();
        x.art = g.art;
        x.meta = g.meta;
        x.meta_at = g.meta_at;
        x.collections = g.collections.clone();
        x.favorite = g.favorite;
        x.hidden = false;
    });
    Ok(id)
}

fn new_game(source: Source, f: Found) -> Game {
    let steam_id = if source == Source::Steam { f.game_id.clone() } else { String::new() };
    Game {
        id: format!("{}:{}", source.id(), f.game_id),
        source,
        game_id: f.game_id,
        sort: sort_key(&f.name),
        name: f.name,
        dir: f.dir,
        installed: !f.not_installed,
        launch: f.launch,
        exe: f.exe,
        added: now(),
        last_played: f.last_played,
        playtime: f.playtime,
        plays: 0,
        favorite: false,
        hidden: false,
        steam_id,
        description: String::new(),
        description_ar: String::new(),
        collections: String::new(),
        rom: f.rom,
        store: String::new(),
        extra: String::new(),
        genres: String::new(),
        developer: String::new(),
        year: 0,
        art: 0,
        meta: META_TODO,
        meta_at: 0,
    }
}

// ---------------------------------------------------------------- scanning

/// What one launcher's scan gave.
pub struct SourceReport {
    pub source: Source,
    pub found: usize,
    pub took: Duration,
    /// Something went wrong reading it ("" when fine; a launcher that isn't
    /// installed is fine, with nothing found).
    pub problem: String,
}

pub struct Report {
    pub added: usize,
    pub updated: usize,
    pub gone: usize,
    pub took: Duration,
    pub sources: Vec<SourceReport>,
}

/// Looks for games in every launcher and brings the library up to date.
/// Blocks for as long as the slowest launcher takes: call it off the UI thread.
pub fn scan() -> Report {
    let start = Instant::now();
    let results = sources::scan_all();
    let mut l = lib();
    let mut games: Vec<Game> = (*l.games).clone();
    let mut changed: HashSet<usize> = HashSet::new();
    let (mut added, mut updated, mut gone) = (0, 0, 0);
    let mut reports = Vec::new();
    for (source, result, took) in results {
        let found = match result {
            Ok(f) => f,
            Err(problem) => {
                // Unknown state: leave its games as they were.
                crate::log::warn(&format!("library: {} scan failed: {problem}", source.name()));
                reports.push(SourceReport { source, found: 0, took, problem });
                continue;
            }
        };
        reports.push(SourceReport { source, found: found.len(), took, problem: String::new() });
        let mut seen = HashSet::new();
        for f in found {
            let id = format!("{}:{}", source.id(), f.game_id);
            if !seen.insert(id.clone()) {
                continue;
            }
            match l.index.get(&id) {
                Some(&i) => {
                    let g = &mut games[i];
                    let before = (g.name.clone(), g.dir.clone(), g.launch.clone(), g.exe.clone(), g.installed, g.playtime, g.last_played);
                    if f.not_installed {
                        // Owned, not here: only how to get it changes (and a name once known).
                        if !g.installed {
                            if !f.name.is_empty() {
                                g.name = f.name;
                                g.sort = sort_key(&g.name);
                            }
                            g.launch = f.launch;
                        }
                    } else {
                        g.name = f.name;
                        g.sort = sort_key(&g.name);
                        g.dir = f.dir;
                        g.launch = f.launch;
                        if !f.exe.is_empty() {
                            g.exe = f.exe;
                        }
                        g.installed = true;
                        if !f.rom.is_empty() {
                            g.rom = f.rom;
                        }
                    }
                    recount(g, f.playtime);
                    g.last_played = g.last_played.max(f.last_played);
                    if before != (g.name.clone(), g.dir.clone(), g.launch.clone(), g.exe.clone(), g.installed, g.playtime, g.last_played) {
                        changed.insert(i);
                        updated += 1;
                    }
                }
                None => {
                    games.push(new_game(source, f));
                    changed.insert(games.len() - 1);
                    added += 1;
                }
            }
        }
        // Its games it no longer has: uninstalled (kept, with their play time).
        for (i, g) in games.iter_mut().enumerate() {
            if g.source == source && g.installed && !seen.contains(&g.id) {
                g.installed = false;
                changed.insert(i);
                gone += 1;
            }
        }
    }
    if !changed.is_empty() {
        let mut order: Vec<usize> = changed.into_iter().collect();
        order.sort_unstable();
        let rows: Vec<Game> = order.iter().map(|i| games[*i].clone()).collect();
        l.games = Arc::new(games);
        l.reindex();
        l.save(&rows.iter().collect::<Vec<_>>(), &[]);
    }
    drop(l);
    let report = Report { added, updated, gone, took: start.elapsed(), sources: reports };
    crate::log::info(&format!("library scan: {} new, {} changed, {} uninstalled, in {} ms", report.added, report.updated, report.gone, report.took.as_millis()));
    if report.added + report.updated + report.gone > 0 {
        emit(Event::Library);
    }
    report
}

/// At start: one quiet scan a little after the app is up, so new installs
/// show and their play time counts. Only once the user has looked for
/// games themself: an empty library stays empty until they do.
pub fn start() {
    let _ = std::thread::Builder::new().name("library start".into()).spawn(|| {
        std::thread::sleep(Duration::from_secs(15));
        if set_up() {
            scan_in_background();
        }
    });
}

/// The user has games in the library (found by a scan they started, or
/// added): from then on it's kept up to date on its own.
pub fn set_up() -> bool {
    db_path().exists() && games().iter().any(|g| g.listed())
}

static SCANNING: AtomicBool = AtomicBool::new(false);

/// A scan is running now (for "Looking…" on the Games page).
pub fn scanning() -> bool {
    SCANNING.load(Ordering::Acquire)
}

/// `scan` on its own thread; a second call while one runs does nothing.
pub fn scan_in_background() {
    static RUNNING: &AtomicBool = &SCANNING;
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new().name("library scan".into()).spawn(|| {
        crate::priority::last();
        emit(Event::Library);
        scan();
        RUNNING.store(false, Ordering::Release);
        emit(Event::Library);
        art::start();
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------- diagnostics

/// `--games`: scans and prints what was found, with timings.
pub fn print_scan() {
    let t = Instant::now();
    let loaded = games().len();
    println!("library.db: {} ({} games, opened and read in {:.1} ms)", db_path().display(), loaded, t.elapsed().as_secs_f64() * 1000.0);
    let r = scan();
    for s in &r.sources {
        let status = if s.problem.is_empty() { String::new() } else { format!("  PROBLEM: {}", s.problem) };
        println!("  {:<16} {:>4} games  {:>6.1} ms{status}", s.source.name(), s.found, s.took.as_secs_f64() * 1000.0);
    }
    println!("scan: {} new, {} changed, {} uninstalled, {:.1} ms in all\n", r.added, r.updated, r.gone, r.took.as_secs_f64() * 1000.0);
    let mut all: Vec<Game> = games().iter().cloned().collect();
    all.sort_by(|a, b| a.sort.cmp(&b.sort));
    for g in all {
        let state = if g.installed { "" } else { "  (not installed)" };
        let launch = match g.launch.kind {
            LaunchKind::Url => g.launch.target.clone(),
            LaunchKind::File => format!("{} {}", g.launch.target, g.launch.args).trim().to_string(),
        };
        println!("[{}] {}{state}\n    folder: {}\n    starts: {launch}", g.source.name(), g.name, g.dir);
        if g.plays > 0 {
            println!("    played: {} times, {} min", g.plays, g.playtime / 60);
        }
        if g.meta != META_TODO {
            let pics: Vec<&str> = [(art::Pic::Cover, "cover"), (art::Pic::Hero, "background"), (art::Pic::Logo, "logo")].iter().filter(|(p, _)| art::path(&g, *p).is_some()).map(|(_, n)| *n).collect();
            println!("    steam: {}  pictures: {}  {} {}  {}", if g.steam_id.is_empty() { "-" } else { &g.steam_id }, pics.join(", "), g.developer, if g.year > 0 { g.year.to_string() } else { String::new() }, g.genres);
            if !g.description.is_empty() {
                println!("    {}", g.description.chars().take(110).collect::<String>());
            }
        }
        if !g.exe.is_empty() {
            println!("    exe:    {}", g.exe);
        }
    }
}

/// `--game-art`: looks up pictures and descriptions now, and times it.
pub fn print_art() {
    let t = Instant::now();
    art::run_now();
    println!("looked up in {:.1} s", t.elapsed().as_secs_f64());
}

/// `--fake-games <n>`: times the library with `n` made-up games, in a file of
/// its own (the real library isn't touched).
pub fn bench(n: usize) {
    let path = std::env::temp_dir().join("inputforge-library-bench.db");
    let _ = std::fs::remove_file(&path);
    let words = ["Dark", "Star", "Iron", "Last", "Lost", "Shadow", "Legend", "Rise", "Age", "Kingdom", "War", "Night", "Dragon", "Space", "City", "Racing", "Souls", "Hunter", "Empire", "Storm"];
    let games: Vec<Game> = (0..n)
        .map(|i| {
            let name = format!("{} {} {}", words[i % 20], words[(i / 20) % 20], i);
            let mut g = new_game(Source::ALL[i % 10], Found::new(i.to_string(), &name, &format!(r"D:\Games\{name}"), Launch::url(format!("steam://rungameid/{i}"))));
            g.playtime = (i * 37 % 5000) as i64;
            g
        })
        .collect();
    let mut conn = db::open(&path).expect("bench db");
    let t = Instant::now();
    db::save(&mut conn, &games.iter().collect::<Vec<_>>(), &[]).expect("bench save");
    println!("{n} games: first write {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    drop(conn);

    let t = Instant::now();
    let conn = db::open(&path).expect("bench db");
    let loaded = db::load(&conn).expect("bench load");
    println!("open + read all: {:.1} ms ({} games)", t.elapsed().as_secs_f64() * 1000.0, loaded.len());

    let t = Instant::now();
    let mut order: Vec<usize> = (0..loaded.len()).collect();
    order.sort_by(|a, b| loaded[*a].sort.cmp(&loaded[*b].sort));
    println!("sort by name: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);

    for q in ["d", "dr", "drag", "dragon 7", "zzz"] {
        let t = Instant::now();
        let q = q.to_lowercase();
        let hits = loaded.iter().filter(|g| g.sort.contains(&q)).count();
        println!("search {q:?}: {hits} hits in {:.3} ms", t.elapsed().as_secs_f64() * 1000.0);
    }

    let mut conn = conn;
    let one = &loaded[loaded.len() / 2];
    let t = Instant::now();
    db::save(&mut conn, &[one], &[]).expect("bench save one");
    println!("save one game (play time): {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
    drop(conn);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

/// Time played per day, for the week on the home page: a small file next to
/// the library, `{ "20431": 5400, ... }` (local day number: seconds).
pub mod days {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, OnceLock};

    fn path() -> std::path::PathBuf {
        super::db_path().with_file_name("playdays.json")
    }

    fn map() -> &'static Mutex<BTreeMap<i64, i64>> {
        static M: OnceLock<Mutex<BTreeMap<i64, i64>>> = OnceLock::new();
        M.get_or_init(|| {
            let m = std::fs::read_to_string(path())
                .ok()
                .and_then(|t| serde_json::from_str::<BTreeMap<String, i64>>(&t).ok())
                .map(|m| m.into_iter().filter_map(|(k, v)| k.parse().ok().map(|k| (k, v))).collect())
                .unwrap_or_default();
            Mutex::new(m)
        })
    }

    /// Seconds between this PC's clock and UTC.
    fn offset() -> i64 {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
        use windows::Win32::System::Time::SystemTimeToFileTime;
        let secs = |t: SYSTEMTIME| {
            let mut f = FILETIME::default();
            unsafe { SystemTimeToFileTime(&t, &mut f).ok() };
            ((f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64) / 10_000_000
        };
        let (l, u) = unsafe { (GetLocalTime(), GetSystemTime()) };
        (secs(l) - secs(u)) / 60 * 60
    }

    /// Today's local day number (days since 1 January 1970).
    pub fn today() -> i64 {
        (super::now() + offset()).div_euclid(86400)
    }

    /// A day's weekday: 0 Sunday … 6 Saturday.
    pub fn weekday(day: i64) -> i64 {
        (day + 4).rem_euclid(7)
    }

    pub fn add(secs: i64) {
        let day = today();
        let mut m = map().lock().unwrap();
        *m.entry(day).or_insert(0) += secs;
        // Keep the last two months.
        let old: Vec<i64> = m.keys().copied().filter(|d| *d < day - 60).collect();
        for d in old {
            m.remove(&d);
        }
        let out: BTreeMap<String, i64> = m.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        if let Ok(t) = serde_json::to_string(&out) {
            let _ = std::fs::write(path(), t);
        }
    }

    /// The last seven days, oldest first, ending today: (day, seconds).
    pub fn week() -> Vec<(i64, i64)> {
        let day = today();
        let m = map().lock().unwrap();
        (day - 6..=day).map(|d| (d, m.get(&d).copied().unwrap_or(0))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3600;

    fn game(playtime: i64) -> Game {
        new_game(Source::Steam, Found { game_id: "570".into(), name: "A game".into(), playtime, ..Default::default() })
    }

    #[test]
    fn a_lowered_play_time_stays_and_grows() {
        let mut g = game(50 * H);
        retime(&mut g, 30 * H);
        assert_eq!((g.playtime, counted_time(&g)), (30 * H, Some(50 * H)));
        // The next look at Steam doesn't bring its 50 hours back.
        recount(&mut g, 50 * H);
        assert_eq!(g.playtime, 30 * H);
        // An hour played, counted here and then by Steam too: once.
        g.playtime += H;
        recount(&mut g, 51 * H);
        assert_eq!(g.playtime, 31 * H);
        // Two hours on another PC, which only Steam knows of.
        recount(&mut g, 53 * H);
        assert_eq!(g.playtime, 33 * H);
    }

    #[test]
    fn a_raised_play_time_grows_too() {
        let mut g = game(2 * H);
        retime(&mut g, 120 * H);
        recount(&mut g, 3 * H);
        assert_eq!(g.playtime, 121 * H);
        // A launcher that doesn't count, or lost its count, changes nothing.
        recount(&mut g, 0);
        recount(&mut g, H);
        assert_eq!(g.playtime, 121 * H);
        // Changed again, then put back to what was counted.
        retime(&mut g, 10 * H);
        assert_eq!(counted_time(&g), Some(3 * H));
        retime(&mut g, 3 * H);
        assert_eq!((g.playtime, counted_time(&g)), (3 * H, None));
        assert_eq!(by_hand(&g), 0);
    }

    #[test]
    fn a_changed_play_time_keeps_the_other_details() {
        let mut g = game(H);
        g.extra = r#"{"publisher":"Someone","full":true}"#.into();
        retime(&mut g, 0);
        assert_eq!((g.playtime, counted_time(&g)), (0, Some(H)));
        assert_eq!(extra(&g).get("publisher").and_then(|v| v.as_str()), Some("Someone"));
        retime(&mut g, H);
        assert_eq!(extra(&g).len(), 2);
    }
}
