//! library.db: the games, in SQLite, beside data.db. Kept apart from data.db
//! because it can hold thousands of rows and changes often (play time).

use super::{Game, Launch, LaunchKind, Source};
use rusqlite::{Connection, params};
use std::path::Path;

/// Bumped when the table changes; `open` brings older files up to date.
const VERSION: i32 = 7;

const COLUMNS: &str = "id, source, game_id, name, dir, installed, launch_kind, launch_target, launch_args, launch_dir, exe, added, last_played, playtime, plays, favorite, hidden, steam_id, description, genres, developer, year, art, meta, meta_at, description_ar, collections, rom, store, extra";

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    // WAL: a write never waits for a reader; NORMAL sync is safe with WAL and
    // much faster than FULL for the small, frequent writes (play time).
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=OFF;")?;
    let v: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v < 1 {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS games (
                id TEXT PRIMARY KEY,
                source TEXT NOT NULL,
                game_id TEXT NOT NULL,
                name TEXT NOT NULL,
                dir TEXT NOT NULL DEFAULT '',
                installed INTEGER NOT NULL DEFAULT 1,
                launch_kind INTEGER NOT NULL DEFAULT 0,
                launch_target TEXT NOT NULL DEFAULT '',
                launch_args TEXT NOT NULL DEFAULT '',
                launch_dir TEXT NOT NULL DEFAULT '',
                exe TEXT NOT NULL DEFAULT '',
                added INTEGER NOT NULL DEFAULT 0,
                last_played INTEGER NOT NULL DEFAULT 0,
                playtime INTEGER NOT NULL DEFAULT 0,
                plays INTEGER NOT NULL DEFAULT 0,
                favorite INTEGER NOT NULL DEFAULT 0,
                hidden INTEGER NOT NULL DEFAULT 0
            );",
        )?;
    }
    if v < 2 {
        // What phase 3 learns about each game (Steam store) and its pictures.
        conn.execute_batch(
            "ALTER TABLE games ADD COLUMN steam_id TEXT NOT NULL DEFAULT '';
             ALTER TABLE games ADD COLUMN description TEXT NOT NULL DEFAULT '';
             ALTER TABLE games ADD COLUMN genres TEXT NOT NULL DEFAULT '';
             ALTER TABLE games ADD COLUMN developer TEXT NOT NULL DEFAULT '';
             ALTER TABLE games ADD COLUMN year INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE games ADD COLUMN art INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE games ADD COLUMN meta INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE games ADD COLUMN meta_at INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if v < 3 {
        // Descriptions in both languages (the page shows the one in use);
        // genres are kept in English and translated on the page. Looked up again.
        conn.execute_batch(
            "ALTER TABLE games ADD COLUMN description_ar TEXT NOT NULL DEFAULT '';
             UPDATE games SET description_ar = description, description = '', genres = '', meta = 0;",
        )?;
    }
    if v < 4 {
        // The user's collections a game is in, one name per line.
        conn.execute_batch("ALTER TABLE games ADD COLUMN collections TEXT NOT NULL DEFAULT '';")?;
    }
    if v < 5 {
        // An emulated game's file.
        conn.execute_batch("ALTER TABLE games ADD COLUMN rom TEXT NOT NULL DEFAULT '';")?;
    }
    if v < 6 {
        // A game added by the user as owned on a store (its id there unknown).
        conn.execute_batch("ALTER TABLE games ADD COLUMN store TEXT NOT NULL DEFAULT '';")?;
    }
    if v < 7 {
        // More about each game (its publisher, date, features, links), as JSON.
        conn.execute_batch("ALTER TABLE games ADD COLUMN extra TEXT NOT NULL DEFAULT '';")?;
    }
    if v != VERSION {
        conn.execute_batch(&format!("PRAGMA user_version={VERSION}"))?;
    }
    Ok(conn)
}

/// Every game. Unknown sources (from a newer version) are skipped, not lost:
/// they stay in the file untouched.
pub fn load(conn: &Connection) -> rusqlite::Result<Vec<Game>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM games"))?;
    let rows = stmt.query_map([], |r| {
        let source: String = r.get(1)?;
        Ok(Source::from_id(&source).map(|source| Game {
            id: r.get(0).unwrap_or_default(),
            source,
            game_id: r.get(2).unwrap_or_default(),
            name: r.get(3).unwrap_or_default(),
            dir: r.get(4).unwrap_or_default(),
            installed: r.get(5).unwrap_or(true),
            launch: Launch {
                kind: if r.get::<_, i32>(6).unwrap_or(0) == 1 { LaunchKind::Url } else { LaunchKind::File },
                target: r.get(7).unwrap_or_default(),
                args: r.get(8).unwrap_or_default(),
                dir: r.get(9).unwrap_or_default(),
            },
            exe: r.get(10).unwrap_or_default(),
            added: r.get(11).unwrap_or(0),
            last_played: r.get(12).unwrap_or(0),
            playtime: r.get(13).unwrap_or(0),
            plays: r.get(14).unwrap_or(0),
            favorite: r.get(15).unwrap_or(false),
            hidden: r.get(16).unwrap_or(false),
            steam_id: r.get(17).unwrap_or_default(),
            description: r.get(18).unwrap_or_default(),
            genres: r.get(19).unwrap_or_default(),
            developer: r.get(20).unwrap_or_default(),
            year: r.get(21).unwrap_or(0),
            art: r.get(22).unwrap_or(0),
            meta: r.get(23).unwrap_or(0),
            meta_at: r.get(24).unwrap_or(0),
            description_ar: r.get(25).unwrap_or_default(),
            collections: r.get(26).unwrap_or_default(),
            rom: r.get(27).unwrap_or_default(),
            store: r.get(28).unwrap_or_default(),
            extra: r.get(29).unwrap_or_default(),
            sort: String::new(),
        }))
    })?;
    let mut out = Vec::new();
    for row in rows {
        if let Some(mut g) = row? {
            g.sort = super::sort_key(&g.name);
            out.push(g);
        }
    }
    Ok(out)
}

/// Writes these games (new or changed) and removes `gone`, in one transaction.
pub fn save(conn: &mut Connection, games: &[&Game], gone: &[String]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut put = tx.prepare_cached(&format!("INSERT OR REPLACE INTO games ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30)"))?;
        for g in games {
            put.execute(params![
                g.id,
                g.source.id(),
                g.game_id,
                g.name,
                g.dir,
                g.installed,
                if g.launch.kind == LaunchKind::Url { 1 } else { 0 },
                g.launch.target,
                g.launch.args,
                g.launch.dir,
                g.exe,
                g.added,
                g.last_played,
                g.playtime,
                g.plays,
                g.favorite,
                g.hidden,
                g.steam_id,
                g.description,
                g.genres,
                g.developer,
                g.year,
                g.art,
                g.meta,
                g.meta_at,
                g.description_ar,
                g.collections,
                g.rom,
                g.store,
                g.extra,
            ])?;
        }
        let mut del = tx.prepare_cached("DELETE FROM games WHERE id = ?1")?;
        for id in gone {
            del.execute([id])?;
        }
    }
    tx.commit()
}
