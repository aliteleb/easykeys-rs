//! Following a game while it runs, to count its play time.
//!
//! As Playnite's "folder" tracking: a game is running while any program from
//! its folder runs (a launcher's link starts the launcher first, and the game
//! some time later). Cheap while it runs: the thread sleeps on the processes'
//! handles and wakes once a minute to save the time so far, so a crash or a
//! power cut loses at most a minute. Looking for the processes (every second,
//! only right after starting) is the only part that reads the process list.

use super::launch::Started;
use super::{Game, Source};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForMultipleObjects};
use windows::core::PWSTR;

/// How long a launcher may take to bring its game up (updates, sign-in).
const SHOW_UP: Duration = Duration::from_secs(5 * 60);
/// A game handing over to another of its programs (launcher -> game, restart).
const HANDOVER: Duration = Duration::from_secs(3);
/// Play time is saved this often while the game runs.
const SAVE_EVERY_MS: u32 = 60_000;

/// The games running now (their programs were found).
fn sessions() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The games being followed: running, or started and not up yet (a launcher
/// can take minutes). Only the running ones show as playing.
fn followed() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Whether a game is followed already (running or on its way).
pub fn is_followed(id: &str) -> bool {
    followed().lock().unwrap().contains(id)
}

/// The games running now.
pub fn running() -> Vec<String> {
    sessions().lock().unwrap().iter().cloned().collect()
}

pub fn is_running(id: &str) -> bool {
    sessions().lock().unwrap().contains(id)
}

/// Follows a game InputForge just started. The handle joins when it ends.
pub fn follow(g: Game, started: Started) -> Option<std::thread::JoinHandle<()>> {
    spawn(g, Some(started))
}

/// Follows a game that was found running (started from its launcher).
pub fn noticed(g: Game) {
    spawn(g, None);
}

fn spawn(g: Game, started: Option<Started>) -> Option<std::thread::JoinHandle<()>> {
    if !followed().lock().unwrap().insert(g.id.clone()) {
        return None; // already followed
    }
    let id = g.id.clone();
    let h = std::thread::Builder::new().name("game".into()).spawn(move || {
        let id = g.id.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&g, started)));
        let was_up = sessions().lock().unwrap().remove(&id);
        followed().lock().unwrap().remove(&id);
        if r.is_err() {
            crate::log::warn(&format!("library: following {id} failed"));
        }
        if was_up {
            crate::events::emit(crate::events::Event::Library);
        }
    });
    match h {
        Ok(h) => Some(h),
        Err(_) => {
            followed().lock().unwrap().remove(&id);
            None
        }
    }
}

fn run(g: &Game, started: Option<Started>) {
    let watch = Watch::of(g, true);
    let launched = started.is_some();
    // 1. Wait for the game to show up.
    let deadline = Instant::now() + if launched { SHOW_UP } else { Duration::ZERO };
    let mut procs = loop {
        let mut found = watch.find();
        if found.is_empty()
            && watch.is_empty()
            && let Some(Started(Some(h))) = &started
        {
            // Nothing to look for in a folder: the program we started is the game.
            found.extend(Proc::dup(*h));
        }
        if !found.is_empty() {
            break found;
        }
        if Instant::now() >= deadline {
            if launched {
                crate::log::info(&format!("library: {} didn't show up in {} s", g.name, SHOW_UP.as_secs()));
            }
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    drop(started);

    // 2. Count while it runs.
    crate::log::info(&format!("library: playing {}", g.name));
    sessions().lock().unwrap().insert(g.id.clone());
    super::session_started(&g.id);
    crate::events::emit(crate::events::Event::Library);
    let start = Instant::now();
    let mut counted = Instant::now();
    loop {
        let ended = wait_all(&procs, SAVE_EVERY_MS);
        super::add_playtime(&g.id, counted.elapsed().as_secs() as i64);
        counted += Duration::from_secs(counted.elapsed().as_secs());
        if !ended {
            continue;
        }
        std::thread::sleep(HANDOVER);
        procs = watch.find();
        if procs.is_empty() {
            break;
        }
    }
    crate::log::info(&format!("library: {} closed after {} min", g.name, start.elapsed().as_secs() / 60));
    if super::valorant::is_for(g) {
        super::valrecord::closed();
    }
}

/// Whether every handle ended within `ms` (false: still running).
fn wait_all(procs: &[Proc], ms: u32) -> bool {
    let handles: Vec<HANDLE> = procs.iter().take(64).map(|p| p.0).collect();
    unsafe { WaitForMultipleObjects(&handles, true, ms) }.0 < WAIT_OBJECT_0.0 + handles.len() as u32
}

/// A process we can wait on, closed when dropped.
struct Proc(HANDLE);

impl Drop for Proc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Proc {
    /// Our own handle to the process `h` points at.
    fn dup(h: HANDLE) -> Option<Proc> {
        let pid = unsafe { windows::Win32::System::Threading::GetProcessId(h) };
        (pid != 0).then(|| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.ok().map(Proc)).flatten()
    }
}

/// What counts as the game running: programs in these folders, or this exe.
struct Watch {
    /// Lower case, ending in '\'.
    dirs: Vec<String>,
    exe: String,
}

impl Watch {
    /// `real`: also the folder's real place, which asks the disk (not for
    /// the quick check on every window change).
    fn of(g: &Game, real: bool) -> Watch {
        // An emulated game is its emulator running (the folder holds the game's file).
        if g.source == Source::Emulated {
            return Watch { dirs: Vec::new(), exe: g.exe.to_lowercase() };
        }
        let mut dirs = Vec::new();
        let dir = g.dir.trim_end_matches('\\');
        // A drive root ("D:\") would take in every program on it. A game added by
        // hand from a shared folder ("D:\Games\x.exe") is followed by its exe.
        let depth = dir.split('\\').filter(|s| !s.is_empty()).count();
        let use_dir = depth >= if g.source == Source::Manual { 3 } else { 2 };
        if use_dir {
            dirs.push(format!("{}\\", dir.to_lowercase()));
            // The folder's real place too (Xbox games sit behind links).
            if real && let Ok(real) = std::fs::canonicalize(dir) {
                let real = real.to_string_lossy().trim_start_matches(r"\\?\").trim_end_matches('\\').to_lowercase() + "\\";
                if !dirs.contains(&real) {
                    dirs.push(real);
                }
            }
        }
        let exe = if use_dir { String::new() } else { g.exe.to_lowercase() };
        Watch { dirs, exe }
    }

    fn is_empty(&self) -> bool {
        self.dirs.is_empty() && self.exe.is_empty()
    }

    fn matches(&self, path: &str) -> bool {
        let p = path.to_lowercase();
        let name = p.rsplit('\\').next().unwrap_or("");
        // A crash reporter can outlive the game; uninstallers aren't playing.
        if name.contains("crash") || name.starts_with("unins") {
            return false;
        }
        (!self.exe.is_empty() && p == self.exe) || self.dirs.iter().any(|d| p.starts_with(d))
    }

    /// The game's processes running now.
    fn find(&self) -> Vec<Proc> {
        if self.is_empty() {
            return Vec::new();
        }
        let me = std::process::id();
        let mut out = Vec::new();
        for pid in pids() {
            if pid == me || pid == 0 {
                continue;
            }
            let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) }) else { continue };
            let p = Proc(h);
            if image(h).is_some_and(|path| self.matches(&path)) {
                out.push(p);
            }
        }
        out
    }
}

/// The ids of every running process.
fn pids() -> Vec<u32> {
    let mut buf = vec![0u32; 1024];
    loop {
        let mut needed = 0u32;
        if unsafe { EnumProcesses(buf.as_mut_ptr(), (buf.len() * 4) as u32, &mut needed) }.is_err() {
            return Vec::new();
        }
        let n = needed as usize / 4;
        if n < buf.len() {
            buf.truncate(n);
            return buf;
        }
        buf.resize(buf.len() * 2, 0);
    }
}

/// A process's exe.
fn image(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// The installed game whose folder `path` (a program in front) is in, if any.
pub fn game_of<'a>(games: &'a [Game], path: &str) -> Option<&'a Game> {
    let p = path.to_lowercase();
    games
        .iter()
        // An emulator in front could be any of its games: only those started here count.
        .filter(|g| g.installed && !g.hidden && g.source != Source::Emulated)
        .filter(|g| Watch::of(g, false).matches(&p))
        // The deepest folder wins (a game inside another's folder).
        .max_by_key(|g| g.dir.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Found, Launch, new_game};

    #[test]
    fn folders_and_exes() {
        let steam = new_game(Source::Steam, Found::new("1", "A", r"G:\SteamLibrary\steamapps\common\A", Launch::url("steam://rungameid/1")));
        let w = Watch::of(&steam, false);
        assert!(w.matches(r"G:\SteamLibrary\steamapps\common\A\bin\a.exe"));
        assert!(!w.matches(r"G:\SteamLibrary\steamapps\common\AB\b.exe"));
        assert!(!w.matches(r"G:\SteamLibrary\steamapps\common\A\UnityCrashHandler64.exe"));
        // Added by hand from a shared folder: only its own exe.
        let manual = new_game(Source::Manual, Found::new("2", "B", r"D:\Games", Launch::file(r"D:\Games\b.exe", "")).with_exe(r"D:\Games\b.exe"));
        let w = Watch::of(&manual, false);
        assert!(w.matches(r"D:\Games\b.exe"));
        assert!(!w.matches(r"D:\Games\other.exe"));
        let games = vec![steam, manual];
        assert_eq!(game_of(&games, r"g:\steamlibrary\steamapps\common\a\a.exe").map(|g| g.name.as_str()), Some("A"));
        assert!(game_of(&games, r"C:\Windows\explorer.exe").is_none());
    }
}
