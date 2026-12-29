//! Each game's pictures and description, fetched once in the background.
//!
//! Pictures come first from Steam's own cache on this PC (no internet, and
//! instant), then from Steam's servers. A game from another launcher is
//! looked up on the Steam store by its name. Everything is kept in
//! %LOCALAPPDATA%\InputForge\library\art\<game>\, with a small copy of the
//! cover made at the size the grid shows, so the page never resizes pictures.

use super::{ART_COVER, ART_HERO, ART_LOGO, ART_SHOTS, Game, META_DONE, META_NONE, META_NOT_GAME, META_TODO, Source, emu, epicstore, gogstore, steamstore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The grid's cover size: the small copy is made at this size.
pub const THUMB_W: u32 = 300;
pub const THUMB_H: u32 = 450;
/// A game nothing was found for is looked up again after this long.
const RETRY_NONE: i64 = 7 * 24 * 3600;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pic {
    Cover,
    /// The cover's small copy, for the grid.
    Thumb,
    Hero,
    /// The background blurred (Steam makes one; phase 5 uses it).
    HeroBlur,
    Logo,
}

impl Pic {
    pub fn file(self) -> &'static str {
        match self {
            Pic::Cover => "cover.jpg",
            Pic::Thumb => "cover_s.jpg",
            Pic::Hero => "hero.jpg",
            Pic::HeroBlur => "hero_blur.jpg",
            Pic::Logo => "logo.png",
        }
    }
}

pub fn dir_of(id: &str) -> PathBuf {
    let safe: String = id.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    crate::data::data_dir().join("library").join("art").join(safe)
}

/// A game's picture, when it has it.
pub fn path(g: &Game, pic: Pic) -> Option<PathBuf> {
    let bit = match pic {
        Pic::Cover | Pic::Thumb => ART_COVER,
        Pic::Hero | Pic::HeroBlur => ART_HERO,
        Pic::Logo => ART_LOGO,
    };
    if g.art & bit == 0 {
        return None;
    }
    let p = dir_of(&g.id).join(pic.file());
    p.is_file().then_some(p)
}

/// How many store screenshots a game keeps as extra backgrounds.
pub const SHOTS: usize = 3;

fn shot_file(i: usize) -> String {
    format!("shot{i}.jpg")
}

/// The game's saved screenshots (none until `want_shots` got them).
pub fn shots(g: &Game) -> Vec<PathBuf> {
    if g.art & ART_SHOTS == 0 {
        return Vec::new();
    }
    let dir = dir_of(&g.id);
    (0..SHOTS).map(|i| dir.join(shot_file(i))).filter(|p| p.is_file()).collect()
}

pub fn forget_shots(id: &str) {
    let dir = dir_of(id);
    for i in 0..SHOTS {
        let _ = std::fs::remove_file(dir.join(shot_file(i)));
    }
}

/// Fetches a Steam game's screenshots once, when its page is first opened
/// (one request, never for the whole library). `done` runs on that thread
/// when it has them.
pub fn want_shots(g: &Game, done: impl FnOnce() + Send + 'static) {
    static BUSY: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    if g.art & ART_SHOTS != 0 || g.steam_id.is_empty() {
        return;
    }
    {
        let mut b = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if b.contains(&g.id) {
            return;
        }
        b.push(g.id.clone());
    }
    let (id, appid) = (g.id.clone(), g.steam_id.clone());
    let _ = std::thread::Builder::new().name("library shots".into()).spawn(move || {
        let got = fetch_shots(&id, &appid);
        BUSY.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| *x != id);
        if got {
            super::update(&id, |x| x.art |= ART_SHOTS);
            done();
        }
    });
}

/// Screenshots ahead of time for the games most likely opened (installed,
/// favorites, played lately), one at a time in the background, so their
/// pages show them from the first visit. Others get them when opened.
pub fn prefetch_shots() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new().name("library shots ahead".into()).spawn(|| {
        crate::priority::last();
        let mut todo: Vec<Game> = super::games()
            .iter()
            .filter(|g| g.listed() && !g.hidden && g.art & ART_SHOTS == 0 && !g.steam_id.is_empty())
            .filter(|g| g.installed || g.favorite || g.last_played > 0)
            .cloned()
            .collect();
        todo.sort_by(|a, b| b.last_played.cmp(&a.last_played));
        todo.truncate(80);
        for g in todo {
            if fetch_shots(&g.id, &g.steam_id) {
                super::update(&g.id, |x| x.art |= ART_SHOTS);
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        RUNNING.store(false, Ordering::Release);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::Release);
    }
}

fn fetch_shots(id: &str, appid: &str) -> bool {
    let Ok(p) = steamstore::pictures(appid) else { return false };
    let dir = dir_of(id);
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    // The store's own background is the hero already: screenshots only.
    let urls: Vec<&String> = p.heroes.iter().map(|(big, _)| big).filter(|u| !u.contains("library_hero") && !u.contains("page_bg")).take(SHOTS).collect();
    let mut n = 0;
    for u in urls {
        let Ok(bytes) = crate::update::get(u) else { continue };
        let Ok(img) = image::load_from_memory(&bytes) else { continue };
        // The page's width is enough: smaller files, faster to show.
        let img = if img.width() > 1600 { img.resize(1600, 1600, image::imageops::FilterType::Triangle) } else { img };
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
        if img.to_rgb8().write_with_encoder(enc).is_ok() && write_atomic(&dir.join(shot_file(n)), &out) {
            n += 1;
        }
    }
    // Nothing to show still counts as done: it isn't asked again.
    true
}

/// When names were last matched better (GOG's catalogue, the user's own
/// other games, wrong numbers in a game's files): games not found before then
/// are looked up again.
const MATCHED_BETTER: i64 = 1_798_565_121;

/// Looked up before covers were found for games the stores no longer sell
/// (and before PNG covers named .jpg were read): those without one, again.
const COVERS_BETTER: i64 = 1_796_842_000;

fn wanted(g: &Game, now: i64) -> bool {
    g.meta == META_TODO
        || (g.meta == META_NONE && (now - g.meta_at > RETRY_NONE || g.meta_at < MATCHED_BETTER))
        || (g.art & ART_COVER == 0 && g.meta != META_NOT_GAME && g.meta_at < COVERS_BETTER && g.listed())
}

/// Looks up the games that still need it, on its own thread (one at a time).
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Pictures and details are being looked up now (the grid shimmers the
/// games still waiting).
pub fn busy() -> bool {
    RUNNING.load(Ordering::Acquire)
}

pub fn start() {
    let now = super::now();
    if !super::games().iter().any(|g| wanted(g, now)) {
        prefetch_shots();
        return;
    }
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new().name("library art".into()).spawn(|| {
        crate::priority::last();
        // Games asked for while it ran (a game picked by hand) are done too.
        let r = std::panic::catch_unwind(|| {
            for _ in 0..5 {
                if !run() || !super::games().iter().any(|g| wanted(g, super::now())) {
                    break;
                }
            }
        });
        if r.is_err() {
            crate::log::warn("library: fetching pictures crashed");
        }
        RUNNING.store(false, Ordering::Release);
        // The games still waiting stop shimmering.
        crate::events::emit(crate::events::Event::Library);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::Release);
    }
}

/// `run`, on this thread (diagnostics).
pub fn run_now() {
    run();
}

/// A game whose page just opened, looked up now, before the others waiting
/// (and again when nothing was found a while ago). True when it was looked
/// up; blocks while it is (call it off the UI thread).
pub fn lookup_now(id: &str) -> bool {
    let now = super::now();
    let Some(g) = super::get(id) else { return false };
    let stale = g.meta == META_NONE && now - g.meta_at > 600;
    if g.meta != META_TODO && !stale {
        return false;
    }
    lookup(vec![g], now);
    true
}

/// False when the store couldn't be reached.
fn run() -> bool {
    let now = super::now();
    let mut todo: Vec<Game> = super::games().iter().filter(|g| wanted(g, now)).cloned().collect();
    // Games on this PC first; then those owned (many, and only for the grid).
    todo.sort_by_key(|g| !g.installed);
    crate::log::info(&format!("library: looking up {} games", todo.len()));
    let ok = lookup(todo, now);
    if ok {
        crate::log::info("library: lookup done");
        prefetch_shots();
    }
    ok
}

/// Looks these games up: their Steam id, details and pictures. False when
/// the store couldn't be reached.
fn lookup(todo: Vec<Game>, now: i64) -> bool {
    let steam_cache = super::sources::steam_cache();

    // Console games: their box from libretro's thumbnails (by the file's name).
    let (emulated, todo): (Vec<Game>, Vec<Game>) = todo.into_iter().partition(|g| g.source == Source::Emulated);
    for g in emulated {
        let art = console_cover(&g);
        super::update(&g.id, |x| {
            x.art |= art;
            x.meta = if art != 0 { META_DONE } else { META_NONE };
            x.meta_at = now;
        });
    }

    // 1. A Steam id for every game (others by their name).
    let mut with_id: Vec<Game> = Vec::new();
    // A copied game's own files can say another number (398870 for Mafia III):
    // one the store has no game for is dropped, and its name is searched for.
    let said: Vec<String> = todo.iter().filter(|g| g.source == Source::Manual && !g.steam_id.is_empty()).map(|g| g.steam_id.clone()).collect();
    let mut wrong: std::collections::HashSet<String> = Default::default();
    for ids in said.chunks(50) {
        match steamstore::kinds(ids) {
            Ok(k) => wrong.extend(ids.iter().filter(|id| !k.iter().any(|(i, kind)| i == *id && *kind == 0)).cloned()),
            Err(e) => {
                crate::log::info(&format!("library: store not reachable ({e})"));
                return false;
            }
        }
    }
    // The user's other games, with their number on Steam.
    let mine: Vec<(String, String)> =
        super::games().iter().filter(|g| g.meta == META_DONE && !g.steam_id.is_empty() && g.listed()).map(|g| (g.steam_id.clone(), g.name.clone())).collect();
    for mut g in todo {
        let mut said = String::new();
        // (Not one the user has under that number: no longer sold.)
        if g.source == Source::Manual && wrong.contains(&g.steam_id) && !mine.iter().any(|(id, _)| *id == g.steam_id) {
            said = std::mem::take(&mut g.steam_id);
        }
        if g.steam_id.is_empty()
            && let Some(id) = steamstore::among(&g.name, &mine)
        {
            g.steam_id = id;
        }
        if g.steam_id.is_empty() {
            match steamstore::search(&g.name) {
                Ok(Some(id)) => g.steam_id = id,
                Ok(None) => {
                    // Not on Steam: Epic's store page (Fortnite, Rocket
                    // League), then GOG's (old games), else its own exe's icon
                    // will do (the page draws it).
                    let mut epic = epicstore::item(&g.name);
                    let mut art = epic.as_ref().map_or(0, |e| put(&g.id, &e.cover, &e.hero, &e.logo));
                    if art & ART_COVER == 0
                        && let Some(i) = gogstore::find(&g.name)
                    {
                        let got = put(&g.id, &i.cover, &i.hero, &i.logo);
                        if got != 0 {
                            art = got;
                            epic = Some(epicstore::Item { name: i.name, description: i.description, developer: i.developer, year: i.year, ..Default::default() });
                        }
                    }
                    // No longer sold: the Epic launcher's own copy of its pictures.
                    if art & ART_COVER == 0
                        && g.source == Source::Epic
                        && let Some((cover, hero, logo)) = super::sources::epic::key_images(&g.game_id)
                    {
                        art |= put(&g.id, &cover, if art & ART_HERO == 0 { &hero } else { "" }, if art & ART_LOGO == 0 { &logo } else { "" });
                    }
                    let found = epic.is_some() || art != 0;
                    // Nowhere by its name: Steam may still have pictures under
                    // that number, of a game it no longer sells.
                    if !found && !said.is_empty() {
                        g.steam_id = said;
                        with_id.push(g);
                        continue;
                    }
                    let id = g.id.clone();
                    super::update(&id, |x| {
                        if let Some(e) = &epic {
                            if !e.description.is_empty() {
                                x.description = e.description.clone();
                            }
                            if !e.developer.is_empty() {
                                x.developer = e.developer.clone();
                            }
                            if e.year > 0 {
                                x.year = e.year;
                            }
                        }
                        x.art |= art;
                        x.meta = if found { META_DONE } else { META_NONE };
                        x.meta_at = now;
                    });
                    continue;
                }
                Err(e) => {
                    // Offline: try again next time.
                    crate::log::info(&format!("library: store not reachable ({e})"));
                    return false;
                }
            }
        }
        with_id.push(g);
    }

    // 2. Descriptions and picture links, 50 games a request.
    for chunk in with_id.chunks(50) {
        let ids: Vec<String> = chunk.iter().map(|g| g.steam_id.clone()).collect();
        let items = match steamstore::items(&ids) {
            Ok(i) => i,
            Err(e) => {
                crate::log::info(&format!("library: store not reachable ({e})"));
                return false;
            }
        };
        for g in chunk {
            let found_item = items.iter().find(|i| i.appid == g.steam_id).cloned();
            // Owned, not installed: Steam's library also holds soundtracks,
            // extra content and tools, and apps the store no longer has.
            if !g.installed && found_item.as_ref().is_none_or(|i| i.kind != 0 || i.name.is_empty()) {
                super::update(&g.id, |x| {
                    x.meta = META_NOT_GAME;
                    x.meta_at = now;
                });
                continue;
            }
            let item = found_item.unwrap_or_default();
            // Genres cost a slow request each: only for games on this PC.
            let genres = if g.installed { steamstore::genres(&g.steam_id).unwrap_or_default() } else { String::new() };
            // Pictures it has all of already aren't fetched again.
            let art = if g.art & (ART_COVER | ART_HERO | ART_LOGO) == (ART_COVER | ART_HERO | ART_LOGO) { g.art } else { fetch_pictures(g, &item, steam_cache.as_deref()) };
            let found = art != 0 || !item.description.is_empty();
            // Picked by hand meanwhile: that one wins.
            if super::get(&g.id).is_some_and(|x| x.meta == META_TODO && !x.steam_id.is_empty() && x.steam_id != g.steam_id) {
                continue;
            }
            super::update(&g.id, |x| {
                x.steam_id = g.steam_id.clone();
                let mut e = super::extra(x);
                let store_name = e.remove("store_name").is_some();
                if store_name {
                    x.extra = serde_json::Value::Object(e).to_string();
                }
                if (x.name.is_empty() || store_name) && !item.name.is_empty() {
                    x.name = super::clean_name(&item.name);
                    x.sort = super::sort_key(&x.name);
                }
                if !item.description.is_empty() {
                    x.description = item.description.clone();
                }
                if !item.description_ar.is_empty() {
                    x.description_ar = item.description_ar.clone();
                }
                if !item.developer.is_empty() {
                    x.developer = item.developer.clone();
                }
                if item.year > 0 {
                    x.year = item.year;
                }
                if !genres.is_empty() {
                    x.genres = genres.clone();
                }
                x.art |= art;
                x.meta = if found { META_DONE } else { META_NONE };
                x.meta_at = now;
            });
        }
    }
    true
}

/// A console game's box, from the libretro-thumbnails collection on GitHub
/// (no key): named like the game's file ("God of War (USA)"), else its
/// name with the usual regions.
fn console_cover(g: &Game) -> i32 {
    let Some(pl) = emu::platform_of(&g.game_id).filter(|p| !p.thumbs.is_empty()) else { return 0 };
    let dir = dir_of(&g.id);
    if std::fs::create_dir_all(&dir).is_err() {
        return 0;
    }
    let repo = pl.thumbs.replace(' ', "_");
    let stem = Path::new(&g.rom).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut names = vec![stem];
    for region in ["USA", "World", "Europe", "Japan"] {
        names.push(format!("{} ({region})", g.name));
    }
    for name in names {
        // libretro writes these characters as "_" in file names.
        let file: String = name.chars().map(|c| if "&*/:`<>?\\|\"".contains(c) { '_' } else { c }).collect();
        let url = format!("https://raw.githubusercontent.com/libretro-thumbnails/{repo}/master/Named_Boxarts/{}.png", path_encode(&file));
        if let Ok(bytes) = crate::update::get(&url)
            && bytes.len() > 1000
            && let Ok(img) = image::load_from_memory(&bytes)
            && boxed_cover(&img, &dir)
        {
            return ART_COVER;
        }
    }
    0
}

fn path_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A box of any shape as a 2:3 cover: whole, on a soft, dark copy of itself.
fn boxed_cover(img: &image::DynamicImage, dir: &Path) -> bool {
    let back = boxed(img, THUMB_W * 2, THUMB_H * 2);
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    let cover = dir.join(Pic::Cover.file());
    back.write_with_encoder(enc).is_ok() && write_atomic(&cover, &out) && make_thumb(&cover, &dir.join(Pic::Thumb.file()))
}

/// A picture at w x h: filling it when it's about that shape, else whole on
/// a soft, dark copy of itself.
pub fn boxed(img: &image::DynamicImage, w: u32, h: u32) -> image::RgbImage {
    use image::imageops::FilterType;
    let ratio = img.width() as f32 / img.height().max(1) as f32;
    let want = w as f32 / h as f32;
    if (ratio / want - 1.0).abs() < 0.12 {
        return img.resize_to_fill(w, h, FilterType::Triangle).to_rgb8();
    }
    let mut back = img.resize_to_fill(w / 12, h / 12, FilterType::Triangle).resize_exact(w, h, FilterType::Triangle).to_rgb8();
    for p in back.pixels_mut() {
        for c in p.0.iter_mut() {
            *c = (*c as u16 * 2 / 5) as u8;
        }
    }
    let pad = w / 15;
    let front = img.resize(w - pad, h - pad, FilterType::Lanczos3).to_rgb8();
    let x = (w - front.width()) / 2;
    let y = (h - front.height()) / 2;
    image::imageops::overlay(&mut back, &front, x as i64, y as i64);
    back
}

/// The pictures the user chose (links or files; "" for none), in place of
/// the ones it had. Returns which it has now.
pub fn put(id: &str, cover: &str, hero: &str, logo: &str) -> i32 {
    let dir = dir_of(id);
    if std::fs::create_dir_all(&dir).is_err() {
        return 0;
    }
    let read = |src: &str| -> Option<image::DynamicImage> {
        if src.is_empty() {
            return None;
        }
        let bytes = if src.starts_with("http") { crate::update::get(src).ok()? } else { std::fs::read(src).ok()? };
        image::load_from_memory(&bytes).ok()
    };
    let jpeg = |img: &image::RgbImage, to: &Path| {
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        img.write_with_encoder(enc).is_ok() && write_atomic(to, &out)
    };
    let mut art = 0;
    for p in [Pic::Cover, Pic::Thumb, Pic::Hero, Pic::HeroBlur, Pic::Logo] {
        let _ = std::fs::remove_file(dir.join(p.file()));
    }
    forget_shots(id);
    if let Some(img) = read(cover) {
        let c = dir.join(Pic::Cover.file());
        if jpeg(&boxed(&img, THUMB_W * 2, THUMB_H * 2), &c) && make_thumb(&c, &dir.join(Pic::Thumb.file())) {
            art |= ART_COVER;
        }
    }
    if let Some(img) = read(hero)
        && jpeg(&img.to_rgb8(), &dir.join(Pic::Hero.file()))
    {
        art |= ART_HERO;
    }
    if let Some(img) = read(logo) {
        let mut out = std::io::Cursor::new(Vec::new());
        if img.write_to(&mut out, image::ImageFormat::Png).is_ok() && write_atomic(&dir.join(Pic::Logo.file()), out.get_ref()) {
            art |= ART_LOGO;
        }
    }
    art
}

/// Gets the pictures it can; returns which it has now.
fn fetch_pictures(g: &Game, item: &steamstore::Item, cache: Option<&Path>) -> i32 {
    let dir = dir_of(&g.id);
    if std::fs::create_dir_all(&dir).is_err() {
        return 0;
    }
    let local = cache.map(|c| c.join(&g.steam_id));
    let local_file = |names: &[&str]| local.as_ref().and_then(|d| newest(d, names));
    let mut art = 0;

    let cover = dir.join(Pic::Cover.file());
    // The sharp cover from Steam first; its cache on the PC is half the size.
    if download(&cover, &item.cover) || place(&cover, local_file(&["library_600x900.jpg", "library_capsule.jpg"]), "") {
        if make_thumb(&cover, &dir.join(Pic::Thumb.file())) {
            art |= ART_COVER;
        }
    }
    // None (a game the store no longer sells): its wide picture, whole.
    if art & ART_COVER == 0 {
        let wide = local_file(&["header.jpg"]).and_then(|p| std::fs::read(p).ok()).or_else(|| {
            ["capsule_616x353.jpg", "header.jpg"].iter().find_map(|f| {
                crate::update::get(&format!("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{}/{f}", g.steam_id)).ok().filter(|b| b.len() > 1000)
            })
        });
        if let Some(img) = wide.and_then(|b| image::load_from_memory(&b).ok())
            && boxed_cover(&img, &dir)
        {
            art |= ART_COVER;
        }
    }
    let hero = dir.join(Pic::Hero.file());
    if place(&hero, local_file(&["library_hero.jpg"]), &item.hero) {
        art |= ART_HERO;
        if let Some(blur) = local_file(&["library_hero_blur.jpg"]) {
            let _ = std::fs::copy(blur, dir.join(Pic::HeroBlur.file()));
        }
    }
    if place(&dir.join(Pic::Logo.file()), local_file(&["logo.png"]), &item.logo) {
        art |= ART_LOGO;
    }
    art
}

/// Puts a picture at `to`: copied from Steam's cache, else downloaded.
fn place(to: &Path, local: Option<PathBuf>, url: &str) -> bool {
    if let Some(src) = local
        && std::fs::copy(&src, to).is_ok()
    {
        return true;
    }
    download(to, url)
}

fn download(to: &Path, url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    match crate::update::get(url) {
        // A real picture, not an error page.
        Ok(bytes) if bytes.len() > 1000 && image::guess_format(&bytes).is_ok() => write_atomic(to, &bytes),
        _ => false,
    }
}

/// Written beside, then swapped in: a half-written picture is never shown.
fn write_atomic(to: &Path, bytes: &[u8]) -> bool {
    let tmp = to.with_extension("part");
    std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, to).is_ok()
}

/// The newest file with one of these names in `dir` or one folder down
/// (Steam keeps newer pictures in folders named by their hash).
fn newest(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut consider = |p: PathBuf| {
        if let Ok(t) = std::fs::metadata(&p).and_then(|m| m.modified())
            && best.as_ref().is_none_or(|(bt, _)| t > *bt)
        {
            best = Some((t, p));
        }
    };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            for n in names {
                let f = p.join(n);
                if f.is_file() {
                    consider(f);
                }
            }
        } else if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| names.contains(&n)) {
            consider(p);
        }
    }
    best.map(|(_, p)| p)
}

/// The cover at the grid's size, cropped to its shape (never stretched).
/// A picture from a file, by what's in it (Steam keeps some PNGs as .jpg).
pub fn open(p: &Path) -> Option<image::DynamicImage> {
    image::load_from_memory(&std::fs::read(p).ok()?).ok()
}

fn make_thumb(cover: &Path, to: &Path) -> bool {
    let Some(img) = open(cover) else { return false };
    let thumb = img.resize_to_fill(THUMB_W, THUMB_H, image::imageops::FilterType::Triangle).to_rgb8();
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
    thumb.write_with_encoder(enc).is_ok() && write_atomic(to, &out)
}
