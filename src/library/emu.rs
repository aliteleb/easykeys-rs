//! Emulated games (as Playnite's emulation, made simpler): the consoles and
//! emulators InputForge knows, finding the emulators on this PC, and the
//! game folders the user added, each with its console and emulator.
//!
//! A folder is set up once (emulation.json): its games are found on every
//! scan like any launcher's (sources/emulated.rs) and start through the
//! emulator, full screen.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A console. `exts`: its game files; `thumbs`: its libretro-thumbnails name (covers).
pub struct Platform {
    pub id: &'static str,
    pub name: &'static str,
    pub exts: &'static [&'static str],
    pub thumbs: &'static str,
    /// Words in a folder's name that point to it ("ps2", "playstation 2").
    pub words: &'static [&'static str],
}

pub const PLATFORMS: &[Platform] = &[
    Platform { id: "nes", name: "NES", exts: &["nes", "unf", "fds"], thumbs: "Nintendo - Nintendo Entertainment System", words: &["nes", "famicom"] },
    Platform { id: "snes", name: "Super Nintendo", exts: &["sfc", "smc"], thumbs: "Nintendo - Super Nintendo Entertainment System", words: &["snes", "super nintendo", "super famicom"] },
    Platform { id: "n64", name: "Nintendo 64", exts: &["n64", "z64", "v64"], thumbs: "Nintendo - Nintendo 64", words: &["n64", "nintendo 64"] },
    Platform { id: "gb", name: "Game Boy", exts: &["gb"], thumbs: "Nintendo - Game Boy", words: &["game boy", "gameboy"] },
    Platform { id: "gbc", name: "Game Boy Color", exts: &["gbc"], thumbs: "Nintendo - Game Boy Color", words: &["gbc", "game boy color"] },
    Platform { id: "gba", name: "Game Boy Advance", exts: &["gba"], thumbs: "Nintendo - Game Boy Advance", words: &["gba", "game boy advance"] },
    Platform { id: "nds", name: "Nintendo DS", exts: &["nds"], thumbs: "Nintendo - Nintendo DS", words: &["nds", "nintendo ds"] },
    Platform { id: "3ds", name: "Nintendo 3DS", exts: &["3ds", "cci", "cxi", "cia"], thumbs: "Nintendo - Nintendo 3DS", words: &["3ds"] },
    Platform { id: "gc", name: "GameCube", exts: &["gcm", "gcz", "rvz", "iso", "ciso"], thumbs: "Nintendo - GameCube", words: &["gamecube", "game cube", "ngc", "gcn"] },
    Platform { id: "wii", name: "Wii", exts: &["wbfs", "wad", "rvz", "iso"], thumbs: "Nintendo - Wii", words: &["wii"] },
    Platform { id: "wiiu", name: "Wii U", exts: &["wua", "wux", "wud", "rpx"], thumbs: "Nintendo - Wii U", words: &["wii u", "wiiu"] },
    Platform { id: "switch", name: "Nintendo Switch", exts: &["nsp", "xci"], thumbs: "", words: &["switch"] },
    Platform { id: "ps1", name: "PlayStation", exts: &["cue", "chd", "pbp", "m3u", "ecm"], thumbs: "Sony - PlayStation", words: &["ps1", "psx", "playstation 1", "playstation"] },
    Platform { id: "ps2", name: "PlayStation 2", exts: &["iso", "chd", "cso", "gz"], thumbs: "Sony - PlayStation 2", words: &["ps2", "playstation 2"] },
    Platform { id: "ps3", name: "PlayStation 3", exts: &["iso"], thumbs: "Sony - PlayStation 3", words: &["ps3", "playstation 3"] },
    Platform { id: "psp", name: "PSP", exts: &["iso", "cso", "pbp", "chd"], thumbs: "Sony - PlayStation Portable", words: &["psp", "playstation portable"] },
    Platform { id: "genesis", name: "Sega Genesis", exts: &["md", "gen", "smd"], thumbs: "Sega - Mega Drive - Genesis", words: &["genesis", "mega drive", "megadrive"] },
    Platform { id: "sms", name: "Sega Master System", exts: &["sms"], thumbs: "Sega - Master System - Mark III", words: &["master system", "sms"] },
    Platform { id: "dreamcast", name: "Dreamcast", exts: &["gdi", "cdi", "chd"], thumbs: "Sega - Dreamcast", words: &["dreamcast", "dc"] },
    Platform { id: "x360", name: "Xbox 360", exts: &["iso", "xex", "zar"], thumbs: "", words: &["xbox 360", "x360", "xbox360"] },
];

pub fn platform(id: &str) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|p| p.id == id)
}

/// An emulator: how to find it (its exe names), what it plays, and how to
/// start a game full screen (`{rom}` is the game's file, `{core}` RetroArch's core).
pub struct Emulator {
    pub id: &'static str,
    pub name: &'static str,
    pub exes: &'static [&'static str],
    pub platforms: &'static [&'static str],
    pub args: &'static str,
}

pub const EMULATORS: &[Emulator] = &[
    Emulator { id: "retroarch", name: "RetroArch", exes: &["retroarch.exe"], platforms: &["nes", "snes", "n64", "gb", "gbc", "gba", "nds", "genesis", "sms", "ps1", "psp", "dreamcast", "gc", "wii"], args: r#"-f -L "{core}" "{rom}""# },
    Emulator { id: "duckstation", name: "DuckStation", exes: &["duckstation-qt-x64-releaseltcg.exe", "duckstation-qt.exe", "duckstation.exe"], platforms: &["ps1"], args: r#"-batch -fullscreen -- "{rom}""# },
    Emulator { id: "pcsx2", name: "PCSX2", exes: &["pcsx2-qt.exe", "pcsx2-qtx64-avx2.exe", "pcsx2-qtx64.exe", "pcsx2.exe", "pcsx2x64.exe"], platforms: &["ps2"], args: r#"-fullscreen -nogui -- "{rom}""# },
    Emulator { id: "rpcs3", name: "RPCS3", exes: &["rpcs3.exe"], platforms: &["ps3"], args: r#"--no-gui "{rom}""# },
    Emulator { id: "ppsspp", name: "PPSSPP", exes: &["ppssppwindows64.exe", "ppssppwindows.exe"], platforms: &["psp"], args: r#"--fullscreen "{rom}""# },
    Emulator { id: "dolphin", name: "Dolphin", exes: &["dolphin.exe"], platforms: &["gc", "wii"], args: r#"-b -e "{rom}""# },
    Emulator { id: "cemu", name: "Cemu", exes: &["cemu.exe"], platforms: &["wiiu"], args: r#"-f -g "{rom}""# },
    Emulator { id: "ryujinx", name: "Ryujinx", exes: &["ryujinx.exe"], platforms: &["switch"], args: r#"--fullscreen "{rom}""# },
    Emulator { id: "xenia", name: "Xenia", exes: &["xenia_canary.exe", "xenia.exe"], platforms: &["x360"], args: r#"--fullscreen "{rom}""# },
    Emulator { id: "melonds", name: "melonDS", exes: &["melonds.exe"], platforms: &["nds"], args: r#""{rom}""# },
    Emulator { id: "azahar", name: "Azahar / Citra", exes: &["azahar.exe", "lime3ds.exe", "lime3ds-gui.exe", "citra-qt.exe", "citra.exe"], platforms: &["3ds"], args: r#""{rom}""# },
    Emulator { id: "mgba", name: "mGBA", exes: &["mgba.exe"], platforms: &["gb", "gbc", "gba"], args: r#"-f "{rom}""# },
    Emulator { id: "snes9x", name: "Snes9x", exes: &["snes9x-x64.exe", "snes9x.exe"], platforms: &["snes"], args: r#"-fullscreen "{rom}""# },
    Emulator { id: "mesen", name: "Mesen", exes: &["mesen.exe"], platforms: &["nes", "snes", "gb", "gbc", "sms"], args: r#""{rom}" --fullscreen"# },
    Emulator { id: "project64", name: "Project64", exes: &["project64.exe"], platforms: &["n64"], args: r#""{rom}""# },
    Emulator { id: "flycast", name: "Flycast", exes: &["flycast.exe"], platforms: &["dreamcast"], args: r#""{rom}""# },
    Emulator { id: "redream", name: "Redream", exes: &["redream.exe"], platforms: &["dreamcast"], args: r#""{rom}""# },
];

pub fn emulator(id: &str) -> Option<&'static Emulator> {
    EMULATORS.iter().find(|e| e.id == id)
}

/// RetroArch's cores for each console, the best first.
fn cores(platform: &str) -> &'static [&'static str] {
    match platform {
        "nes" => &["mesen", "nestopia", "fceumm"],
        "snes" => &["snes9x", "bsnes", "mesen-s"],
        "n64" => &["mupen64plus_next", "parallel_n64"],
        "gb" | "gbc" => &["gambatte", "sameboy", "mgba"],
        "gba" => &["mgba", "vba_next"],
        "nds" => &["melondsds", "melonds", "desmume"],
        "genesis" | "sms" => &["genesis_plus_gx", "picodrive"],
        "ps1" => &["swanstation", "mednafen_psx_hw", "mednafen_psx", "pcsx_rearmed"],
        "psp" => &["ppsspp"],
        "dreamcast" => &["flycast"],
        "gc" | "wii" => &["dolphin"],
        _ => &[],
    }
}

// ---------------------------------------------------------------- settings

/// A folder of games and how they start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    pub dir: String,
    pub platform: String,
    pub emulator: String,
    /// The emulator's exe.
    pub exe: String,
    /// Its arguments, with `{rom}` for the game's file.
    pub args: String,
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub folders: Vec<Folder>,
    /// Emulators picked by hand (exe paths), beside those found.
    pub extra: Vec<String>,
}

fn settings_path() -> PathBuf {
    crate::data::data_dir().join("library").join("emulation.json")
}

pub fn settings() -> Settings {
    let Some(v) = std::fs::read(settings_path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return Settings::default();
    };
    let text = |f: &Value, k: &str| f[k].as_str().unwrap_or_default().to_string();
    Settings {
        folders: v["folders"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|f| Folder {
                        dir: text(f, "dir"),
                        platform: text(f, "platform"),
                        emulator: text(f, "emulator"),
                        exe: text(f, "exe"),
                        args: text(f, "args"),
                    })
                    .filter(|f| !f.dir.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        extra: v["extra"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
    }
}

pub fn save(s: &Settings) -> Result<(), String> {
    let p = settings_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&json!({
        "folders": s.folders.iter().map(|f| json!({"dir": f.dir, "platform": f.platform, "emulator": f.emulator, "exe": f.exe, "args": f.args})).collect::<Vec<_>>(),
        "extra": s.extra,
    }))
    .map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- finding emulators

/// An emulator on this PC.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: &'static str,
    pub exe: String,
}

/// Which known emulator an exe is (by its file name).
pub fn identify(exe: &str) -> Option<&'static Emulator> {
    let name = Path::new(exe).file_name()?.to_string_lossy().to_lowercase();
    EMULATORS.iter().find(|e| e.exes.contains(&name.as_str()))
}

/// The emulators installed here: in the usual places (a few folders deep),
/// Windows' program list, Steam's games, and the ones picked by hand.
pub fn find_emulators() -> Vec<Found> {
    // Each place with how deep to look: deep enough for "Emulators\PCSX2\pcsx2-qt.exe",
    // shallow where folders are many (finding takes a moment, not seconds).
    let mut roots: Vec<(PathBuf, u32)> = Vec::new();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    for k in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        roots.extend(env(k).map(|d| (d, 2)));
    }
    if let Some(l) = env("LOCALAPPDATA") {
        roots.push((l.join("Programs"), 2));
        roots.push((l.clone(), 1));
    }
    roots.extend(env("APPDATA").map(|d| (d, 1)));
    if let Some(h) = env("USERPROFILE") {
        for d in ["Desktop", "Downloads", "Documents", "Games", "Emulators"] {
            roots.push((h.join(d), 2));
        }
    }
    for drive in b'C'..=b'Z' {
        let d = PathBuf::from(format!("{}:\\", drive as char));
        if d.is_dir() {
            roots.push((d.clone(), 1));
            for sub in ["Emulators", "Emulator", "Games", "Emulation"] {
                roots.push((d.join(sub), 2));
            }
        }
    }
    if let Some(steam) = super::sources::steam_common() {
        roots.extend(steam.into_iter().map(|d| (d, 1)));
    }
    for p in super::reg::programs() {
        if !p.dir.is_empty() {
            roots.push((PathBuf::from(&p.dir), 0));
        }
    }
    let mut out: Vec<Found> = Vec::new();
    let mut add = |id: &'static str, exe: String| {
        if !out.iter().any(|f| f.exe.eq_ignore_ascii_case(&exe)) {
            out.push(Found { id, exe });
        }
    };
    for exe in settings().extra {
        if let Some(e) = identify(&exe)
            && Path::new(&exe).is_file()
        {
            add(e.id, exe);
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (r, depth) in roots {
        let key = format!("{}|{depth}", r.to_string_lossy().to_lowercase());
        if seen.insert(key) {
            walk(&r, depth, &mut |p| {
                if let Some(e) = identify(&p.to_string_lossy()) {
                    add(e.id, p.to_string_lossy().to_string());
                }
            });
        }
    }
    out.sort_by_key(|f| EMULATORS.iter().position(|e| e.id == f.id));
    out
}

/// Exe files up to `depth` folders down, skipping folders that never hold emulators.
fn walk(dir: &Path, depth: u32, f: &mut dyn FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten().take(400) {
        let Ok(t) = e.file_type() else { continue };
        let p = e.path();
        if t.is_dir() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            let skip = n.starts_with('.') || matches!(n.as_str(), "windows" | "microsoft" | "windowsapps" | "common files" | "node_modules" | "cache" | "temp" | "packages" | "steamapps" | "shaders" | "cores" | "system" | "saves" | "roms");
            if depth > 0 && !skip {
                walk(&p, depth - 1, f);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
            f(&p);
        }
    }
}

// ---------------------------------------------------------------- a new folder

/// What a folder seems to be: the console with the most game files there
/// (its name decides between consoles that share a kind of file).
pub fn guess_platform(dir: &str) -> Option<&'static str> {
    let mut counts: Vec<(usize, &'static str)> = PLATFORMS.iter().map(|p| (0, p.id)).collect();
    let mut any = 0;
    walk_files(Path::new(dir), 4, &mut |p| {
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        for (i, pl) in PLATFORMS.iter().enumerate() {
            if pl.exts.contains(&ext.as_str()) {
                counts[i].0 += 1;
                any += 1;
            }
        }
    });
    let name = words_of(dir);
    // Its name first: "PS2 Games" is a PlayStation 2 folder.
    let by_name = PLATFORMS
        .iter()
        .filter(|p| p.words.iter().any(|w| has_word(&name, w)))
        .max_by_key(|p| p.words.iter().filter(|w| has_word(&name, w)).map(|w| w.len()).max().unwrap_or(0));
    if let Some(p) = by_name {
        return Some(p.id);
    }
    if any == 0 {
        return None;
    }
    // Most files; files only one console uses count more.
    let unique = |id: &str| platform(id).map(|p| p.exts.iter().any(|e| PLATFORMS.iter().filter(|o| o.exts.contains(e)).count() == 1)).unwrap_or(false);
    counts.into_iter().filter(|(n, _)| *n > 0).max_by_key(|(n, id)| *n * if unique(id) { 2 } else { 1 }).map(|(_, id)| id)
}

/// A path as words, for telling its console by name.
fn words_of(dir: &str) -> String {
    dir.to_lowercase().replace(['_', '-', '.', '\\', '/', ':'], " ")
}

fn has_word(text: &str, word: &str) -> bool {
    let t = format!(" {} ", text.split_whitespace().collect::<Vec<_>>().join(" "));
    t.contains(&format!(" {word} "))
}

/// The arguments for an emulator and console (RetroArch: with its best core that's there).
pub fn args_for(emu: &Emulator, exe: &str, platform: &str) -> String {
    let mut args = emu.args.to_string();
    if args.contains("{core}") {
        let dir = Path::new(exe).parent().map(|d| d.join("cores")).unwrap_or_default();
        let list = cores(platform);
        let core = list.iter().find(|c| dir.join(format!("{c}_libretro.dll")).is_file()).or(list.first()).copied().unwrap_or("");
        args = args.replace("{core}", &dir.join(format!("{core}_libretro.dll")).to_string_lossy());
    }
    args
}

// ---------------------------------------------------------------- the games

/// A game file found in a folder.
pub struct Rom {
    pub path: String,
    pub name: String,
}

/// The games in a folder for a console: one entry per game (a playlist or
/// cue sheet rather than the files it lists, the first disc of several).
pub fn roms(dir: &str, platform: &str) -> Vec<Rom> {
    let Some(pl) = super::emu::platform(platform) else { return Vec::new() };
    let mut files: Vec<PathBuf> = Vec::new();
    if platform == "ps3" {
        // PS3 games are folders: <game>\PS3_GAME\USRDIR\EBOOT.BIN (or an .iso).
        walk_dirs(Path::new(dir), 3, &mut |d| {
            let eboot = d.join("PS3_GAME").join("USRDIR").join("EBOOT.BIN");
            if eboot.is_file() {
                files.push(eboot);
            }
        });
    }
    walk_files(Path::new(dir), 4, &mut |p| {
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if pl.exts.contains(&ext.as_str()) {
            files.push(p.to_path_buf());
        }
    });
    // Files a playlist or cue sheet already covers.
    let mut covered = std::collections::HashSet::new();
    for f in &files {
        let ext = f.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext == "m3u" || ext == "cue" || ext == "gdi" {
            let base = f.parent().unwrap_or(Path::new(""));
            for line in std::fs::read_to_string(f).unwrap_or_default().lines() {
                if let Some(name) = listed_file(line.trim(), &ext) {
                    covered.insert(base.join(name).to_string_lossy().to_lowercase());
                }
            }
        }
    }
    files.sort();
    let mut out: Vec<Rom> = Vec::new();
    for f in files {
        let path = f.to_string_lossy().to_string();
        if covered.contains(&path.to_lowercase()) {
            continue;
        }
        let stem = if platform == "ps3" && f.file_name().is_some_and(|n| n == "EBOOT.BIN") {
            f.ancestors().nth(3).and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
        } else {
            f.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
        };
        let name = clean_name(&stem);
        // Disc 2, 3…: the game is already there.
        if name.is_empty() || out.iter().any(|r| r.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        out.push(Rom { path, name });
    }
    out
}

/// The file a playlist line or cue sheet's FILE line names.
fn listed_file<'a>(line: &'a str, ext: &str) -> Option<&'a str> {
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if ext == "m3u" {
        return Some(line);
    }
    if ext == "gdi" {
        // "1 0 4 2352 track01.bin 0"
        return line.split_whitespace().nth(4).map(|n| n.trim_matches('"'));
    }
    let rest = line.strip_prefix("FILE ")?.trim();
    match rest.strip_prefix('"') {
        Some(q) => q.split('"').next(),
        None => rest.split_whitespace().next(),
    }
}

fn walk_files(dir: &Path, depth: u32, f: &mut dyn FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if depth > 0 {
                walk_files(&e.path(), depth - 1, f);
            }
        } else {
            f(&e.path());
        }
    }
}

fn walk_dirs(dir: &Path, depth: u32, f: &mut dyn FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            let p = e.path();
            f(&p);
            if depth > 0 {
                walk_dirs(&p, depth - 1, f);
            }
        }
    }
}

/// "Legend of Zelda, The - A Link to the Past (USA) (Rev 1) [!]" →
/// "The Legend of Zelda - A Link to the Past".
pub fn clean_name(stem: &str) -> String {
    let mut s = String::new();
    let mut depth = 0;
    for c in stem.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => s.push(c),
            _ => {}
        }
    }
    if !s.contains(' ') {
        s = s.replace(['_', '.'], " ");
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim().trim_matches(|c: char| c == '-' || c == ',' || c.is_whitespace()).to_string();
    // ", The" goes back to the front (before a subtitle when there is one).
    for art in ["The", "A", "An"] {
        let tag = format!(", {art}");
        if let Some(i) = s.find(&tag) {
            let rest = &s[i + tag.len()..];
            if rest.is_empty() || rest.starts_with(" -") || rest.starts_with(':') {
                return format!("{art} {}{}", &s[..i], rest);
            }
        }
    }
    s
}

/// A short stable id for a game file.
pub fn rom_id(platform: &str, path: &str) -> String {
    let h = path.to_lowercase().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    format!("{platform}-{h:016x}")
}

/// The game's console, from its id ("ps2-…").
pub fn platform_of(game_id: &str) -> Option<&'static Platform> {
    platform(game_id.split('-').next().unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn finding_speed() {
        let t = std::time::Instant::now();
        let f = find_emulators();
        eprintln!("found {:?} in {:?}", f, t.elapsed());
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("Legend of Zelda, The - A Link to the Past (USA) (Rev 1) [!]"), "The Legend of Zelda - A Link to the Past");
        assert_eq!(clean_name("God of War (USA)"), "God of War");
        assert_eq!(clean_name("Final Fantasy VII (USA) (Disc 1)"), "Final Fantasy VII");
        assert_eq!(clean_name("super_mario_world"), "super mario world");
        assert_eq!(clean_name("Gran Turismo 4"), "Gran Turismo 4");
    }

    #[test]
    fn folder_names() {
        assert!(has_word(&words_of(r"D:\Games\PS2_Games"), "ps2"));
        assert!(!has_word(&words_of(r"D:\Games\PS22"), "ps2"));
        assert_eq!(listed_file(r#"FILE "Crash (Track 1).bin" BINARY"#, "cue"), Some("Crash (Track 1).bin"));
    }
}
