//! The statistics of the account signed in to the game, on its page
//! (VALORANT). With nothing to set up: its matches from the game's own log and
//! its rank from an open service, once the user asked for it
//! (library/valrecord.rs). With a key: more (library/valorant.rs). Asked for
//! when the page opens, at most every ten minutes; the last ones show at once
//! meanwhile.

use super::{Api, GameStat, Ui, spawn, with};
use crate::i18n::tr;
use crate::library::{self, Game, valorant, valrecord};
use crate::trf;
use serde_json::json;
use slint::Color;
use valorant::{Account, Problem, Stats};
use valrecord::{Rank, Record};

/// Where the user's key is kept in the settings.
pub const KEY: &str = "HenrikKey";
/// Whether the rank is asked for with no key.
pub const RANK: &str = "ValorantRank";
/// Seconds the numbers stay as they are.
const FRESH: i64 = 600;

#[derive(Default)]
pub struct State {
    /// The PC was looked at: `who` is the answer.
    looked: bool,
    who: Option<Account>,
    /// The rank is asked for.
    on: bool,
    record: Record,
    /// `valrecord::changes()` when that was read.
    seen: u64,
    key: String,
    stats: Option<Stats>,
    busy: bool,
    problem: Option<Problem>,
    tried: i64,
    /// Made-up numbers, for the page's picture.
    sample: bool,
}

pub fn wire(api: &Api) {
    api.on_game_acc_rank(|| {
        with(|u| {
            super::settings::set(u, RANK.into(), json!(true));
            u.g.acc.on = true;
            refresh(u, true);
        })
    });
    api.on_game_acc_site(|| crate::sysinfo::open_path(std::path::Path::new(valorant::KEY_PAGE)));
    api.on_game_acc_refresh(|| with(|u| refresh(u, true)));
}

/// A new key, or none ("").
pub fn set_key(u: &mut Ui, key: String) {
    super::settings::set(u, KEY.into(), json!(key));
    if key.is_empty() {
        u.g.acc.stats = None;
        spawn(valorant::forget, |_, _| {});
    }
    u.g.acc.key = key;
    u.g.acc.problem = None;
    refresh(u, true);
}

/// The game's page opened: whose account is it, and what was last known.
pub fn open(u: &mut Ui, g: &Game) {
    if !valorant::is_for(g) || u.g.acc.sample {
        return;
    }
    u.g.acc.key = u.doc["settings"][KEY].as_str().unwrap_or("").to_string();
    u.g.acc.on = super::truthy(&u.doc["settings"][RANK]);
    spawn(
        || {
            let seen = valrecord::changes();
            let who = valorant::current();
            let record = who.as_ref().map(valrecord::record).unwrap_or_default();
            (who, record, seen, valorant::saved())
        },
        |u, (who, record, seen, saved)| {
            let a = &mut u.g.acc;
            (a.looked, a.who, a.record) = (true, who, record);
            a.seen = seen.max(a.seen);
            if a.stats.is_none() {
                a.stats = saved;
            }
            render_here(u);
            refresh(u, false);
        },
    );
}

/// The library changed while the page is open: a match may have ended.
pub fn changed(u: &mut Ui) {
    let now = valrecord::changes();
    if u.g.acc.looked && !u.g.acc.sample && u.g.acc.seen != now {
        u.g.acc.seen = now;
        if let Some(g) = library::get(&u.arg) {
            open(u, &g);
        }
    }
}

fn render_here(u: &mut Ui) {
    if u.page == "game"
        && let Some(g) = library::get(&u.arg)
    {
        render(u, &g);
    }
}

/// Asks again: when asked to, or when the numbers are old. With a key it's
/// that service, without one the rank's (if the user wants it).
fn refresh(u: &mut Ui, asked: bool) {
    let a = &mut u.g.acc;
    let Some(who) = a.who.clone() else { return };
    if a.busy || a.sample {
        return;
    }
    let now = library::now();
    let at = if a.key.is_empty() { a.record.rank.as_ref().map(|r| r.at) } else { a.stats.as_ref().filter(|s| s.puuid == who.puuid).map(|s| s.at) };
    let fresh = at.is_some_and(|at| now - at < FRESH);
    if !asked && (fresh || now - a.tried < 60 || (a.key.is_empty() && !a.on)) {
        return;
    }
    a.busy = true;
    a.tried = now;
    let (key, on, old) = (a.key.clone(), a.on, a.stats.clone());
    render_here(u);
    spawn(
        move || {
            let record = valrecord::record(&who);
            let rank = (key.is_empty() && on).then(|| valrecord::rank(&who, &record.name));
            let stats = (!key.is_empty()).then(|| {
                valorant::fetch(&key, &who).map(|mut s| {
                    // The matches didn't come this time: the last ones stay.
                    if let Some(o) = old.filter(|o| s.matches == 0 && o.matches > 0 && o.puuid == s.puuid && o.act == s.act) {
                        (s.matches, s.kd, s.head) = (o.matches, o.kd, o.head);
                    }
                    valorant::save(&s);
                    s
                })
            });
            (key, record, rank, stats)
        },
        |u, (key, record, rank, stats)| {
            let a = &mut u.g.acc;
            a.busy = false;
            a.record = record;
            // Another key meanwhile: that one's answer is what counts.
            if a.key != key {
                return refresh(u, true);
            }
            a.problem = None;
            match rank {
                Some(Ok(r)) => a.record.rank = Some(r),
                Some(Err(p)) => a.problem = Some(p),
                None => {}
            }
            match stats {
                Some(Ok(s)) => a.stats = Some(s),
                Some(Err(p)) => a.problem = Some(p),
                None => {}
            }
            if let Some(p) = a.problem {
                crate::log::info(&format!("account statistics: {p:?}"));
            }
            render_here(u);
        },
    );
}

fn updated(at: i64) -> String {
    match (library::now() - at).max(0) / 60 {
        0 => tr("Updated just now"),
        m @ 1..=59 => trf!("Updated {} min ago", m),
        m => trf!("Updated {}", super::games::ago(library::now() - m * 60)),
    }
}

fn words(p: Problem) -> String {
    match p {
        Problem::BadKey => tr("The service didn't accept this key. Copy it again, whole."),
        Problem::Limit => tr("Asked too often. Try again in a minute."),
        Problem::NotFound => tr("The service doesn't know this account yet. Play a match, then refresh."),
        Problem::Offline => tr("Can't reach the service now. Try again later."),
    }
}

/// What the page shows: 0 nothing, 2 waiting, 3 the numbers, 4 only why there
/// are none.
pub fn render(u: &mut Ui, g: &Game) {
    let s = u.st();
    let a = &u.g.acc;
    if !valorant::is_for(g) || !a.looked {
        s.set_gd_acc(0);
        return;
    }
    let keyed = a.stats.as_ref().filter(|s| !a.key.is_empty() && a.problem != Some(Problem::BadKey) && a.who.as_ref().is_some_and(|w| w.puuid == s.puuid));
    let list = match keyed {
        Some(x) => rows(x),
        None => free(&a.record, a.on),
    };
    let problem = a.problem.map(words).unwrap_or_default();
    let (show, note) = if a.who.is_none() {
        (4, tr("Sign in to VALORANT on this PC once, and your account's numbers show here."))
    } else if !list.is_empty() {
        let at = keyed.map(|x| x.at).or(a.record.rank.as_ref().filter(|_| a.on).map(|r| r.at));
        (3, if problem.is_empty() { at.map(updated).unwrap_or_default() } else { problem })
    } else if a.busy {
        (2, String::new())
    } else {
        (4, if problem.is_empty() { tr("The matches you finish on this PC show here.") } else { problem })
    };
    // Nobody is asked about the user's account before they want it.
    let offer = a.who.as_ref().is_some_and(|w| !w.region.is_empty()) && a.key.is_empty() && !a.on;
    s.set_gd_acc(show);
    s.set_gd_acc_busy(a.busy);
    s.set_gd_acc_can(a.who.is_some());
    s.set_gd_acc_offer(offer);
    s.set_gd_acc_note(note.into());
    s.set_gd_acc_name(keyed.map(|x| x.name.as_str()).filter(|n| !n.is_empty()).unwrap_or(&a.record.name).into());
    s.set_gd_acc_rows(super::model(list));
}

fn row(label: String, value: String, note: String, tint: Color) -> GameStat {
    GameStat { label: label.into(), value: if value.is_empty() { "—".into() } else { value.into() }, note: note.into(), tint }
}

fn plain() -> Color {
    Color::from_rgb_u8(255, 255, 255)
}

/// What's known with no key: the rank (when it's asked for), then the newest
/// matches: how many were won, the last one, the map played most.
fn free(r: &Record, on: bool) -> Vec<GameStat> {
    let mut o = Vec::new();
    if on {
        let k = r.rank.clone().unwrap_or_default();
        let name = if r.rank.is_some() && k.tier < 3 { tr("Unranked") } else { k.name.clone() };
        let note = match k {
            Rank { tier: ..3, .. } => String::new(),
            Rank { change: 0, rr, .. } => format!("{rr} RR"),
            Rank { change, rr, .. } => format!("{rr} RR ({change:+})"),
        };
        o.push(row(tr("Rank"), name, note, tier_color(k.tier)));
    }
    let sum = r.sum();
    if let Some(m) = r.matches.first() {
        let (how, tint) = match m.won {
            1 => (tr("Won"), Color::from_rgb_u8(0x4f, 0xd6, 0x8c)),
            0 => (tr("Draw"), plain()),
            _ => (tr("Lost"), Color::from_rgb_u8(0xf0, 0x56, 0x6f)),
        };
        o.push(row(tr("Win rate"), format!("{:.0}%", sum.wins as f64 * 100.0 / sum.games as f64), trf!("Won {} of {}", sum.wins, sum.games), plain()));
        o.push(row(tr("Last match"), how, format!("{} · {}", m.map, super::games::ago(m.at)), tint));
        o.push(row(tr("Most played map"), sum.map, trf!("Won {} of {}", sum.map_wins, sum.map_games), plain()));
    }
    o
}

/// The six numbers a key brings.
fn rows(x: &Stats) -> Vec<GameStat> {
    let ranked = x.tier >= 3;
    let when = |yes: bool, t: String| if yes { t } else { String::new() };
    vec![
        row(tr("Rank"), if ranked { x.rank.clone() } else { tr("Unranked") }, when(ranked, format!("{} RR", x.rr)), tier_color(x.tier)),
        row(tr("Highest rank"), when(x.peak_tier >= 3, x.peak.clone()), when(x.peak_tier >= 3, x.peak_act.to_uppercase()), tier_color(x.peak_tier)),
        row(tr("Level"), when(x.level > 0, x.level.to_string()), String::new(), plain()),
        row(
            tr("Win rate"),
            when(x.games > 0, format!("{:.0}%", x.wins as f64 * 100.0 / x.games.max(1) as f64)),
            when(x.games > 0, trf!("{} of {} matches", x.wins, x.games)),
            plain(),
        ),
        row(tr("K/D"), when(x.matches > 0, format!("{:.2}", x.kd)), when(x.matches > 0, trf!("In {} matches", x.matches)), plain()),
        row(tr("Headshots"), when(x.matches > 0, format!("{:.1}%", x.head)), when(x.matches > 0, trf!("In {} matches", x.matches)), plain()),
    ]
}

/// About each rank's own colour, light enough to read on the page.
fn tier_color(tier: i64) -> Color {
    let c = match tier {
        3..=5 => 0xa8a8a8,
        6..=8 => 0xc79a5b,
        9..=11 => 0xd5dde0,
        12..=14 => 0xf0cf57,
        15..=17 => 0x59c7d6,
        18..=20 => 0xd49cf0,
        21..=23 => 0x4fd68c,
        24..=26 => 0xf0566f,
        27.. => 0xfff3a8,
        _ => 0xffffff,
    };
    Color::from_argb_encoded(0xff00_0000 | c)
}

/// The page with made-up numbers: "" with no key, "offer" before the rank is
/// asked for, "empty", "old", "none", "wait"; "key" and "bad" with a key.
pub fn shot(u: &mut Ui, look: &str) {
    let puuid = "sample".to_string();
    let now = library::now();
    let stats = Stats {
        puuid: puuid.clone(),
        name: "Player#0001".into(),
        level: 120,
        tier: 15,
        rank: "Platinum 1".into(),
        rr: 45,
        peak_tier: 21,
        peak: "Ascendant 1".into(),
        peak_act: "e8a2".into(),
        act: "e11a6".into(),
        games: 43,
        wins: 22,
        matches: 41,
        kd: 1.04,
        head: 17.5,
        at: now - 300,
    };
    let play = |i: i64, map: &str, won: i64| valrecord::Match { id: i.to_string(), at: now - i * 40_000, map: map.into(), won };
    let rank = Rank { tier: 15, name: "Platinum 1".into(), rr: 45, change: -22, at: now - 300 };
    let bare = matches!(look, "empty" | "none" | "wait");
    u.g.acc = State {
        looked: true,
        sample: true,
        who: Some(Account { puuid, region: "eu".into() }),
        on: !matches!(look, "offer" | "empty"),
        record: Record {
            name: "Player#0001".into(),
            matches: if bare { Vec::new() } else { vec![play(1, "Bind", -1), play(2, "Haven", 1), play(3, "Corrode", 1), play(4, "Haven", 1), play(5, "Lotus", 0)] },
            rank: (!bare && look != "offer").then_some(rank),
        },
        key: if matches!(look, "key" | "bad") { "x".into() } else { String::new() },
        stats: (look == "key").then_some(stats),
        busy: look == "wait",
        problem: match look {
            "bad" => Some(Problem::BadKey),
            "old" => Some(Problem::Offline),
            "none" => Some(Problem::NotFound),
            _ => None,
        },
        ..Default::default()
    };
}
