//! The Steam store's public answers, no key or sign-in needed: finding a game
//! by name, its description and pictures (many games per request), and its
//! genres. Descriptions come in English and Arabic; genres in English (the
//! page translates them).
//!
//! store.steampowered.com allows about 200 requests in 5 minutes, so those
//! calls are spaced out; api.steampowered.com takes 50 games at once.

use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CDN: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";

/// What the store says about one game.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub appid: String,
    pub name: String,
    /// Steam's kind of app: 0 a game, 4 extra content, 11 music, 6 software…
    pub kind: i64,
    pub description: String,
    pub description_ar: String,
    pub developer: String,
    pub year: i32,
    pub cover: String,
    /// The cover at 300x450 (lists); else the store's small wide picture.
    pub capsule: String,
    pub hero: String,
    pub logo: String,
}

/// Waits so store.steampowered.com calls stay under its limit.
fn pace() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    const GAP: Duration = Duration::from_millis(1600);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        let since = t.elapsed();
        if since < GAP {
            std::thread::sleep(GAP - since);
        }
    }
    *last = Some(Instant::now());
}

fn get_json(url: &str) -> Result<Value, String> {
    let body = crate::update::get(url)?;
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

pub(super) fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Description (both languages), developer, year and picture links for up to 50 games.
pub fn items(ids: &[String]) -> Result<Vec<Item>, String> {
    let mut out = items_in(ids, "english")?;
    // The Arabic text, when there is one (Steam answers in English otherwise).
    if let Ok(ar) = items_in(ids, "arabic") {
        for it in &mut out {
            if let Some(a) = ar.iter().find(|a| a.appid == it.appid)
                && a.description != it.description
            {
                it.description_ar = a.description.clone();
            }
        }
    }
    Ok(out)
}

fn items_in(ids: &[String], language: &str) -> Result<Vec<Item>, String> {
    let list: Vec<Value> = ids.iter().filter_map(|i| i.parse::<u64>().ok()).map(|id| serde_json::json!({ "appid": id })).collect();
    let input = serde_json::json!({
        "ids": list,
        "context": { "language": language, "country_code": "US" },
        "data_request": { "include_assets": true, "include_basic_info": true, "include_release": true }
    });
    let url = format!("https://api.steampowered.com/IStoreBrowseService/GetItems/v1?input_json={}", encode(&input.to_string()));
    let v = get_json(&url)?;
    let mut out = Vec::new();
    for it in v["response"]["store_items"].as_array().into_iter().flatten() {
        if it["success"].as_i64() != Some(1) {
            continue;
        }
        let appid = it["appid"].as_u64().map(|a| a.to_string()).unwrap_or_default();
        let a = &it["assets"];
        let format = a["asset_url_format"].as_str().unwrap_or("");
        let url_of = |key: &str| a[key].as_str().filter(|f| !f.is_empty() && !format.is_empty()).map(|f| format!("{CDN}{}", format.replace("${FILENAME}", f))).unwrap_or_default();
        let b = &it["basic_info"];
        out.push(Item {
            name: it["name"].as_str().unwrap_or("").to_string(),
            kind: it["type"].as_i64().unwrap_or(0),
            description: b["short_description"].as_str().unwrap_or("").trim().to_string(),
            description_ar: String::new(),
            developer: b["developers"].as_array().and_then(|d| d.first()).and_then(|d| d["name"].as_str()).unwrap_or("").to_string(),
            year: it["release"]["steam_release_date"].as_i64().map(year_of).unwrap_or(0),
            // 600x900; the plain one (and Steam's cache on the PC) is 300x450.
            cover: Some(url_of("library_capsule_2x")).filter(|u| !u.is_empty()).unwrap_or_else(|| url_of("library_capsule")),
            capsule: url_of("library_capsule"),
            hero: url_of("library_hero"),
            logo: format!("{CDN}steam/apps/{appid}/logo.png"),
            appid,
        });
    }
    Ok(out)
}

/// Which kind each of these apps is (0 a game); one the store doesn't have isn't there.
pub fn kinds(ids: &[String]) -> Result<Vec<(String, i64)>, String> {
    Ok(items_in(ids, "english")?.into_iter().filter(|i| !i.name.is_empty()).map(|i| (i.appid, i.kind)).collect())
}

/// The pictures a game has on the store, to choose from: covers (the best
/// first), backgrounds (its own, then screenshots) and its logo. Each is
/// (full size, small) links.
#[derive(Clone, Debug, Default)]
pub struct Pictures {
    pub covers: Vec<(String, String)>,
    pub heroes: Vec<(String, String)>,
    pub logo: String,
}

pub fn pictures(appid: &str) -> Result<Pictures, String> {
    let id: u64 = appid.parse().map_err(|_| "no app id".to_string())?;
    let input = serde_json::json!({
        "ids": [{ "appid": id }],
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true, "include_screenshots": true }
    });
    let url = format!("https://api.steampowered.com/IStoreBrowseService/GetItems/v1?input_json={}", encode(&input.to_string()));
    let v = get_json(&url)?;
    let it = &v["response"]["store_items"][0];
    let a = &it["assets"];
    let format = a["asset_url_format"].as_str().unwrap_or("");
    let url_of = |key: &str| a[key].as_str().filter(|f| !f.is_empty() && !format.is_empty()).map(|f| format!("{CDN}{}", format.replace("${FILENAME}", f)));
    let mut p = Pictures::default();
    let pair = |big: Option<String>, small: Option<String>| big.map(|b| (b.clone(), small.unwrap_or(b)));
    p.covers.extend(pair(url_of("library_capsule_2x").or(url_of("library_capsule")), url_of("library_capsule")));
    p.covers.extend(pair(url_of("hero_capsule"), None));
    p.covers.extend(pair(url_of("main_capsule"), None));
    p.heroes.extend(pair(url_of("library_hero"), None));
    for s in it["screenshots"]["all_ages_screenshots"].as_array().into_iter().flatten().take(10) {
        if let Some(f) = s["filename"].as_str() {
            let full = format!("{CDN}{f}");
            // Steam keeps a 600 wide copy beside each one.
            let base = f.split('?').next().unwrap_or(f);
            let small = base.strip_suffix(".jpg").map(|b| format!("{CDN}{b}.600x338.jpg")).unwrap_or_else(|| full.clone());
            p.heroes.push((full, small));
        }
    }
    p.heroes.extend(pair(url_of("raw_page_background"), None));
    p.logo = format!("{CDN}steam/apps/{appid}/logo.png");
    Ok(p)
}

/// A game's full details from its store page, as Playnite shows them.
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub appid: String,
    pub developer: String,
    pub publisher: String,
    /// As the store writes it ("8 Oct, 2020").
    pub release: String,
    pub year: i32,
    /// In English, joined with ", ".
    pub genres: String,
    /// Single-player, Steam Achievements…
    pub features: Vec<String>,
    pub website: String,
    pub description: String,
    pub description_ar: String,
}

/// Everything the store says about a game (in English, and its Arabic
/// description when it has one).
pub fn details(appid: &str) -> Result<Details, String> {
    pace();
    let v = get_json(&format!("https://store.steampowered.com/api/appdetails?appids={appid}&l=english"))?;
    let d = &v[appid]["data"];
    if !v[appid]["success"].as_bool().unwrap_or(false) || d.is_null() {
        return Err("not on Steam".into());
    }
    let names = |k: &str| d[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>().join(", ");
    let descs = |k: &str| d[k].as_array().into_iter().flatten().filter_map(|x| x["description"].as_str().map(String::from)).collect::<Vec<_>>();
    let release = d["release_date"]["date"].as_str().unwrap_or("").to_string();
    let year = release.split(|c: char| !c.is_ascii_digit()).filter(|p| p.len() == 4).find_map(|p| p.parse().ok()).unwrap_or(0);
    let text = |d: &Value| d["short_description"].as_str().map(clean_text).unwrap_or_default();
    let mut out = Details {
        appid: appid.to_string(),
        developer: names("developers"),
        publisher: names("publishers"),
        release,
        year,
        genres: descs("genres").into_iter().take(5).collect::<Vec<_>>().join(", "),
        features: descs("categories"),
        website: d["website"].as_str().unwrap_or("").trim().to_string(),
        description: text(d),
        description_ar: String::new(),
    };
    pace();
    if let Ok(ar) = get_json(&format!("https://store.steampowered.com/api/appdetails?appids={appid}&l=arabic&filters=basic")) {
        let t = text(&ar[appid]["data"]);
        if t != out.description && !t.is_empty() {
            out.description_ar = t;
        }
    }
    Ok(out)
}

/// Store text without its HTML and entities.
pub(super) fn clean_text(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&quot;", "\"").replace("&amp;", "&").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").trim().to_string()
}

/// A game's genres in English, joined with ", ".
pub fn genres(appid: &str) -> Result<String, String> {
    pace();
    let v = get_json(&format!("https://store.steampowered.com/api/appdetails?appids={appid}&l=english&filters=genres"))?;
    let g = &v[appid]["data"]["genres"];
    Ok(g.as_array().into_iter().flatten().filter_map(|x| x["description"].as_str()).take(3).collect::<Vec<_>>().join(", "))
}

/// The store's games for a name, best first (for the user to pick from):
/// with their year and cover.
pub fn find(name: &str) -> Result<Vec<Item>, String> {
    pace();
    let v = get_json(&format!("https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=US", encode(name)))?;
    let hits: Vec<(String, String)> = v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"].as_str().is_none_or(|t| t == "app"))
        .filter_map(|i| Some((i["id"].as_u64()?.to_string(), i["tiny_image"].as_str().unwrap_or("").to_string())))
        .take(10)
        .collect();
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = hits.iter().map(|(id, _)| id.clone()).collect();
    let items = items_in(&ids, "english")?;
    let mut out: Vec<Item> = hits
        .iter()
        .filter_map(|(id, tiny)| {
            let mut it = items.iter().find(|i| &i.appid == id)?.clone();
            if it.capsule.is_empty() {
                it.capsule = tiny.clone();
            }
            Some(it)
        })
        .collect();
    // Games before their extra content and soundtracks.
    out.sort_by_key(|i| i.kind != 0);
    Ok(out)
}

/// The Steam app id of the game called `name`, only when the store has one
/// with that very name (a wrong picture is worse than none).
pub fn search(name: &str) -> Result<Option<String>, String> {
    if let Some(id) = best_match(name, &search_once(name)?) {
        return Ok(Some(id));
    }
    // Nothing by its full name ("Rise of the Tomb Raider: 20 Year
    // Celebration"): once more by the name alone, without its subtitle or
    // edition, the result still checked against the game.
    let short = base(name);
    let again = !short.is_empty() && short != normalize(name);
    if again && let Some(id) = best_match(name, &search_once(&short)?) {
        return Ok(Some(id));
    }
    // The community's search: it names games without the store's tag lines
    // ("Kingdom Rush" for "Kingdom Rush - Tower Defense") and puts the closest
    // name first, not the newest game.
    let mut hits = community(name);
    if let Some(id) = best_match(name, &hits).or_else(|| only_one(name, &hits)) {
        return Ok(Some(id));
    }
    if again {
        hits = community(&short);
    }
    Ok(best_match(name, &hits))
}

fn community(term: &str) -> Vec<(String, String)> {
    pace();
    let Ok(v) = get_json(&format!("https://steamcommunity.com/actions/SearchApps/{}", encode(term))) else { return Vec::new() };
    v.as_array().into_iter().flatten().filter_map(|i| Some((i["appid"].as_str()?.to_string(), i["name"].as_str()?.to_string()))).collect()
}

/// The only game found, when its longer name has this whole one in it: "Red
/// Alert 2" in "Command & Conquer: Red Alert 2 and Yuri's Revenge". Short
/// names are in too many others.
fn only_one(name: &str, hits: &[(String, String)]) -> Option<String> {
    let want = normalize(name);
    match hits {
        [(id, n)] if want.split(' ').count() >= 3 && format!(" {} ", normalize(n)).contains(&format!(" {want} ")) => Some(id.clone()),
        _ => None,
    }
}

/// The game of this name among the user's own others: one Steam no longer
/// sells isn't found by searching, but it's still in the account. A letter or
/// two apart in a long word is a folder's typing mistake ("Cursader").
pub(super) fn among(name: &str, games: &[(String, String)]) -> Option<String> {
    let same = strip_edition(&normalize(name));
    games
        .iter()
        .find(|(_, n)| normalize(n) == normalize(name))
        .or_else(|| games.iter().find(|(_, n)| strip_edition(&normalize(n)) == same))
        .or_else(|| games.iter().find(|(_, n)| mistyped(&same, &strip_edition(&normalize(n)))))
        .map(|(id, _)| id.clone())
}

/// The same words but for one long one with the same letters in another order,
/// or with one letter missing, more or changed. Numbers have to be the same.
fn mistyped(a: &str, b: &str) -> bool {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.split(' ').collect(), b.split(' ').collect());
    if a.len() != b.len() {
        return false;
    }
    let other: Vec<(&str, &str)> = a.iter().zip(&b).filter(|(x, y)| x != y).map(|(x, y)| (*x, *y)).collect();
    let [(x, y)] = other[..] else { return false };
    let long = |w: &str| w.chars().count() >= 7 && w.chars().all(|c| c.is_alphabetic());
    if !long(x) || !long(y) || x.chars().next() != y.chars().next() {
        return false;
    }
    let sorted = |w: &str| {
        let mut c: Vec<char> = w.chars().collect();
        c.sort_unstable();
        c
    };
    if sorted(x) == sorted(y) {
        return true;
    }
    // One letter: what's the same at the start and at the end covers the rest.
    let (x, y): (Vec<char>, Vec<char>) = (x.chars().collect(), y.chars().collect());
    let (short, long) = if x.len() <= y.len() { (x, y) } else { (y, x) };
    let start = short.iter().zip(&long).take_while(|(p, q)| p == q).count();
    let end = short.iter().rev().zip(long.iter().rev()).take_while(|(p, q)| p == q).count();
    long.len() - short.len() <= 1 && start + end + 1 >= long.len()
}

fn search_once(term: &str) -> Result<Vec<(String, String)>, String> {
    pace();
    let v = get_json(&format!("https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=US", encode(term)))?;
    let items: Vec<(String, String)> = v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"].as_str().is_none_or(|t| t == "app"))
        .map(|i| (i["id"].as_u64().map(|x| x.to_string()).unwrap_or_default(), i["name"].as_str().unwrap_or("").to_string()))
        .collect();
    Ok(items)
}

/// A game's name without its subtitle and edition words:
/// "BioShock Infinite: Complete Edition" -> "bioshock infinite".
pub(super) fn base(name: &str) -> String {
    let cut = [":", " - ", " – ", " — "].iter().filter_map(|sep| name.find(sep)).min().map_or(name, |i| &name[..i]);
    strip_edition(&normalize(cut))
}

pub(super) fn best_match(name: &str, items: &[(String, String)]) -> Option<String> {
    let want = normalize(name);
    let want_short = strip_edition(&want);
    items
        .iter()
        .find(|(_, n)| normalize(n) == want)
        .or_else(|| items.iter().find(|(_, n)| strip_edition(&normalize(n)) == want_short))
        // The game's name without its subtitle, the store's whole.
        .or_else(|| {
            let b = base(name);
            items.iter().find(|(_, n)| !b.is_empty() && strip_edition(&normalize(n)) == b)
        })
        .map(|(id, _)| id.clone())
        .filter(|id| !id.is_empty())
}

/// Lower case letters and digits only, words apart, "&" as "and".
pub(super) fn normalize(s: &str) -> String {
    // "Assassin's" and "Assassins" are the same word.
    let s = s.to_lowercase().replace('&', " and ").replace(['\'', '\u{2019}'], "");
    let s: String = s.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Without edition words: "the witcher 3 wild hunt game of the year edition" → "the witcher 3 wild hunt".
fn strip_edition(s: &str) -> String {
    const WORDS: [&str; 17] =
        ["edition", "definitive", "remastered", "goty", "game", "of", "the", "year", "enhanced", "complete", "deluxe", "ultimate", "directors", "cut", "collection", "gold", "hd"];
    // Taken together only: "war" alone also ends "God of War".
    let s = [" season update", " war chest", " tower defense"].iter().find_map(|p| s.strip_suffix(p)).unwrap_or(s);
    let mut words: Vec<&str> = s.split(' ').collect();
    while words.len() > 1 && words.last().is_some_and(|w| WORDS.contains(w)) {
        words.pop();
    }
    words.join(" ")
}

/// The year of a unix time.
fn year_of(t: i64) -> i32 {
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_other_stores() {
        let it = |id: &str, n: &str| (id.to_string(), n.to_string());
        assert_eq!(best_match("Assassins Creed Syndicate", &[it("1", "Assassin's Creed Syndicate - Steampunk Pack"), it("2", "Assassin's Creed® Syndicate")]).as_deref(), Some("2"));
        assert_eq!(best_match("Death Stranding", &[it("3", "DEATH STRANDING 2: ON THE BEACH"), it("4", "DEATH STRANDING DIRECTOR'S CUT")]).as_deref(), Some("4"));
        assert_eq!(best_match("Rise of the Tomb Raider: 20 Year Celebration", &[it("5", "Rise of the Tomb Raider™")]).as_deref(), Some("5"));
        assert_eq!(best_match("Nioh: The Complete Edition", &[it("6", "Nioh 2 – The Complete Edition")]), None);
        assert_eq!(base("BioShock Infinite: Complete Edition"), "bioshock infinite");
    }

    #[test]
    fn games_searching_does_not_find() {
        let it = |id: &str, n: &str| (id.to_string(), n.to_string());
        let mine = [it("1", "eFootball PES 2020"), it("2", "eFootball PES 2021 SEASON UPDATE"), it("3", "Stronghold Crusader HD"), it("4", "Assassin's Creed II")];
        assert_eq!(among("eFootball PES 2021", &mine).as_deref(), Some("2"));
        assert_eq!(among("Stronghold Cursader", &mine).as_deref(), Some("3"));
        for other in ["eFootball PES 2019", "Assassin's Creed III", "Assassin's Creed", "Stronghold Legends", "Stronghold"] {
            assert_eq!(among(other, &mine), None, "{other}");
        }
        assert!(mistyped("cyberpnk 2077", "cyberpunk 2077") && !mistyped("cyberpunk 2076", "cyberpunk 2077") && !mistyped("kingdom rush", "kingdom hearts"));
        let red = [it("5", "Command & Conquer: Red Alert™ 2 and Yuri’s Revenge™")];
        assert_eq!(only_one("Red Alert 2", &red).as_deref(), Some("5"));
        assert_eq!(only_one("Red Alert", &red), None);
        assert_eq!(best_match("Kingdom Rush", &[it("6", "Kingdom Rush 5: Alliance TD"), it("7", "Kingdom Rush  - Tower Defense")]).as_deref(), Some("7"));
        assert_eq!(best_match("God of War", &[it("8", "God of War Ragnarök")]), None);
        assert_eq!(best_match("Medal of Honor Allied Assault", &[it("9", "Medal of Honor: Allied Assault War Chest")]).as_deref(), Some("9"));
    }

    #[test]
    fn matching_names() {
        let items = vec![("233270".to_string(), "Far Cry 3 - Blood Dragon".to_string()), ("220240".to_string(), "Far Cry® 3".to_string())];
        assert_eq!(best_match("Far Cry 3", &items).as_deref(), Some("220240"));
        assert_eq!(best_match("Far Cry 4", &items), None);
        let w = vec![("292030".to_string(), "The Witcher 3: Wild Hunt".to_string())];
        assert_eq!(best_match("The Witcher 3: Wild Hunt - Game of the Year Edition", &w).as_deref(), Some("292030"));
        assert_eq!(year_of(1354644000), 2012);
        assert_eq!(year_of(0), 1970);
    }
}
