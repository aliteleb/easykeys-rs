//! What VALORANT's page shows with no key and nothing linked: the account's
//! matches, from the game's own plain log on this PC (map, won or lost), and
//! its rank, from two open services made for a stream's "!rank" command
//! (valorantrank.chat, and vaccie's when that one can't).
//!
//! The game keeps its last ten logs or so: what they say is kept here, so the
//! matches add up. Nothing else in them is read (they hold chat rooms and
//! addresses too).

use super::valorant::{Account, Problem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Matches kept for an account.
const KEEP: usize = 300;
/// Matches the page counts: the newest ones.
pub const COUNTED: usize = 20;

/// The maps, by the game's own name for them.
const MAPS: [(&str, &str); 13] = [
    ("Ascent", "Ascent"),
    ("Bonsai", "Split"),
    ("Canyon", "Fracture"),
    ("Duality", "Bind"),
    ("Foxtrot", "Breeze"),
    ("Infinity", "Abyss"),
    ("Jam", "Lotus"),
    ("Juliett", "Sunset"),
    ("Pitt", "Pearl"),
    ("Plummet", "Summit"),
    ("Port", "Icebox"),
    ("Rook", "Corrode"),
    ("Triad", "Haven"),
];
const RANKS: [&str; 8] = ["Iron", "Bronze", "Silver", "Gold", "Platinum", "Diamond", "Ascendant", "Immortal"];

/// A match that ended (the usual mode: ranked and unrated).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
    pub id: String,
    /// When it ended (seconds since 1970, UTC).
    pub at: i64,
    pub map: String,
    /// 1 won, 0 a draw, -1 lost.
    pub won: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rank {
    /// Riot's number for it (3 Iron 1 … 27 Radiant), 0 none.
    pub tier: i64,
    pub name: String,
    pub rr: i64,
    /// What the last ranked match gave or took.
    pub change: i64,
    pub at: i64,
}

/// An account's matches, newest first, and its rank.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// "Name#TAG", "" when no log said.
    pub name: String,
    pub matches: Vec<Match>,
    pub rank: Option<Rank>,
}

/// The newest matches, summed up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sum {
    pub games: i64,
    pub wins: i64,
    /// The map played most: its name, matches and wins.
    pub map: String,
    pub map_games: i64,
    pub map_wins: i64,
}

impl Record {
    pub fn sum(&self) -> Sum {
        let mut s = Sum::default();
        let mut maps: Vec<(&str, i64, i64)> = Vec::new();
        for m in self.matches.iter().take(COUNTED) {
            let won = (m.won > 0) as i64;
            s.games += 1;
            s.wins += won;
            match maps.iter_mut().find(|x| x.0 == m.map) {
                Some(x) => (x.1, x.2) = (x.1 + 1, x.2 + won),
                None => maps.push((&m.map, 1, won)),
            }
        }
        // The first of the same count: the one played last.
        if let Some(x) = maps.iter().rev().max_by_key(|x| x.1) {
            (s.map, s.map_games, s.map_wins) = (x.0.to_string(), x.1, x.2);
        }
        s
    }
}

// ---------------------------------------------------------------- the log

#[derive(Default)]
struct Kept {
    /// The logs read, and their size then.
    read: BTreeMap<String, u64>,
    people: BTreeMap<String, Record>,
}

/// One at a time: a game closing and its page opening can meet.
static LOCK: Mutex<()> = Mutex::new(());
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Goes up when a match came in.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn file() -> PathBuf {
    crate::data::data_dir().join("valorant-matches.json")
}

/// The account's record, after reading the logs that are new (blocks).
pub fn record(who: &Account) -> Record {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return Record::default() };
    record_in(&PathBuf::from(local).join("VALORANT").join("Saved").join("Logs"), &file(), who)
}

fn record_in(logs: &Path, file: &Path, who: &Account) -> Record {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut k = load(file);
    if read_new(logs, &mut k) {
        save(file, &k);
        CHANGES.fetch_add(1, Ordering::Relaxed);
    }
    k.people.remove(&who.puuid).unwrap_or_default()
}

/// The game closed: its log is read while it's there.
pub fn closed() {
    if let Some(who) = super::valorant::current() {
        record(&who);
    }
}

fn keep_rank(who: &Account, r: &Rank) {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut k = load(&file());
    k.people.entry(who.puuid.clone()).or_default().rank = Some(r.clone());
    save(&file(), &k);
}

/// Whether a log had something new to say.
fn read_new(logs: &Path, k: &mut Kept) -> bool {
    let mut there: Vec<(String, u64)> = std::fs::read_dir(logs)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name.starts_with("ShooterGame") && name.ends_with(".log")).then(|| Some((name, e.metadata().ok()?.len())))?
        })
        .collect();
    there.sort();
    let had = k.read.len();
    k.read.retain(|n, _| there.iter().any(|t| t.0 == *n));
    let mut new = k.read.len() != had;
    for (name, size) in there {
        if k.read.get(&name) == Some(&size) {
            continue;
        }
        let Ok(b) = std::fs::read(logs.join(&name)) else { continue };
        for (puuid, r) in read_log(&String::from_utf8_lossy(&b)) {
            let mine = k.people.entry(puuid).or_default();
            if !r.name.is_empty() {
                mine.name = r.name;
            }
            for m in r.matches {
                if !mine.matches.iter().any(|x| x.id == m.id) {
                    mine.matches.push(m);
                }
            }
            mine.matches.sort_by_key(|m| -m.at);
            mine.matches.truncate(KEEP);
        }
        k.read.insert(name, size);
        new = true;
    }
    new
}

/// The matches a log tells of, for each account that signed in.
fn read_log(text: &str) -> BTreeMap<String, Record> {
    let mut all: BTreeMap<String, Record> = BTreeMap::new();
    let mut who = String::new();
    let (mut map, mut usual) = (String::new(), false);
    // The match being played: its id, and the account's side in it.
    let (mut id, mut side) = (String::new(), "");
    let mut done: HashSet<String> = HashSet::new();
    for l in text.lines() {
        // "[2026.12.29-15.50.06:775][ 80]LogSomething: …"
        let Some(at) = l.starts_with("[20").then(|| l.find("]Log")).flatten() else { continue };
        let said = &l[at + 1..];
        if said.starts_with("LogMapLoadModel: Update:") {
            // Only in a match, where it says whose it is.
            let (Some(name), true) = (between(said, "?Name=", "?SubjectBase64="), said.contains("[Local World: TRUE")) else { continue };
            let Some(puuid) = between(said, "?SubjectBase64=", "?").and_then(account) else { continue };
            let tag = said.rsplit_once('#').map(|x| x.1.trim().trim_end_matches(']')).unwrap_or("");
            if !tag.is_empty() {
                all.entry(puuid.clone()).or_default().name = format!("{}#{tag}", name.trim());
            }
            who = puuid;
            map = between(said, "[Map Name: ", " ").unwrap_or("").to_string();
            usual = said.contains("/GameModes/Bomb/BombGameMode");
        } else if said.starts_with("LogRiotGamesApiClient:") && said.contains("@ares-coregame.") && said.ends_with("removed from join queue") {
            // Joining the match's rooms: everyone's, and the side's own.
            let Some((room, s)) = between(said, ", muc ", "@").and_then(|r| r.rsplit_once('-')) else { continue };
            if done.contains(room) {
                continue;
            }
            if id != room {
                (id, side) = (room.to_string(), "");
            }
            match s {
                "red" => side = "red",
                "blue" => side = "blue",
                _ => {}
            }
        } else if let Some(end) = said.strip_prefix("LogShooterGameState: Match Ended: ") {
            let state = between(end, "Completion State: '", "'").unwrap_or("");
            let winner = between(end, "Winning Team: '", "'").unwrap_or("").to_lowercase();
            let won = match winner.as_str() {
                w if !side.is_empty() && w == side => Some(1),
                "red" | "blue" => Some(-1),
                // Called off ("Remake") isn't a match.
                _ if state == "Completed" || state.contains("Draw") => Some(0),
                _ => None,
            };
            if let (Some(won), Some(at), true) = (won, secs(&l[1..]), usual && !side.is_empty() && !who.is_empty()) {
                let map = MAPS.iter().find(|m| m.0 == map).map(|m| m.1.to_string()).unwrap_or_else(|| map.clone());
                all.entry(who.clone()).or_default().matches.push(Match { id: id.chars().take(8).collect(), at, map, won });
            }
            done.insert(std::mem::take(&mut id));
            side = "";
        }
    }
    all
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let s = &s[s.find(a)? + a.len()..];
    Some(&s[..s.find(b)?])
}

/// An account's number, as the log writes it.
fn account(b64: &str) -> Option<String> {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let id = String::from_utf8(b).ok()?.to_lowercase();
    (id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then_some(id)
}

/// "2026.12.29-15.50.06…" (UTC) in seconds since 1970.
fn secs(s: &str) -> Option<i64> {
    let n: Vec<i64> = s.get(..19)?.split(['.', '-']).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let &[y, m, d, h, min, sec] = n.as_slice() else { return None };
    // Days since 1970, counting years from March.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some(days * 86400 + h * 3600 + min * 60 + sec)
}

fn load(file: &Path) -> Kept {
    let v: Value = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let n = |v: &Value| v.as_i64().unwrap_or(0);
    let people = v["people"].as_object().into_iter().flatten().map(|(id, p)| {
        let matches = p["matches"].as_array().into_iter().flatten();
        let r = &p["rank"];
        (
            id.clone(),
            Record {
                name: s(&p["name"]),
                matches: matches.map(|m| Match { id: s(&m["id"]), at: n(&m["at"]), map: s(&m["map"]), won: n(&m["won"]) }).collect(),
                rank: r.is_object().then(|| Rank { tier: n(&r["tier"]), name: s(&r["name"]), rr: n(&r["rr"]), change: n(&r["change"]), at: n(&r["at"]) }),
            },
        )
    });
    Kept { people: people.collect(), read: v["read"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0))).collect() }
}

fn save(file: &Path, k: &Kept) {
    let people: serde_json::Map<String, Value> = k
        .people
        .iter()
        .map(|(id, p)| {
            let matches: Vec<Value> = p.matches.iter().map(|m| json!({ "id": m.id, "at": m.at, "map": m.map, "won": m.won })).collect();
            let rank = p.rank.as_ref().map(|r| json!({ "tier": r.tier, "name": r.name, "rr": r.rr, "change": r.change, "at": r.at }));
            (id.clone(), json!({ "name": p.name, "matches": matches, "rank": rank }))
        })
        .collect();
    let _ = std::fs::write(file, json!({ "read": k.read, "people": people }).to_string());
}

// ---------------------------------------------------------------- the rank

/// The account's rank now, kept for next time (blocks).
pub fn rank(who: &Account, name: &str) -> Result<Rank, Problem> {
    if who.region.is_empty() {
        return Err(Problem::NotFound);
    }
    // The second is asked only when the first can't say.
    let r = ask_chat(who).or_else(|e| ask_vaccie(who, name).map_err(|_| e))?;
    let r = Rank { at: super::now(), ..r };
    keep_rank(who, &r);
    Ok(r)
}

fn get(url: &str) -> Result<String, Problem> {
    match crate::update::get_status(url, "Accept: text/plain\r\n") {
        Ok((200, b)) => Ok(String::from_utf8_lossy(&b).into_owned()),
        Ok((429, _)) => Err(Problem::Limit),
        _ => Err(Problem::Offline),
    }
}

fn ask_chat(who: &Account) -> Result<Rank, Problem> {
    let t = get(&format!("https://valorantrank.chat/puuid/{}/{}?mmrChange=true", who.region, who.puuid))?;
    from_chat(&t).ok_or(Problem::NotFound)
}

fn ask_vaccie(who: &Account, name: &str) -> Result<Rank, Problem> {
    let (name, tag) = name.rsplit_once('#').ok_or(Problem::NotFound)?;
    let (name, tag) = (super::steamstore::encode(name), super::steamstore::encode(tag));
    let t = get(&format!("https://vaccie.pythonanywhere.com/mmr/{name}/{tag}/{}", who.region))?;
    from_vaccie(&t).ok_or(Problem::NotFound)
}

/// "Name#TAG [Platinum 1] : 38 RR [-22]"; the change can be missing.
fn from_chat(t: &str) -> Option<Rank> {
    let (head, tail) = t.trim().rsplit_once(" RR")?;
    let (who, rr) = head.rsplit_once(" : ")?;
    let name = who.rsplit_once('[')?.1.trim_end_matches(']').trim();
    let change = tail.trim().trim_matches(['[', ']']);
    ranked(name, rr, change)
}

/// "Platinum 1, RR: 38 (-22)  (🛡️ 2)"; the best have a place: "Immortal 2 #5517, …".
fn from_vaccie(t: &str) -> Option<Rank> {
    let (name, rest) = t.trim().split_once(", RR: ")?;
    let rr = rest.split_whitespace().next()?;
    let change = between(rest, "(", ")").unwrap_or("");
    ranked(name.split(" #").next()?, rr, change)
}

fn ranked(name: &str, rr: &str, change: &str) -> Option<Rank> {
    // Something else said in the rank's place isn't shown as one.
    let tier = tier(name).or_else(|| name.to_lowercase().starts_with("unra").then_some(0))?;
    Some(Rank { tier, name: name.to_string(), rr: rr.trim().parse().ok()?, change: change.trim().trim_start_matches('+').parse().unwrap_or(0), at: 0 })
}

/// "Platinum 1" → 15.
fn tier(name: &str) -> Option<i64> {
    if name == "Radiant" {
        return Some(27);
    }
    let (rank, step) = name.split_once(' ')?;
    let i = RANKS.iter().position(|r| *r == rank)? as i64;
    let step: i64 = step.trim().parse().ok().filter(|n| (1..=3).contains(n))?;
    Some(3 + i * 3 + step - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "00000000-1111-2222-3333-444444444444";

    fn who() -> Account {
        Account { puuid: ID.into(), region: "eu".into() }
    }

    /// A match as the game writes it: the rooms, the map, the end.
    fn game(n: u32, side: &str, map: &str, mode: &str, end: &str) -> String {
        use base64::Engine;
        let me = base64::engine::general_purpose::STANDARD.encode(ID);
        let room = format!("{n:08}-aaaa-bbbb-cccc-dddddddddddd");
        let t = |min: u32| format!("[2026.12.29-15.{min:02}.06:775][ 80]");
        let join = |s: &str| format!("{}LogRiotGamesApiClient: Warning: [RiotGamesApi LogMessage] chat: chat: presence logging, muc {room}-{s}@ares-coregame.eu2.pvp.net removed from join queue\r\n", t(n));
        let mut o = join("all");
        if !side.is_empty() {
            o += &join(side);
        }
        o += &format!("{}LogMapLoadModel: Update: [Map Name: {map} | Changed: FALSE] [Local World: TRUE | Changed: TRUE] [URL: 1.2.3.4:7474/Game/Maps/{map}/{map}?Name=Some one ?SubjectBase64={me}?game=/Game/GameModes/{mode}.X_C#0001]\r\n", t(n));
        o += &format!("{}LogShooterGameState: Match Ended: Completion State: {end}\r\n", t(n + 30));
        // Leaving names the room again.
        o + &format!("{}LogRiotGamesApiClient: Warning: [RiotGamesApi LogMessage] chat: chat: presence logging, muc {room}-{side}@ares-coregame.eu2.pvp.net removed from leave queue\r\n", t(n + 30))
    }

    const BOMB: &str = "Bomb/BombGameMode";

    #[test]
    fn reads_the_log() {
        let text = [
            game(1, "red", "Duality", BOMB, "'Completed'. Winning Team: 'Red' (Defender)"),
            game(2, "blue", "Triad", BOMB, "'Completed'. Winning Team: 'Red' (Attacker)"),
            game(3, "red", "Triad", BOMB, "'VoteDraw'. Winning Team: 'null' (no role)"),
            game(4, "red", "Triad", BOMB, "'Remake'. Winning Team: 'null' (no role)"),
            // No sides, and another mode: neither counts, nor takes the last one's side.
            game(5, "", "Ascent", "Deathmatch/DeathmatchGameMode", "'Completed'. Winning Team: 'Red' (no role)"),
            game(6, "red", "HURM_Alley", "HURM/HURM_GameMode", "'Completed'. Winning Team: 'Red' (no role)"),
            game(7, "blue", "NewMap", BOMB, "'Surrendered'. Winning Team: 'Blue' (Attacker)"),
            "not a line of the game's\r\n[20".into(),
        ]
        .concat();
        let all = read_log(&text);
        let r = &all[ID];
        assert_eq!(r.name, "Some one#0001");
        let got: Vec<(&str, i64)> = r.matches.iter().map(|m| (m.map.as_str(), m.won)).collect();
        assert_eq!(got, [("Bind", 1), ("Haven", -1), ("Haven", 0), ("NewMap", 1)]);
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn times() {
        assert_eq!(secs("1970.01.01-00.00.00:000"), Some(0));
        assert_eq!(secs("2026.12.29-15.50.06:775"), Some(1_798_559_406));
        assert_eq!(secs("2024.02.29-00.00.01"), Some(1_709_164_801));
        assert_eq!(secs("20"), None);
    }

    #[test]
    fn adds_up_and_keeps() {
        let d = std::env::temp_dir().join(format!("inputforge-valrecord-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let kept = d.join("kept.json");
        let log = d.join("ShooterGame.log");
        assert_eq!(record_in(&d, &kept, &who()), Record::default());
        std::fs::write(&log, game(1, "red", "Duality", BOMB, "'Completed'. Winning Team: 'Red' (Defender)")).unwrap();
        assert_eq!(record_in(&d, &kept, &who()).matches.len(), 1);
        // The next start keeps that log under another name, and writes a new one.
        std::fs::rename(&log, d.join("ShooterGame-backup-1.log")).unwrap();
        std::fs::write(&log, game(2, "red", "Triad", BOMB, "'Completed'. Winning Team: 'Blue' (Defender)")).unwrap();
        let r = record_in(&d, &kept, &who());
        assert_eq!(r.matches.iter().map(|m| (m.map.as_str(), m.won)).collect::<Vec<_>>(), [("Haven", -1), ("Bind", 1)]);
        // Both files gone: still known, and the rank stays with them.
        let mut k = load(&kept);
        k.people.get_mut(ID).unwrap().rank = Some(Rank { tier: 15, name: "Platinum 1".into(), rr: 38, change: -22, at: 9 });
        save(&kept, &k);
        std::fs::remove_file(&log).unwrap();
        std::fs::remove_file(d.join("ShooterGame-backup-1.log")).unwrap();
        let r = record_in(&d, &kept, &who());
        assert_eq!((r.matches.len(), r.rank.unwrap().change), (2, -22));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sums() {
        let m = |map: &str, won: i64| Match { map: map.into(), won, ..Default::default() };
        let r = Record { matches: vec![m("Bind", -1), m("Haven", 1), m("Corrode", 1), m("Haven", 0), m("Corrode", 1)], ..Default::default() };
        // Haven and Corrode twice each: the one played last.
        assert_eq!(r.sum(), Sum { games: 5, wins: 3, map: "Haven".into(), map_games: 2, map_wins: 1 });
        assert_eq!(Record::default().sum(), Sum::default());
        let many = Record { matches: vec![m("Bind", 1); 50], ..Default::default() };
        assert_eq!(many.sum().games, COUNTED as i64);
    }

    #[test]
    fn ranks() {
        let r = |tier: i64, name: &str, rr: i64, change: i64| Some(Rank { tier, name: name.into(), rr, change, at: 0 });
        assert_eq!(from_chat("Some [x] one#0001 [Platinum 1] : 38 RR [-22]"), r(15, "Platinum 1", 38, -22));
        assert_eq!(from_chat("a#1 [Radiant] : 512 RR [+19]\n"), r(27, "Radiant", 512, 19));
        assert_eq!(from_chat("a#1 [Immortal 3] : 120 RR"), r(26, "Immortal 3", 120, 0));
        assert_eq!(from_chat("a#1 [Unrated] : 0 RR [0]"), r(0, "Unrated", 0, 0));
        assert_eq!(from_chat("a#1 [null] : 0 RR"), None);
        assert_eq!(from_chat("Error: Either you haven't played any game recently"), None);
        assert_eq!(from_vaccie("Platinum 1, RR: 38 (-22)  (🛡️ 2)"), r(15, "Platinum 1", 38, -22));
        assert_eq!(from_vaccie("Immortal 2 #5517, RR: 135 (19)"), r(25, "Immortal 2", 135, 19));
        assert_eq!(from_vaccie("Riot account not found"), None);
        assert_eq!((tier("Iron 1"), tier("Ascendant 1"), tier("Gold 4"), tier("Wood 1")), (Some(3), Some(21), None, None));
    }

    /// Live, this PC's account: how much is found (no name printed).
    #[test]
    #[ignore]
    fn valorant_record_here() {
        let Some(who) = super::super::valorant::current() else { return println!("no account") };
        let kept = std::env::temp_dir().join(format!("inputforge-valrecord-here-{}.json", std::process::id()));
        let logs = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("VALORANT").join("Saved").join("Logs");
        let t = std::time::Instant::now();
        let r = record_in(&logs, &kept, &who);
        let first = t.elapsed();
        let t = std::time::Instant::now();
        assert_eq!(record_in(&logs, &kept, &who), r);
        println!("read in {first:?}, again in {:?}; named: {}", t.elapsed(), !r.name.is_empty());
        for m in &r.matches {
            println!("  {} {} {}", m.at, m.map, m.won);
        }
        println!("{:?}", r.sum());
        println!("first service:  {:?}\nsecond service: {:?}", ask_chat(&who), ask_vaccie(&who, &r.name));
        std::fs::remove_file(&kept).unwrap();
    }
}
