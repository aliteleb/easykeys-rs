//! Looking for games on the disks themselves: those no launcher knows about
//! (copied over, unpacked, from an old Windows, bought outside the stores).
//!
//! Playnite lists every program under a folder and leaves the sorting to the
//! user. Here a game is told by what it's made of: its engine's files, the
//! stores' libraries, its data archives, and Windows' own list of programs it
//! treated as games. All of a game's programs count as one game, started by
//! the one that looks most like it.
//!
//! Speed: only names and sizes are read (a folder once), nothing is opened
//! but the few files that name a game; folders that never hold games are left
//! out, and inside a game only the parts where programs are.

use super::{Source, emu, reg, sources::manual};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Folders this far down a disk are the last looked at.
const DEEPEST: u32 = 9;
/// And this far down inside a game.
const DEEPEST_IN_GAME: u32 = 5;
/// From this on it's a game; from MAYBE on it's offered, not ticked.
const SURE: i32 = 3;
const MAYBE: i32 = 2;
/// So many folders in one place without a sign of a game: work, photos or a
/// backup, left there (a folder asked for by name is looked through whole).
const NOTHING: u32 = 2500;

/// A game found.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub exe: String,
    /// The game's own folder.
    pub dir: String,
    pub name: String,
    pub sure: bool,
    /// What it's made with ("Unity"), when known.
    pub engine: &'static str,
    /// Its number on Steam, when its files say it.
    pub appid: String,
}

/// A folder of console games found.
#[derive(Clone, Debug, PartialEq)]
pub struct Console {
    pub dir: String,
    pub platform: &'static str,
    pub count: usize,
}

/// A scan going on, shared with the window that shows it.
#[derive(Default)]
pub struct Progress {
    pub folders: AtomicU32,
    pub stop: AtomicBool,
    /// Threads still looking.
    pub left: AtomicU32,
    /// The folder being looked at.
    pub at: Mutex<String>,
    pub hits: Mutex<Vec<Hit>>,
    pub consoles: Mutex<Vec<Console>>,
    /// Games found that the library has already.
    pub known: AtomicU32,
}

// ---------------------------------------------------------------- the disks

pub struct Drive {
    /// "D:\".
    pub root: String,
    pub label: String,
    pub total: u64,
    pub used: u64,
    pub removable: bool,
}

/// The PC's disks (not network or CD ones).
pub fn drives() -> Vec<Drive> {
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    use windows::core::HSTRING;
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    let there = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if there & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let h = HSTRING::from(root.as_str());
        let kind = unsafe { GetDriveTypeW(&h) };
        if kind != FIXED && kind != REMOVABLE {
            continue;
        }
        let (mut total, mut free) = (0u64, 0u64);
        // An empty card reader answers here: not a disk now.
        if unsafe { GetDiskFreeSpaceExW(&h, None, Some(&mut total), Some(&mut free)) }.is_err() || total == 0 {
            continue;
        }
        let mut name = [0u16; 64];
        let _ = unsafe { GetVolumeInformationW(&h, Some(&mut name), None, None, None, None) };
        let end = name.iter().position(|c| *c == 0).unwrap_or(0);
        out.push(Drive { root, label: String::from_utf16_lossy(&name[..end]), total, used: total - free.min(total), removable: kind == REMOVABLE });
    }
    out
}

// ---------------------------------------------------------------- the scan

/// Threads for each disk. A hard disk answers several questions at once
/// faster than one after the other (it takes them in the order they lie on it).
const READERS: u32 = 6;

/// Looks through these disks or folders. Returns at once: the progress says
/// how far it is.
pub fn start(roots: Vec<String>) -> Arc<Progress> {
    let p = Arc::new(Progress::default());
    p.left.store(roots.len() as u32 * READERS, Ordering::Relaxed);
    let known = Arc::new(Known::now());
    let windows = Arc::new(windows_list());
    for root in roots {
        let root = PathBuf::from(root);
        let jobs = Arc::new(Jobs { list: Mutex::new((VecDeque::from([(root.clone(), 0)]), 0)), more: Condvar::new() });
        for _ in 0..READERS {
            let (p, known, windows, jobs, root) = (p.clone(), known.clone(), windows.clone(), jobs.clone(), root.clone());
            let done = p.clone();
            let started = std::thread::Builder::new().name("deep scan".into()).spawn(move || {
                crate::priority::last();
                while let Some((dir, depth)) = jobs.next() {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Walk::run(&p, &known, &windows, &root, &jobs, &dir, depth)));
                    if r.is_err() {
                        crate::log::warn("deep scan: a folder couldn't be read to the end");
                    }
                    jobs.done();
                }
                p.left.fetch_sub(1, Ordering::AcqRel);
            });
            if started.is_err() {
                done.left.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
    p
}

/// The folders of a disk still to look in, each on its own: no game is
/// spread over two of them. And how many are being looked in.
struct Jobs {
    list: Mutex<(VecDeque<(PathBuf, u32)>, usize)>,
    more: Condvar,
}

impl Jobs {
    fn add(&self, dir: PathBuf, depth: u32) {
        self.list.lock().unwrap().0.push_back((dir, depth));
        self.more.notify_one();
    }

    /// The next one; None once there are none and none can come.
    fn next(&self) -> Option<(PathBuf, u32)> {
        let mut l = self.list.lock().unwrap();
        loop {
            if let Some(j) = l.0.pop_front() {
                l.1 += 1;
                return Some(j);
            }
            if l.1 == 0 {
                return None;
            }
            l = self.more.wait(l).unwrap();
        }
    }

    fn done(&self) {
        let mut l = self.list.lock().unwrap();
        l.1 -= 1;
        if l.1 == 0 && l.0.is_empty() {
            self.more.notify_all();
        }
    }
}

/// The library's games, for leaving out those it has.
#[derive(Default)]
struct Known {
    exes: Vec<String>,
    dirs: Vec<String>,
    rom_dirs: Vec<String>,
}

impl Known {
    fn now() -> Known {
        let mut k = Known::default();
        for g in super::games().iter() {
            if g.source == Source::Emulated {
                continue;
            }
            if !g.exe.is_empty() {
                k.exes.push(g.exe.to_lowercase());
            }
            if g.source != Source::Manual && g.installed && g.dir.len() > 3 {
                k.dirs.push(g.dir.to_lowercase());
            }
        }
        k.rom_dirs = emu::settings().folders.iter().map(|f| f.dir.trim_end_matches('\\').to_lowercase()).collect();
        k
    }

    fn has(&self, dir: &str) -> bool {
        let dir = dir.to_lowercase();
        self.exes.iter().any(|e| under(e, &dir)) || self.dirs.iter().any(|d| *d == dir || under(d, &dir) || under(&dir, d))
    }
}

/// Whether a path is inside a folder (both in lower case).
fn under(path: &str, dir: &str) -> bool {
    path.len() > dir.len() && path.starts_with(dir) && (dir.ends_with('\\') || path.as_bytes()[dir.len()] == b'\\')
}

/// The programs Windows treated as games (its Game Bar keeps them).
fn windows_list() -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(k) = reg::Key::open(reg::HKCU, r"System\GameConfigStore\Children", reg::View::Native) else { return out };
    for c in k.subkeys() {
        if let Some(exe) = k.sub(&c).and_then(|c| c.string("MatchedExeFullPath")).filter(|e| !e.is_empty()) {
            out.insert(exe.to_lowercase());
        }
    }
    out
}

/// A folder with programs in it, or signs of a game.
struct Place {
    dir: PathBuf,
    exes: Vec<Exe>,
    signs: Vec<Sign>,
    engine: &'static str,
}

struct Exe {
    name: String,
    size: u64,
    /// Its engine's data sits next to it under its name.
    paired: bool,
    /// Kept online only (OneDrive): opening it would download it.
    away: bool,
}

/// A sign that a folder is a game's, and how much it says.
type Sign = (&'static str, i32);

struct Walk<'a> {
    p: &'a Progress,
    known: &'a Known,
    windows: &'a HashSet<String>,
    places: Vec<Place>,
    /// Folders with console games: (folder, console, files).
    roms: Vec<(PathBuf, &'static str, usize)>,
    root: &'a Path,
    jobs: &'a Jobs,
    /// Folders of this one still to look in: (folder, how far down, and inside a game).
    next: VecDeque<(PathBuf, u32, Option<u32>)>,
    /// Folders since the last sign of a game.
    nothing: u32,
}

impl<'a> Walk<'a> {
    fn run(p: &'a Progress, known: &'a Known, windows: &'a HashSet<String>, root: &'a Path, jobs: &'a Jobs, dir: &Path, depth: u32) {
        let mut w = Walk { p, known, windows, places: Vec::new(), roms: Vec::new(), root, jobs, next: VecDeque::from([(dir.to_path_buf(), depth, None)]), nothing: 0 };
        // The nearest folders first: games are rarely far down.
        while let Some((dir, depth, game)) = w.next.pop_front() {
            if p.stop.load(Ordering::Relaxed) || (w.nothing > NOTHING && root.parent().is_none()) {
                break;
            }
            w.folder(&dir, depth, game);
        }
        w.finish();
    }

    /// Looks in a folder, and notes those inside it. `game`: how far down inside a game this is.
    fn folder(&mut self, dir: &Path, depth: u32, game: Option<u32>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let n = self.p.folders.fetch_add(1, Ordering::Relaxed);
        if n.is_multiple_of(64) {
            *self.p.at.lock().unwrap() = dir.to_string_lossy().to_string();
        }
        let mut files: Vec<File> = Vec::new();
        let mut subs: Vec<String> = Vec::new();
        for e in entries.flatten() {
            let Ok(t) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().to_string();
            // Links to other folders aren't dirs here: nothing is seen twice.
            if t.is_dir() {
                subs.push(name);
            } else if t.is_file() {
                use std::os::windows::fs::MetadataExt;
                // Windows gave these with the name: no more reading for them.
                let (size, attr) = e.metadata().map(|m| (m.file_size(), m.file_attributes())).unwrap_or((0, 0));
                files.push(File { low: name.to_lowercase(), name, size, away: attr & 0x0040_1000 != 0 });
            }
        }
        let here = look(&files, &subs);
        // Somebody's source code: programs in it are its own builds.
        let code = here.engine.is_empty()
            && (subs.iter().any(|s| matches!(s.as_str(), ".git" | ".svn" | ".vs" | "node_modules"))
                || here.exes.is_empty() && files.iter().any(|f| matches!(f.low.as_str(), "package.json" | "cargo.toml" | "pyproject.toml" | "composer.json" | "pom.xml") || f.low.ends_with(".sln")));
        if code && depth > 0 {
            return;
        }
        self.nothing += 1;
        for (platform, count) in console_files(&files) {
            self.nothing = 0;
            self.roms.push((dir.to_path_buf(), platform, count));
        }
        let strong = here.signs.iter().any(|s| s.1 >= SURE);
        if !here.signs.is_empty() {
            self.nothing = 0;
        }
        if !here.exes.is_empty() || !here.signs.is_empty() {
            self.places.push(Place { dir: dir.to_path_buf(), exes: here.exes, signs: here.signs, engine: here.engine });
        }
        let game = match game {
            Some(n) => Some(n + 1),
            None if strong => Some(0),
            None => None,
        };
        if depth >= DEEPEST || game.is_some_and(|n| n >= DEEPEST_IN_GAME) {
            return;
        }
        // Steam's own folder: only its games are of interest.
        let steam = files.iter().any(|f| f.low == "steam.exe") && subs.iter().any(|s| s.eq_ignore_ascii_case("steamapps"));
        let top = depth == 0 || container(dir);
        for s in subs {
            let low = s.to_lowercase();
            if skipped(&low, depth) || (steam && low != "steamapps") || (game.is_some() && data_folder(&low)) {
                continue;
            }
            if top {
                self.jobs.add(dir.join(&s), depth + 1);
            } else {
                self.next.push_back((dir.join(&s), depth + 1, game));
            }
        }
    }

    /// Makes games of the places seen.
    fn finish(self) {
        for g in group(self.places, self.root) {
            let dir = g.dir.to_string_lossy().to_string();
            // Programs lying about in "Downloads" aren't one game.
            if g.score(self.windows) < MAYBE || g.is_other() || (container(&g.dir) && g.dir != *self.root) || g.dir.parent().is_none() {
                continue;
            }
            if self.known.has(&dir) {
                self.p.known.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if let Some(h) = g.hit(self.windows) {
                let mut hits = self.p.hits.lock().unwrap();
                if !hits.iter().any(|x| x.exe.eq_ignore_ascii_case(&h.exe)) {
                    hits.push(h);
                }
            }
        }
        for c in console_folders(self.roms, self.root) {
            if !self.known.rom_dirs.iter().any(|d| *d == c.dir.to_lowercase() || under(&c.dir.to_lowercase(), d)) {
                let mut all = self.p.consoles.lock().unwrap();
                match all.iter_mut().find(|x| x.platform == c.platform && x.dir == c.dir) {
                    Some(x) => x.count += c.count,
                    None => all.push(c),
                }
            }
        }
    }
}

// ---------------------------------------------------------------- what a folder shows

struct File {
    name: String,
    low: String,
    size: u64,
    away: bool,
}

struct Look {
    exes: Vec<Exe>,
    signs: Vec<Sign>,
    engine: &'static str,
}

const MB: u64 = 1 << 20;

/// The programs in a folder, and the signs of a game in its files' names.
fn look(files: &[File], subs: &[String]) -> Look {
    let mut signs: Vec<Sign> = Vec::new();
    let mut engine = "";
    let mut sign = |s: Sign| {
        if !signs.contains(&s) {
            signs.push(s);
        }
    };
    let subs: Vec<String> = subs.iter().map(|s| s.to_lowercase()).collect();
    let sub = |n: &str| subs.iter().any(|s| s == n);
    let any_exe = files.iter().any(|f| f.low.ends_with(".exe"));
    for f in files {
        let n = f.low.as_str();
        let Some((stem, ext)) = n.rsplit_once('.') else { continue };
        match ext {
            "dll" => match n {
                "unityplayer.dll" | "gameassembly.dll" => {
                    engine = "Unity";
                    sign(("unity", 4));
                }
                "steam_api.dll" | "steam_api64.dll" | "steamclient64.dll" => sign(("steam", 3)),
                "galaxy.dll" | "galaxy64.dll" => sign(("gog", 3)),
                "onlinefix.dll" | "onlinefix64.dll" => sign(("online", 3)),
                "nvngx_dlss.dll" | "nvngx_dlssg.dll" => sign(("dlss", 3)),
                "bink2w64.dll" | "bink2w32.dll" | "binkw32.dll" | "binkw64.dll" => sign(("bink", 3)),
                "aksoundengine.dll" | "aksoundengineunity.dll" => sign(("wwise", 2)),
                "openal32.dll" | "soft_oal.dll" => sign(("openal", 1)),
                "sdl2.dll" | "sdl3.dll" | "sdl.dll" => sign(("sdl", 1)),
                "dinput8.dll" | "xinput9_1_0.dll" => sign(("input", 1)),
                "app.asar" => {}
                _ => {
                    if stem.starts_with("eossdk-win") {
                        sign(("eos", 3));
                    } else if stem.starts_with("oo2core_") {
                        sign(("oodle", 3));
                    } else if stem.starts_with("uplay_r") || (stem.starts_with("upc_r") && stem.contains("loader")) {
                        sign(("uplay", 3));
                    } else if stem.starts_with("rgss") {
                        engine = "RPG Maker";
                        sign(("rpgmaker", 4));
                    } else if stem.starts_with("amd_fidelityfx") || stem.starts_with("ffx_") {
                        sign(("fsr", 2));
                    } else if stem.starts_with("fmod") || stem.starts_with("libfmod") {
                        sign(("fmod", 2));
                    } else if stem.starts_with("physx") {
                        sign(("physx", 1));
                    } else if stem.starts_with("xinput1_") {
                        sign(("input", 1));
                    } else if stem.starts_with("d3dx9_") || stem.starts_with("d3dx10_") || stem.starts_with("d3dx11_") {
                        sign(("d3dx", 1));
                    } else if stem.starts_with("qt5core") || stem.starts_with("qt6core") {
                        sign(("qt", -1));
                    } else if stem.starts_with("python3") {
                        sign(("python", -1));
                    }
                }
            },
            "exe" => {
                if stem.ends_with("-win64-shipping") || stem.ends_with("-win32-shipping") || stem.ends_with("-wingdk-shipping") {
                    engine = "Unreal Engine";
                    sign(("unreal", 4));
                } else if stem == "rpg_rt" {
                    engine = "RPG Maker";
                    sign(("rpgmaker", 4));
                }
            }
            "txt" if n == "steam_appid.txt" => sign(("steam", 3)),
            "txt" if n == "gameinfo.txt" => sign(("source", 3)),
            "ini" if matches!(n, "steam_emu.ini" | "onlinefix.ini" | "codex.ini" | "cream_api.ini") => sign(("steam", 3)),
            "info" if stem.starts_with("goggame-") => sign(("gog", 3)),
            "win" if n == "data.win" && any_exe => {
                engine = "GameMaker";
                sign(("gamemaker", 4));
            }
            "pck" if files.iter().any(|x| x.low.strip_suffix(".exe") == Some(stem)) => {
                engine = "Godot";
                sign(("godot", 4));
            }
            "rgssad" | "rgss2a" | "rgss3a" => {
                engine = "RPG Maker";
                sign(("rpgmaker", 4));
            }
            "rpf" | "forge" | "bsa" | "ba2" | "vpk" | "utoc" | "psarc" => sign(("archives", 3)),
            "pak" | "big" | "wad" | "arc" | "bdt" | "pk3" | "pk4" if f.size > 60 * MB => sign(("archives", 3)),
            _ => {}
        }
    }
    if any_exe {
        if sub("renpy") {
            engine = "Ren'Py";
            sign(("renpy", 4));
        }
        if sub("www") && files.iter().any(|f| f.low == "nw.dll" || f.low == "package.json") {
            engine = "RPG Maker";
            sign(("rpgmaker", 3));
        }
        if sub("easyanticheat") || sub("battleye") {
            sign(("anticheat", 3));
        }
        if sub("_commonredist") || sub("commonredist") || sub("_redist") || sub("__installer") {
            sign(("redist", 2));
        }
        if sub("dosbox") {
            sign(("dosbox", 2));
        }
        let media = ["sound", "sounds", "music", "textures", "movies", "maps", "levels", "models", "savegames", "characters", "sfx", "bgm"];
        match media.iter().filter(|m| sub(m)).count() {
            0 => {}
            1 => sign(("media", 1)),
            2 => sign(("media", 2)),
            _ => sign(("media", 3)),
        }
        // A web page in a frame, as most programs are now.
        if files.iter().any(|f| f.low == "chrome_100_percent.pak") && !sub("www") {
            sign(("electron", -3));
        }
    }
    let exes: Vec<Exe> = files
        .iter()
        .filter(|f| f.low.ends_with(".exe") && f.size > 0)
        .map(|f| {
            let stem = f.low.trim_end_matches(".exe");
            let paired = sub(&format!("{stem}_data")) || files.iter().any(|x| x.low.strip_suffix(".pck") == Some(stem));
            Exe { name: f.name.clone(), size: f.size, paired, away: f.away }
        })
        .collect();
    // An older Unity game has no UnityPlayer.dll, only its data folder.
    if engine.is_empty() && exes.iter().any(|e| e.paired) && files.iter().any(|f| f.low.ends_with(".exe")) {
        engine = "Unity";
        sign(("unity", 4));
    }
    Look { exes, signs, engine }
}

/// Folders that hold folders of games (or of anything): a game's own folder
/// is never above one of these.
fn container(dir: &Path) -> bool {
    let Some(name) = dir.file_name() else { return true };
    let n = name.to_string_lossy().to_lowercase();
    matches!(
        n.as_str(),
        "program files" | "program files (x86)" | "programs" | "programdata" | "users" | "appdata" | "local" | "locallow" | "roaming" | "downloads" | "desktop" | "documents" | "onedrive" | "common" | "steamapps" | "apps"
    ) || games_folder(&n)
        || dir.parent().and_then(|p| p.file_name()).is_some_and(|p| p.eq_ignore_ascii_case("users"))
}

/// A folder kept for games: what's in it is probably one.
fn games_folder(low: &str) -> bool {
    // "Game" alone is a part of many games; kept for a folder of them only
    // when it's right on the disk, which `home` sees to.
    matches!(low, "games" | "my games" | "pc games" | "steam games" | "epic games" | "gog games" | "xboxgames" | "steamlibrary" | "old games" | "offline games" | "العاب" | "ألعاب" | "الالعاب" | "الألعاب" | "jeux" | "juegos" | "spiele") || low.ends_with(" games")
}

/// Folders that never hold games.
fn skipped(low: &str, depth: u32) -> bool {
    if low.starts_with('.') || low.starts_with('$') || low.starts_with("ue_") || low.starts_with("microsoft") {
        return true;
    }
    // Files to put over a game's own, not a game.
    if low.contains("online fix") || low.contains("onlinefix") || low.contains("online-fix") || matches!(low, "crack" | "cracks" | "nodvd" | "trainer" | "trainers") {
        return true;
    }
    if depth <= 1 && matches!(low, "intel" | "amd" | "nvidia" | "recovery" | "perflogs" | "programdata" | "msocache" | "drivers" | "boot" | "efi") {
        return true;
    }
    matches!(
        low,
        "windows"
            | "windows.old"
            | "winsxs"
            | "system volume information"
            | "windowsapps"
            | "windowspowershell"
            | "windows kits"
            | "windows defender"
            | "windows nt"
            | "common files"
            | "reference assemblies"
            | "nvidia corporation"
            | "dotnet"
            | "node_modules"
            | "__pycache__"
            | "site-packages"
            | "venv"
            | "package cache"
            | "temp"
            | "tmp"
            | "cache"
            | "caches"
            | "code cache"
            | "gpucache"
            | "shadercache"
            | "crashdumps"
            | "packages"
            | "playbackengines"
            | "android"
            | "gradle"
            | "obj"
            | "_commonredist"
            | "commonredist"
            | "_redist"
            | "redist"
            | "redistributables"
            | "__installer"
            | "directx"
            | "directxredist"
            | "vcredist"
            | "easyanticheat"
            | "battleye"
            | "inputforge"
            | "epic online services"
            | "riot client"
            | "ea desktop"
            | "gog galaxy"
            | "battle.net"
            | "unity hub"
            | "wallpaper_engine"
            | "steamworks shared"
    )
}

/// A game's data: large, and without its programs.
fn data_folder(low: &str) -> bool {
    low.ends_with("_data")
        || matches!(
            low,
            "content" | "data" | "assets" | "textures" | "sound" | "sounds" | "music" | "audio" | "movies" | "video" | "videos" | "localization" | "locale" | "locales" | "lang" | "languages" | "paks" | "maps" | "levels" | "models" | "shaders" | "mods" | "saves" | "savegames" | "docs" | "support" | "engine" | "mono" | "monobleedingedge" | "www" | "resources" | "streamingassets" | "plugins" | "scripts" | "fonts" | "d3d12"
        )
}

// ---------------------------------------------------------------- games out of places

struct Group {
    dir: PathBuf,
    places: Vec<Place>,
}

/// Parts of a game's folder that say nothing on their own ("Bin\x64").
fn part(low: &str) -> bool {
    matches!(
        low,
        "bin" | "bin32" | "bin64" | "bin_x64" | "binaries" | "win64" | "win32" | "wingdk" | "win_x64" | "x64" | "x86" | "x86_64" | "game" | "build" | "release" | "retail" | "system" | "windows" | "windowsnoeditor" | "main" | "app" | "exe" | "client" | "live" | "dx11" | "dx12" | "win" | "pc" | "files" | "program"
    )
}

/// The game's own folder, for a folder with its programs.
fn home(dir: &Path, root: &Path) -> PathBuf {
    let mut d = dir.to_path_buf();
    loop {
        let Some(up) = d.parent().map(Path::to_path_buf) else { return d };
        // Up to the folder below the disk (or the folder asked for), no further.
        if d == *root || up.parent().is_none() || up == *root && d != *root && up.file_name().is_none() || container(&up) {
            return d;
        }
        let low = d.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        // Unreal: Game\Project\Binaries\Win64, with Game\Engine beside Project.
        let unreal = dir != d && dir.strip_prefix(&d).is_ok_and(|r| r.to_string_lossy().to_lowercase().starts_with("binaries\\")) && up.join("Engine").is_dir();
        if !part(&low) && !unreal {
            return d;
        }
        d = up;
    }
}

/// Puts the places of one game together.
fn group(places: Vec<Place>, root: &Path) -> Vec<Group> {
    let mut by: HashMap<PathBuf, Vec<Place>> = HashMap::new();
    for p in places {
        by.entry(home(&p.dir, root)).or_default().push(p);
    }
    let mut all: Vec<Group> = by.into_iter().map(|(dir, places)| Group { dir, places }).collect();
    all.sort_by_key(|g| g.dir.as_os_str().len());
    let mut out: Vec<Group> = Vec::new();
    for g in all {
        // Inside another game's folder: a part of that one.
        match out.iter_mut().find(|o| g.dir.starts_with(&o.dir) && o.places.iter().any(|p| p.signs.iter().any(|s| s.1 >= SURE)) && !container(&o.dir)) {
            Some(o) => o.places.extend(g.places),
            None => out.push(g),
        }
    }
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    out
}

impl Group {
    fn score(&self, windows: &HashSet<String>) -> i32 {
        let mut signs: Vec<Sign> = self.places.iter().flat_map(|p| p.signs.iter().copied()).collect();
        signs.sort_unstable();
        signs.dedup();
        let mut n: i32 = signs.iter().map(|s| s.1).sum();
        if self.dir.parent().and_then(|p| p.file_name()).is_some_and(|p| {
            let p = p.to_string_lossy().to_lowercase();
            games_folder(&p) || p == "game"
        }) {
            n += 2;
        }
        if self.places.iter().any(|p| p.exes.iter().any(|e| windows.contains(&p.dir.join(&e.name).to_string_lossy().to_lowercase()))) {
            n += 2;
        }
        n
    }

    /// A launcher, an emulator, or another program made like a game.
    fn is_other(&self) -> bool {
        const OTHERS: [&str; 49] = [
            "steam", "epicgameslauncher", "redlauncher", "galaxyclient", "ealauncher", "eadesktop", "origin", "ubisoftconnect", "uplay", "battle.net", "riotclientservices", "launcherpatcher", "itch", "playnite.desktopapp", "xboxpcapp", "amazon games ui",
            "ld9boxsvc", "ldplayer", "dnplayer", "hd-player", "nox", "virtualbox", "vmware", "conemu", "conemu64", "conemu-cyg-64", "unrealpak", "repak", "umodel", "resourceexplorer", "obs64", "blender", "unity", "unrealeditor", "ue4editor", "discord", "wallpaper64",
            "rocknesx", "stella", "zsnes", "zsnesw", "visualboyadvance", "visualboyadvance-m", "fceux", "nestopia", "epsxe", "jnes", "mame", "mame64",
        ];
        self.places.iter().any(|p| {
            p.exes.iter().any(|e| {
                let low = e.name.to_lowercase();
                emu::identify(&low).is_some() || OTHERS.contains(&low.trim_end_matches(".exe"))
            })
        })
    }

    /// The game, with the program that starts it.
    fn hit(&self, windows: &HashSet<String>) -> Option<Hit> {
        let folder = self.dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut best: Option<(i32, &Place, &Exe)> = None;
        for p in &self.places {
            let down = p.dir.strip_prefix(&self.dir).map(|r| r.components().count() as i32).unwrap_or(0);
            for e in &p.exes {
                let stem = e.name.to_lowercase().trim_end_matches(".exe").to_string();
                if not_a_game(&stem) {
                    continue;
                }
                let mut n = 25 - 6 * down + (((e.size / (MB / 4)).max(1) as f32).log2() * 3.0).min(30.0) as i32;
                if like(&folder, &stem) {
                    n += 40;
                }
                if e.paired {
                    n += 30;
                }
                if stem.ends_with("-shipping") {
                    n += 20;
                }
                if windows.contains(&p.dir.join(&e.name).to_string_lossy().to_lowercase()) {
                    n += 30;
                }
                if stem.contains("launch") || stem.starts_with("start") {
                    n -= 15;
                }
                if stem.ends_with("32") || stem.ends_with("x86") {
                    n -= 5;
                }
                if stem.ends_with("vr") || ["old", "backup", "original", "bak"].iter().any(|w| stem.contains(w)) {
                    n -= 20;
                }
                // Something made for the game, or to get around its lock.
                if ["arabic", "patch", "trainer", "crack", "cheat", "modmanager"].iter().any(|w| stem.contains(w)) || stem.ends_with("reg") || stem.ends_with("trial") {
                    n -= 60;
                }
                if best.as_ref().is_none_or(|b| n > b.0) {
                    best = Some((n, p, e));
                }
            }
        }
        let (_, place, exe) = best?;
        let path = place.dir.join(&exe.name).to_string_lossy().to_string();
        let own = if exe.away { None } else { manual::version_name(&path) };
        let name = self.gog_name().unwrap_or_else(|| name(&folder, own.as_deref(), &path));
        // Its own folder says it; an Unreal game's starter sits above the rest.
        let engine = if place.engine.is_empty() { self.places.iter().map(|p| p.engine).find(|e| *e == "Unreal Engine").unwrap_or("") } else { place.engine };
        Some(Hit { sure: self.score(windows) >= SURE, exe: path, dir: self.dir.to_string_lossy().to_string(), name, engine, appid: self.appid().unwrap_or_default() })
    }

    /// Its number on Steam, from the files games (and their repacks) keep it in.
    fn appid(&self) -> Option<String> {
        let read = |p: PathBuf| std::fs::metadata(&p).ok().filter(|m| m.len() < 65536).and_then(|_| std::fs::read(&p).ok()).map(|b| String::from_utf8_lossy(&b).to_string());
        // 480 is Steam's sample, which copies pass themselves off as.
        let good = |s: &str| {
            let d: String = s.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            ((2..=8).contains(&d.len()) && d != "480").then_some(d)
        };
        let dirs = || std::iter::once(&self.dir).chain(self.places.iter().map(|p| &p.dir));
        for d in dirs() {
            for f in ["steam_appid.txt", "steam_settings/steam_appid.txt"] {
                if let Some(id) = read(d.join(f)).and_then(|t| good(&t)) {
                    return Some(id);
                }
            }
            for (f, key) in [("steam_emu.ini", "appid="), ("OnlineFix.ini", "realappid=")] {
                let Some(t) = read(d.join(f)) else { continue };
                if let Some(id) = t.lines().find_map(|l| l.to_lowercase().replace(' ', "").strip_prefix(key).and_then(good)) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// GOG's own note of the game's name.
    fn gog_name(&self) -> Option<String> {
        let file = std::fs::read_dir(&self.dir).ok()?.flatten().find(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.starts_with("goggame-") && n.ends_with(".info")
        })?;
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(file.path()).ok()?).ok()?;
        v["name"].as_str().map(super::clean_name).filter(|n| !n.is_empty())
    }
}

/// Programs that come with games and aren't them.
fn not_a_game(stem: &str) -> bool {
    const IN: [&str; 47] = [
        "unins", "setup", "install", "config", "redist", "vc_red", "dxweb", "dxcfg", "crash", "report", "helper", "update", "prereq", "cefprocess", "subprocess", "cefsharp", "webview", "touchup", "cleanup", "anticheat", "battleye", "beservice", "belauncher", "dedicated", "createdump", "quicksfv", "ffmpeg", "keygen", "activation", "diagnos", "fitgirl", "dodi", "socialclub", "overlay", "vconsole", "editor", "benchmark", "winrar", "language", "netfx", "oalinst", "physx", "guide", "manual", "soundtrack", "artbook", "browser",
    ];
    const IS: [&str; 27] = [
        "python", "pythonw", "zsync", "zsyncmake", "7z", "7za", "dotnet", "eac", "eaclauncher", "ealink", "upc", "server", "dosbox", "node", "nw", "java", "javaw", "curl", "wget", "gfwlivesetup", "openal", "directx", "dxdiag", "readme", "register", "tool", "pcchk",
    ];
    IN.iter().any(|w| stem.contains(w)) || IS.contains(&stem) || stem.ends_with("server") || stem.ends_with("tools") || stem.ends_with("tool")
}

fn plain(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Whether a program is named after its folder: "HollowKnight.exe" in "Hollow
/// Knight", or "gtav.exe" in "Grand Theft Auto V".
fn like(folder: &str, stem: &str) -> bool {
    let (f, s) = (plain(folder), plain(stem));
    if f.len() < 3 || s.len() < 3 {
        return false;
    }
    let first: String = folder.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).flat_map(char::to_lowercase).collect();
    f.contains(&s) || s.contains(&f) || (first.len() >= 3 && s.starts_with(&first))
}

// ---------------------------------------------------------------- its name

/// A game's name out of its folder's ("Hollow.Knight.v1.5.78 [FitGirl Repack]").
fn from_folder(folder: &str) -> String {
    let mut s = String::new();
    let mut depth = 0;
    for c in folder.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => s.push(c),
            _ => {}
        }
    }
    let words: String = if s.contains(' ') { s.replace('_', " ") } else { s.replace(['_', '.', '-'], " ") };
    let mut out: Vec<String> = Vec::new();
    for w in words.split_whitespace() {
        let low = w.to_lowercase();
        let b = low.as_bytes();
        let version = (b[0] == b'v' && b.get(1).is_some_and(u8::is_ascii_digit)) || (low.contains('.') && b[0].is_ascii_digit());
        let tag = matches!(
            low.as_str(),
            "repack" | "fitgirl" | "dodi" | "codex" | "cpy" | "empress" | "rune" | "skidrow" | "reloaded" | "plaza" | "goldberg" | "tenoke" | "flt" | "razor1911" | "hoodlum" | "elamigos" | "p2p" | "steamrip" | "steamrip.com" | "ankergames" | "gog-games" | "portable" | "x64" | "win64" | "win32" | "update" | "build" | "onlinefix" | "online-fix" | "multi"
        );
        // From the version on it's about the copy, not the game.
        if (version || tag) && !out.is_empty() {
            break;
        }
        out.push(w.to_string());
    }
    while out.last().is_some_and(|w| w.chars().all(|c| !c.is_alphanumeric())) {
        out.pop();
    }
    if out.len() > 2 && out[0].eq_ignore_ascii_case("copy") && out[1].eq_ignore_ascii_case("of") {
        out.drain(..2);
    }
    let mut s = out.join(" ");
    // "DeathStranding" is two words.
    if !s.contains(' ') && !s.is_ascii_digit_start() {
        let mut t = String::new();
        let chars: Vec<char> = s.chars().collect();
        for (i, c) in chars.iter().enumerate() {
            let before = i.checked_sub(1).map(|j| chars[j]);
            if before.is_some_and(|b| (b.is_lowercase() && (c.is_uppercase() || c.is_ascii_digit())) || (b.is_ascii_digit() && c.is_uppercase())) {
                t.push(' ');
            }
            t.push(*c);
        }
        s = t;
    }
    if !s.chars().any(char::is_uppercase) {
        s = s.split(' ').map(|w| w.chars().next().map(|f| f.to_uppercase().chain(w.chars().skip(1)).collect::<String>()).unwrap_or_default()).collect::<Vec<_>>().join(" ");
    }
    s
}

trait DigitStart {
    fn is_ascii_digit_start(&self) -> bool;
}

impl DigitStart for String {
    fn is_ascii_digit_start(&self) -> bool {
        self.as_bytes().first().is_some_and(u8::is_ascii_digit)
    }
}

/// The game's name: what its program calls itself, or its folder, whichever says more.
fn name(folder: &str, own: Option<&str>, exe: &str) -> String {
    let folder_name = from_folder(folder);
    let nothing = folder_name.len() < 2 || part(&folder_name.to_lowercase()) || folder_name.to_lowercase().starts_with("new folder");
    // An engine's or a wrapper's name isn't the game's.
    let own = own.map(|o| super::clean_name(o).trim_end_matches(" Application").to_string()).filter(|o| {
        let l = o.to_lowercase();
        o.len() > 1 && o.len() < 70 && !["unreal", "engine", "ue4", "ue5", "setup", "nwjs", "nw.js", "godot", "microsoft", "bootstrap", "launcher", "electron", "©"].iter().any(|w| l.contains(w))
    });
    match own {
        Some(o) if nothing => o,
        Some(o) => {
            let (f, p) = (plain(&folder_name), plain(&o));
            if f == p {
                // The same name: the one written in words.
                if o.contains(' ') || !folder_name.contains(' ') { o } else { folder_name }
            } else if p.contains(&f) || (!folder.contains(' ') && o.contains(' ')) {
                o
            } else {
                folder_name
            }
        }
        None if nothing => manual::name_from_path(exe),
        None => folder_name,
    }
}

// ---------------------------------------------------------------- console games

/// Kinds of file only one console's games are.
fn console_of(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "nes" => "nes",
        "sfc" | "smc" => "snes",
        "n64" | "z64" | "v64" => "n64",
        "gbc" => "gbc",
        "gba" => "gba",
        "nds" => "nds",
        "3ds" | "cci" | "cia" => "3ds",
        "gcz" => "gc",
        "wbfs" => "wii",
        "wua" | "wux" => "wiiu",
        "nsp" | "xci" => "switch",
        "cso" => "psp",
        "gdi" => "dreamcast",
        _ => return None,
    })
}

fn console_files(files: &[File]) -> Vec<(&'static str, usize)> {
    let mut out: Vec<(&'static str, usize)> = Vec::new();
    for f in files {
        // A few KB with such an ending is something else.
        let Some(p) = f.low.rsplit_once('.').and_then(|(_, e)| console_of(e)).filter(|_| f.size > 8 * 1024) else { continue };
        match out.iter_mut().find(|o| o.0 == p) {
            Some(o) => o.1 += 1,
            None => out.push((p, 1)),
        }
    }
    out
}

/// One folder for each console: the one all its games are in.
fn console_folders(roms: Vec<(PathBuf, &'static str, usize)>, root: &Path) -> Vec<Console> {
    let mut out: Vec<(PathBuf, &'static str, usize)> = Vec::new();
    for (dir, platform, n) in roms {
        match out.iter_mut().find(|o| o.1 == platform) {
            Some(o) => {
                while !dir.starts_with(&o.0) {
                    if !o.0.pop() {
                        break;
                    }
                }
                o.2 += n;
            }
            None => out.push((dir, platform, n)),
        }
    }
    // A disk's own top folder is too much to set up as a game folder.
    out.into_iter().filter(|o| o.0.parent().is_some() || o.0 == *root).map(|(d, platform, count)| Console { dir: d.to_string_lossy().trim_end_matches('\\').to_string(), platform, count }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk made up for a test, taken away after it.
    struct Disk(PathBuf);

    impl Disk {
        fn new(name: &str) -> Disk {
            let d = std::env::temp_dir().join(format!("inputforge-deep-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Disk(d)
        }

        fn put(&self, path: &str, bytes: usize) {
            let p = self.0.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![b'1'; bytes]).unwrap();
        }

        fn text(&self, path: &str, text: &str) {
            self.put(path, 0);
            std::fs::write(self.0.join(path), text).unwrap();
        }

        /// What a scan of it finds, knowing nothing of the PC's own games.
        fn scan(&self, known: Known) -> Progress {
            let p = Progress::default();
            let windows = HashSet::new();
            let jobs = Jobs { list: Mutex::new((VecDeque::from([(self.0.clone(), 0)]), 0)), more: Condvar::new() };
            while let Some((dir, depth)) = jobs.next() {
                Walk::run(&p, &known, &windows, &self.0, &jobs, &dir, depth);
                jobs.done();
            }
            p
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn games_among_programs() {
        let d = Disk::new("among");
        // Unity, with its crash reporter.
        d.put("Games/Hollow Knight/hollow_knight.exe", 4000);
        d.put("Games/Hollow Knight/UnityCrashHandler64.exe", 9000);
        d.put("Games/Hollow Knight/UnityPlayer.dll", 10);
        d.put("Games/Hollow Knight/hollow_knight_Data/level0", 10);
        // Unreal: a small starter on top, the game itself far down.
        d.put("Games/Pal.World.v0.3.5-FitGirl/Palworld.exe", 500);
        d.put("Games/Pal.World.v0.3.5-FitGirl/Engine/Binaries/x.dll", 5);
        d.put("Games/Pal.World.v0.3.5-FitGirl/Pal/Binaries/Win64/Palworld-Win64-Shipping.exe", 90000);
        d.put("Games/Pal.World.v0.3.5-FitGirl/unins000.exe", 90000);
        // Its programs two folders down, its Steam number beside them.
        d.put("Stuff/old pc/Elden Ring/Game/eldenring.exe", 9000);
        d.put("Stuff/old pc/Elden Ring/Game/steam_api64.dll", 10);
        d.text("Stuff/old pc/Elden Ring/Game/steam_appid.txt", "1245620\n");
        // Not games: a program, an Electron one, source code, an emulator.
        d.put("Program Files/Editor/editor.exe", 9000);
        d.put("Program Files/Editor/readme.txt", 10);
        d.put("Program Files/Chat/chat.exe", 9000);
        d.put("Program Files/Chat/chrome_100_percent.pak", 10);
        d.put("Program Files/Chat/SDL2.dll", 10);
        d.put("code/engine/.git/HEAD", 10);
        d.put("code/engine/out/steam_api64.dll", 10);
        d.put("code/engine/out/thing.exe", 10);
        d.put("Games/PCSX2/pcsx2-qt.exe", 10);
        d.put("Steam/steam.exe", 90000);
        d.put("Steam/steam_api64.dll", 10);
        // Files for a game that isn't here; and a game with its translation.
        d.put("Stuff/1 Online Fix/fix_launcher.exe", 90000);
        d.put("Stuff/1 Online Fix/steam_api64.dll", 10);
        d.put("Games/Tale/Tale Arabic.exe", 90000);
        d.put("Games/Tale/Tale_x64.exe", 9000);
        d.put("Games/Tale/bink2w64.dll", 10);
        // An old game in the games folder, with nothing telling: offered only.
        d.put("Games/Old Racer/racer.exe", 1000);
        let p = d.scan(Known::default());
        let mut hits = p.hits.into_inner().unwrap();
        hits.sort_by(|a, b| a.name.cmp(&b.name));
        let got: Vec<(&str, &str, bool, &str)> = hits.iter().map(|h| (h.name.as_str(), h.exe.rsplit('\\').next().unwrap().rsplit('/').next().unwrap(), h.sure, h.engine)).collect();
        assert_eq!(
            got,
            [
                ("Elden Ring", "eldenring.exe", true, ""),
                ("Hollow Knight", "hollow_knight.exe", true, "Unity"),
                ("Old Racer", "racer.exe", false, ""),
                ("Pal World", "Palworld.exe", true, "Unreal Engine"),
                ("Tale", "Tale_x64.exe", true, ""),
            ]
        );
        assert_eq!(hits[0].appid, "1245620");
        assert!(hits[0].dir.ends_with("Elden Ring"), "{}", hits[0].dir);
        assert!(hits[3].dir.ends_with("FitGirl"), "{}", hits[3].dir);
    }

    #[test]
    fn those_in_the_library_are_left_out() {
        let d = Disk::new("known");
        d.put("Games/One/one.exe", 100);
        d.put("Games/One/data.win", 100);
        d.put("Games/Two/bin/two.exe", 100);
        d.put("Games/Two/bin/steam_api.dll", 100);
        d.put("Games/Three/three.exe", 100);
        d.put("Games/Three/three.pck", 100);
        let at = |s: &str| d.0.join(s).to_string_lossy().to_lowercase().replace('/', "\\");
        let p = d.scan(Known { exes: vec![at("Games/One/one.exe")], dirs: vec![at("Games/Two")], rom_dirs: Vec::new() });
        let hits = p.hits.into_inner().unwrap();
        assert_eq!(hits.iter().map(|h| (h.name.as_str(), h.engine)).collect::<Vec<_>>(), [("Three", "Godot")]);
        assert_eq!(p.known.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn console_games() {
        let d = Disk::new("roms");
        for f in ["ROMs/GBA/A/a.gba", "ROMs/GBA/B/b.gba", "ROMs/GBA/c.gba", "ROMs/snes/d.sfc"] {
            d.put(f, 20000);
        }
        d.put("notes/readme.gba", 10);
        let mut c = d.scan(Known::default()).consoles.into_inner().unwrap();
        c.sort_by_key(|c| c.platform);
        assert_eq!(c.iter().map(|c| (c.platform, c.count, c.dir.rsplit('\\').next().unwrap())).collect::<Vec<_>>(), [("gba", 3, "GBA"), ("snes", 1, "snes")]);
    }

    #[test]
    fn names() {
        assert_eq!(from_folder("Hollow.Knight.v1.5.78.11833"), "Hollow Knight");
        assert_eq!(from_folder("Cyberpunk 2077 [FitGirl Repack]"), "Cyberpunk 2077");
        assert_eq!(from_folder("Red Dead Redemption 2 - v1.0.1436.28"), "Red Dead Redemption 2");
        assert_eq!(from_folder("DeathStranding"), "Death Stranding");
        assert_eq!(from_folder("GTA5"), "GTA5");
        assert_eq!(from_folder("celeste"), "Celeste");
        assert_eq!(name("RDR2", Some("Red Dead Redemption 2"), ""), "Red Dead Redemption 2");
        assert_eq!(name("Palworld", Some("Pal"), ""), "Palworld");
        assert_eq!(name("Hogwarts Legacy", Some("Phoenix"), ""), "Hogwarts Legacy");
        assert!(like("Grand Theft Auto V", "gtav") && like("Hollow Knight", "hollow_knight") && !like("Celeste", "launcher"));
    }

    /// The PC's own disks: `INPUTFORGE_DEEP=D:\;E:\` (all of them without it).
    #[test]
    #[ignore]
    fn this_pc() {
        let roots: Vec<String> = match std::env::var("INPUTFORGE_DEEP") {
            Ok(v) => v.split(';').map(String::from).collect(),
            Err(_) => drives().into_iter().map(|d| d.root).collect(),
        };
        let limit = std::time::Duration::from_secs(std::env::var("INPUTFORGE_DEEP_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(55));
        let t = std::time::Instant::now();
        for r in roots {
            let one = std::time::Instant::now();
            let p = start(vec![r.clone()]);
            while p.left.load(Ordering::Acquire) > 0 {
                if one.elapsed() > limit {
                    p.stop.store(true, Ordering::Relaxed);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            eprintln!("== {r} {} folders in {:.1} s{}, known {}", p.folders.load(Ordering::Relaxed), one.elapsed().as_secs_f32(), if p.stop.load(Ordering::Relaxed) { " (stopped)" } else { "" }, p.known.load(Ordering::Relaxed));
            for h in p.hits.lock().unwrap().iter() {
                eprintln!("{} {} | {} | {} | {}", if h.sure { "+" } else { "?" }, h.name, h.exe.strip_prefix(&h.dir).unwrap_or(&h.exe), h.engine, h.appid);
            }
            for c in p.consoles.lock().unwrap().iter() {
                eprintln!("c {} x{}", c.platform, c.count);
            }
        }
        eprintln!("all in {:.1} s", t.elapsed().as_secs_f32());
    }
}
