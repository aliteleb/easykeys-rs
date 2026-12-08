//! Amazon Games: its own SQLite list of installed games
//! (%LOCALAPPDATA%\Amazon Games\Data\Games\Sql\GameInstallInfo.sqlite).

use super::super::{Found, Launch};
use super::{Scan, dir_exists};
use rusqlite::{Connection, OpenFlags};

pub fn scan() -> Scan {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else { return Ok(Vec::new()) };
    let file = std::path::PathBuf::from(base).join(r"Amazon Games\Data\Games\Sql\GameInstallInfo.sqlite");
    if !file.is_file() {
        return Ok(Vec::new());
    }
    // Read-only, so the Amazon app keeps its file to itself.
    let conn = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT Id, InstallDirectory, ProductTitle FROM DbSet WHERE Installed = 1").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1).unwrap_or_default(), r.get::<_, String>(2).unwrap_or_default())))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (id, dir, name) in rows.flatten() {
        if dir_exists(&dir) && !name.is_empty() {
            out.push(Found::new(id.clone(), &name, &dir, Launch::url(format!("amazon-games://play/{id}"))));
        }
    }
    Ok(out)
}
