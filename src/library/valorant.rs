//! The statistics of the account signed in to VALORANT on this PC, for its
//! page, for who has a key: rank, highest rank, level, win rate, K/D and
//! headshots. What needs no key is in valrecord.rs.
//!
//! Which account comes from the game's own settings folder (the last one that
//! signed in, and its region): never from the Riot client's session files,
//! which hold the sign-in itself. The numbers come from HenrikDev
//! (docs.henrikdev.xyz), an unofficial service asked with the user's own free
//! key. Riot's own service needs an approved server, Tracker Network's leaves
//! VALORANT out and its terms don't allow reading its pages.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Where the user makes a key.
pub const KEY_PAGE: &str = "https://api.henrikdev.xyz/dashboard/";
const API: &str = "https://api.henrikdev.xyz/valorant/";
const REGIONS: [&str; 6] = ["na", "eu", "ap", "kr", "br", "latam"];

/// An account, as the game's folder names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub puuid: String,
    /// "" when the folder doesn't say (the service does).
    pub region: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Problem {
    BadKey,
    /// Asked too often: later.
    Limit,
    NotFound,
    Offline,
}

/// The numbers shown. Ranked play of the season (act) being played only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub puuid: String,
    /// "Name#TAG".
    pub name: String,
    pub level: i64,
    /// Riot's number for a rank (3 Iron 1 … 27 Radiant; under 3 none), its name and points.
    pub tier: i64,
    pub rank: String,
    pub rr: i64,
    pub peak_tier: i64,
    pub peak: String,
    pub peak_act: String,
    pub act: String,
    pub games: i64,
    pub wins: i64,
    /// The matches the next two come from.
    pub matches: i64,
    pub kd: f64,
    /// Percent.
    pub head: f64,
    pub at: i64,
}

/// Whether a game of the library is VALORANT.
pub fn is_for(g: &super::Game) -> bool {
    (g.source == super::Source::Riot && g.game_id.starts_with("valorant.")) || super::same_name(&g.name, "VALORANT")
}

/// The account that signed in to the game last.
pub fn current() -> Option<Account> {
    current_in(&PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("VALORANT").join("Saved").join("Config"))
}

fn current_in(config: &Path) -> Option<Account> {
    let changed = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let ini = ["WindowsClient", "Windows"].iter().map(|d| config.join(d).join("RiotLocalMachine.ini")).filter(|p| p.is_file()).max_by_key(changed)?;
    let text = std::fs::read_to_string(ini).ok()?;
    let puuid = text.lines().find_map(|l| l.trim().strip_prefix("LastKnownUser=")).map(|v| v.trim().to_lowercase())?;
    // It goes in a link.
    if puuid.len() != 36 || !puuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    // Its own settings are in "<id>-eu".
    let region = std::fs::read_dir(config)
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|e| e.file_name().to_string_lossy().to_lowercase().strip_prefix(&puuid).map(|r| r.trim_start_matches('-').to_string()))
        .and_then(|r| region(&r))
        .unwrap_or_default();
    Some(Account { puuid, region })
}

fn region(r: &str) -> Option<String> {
    let r = r.trim().to_lowercase();
    REGIONS.contains(&r.as_str()).then_some(r)
}

/// A key as typed or pasted, without what can't be in one (it goes in a header).
pub fn clean_key(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

fn ask(key: &str, path: &str) -> Result<Value, Problem> {
    let headers = format!("Authorization: {}\r\nAccept: application/json\r\n", clean_key(key));
    let (status, body) = crate::update::get_status(&format!("{API}{path}"), &headers).map_err(|_| Problem::Offline)?;
    match status {
        200 => serde_json::from_slice::<Value>(&body).map(|v| v["data"].clone()).map_err(|_| Problem::Offline),
        401 | 403 => Err(Problem::BadKey),
        429 => Err(Problem::Limit),
        404 => Err(Problem::NotFound),
        _ => Err(Problem::Offline),
    }
}

/// The account's numbers now (three questions; blocks).
pub fn fetch(key: &str, who: &Account) -> Result<Stats, Problem> {
    // An account it doesn't have everything about still has the rest.
    let some = |r: Result<Value, Problem>| match r {
        Ok(v) => Ok(v),
        Err(Problem::NotFound) => Ok(Value::Null),
        Err(e) => Err(e),
    };
    let id = &who.puuid;
    let account = some(ask(key, &format!("v2/by-puuid/account/{id}")))?;
    let Some(region) = account["region"].as_str().and_then(region).or_else(|| region(&who.region)) else { return Err(Problem::NotFound) };
    let ranks = some(ask(key, &format!("v3/by-puuid/mmr/{region}/pc/{id}")))?;
    // Slow the first time (the service gathers them then): the rest shows without it.
    let matches = ask(key, &format!("v1/by-puuid/stored-matches/{region}/{id}?mode=competitive&size=100&page=1")).unwrap_or_default();
    if account.is_null() && ranks.is_null() {
        return Err(Problem::NotFound);
    }
    Ok(Stats { puuid: id.clone(), at: super::now(), ..read(&account, &ranks, &matches) })
}

fn read(account: &Value, ranks: &Value, matches: &Value) -> Stats {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let n = |v: &Value| v.as_i64().unwrap_or(0);
    let who = if account["name"].is_string() { account } else { &ranks["account"] };
    let current = &ranks["current"];
    let played: Vec<&Value> = matches.as_array().into_iter().flatten().collect();
    // The season being played: the newest ranked match's.
    let mut act = s(&ranks["latest_update"]["season"]["short"]);
    if act.is_empty() {
        act = played.first().map(|m| s(&m["meta"]["season"]["short"])).unwrap_or_default();
    }
    let season = ranks["seasonal"].as_array().into_iter().flatten().find(|x| x["season"]["short"].as_str() == Some(&act)).cloned().unwrap_or_default();
    let mine: Vec<&Value> = played.into_iter().filter(|m| m["meta"]["season"]["short"].as_str() == Some(&act)).map(|m| &m["stats"]).collect();
    let sum = |f: &dyn Fn(&Value) -> i64| mine.iter().map(|m| f(m)).sum::<i64>();
    let (kills, deaths) = (sum(&|m| n(&m["kills"])), sum(&|m| n(&m["deaths"])));
    let head = sum(&|m| n(&m["shots"]["head"]));
    let shots = head + sum(&|m| n(&m["shots"]["body"]) + n(&m["shots"]["leg"]));
    Stats {
        name: if who["name"].is_string() { format!("{}#{}", s(&who["name"]), s(&who["tag"])) } else { String::new() },
        level: n(&account["account_level"]),
        tier: n(&current["tier"]["id"]),
        rank: s(&current["tier"]["name"]),
        rr: n(&current["rr"]),
        peak_tier: n(&ranks["peak"]["tier"]["id"]),
        peak: s(&ranks["peak"]["tier"]["name"]),
        peak_act: s(&ranks["peak"]["season"]["short"]),
        act,
        games: n(&season["games"]),
        wins: n(&season["wins"]),
        matches: mine.len() as i64,
        kd: kills as f64 / deaths.max(1) as f64,
        head: head as f64 * 100.0 / shots.max(1) as f64,
        ..Default::default()
    }
}

/// The last numbers, kept so the page has them at once (and offline).
fn file() -> PathBuf {
    crate::data::data_dir().join("valorant.json")
}

pub fn saved() -> Option<Stats> {
    from_json(&serde_json::from_slice(&std::fs::read(file()).ok()?).ok()?)
}

pub fn save(s: &Stats) {
    let _ = std::fs::write(file(), to_json(s).to_string());
}

/// The user took the key away: what it brought goes too.
pub fn forget() {
    let _ = std::fs::remove_file(file());
}

fn to_json(s: &Stats) -> Value {
    json!({
        "puuid": s.puuid, "name": s.name, "level": s.level, "tier": s.tier, "rank": s.rank, "rr": s.rr,
        "peak_tier": s.peak_tier, "peak": s.peak, "peak_act": s.peak_act, "act": s.act, "games": s.games,
        "wins": s.wins, "matches": s.matches, "kd": s.kd, "head": s.head, "at": s.at,
    })
}

fn from_json(v: &Value) -> Option<Stats> {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let n = |k: &str| v[k].as_i64().unwrap_or(0);
    let f = |k: &str| v[k].as_f64().unwrap_or(0.0);
    Some(Stats {
        puuid: Some(s("puuid")).filter(|p| !p.is_empty())?,
        name: s("name"),
        level: n("level"),
        tier: n("tier"),
        rank: s("rank"),
        rr: n("rr"),
        peak_tier: n("peak_tier"),
        peak: s("peak"),
        peak_act: s("peak_act"),
        act: s("act"),
        games: n("games"),
        wins: n("wins"),
        matches: n("matches"),
        kd: f("kd"),
        head: f("head"),
        at: n("at"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "00000000-1111-2222-3333-444444444444";

    /// As the service's documentation shows its answers.
    fn answers() -> (Value, Value, Value) {
        let game = |act: &str, k: i64, d: i64, shots: [i64; 3]| {
            json!({ "meta": { "mode": "Competitive", "season": { "short": act } }, "teams": { "red": 13, "blue": 9 },
                "stats": { "team": "Red", "kills": k, "deaths": d, "assists": 3, "shots": { "head": shots[0], "body": shots[1], "leg": shots[2] } } })
        };
        (
            json!({ "name": "Player", "tag": "0001", "account_level": 120, "region": "eu" }),
            json!({
                "account": { "name": "Player", "tag": "0001" },
                "current": { "tier": { "id": 15, "name": "Platinum 1" }, "rr": 45, "last_change": 18 },
                "latest_update": { "season": { "short": "e11a6" } },
                "peak": { "tier": { "id": 21, "name": "Ascendant 1" }, "season": { "short": "e8a2" } },
                "seasonal": [ { "season": { "short": "e11a5" }, "wins": 9, "games": 30 }, { "season": { "short": "e11a6" }, "wins": 22, "games": 43 } ]
            }),
            json!([game("e11a6", 20, 10, [10, 30, 10]), game("e11a6", 10, 20, [10, 30, 10]), game("e11a5", 99, 1, [99, 0, 0])]),
        )
    }

    #[test]
    fn reads_the_answers() {
        let (a, r, m) = answers();
        let s = read(&a, &r, &m);
        assert_eq!((s.name.as_str(), s.level, s.rank.as_str(), s.rr, s.tier), ("Player#0001", 120, "Platinum 1", 45, 15));
        assert_eq!((s.peak.as_str(), s.peak_act.as_str()), ("Ascendant 1", "e8a2"));
        // This season's only.
        assert_eq!((s.act.as_str(), s.wins, s.games, s.matches), ("e11a6", 22, 43, 2));
        assert_eq!((s.kd, s.head), (1.0, 20.0));
        // What the service doesn't have is left out, never a crash.
        assert_eq!(read(&Value::Null, &Value::Null, &Value::Null), Stats::default());
        assert_eq!(read(&Value::Null, &r, &Value::Null).name, "Player#0001");
        let kept = Stats { puuid: ID.into(), at: 5, ..s };
        assert_eq!(from_json(&to_json(&kept)), Some(kept));
    }

    #[test]
    fn finds_the_account() {
        let d = std::env::temp_dir().join(format!("inputforge-valorant-{}", std::process::id()));
        let ini = |t: &str| {
            std::fs::create_dir_all(d.join("WindowsClient")).unwrap();
            std::fs::write(d.join("WindowsClient").join("RiotLocalMachine.ini"), t).unwrap();
        };
        assert_eq!(current_in(&d), None);
        ini(&format!("[UserInfo]\r\nLastKnownUser={ID}\r\n"));
        assert_eq!(current_in(&d), Some(Account { puuid: ID.into(), region: String::new() }));
        std::fs::create_dir_all(d.join(format!("{ID}-eu"))).unwrap();
        assert_eq!(current_in(&d).unwrap().region, "eu");
        // Nothing that could change the link asked for.
        ini("LastKnownUser=../../../../x?y=00000000000000000000\r\n");
        assert_eq!(current_in(&d), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn keys() {
        assert_eq!(clean_key("  HDEV-12ab\r\nX: y "), "HDEV-12abXy");
    }

    /// Live: a made-up key and account are turned down as such.
    #[test]
    #[ignore]
    fn valorant_service_live() {
        let who = Account { puuid: ID.into(), region: "eu".into() };
        assert_eq!(fetch("HDEV-00000000-0000-0000-0000-000000000000", &who), Err(Problem::BadKey));
    }

    /// Live, and nothing about it printed: is an account found on this PC?
    #[test]
    #[ignore]
    fn valorant_here() {
        let a = current();
        println!("account: {}  region: {:?}", a.is_some(), a.map(|a| a.region));
    }
}
