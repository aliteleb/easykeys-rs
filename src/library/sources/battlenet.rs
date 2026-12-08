//! Battle.net: its games are in Windows' program list with an uninstall
//! command holding `--uid=<internal id>`. Battle.net starts a game by its
//! product code (`--exec="launch <code>"`), from Playnite's table.

use super::super::reg::Program;
use super::super::{Found, Launch, reg};
use super::{Scan, dir_exists, file_exists};

/// Internal id (the start of the uid) -> product code.
const PRODUCTS: [(&str, &str); 29] = [
    ("wow", "WoW"),
    ("diablo3", "D3"),
    ("s2", "S2"),
    ("s1", "S1"),
    ("hs_beta", "WTCG"),
    ("heroes", "Hero"),
    ("prometheus", "Pro"),
    ("viper", "VIPR"),
    ("odin", "ODIN"),
    ("w3", "W3"),
    ("lazarus", "LAZR"),
    ("zeus", "ZEUS"),
    ("wlby", "WLBY"),
    ("osi", "OSI"),
    ("rtro", "RTRO"),
    ("fore", "FORE"),
    ("anbs", "ANBS"),
    ("auks", "AUKS"),
    ("fen", "Fen"),
    ("d1", "D1"),
    ("w1r", "W1R"),
    ("w2r", "W2R"),
    ("gryphon", "GRY"),
    ("aris", "ARIS"),
    ("scorpio", "SCOR"),
    ("arkansas", "ARK"),
    ("libra", "LBRA"),
    ("pinta", "PNTA"),
    ("aqua", "AQUA"),
];

fn client(programs: &[Program]) -> String {
    let from_list = programs.iter().find(|p| p.name == "Battle.net" && !p.dir.is_empty()).map(|p| format!("{}\\Battle.net.exe", p.dir));
    from_list.filter(|p| file_exists(p)).unwrap_or_else(|| r"C:\Program Files (x86)\Battle.net\Battle.net.exe".into())
}

pub fn scan(programs: &[Program]) -> Scan {
    let mut out: Vec<Found> = Vec::new();
    let mut exe = None;
    for p in programs {
        if !p.uninstall.contains("Battle.net") || p.name.ends_with("Test") || p.name.ends_with("Beta") || p.name == "Battle.net" {
            continue;
        }
        let Some(uid) = reg::arg(&p.uninstall, "--uid=") else { continue };
        if !dir_exists(&p.dir) {
            continue;
        }
        let client = exe.get_or_insert_with(|| client(programs)).clone();
        let lower = uid.to_ascii_lowercase();
        // The longest matching id: "w1r" before "w1".
        let product = PRODUCTS.iter().filter(|(i, _)| lower.starts_with(i)).max_by_key(|(i, _)| i.len()).map(|(_, c)| *c);
        let (id, launch) = match product {
            Some(code) => (code.to_string(), Launch::file(&client, format!("--exec=\"launch {code}\""))),
            // A game newer than the table: Battle.net opens on it.
            None => (uid.clone(), Launch::file(&client, format!("--game={uid}"))),
        };
        if out.iter().any(|f| f.game_id == id) {
            continue;
        }
        out.push(Found::new(id, &p.name, &p.dir, launch).with_exe(&reg::icon_exe(&p.icon)));
    }
    Ok(out)
}
