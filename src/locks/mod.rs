//! Who's using a file or a folder, when Windows won't delete or move it.
//!
//! PowerToys' File Locksmith asks for every open handle of every program and
//! copies each one to read its name: it opens all programs (games and their
//! guards too), can wait for ever on one of them, and shows nothing until
//! it's through. Here Windows is asked about the file itself, so no other
//! program is touched.
//!
//! That question takes a while (some 70 ms: Windows goes through its handles),
//! so a folder's files are first tried: one that someone keeps can't be opened
//! for deleting (a few microseconds each), and only those are asked about.
//! What lets others delete it, yet keeps its folder from being moved, is only
//! seen by asking about each (`closer`), when the quick look found no one.

pub mod close;
pub mod explorer;
pub mod win11;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::core::PCWSTR;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Has a window.
    App,
    /// Runs with no window of its own.
    Behind,
    Service,
    /// The desktop, the taskbar and the folder windows.
    Explorer,
    /// A part of Windows that it can't go on without.
    Windows,
    /// InputForge itself.
    Ours,
}

#[derive(Clone, Debug)]
pub struct Holder {
    pub pid: u32,
    /// When it started: numbers are used again.
    pub born: u64,
    pub name: String,
    pub path: String,
    /// Its window's title.
    pub title: String,
    /// The process its window belongs to (an app of many processes), and when
    /// that one started. Its own number when it has none.
    pub host: u32,
    pub host_born: u64,
    /// The app with a window that started it ("Windows Terminal").
    pub by: String,
    pub kind: Kind,
    /// (the service's own name, the one it's shown with)
    pub services: Vec<(String, String)>,
    /// What it's using, of what was asked about.
    pub items: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    /// Trying the files one by one.
    Looking,
    /// Nobody found: asking about each of them.
    Closer,
    Done,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub stage: Stage,
    /// Files and folders gone through, and (closer) how many there are.
    pub looked: usize,
    pub all: usize,
    pub holders: Vec<Holder>,
    /// The closer look was stopped before its end.
    pub cut: bool,
    /// What was asked about is still there.
    pub there: bool,
}

// ---------------------------------------------------------------- one file

const DELETE: u32 = 0x0001_0000;
const WRITE_DATA: u32 = 0x2;
const READ_ATTRIBUTES: u32 = 0x80;

/// The path as Windows takes it at any length.
fn wide(p: &Path) -> Vec<u16> {
    let s: Vec<u16> = p.as_os_str().encode_wide().collect();
    let has = |x: &str| s.starts_with(&x.encode_utf16().collect::<Vec<u16>>());
    let (head, skip) = if has(r"\\?\") || has(r"\\.\") {
        ("", 0)
    } else if has(r"\\") {
        (r"\\?\UNC\", 2)
    } else if s.get(1) == Some(&(b':' as u16)) {
        (r"\\?\", 0)
    } else {
        ("", 0)
    };
    head.encode_utf16().chain(s[skip..].iter().map(|c| if *c == b'/' as u16 { b'\\' as u16 } else { *c })).chain(Some(0)).collect()
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Opened so that everyone else can still do anything with it. The error is
/// Windows' number.
fn open(p: &Path, access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Result<Handle, u32> {
    let w = wide(p);
    unsafe { CreateFileW(PCWSTR(w.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL | flags, None) }
        .map(Handle)
        .map_err(|e| (e.code().0 & 0xFFFF) as u32)
}

/// The programs using it, by number. None: it couldn't be asked about.
pub fn users(p: &Path) -> Option<Vec<u32>> {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationFile(file: HANDLE, status: *mut [usize; 2], out: *mut u8, len: u32, class: u32) -> i32;
    }
    /// FileProcessIdsUsingFileInformation
    const WHO: u32 = 47;
    let h = open(p, READ_ATTRIBUTES, Default::default()).ok()?;
    // A count, then the numbers, each as wide as a pointer.
    let mut buf = vec![0usize; 512];
    for _ in 0..6 {
        let mut io = [0usize; 2];
        let r = unsafe { NtQueryInformationFile(h.0, &mut io, buf.as_mut_ptr() as _, (buf.len() * size_of::<usize>()) as u32, WHO) } as u32;
        match r {
            0 => {
                let n = (buf[0] as u32 as usize).min(buf.len() - 1);
                return Some(buf[1..=n].iter().map(|p| *p as u32).collect());
            }
            // More of them than fit.
            0xC000_0004 | 0x8000_0005 | 0xC000_0023 => buf.resize(buf.len() * 4, 0),
            _ => return None,
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Taken {
    No,
    Yes,
    /// It may not be opened by us at all.
    Unsure,
}

/// Programs and their parts: one that runs is only seen by opening it to write.
fn runs(p: &Path) -> bool {
    const KINDS: [&str; 13] = ["exe", "dll", "sys", "ocx", "cpl", "scr", "node", "pyd", "ax", "drv", "com", "mui", "asi"];
    p.extension().is_some_and(|e| KINDS.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// Whether someone keeps it from being deleted. Nothing is changed: it's
/// opened as for deleting, and closed again.
fn taken(p: &Path, dir: bool) -> Taken {
    let state = |access: u32| match open(p, access, FILE_FLAG_OPEN_REPARSE_POINT) {
        Ok(_) => Taken::No,
        // In use, locked, or its contents are (a program that runs).
        Err(32 | 33 | 1224) => Taken::Yes,
        // It went meanwhile.
        Err(2 | 3) => Taken::No,
        Err(_) => Taken::Unsure,
    };
    if dir || !runs(p) {
        return state(DELETE);
    }
    match state(DELETE | WRITE_DATA) {
        // Read-only, perhaps: what can be told without writing.
        Taken::Unsure if state(DELETE) == Taken::Yes => Taken::Yes,
        t => t,
    }
}

// ---------------------------------------------------------------- the search

/// What was asked for while it searches.
#[derive(Default)]
struct Ask {
    stop: AtomicBool,
    /// Leave the closer look, keep watching.
    enough: AtomicBool,
    again: AtomicBool,
}

/// A search that's on, and the watch over what it found. Let go of: it stops.
pub struct Search(Arc<Ask>);

impl Search {
    pub fn enough(&self) {
        self.0.enough.store(true, Ordering::Relaxed);
    }
    pub fn again(&self) {
        self.0.enough.store(true, Ordering::Relaxed);
        self.0.again.store(true, Ordering::Relaxed);
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

/// Looks for who's using `paths` (a folder: anything in it), then keeps
/// watching: `tell` is called as things come up, from a thread of its own.
pub fn search(paths: Vec<PathBuf>, tell: impl Fn(Report) + Send + Sync + 'static) -> Search {
    let ask = Arc::new(Ask::default());
    let a = ask.clone();
    let _ = std::thread::Builder::new().name("who uses it".into()).spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        watch(&paths, &a, &tell);
    });
    Search(ask)
}

/// Who uses what, and what's known of them.
#[derive(Default)]
struct Found {
    of: BTreeMap<u32, BTreeSet<PathBuf>>,
    known: HashMap<u32, Holder>,
    services: Option<HashMap<u32, Vec<(String, String)>>>,
}

impl Found {
    fn add(&mut self, p: &Path, pids: &[u32]) {
        for pid in pids {
            self.of.entry(*pid).or_default().insert(p.to_path_buf());
        }
    }

    /// The ones people can do something about first.
    fn list(&mut self) -> Vec<Holder> {
        let mut out = Vec::new();
        for (pid, items) in &self.of {
            if !self.known.contains_key(pid) {
                let services = self.services.get_or_insert_with(close::services);
                let h = about(*pid, services.get(pid).cloned().unwrap_or_default());
                self.known.insert(*pid, h);
            }
            let mut h = self.known[pid].clone();
            h.items = items.iter().cloned().collect();
            out.push(h);
        }
        let order = |k: Kind| [Kind::App, Kind::Behind, Kind::Explorer, Kind::Service, Kind::Ours, Kind::Windows].iter().position(|x| *x == k).unwrap_or(9);
        out.sort_by(|a, b| (order(a.kind), a.name.to_lowercase(), a.pid).cmp(&(order(b.kind), b.name.to_lowercase(), b.pid)));
        out
    }
}

/// Parts of Windows that take it down with them.
const VITAL: [&str; 14] =
    ["system", "registry", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe", "fontdrvhost.exe", "dwm.exe", "memory compression", "secure system", "sihost.exe"];

/// What a program is and what it's called.
fn about(pid: u32, services: Vec<(String, String)>) -> Holder {
    let path = crate::engine::foreground::process_path(pid).unwrap_or_default();
    let file = Path::new(&path).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
    let titled = |pid: u32| close::windows_of(pid).into_iter().map(close::title_of).find(|t| !t.is_empty()).unwrap_or_default();
    let (mut title, mut host, mut by) = (titled(pid), pid, String::new());
    // One of an app's many processes, or something started from another app.
    if title.is_empty() && services.is_empty() && !path.is_empty() {
        let mut at = pid;
        for _ in 0..8 {
            let Some(p) = crate::mixer::parent(at) else { break };
            let Some(its) = crate::engine::foreground::process_path(p) else { break };
            if its.to_lowercase().ends_with("\\explorer.exe") {
                break;
            }
            at = p;
            let t = titled(p);
            if t.is_empty() {
                continue;
            }
            if its.eq_ignore_ascii_case(&path) {
                (title, host) = (t, p);
            } else {
                by = crate::mixer::name_of(p, &its);
            }
            break;
        }
    }
    let kind = if pid == std::process::id() {
        Kind::Ours
    } else if pid <= 4 || VITAL.contains(&file.as_str()) || close::vital(pid) == Some(true) || services.iter().any(|s| close::vital_service(&s.0)) {
        Kind::Windows
    } else if !services.is_empty() {
        Kind::Service
    } else if file == "explorer.exe" {
        Kind::Explorer
    } else if path.is_empty() && VITAL.contains(&close::image_name(pid).to_lowercase().as_str()) {
        Kind::Windows
    } else if !title.is_empty() {
        Kind::App
    } else {
        Kind::Behind
    };
    let name = match kind {
        Kind::Ours => "InputForge".to_string(),
        Kind::Explorer => crate::i18n::tr("File Explorer"),
        Kind::Service if services.len() == 1 => services[0].1.clone(),
        Kind::Service => crate::i18n::tr("Windows services"),
        Kind::Windows if pid <= 4 => "Windows".to_string(),
        _ if path.is_empty() => close::image_name(pid),
        _ => crate::mixer::name_of(pid, &path),
    };
    let born = |p: u32| crate::mixer::started(p).unwrap_or(0);
    Holder { pid, born: born(pid), name, path, title, host, host_born: born(host), by, kind, services, items: Vec::new() }
}

/// Not here but in the cloud or on a phone: looking at it would bring it down.
fn elsewhere(attributes: u32) -> bool {
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_READ: u32 = 0x40_0000;
    const OFFLINE: u32 = 0x1000;
    attributes & (RECALL_ON_OPEN | RECALL_ON_READ | OFFLINE) != 0
}

/// How many are kept for the closer look.
const MOST: usize = 20_000;
/// So many files in use are each asked about; after that only the first few
/// of every folder (a game's folder can have thousands, all of one program).
const EACH: usize = 240;
const FEW: usize = 3;

/// How a look goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// Closer when nobody is found.
    First,
    /// Closer in any case: something still keeps it.
    Closely,
    /// After the ones found let go, to be sure: quick, and says nothing.
    Quiet,
}

struct Walk<'a> {
    how: How,
    ask: &'a Ask,
    tell: &'a (dyn Fn(Report) + Send + Sync),
    /// Folders to go into, and how many are being gone through.
    dirs: Mutex<Vec<PathBuf>>,
    busy: AtomicUsize,
    looked: AtomicUsize,
    /// Files in use that were asked about.
    asked: AtomicUsize,
    found: Mutex<Found>,
    told: Mutex<Instant>,
    /// For the closer look: (what goes first, when it was last changed).
    rest: Mutex<Vec<(u8, std::cmp::Reverse<SystemTime>, PathBuf)>>,
}

impl Walk<'_> {
    fn stopped(&self) -> bool {
        self.ask.stop.load(Ordering::Relaxed)
    }

    fn say(&self, stage: Stage, all: usize, now: bool) {
        if self.how == How::Quiet {
            return;
        }
        {
            let mut t = self.told.lock().unwrap();
            if !now && t.elapsed() < Duration::from_millis(120) {
                return;
            }
            *t = Instant::now();
        }
        let holders = self.found.lock().unwrap().list();
        if !self.stopped() {
            (self.tell)(Report { stage, looked: self.looked.load(Ordering::Relaxed), all, holders, cut: false, there: true });
        }
    }

    /// `here`: how many of its folder were asked about so far.
    fn look_at(&self, p: &Path, dir: bool, changed: SystemTime, here: &mut usize) {
        self.looked.fetch_add(1, Ordering::Relaxed);
        let t = taken(p, dir);
        if t == Taken::Yes {
            if *here >= FEW && self.asked.load(Ordering::Relaxed) >= EACH {
                return;
            }
            *here += 1;
            self.asked.fetch_add(1, Ordering::Relaxed);
            if let Some(pids) = users(p).filter(|v| !v.is_empty()) {
                let first = {
                    let mut f = self.found.lock().unwrap();
                    let n = f.of.len();
                    f.add(p, &pids);
                    f.of.len() != n
                };
                self.say(Stage::Looking, 0, first);
                return;
            }
        }
        let mut rest = self.rest.lock().unwrap();
        if rest.len() < MOST {
            let first = match t {
                Taken::No if dir => 1,
                Taken::No => 2,
                _ => 0,
            };
            rest.push((first, std::cmp::Reverse(changed), p.to_path_buf()));
        }
    }

    fn worker(&self) {
        loop {
            if self.stopped() {
                return;
            }
            let next = {
                let mut d = self.dirs.lock().unwrap();
                let n = d.pop();
                if n.is_some() {
                    self.busy.fetch_add(1, Ordering::SeqCst);
                }
                n
            };
            let Some(dir) = next else {
                // Others may still find folders.
                if self.busy.load(Ordering::SeqCst) == 0 && self.dirs.lock().unwrap().is_empty() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            self.enter(&dir);
            self.busy.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn enter(&self, dir: &Path) {
        let Ok(list) = std::fs::read_dir(dir) else { return };
        let mut here = 0;
        for e in list.flatten() {
            if self.stopped() {
                return;
            }
            let (Ok(kind), Ok(m)) = (e.file_type(), e.metadata()) else { continue };
            // A link leads out of the folder.
            if kind.is_symlink() || elsewhere(m.file_attributes()) {
                continue;
            }
            let p = e.path();
            self.look_at(&p, kind.is_dir(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH), &mut here);
            if kind.is_dir() {
                self.dirs.lock().unwrap().push(p);
            }
            self.say(Stage::Looking, 0, false);
        }
    }
}

fn threads(most: usize) -> usize {
    (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).clamp(2, most)
}

fn calmly() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// One whole look: who was found, how much was gone through, and whether it
/// was left before its end.
fn look(paths: &[PathBuf], ask: &Ask, tell: &(dyn Fn(Report) + Send + Sync), how: How) -> (Found, usize, bool) {
    let w = Walk {
        how,
        ask,
        tell,
        dirs: Mutex::default(),
        busy: AtomicUsize::new(0),
        looked: AtomicUsize::new(0),
        asked: AtomicUsize::new(0),
        found: Mutex::default(),
        told: Mutex::new(Instant::now()),
        rest: Mutex::default(),
    };
    w.say(Stage::Looking, 0, true);
    let mut folders = false;
    for p in paths {
        let Ok(m) = std::fs::metadata(p) else { continue };
        if m.is_dir() {
            folders = true;
            // (A disk itself can't be deleted: only what's on it.)
            if p.parent().is_some() {
                w.look_at(p, true, SystemTime::now(), &mut 0);
            }
            w.dirs.lock().unwrap().push(p.clone());
        } else {
            // Asked about as it is: who only reads it counts too.
            w.looked.fetch_add(1, Ordering::Relaxed);
            if let Some(pids) = users(p) {
                w.found.lock().unwrap().add(p, &pids);
            }
        }
    }
    if folders {
        std::thread::scope(|s| {
            for _ in 0..threads(6) {
                s.spawn(|| {
                    calmly();
                    w.worker();
                });
            }
        });
    }
    let mut cut = false;
    let nobody = w.found.lock().unwrap().of.is_empty();
    if folders && (how == How::Closely || (nobody && how == How::First)) && !w.stopped() {
        let mut rest = std::mem::take(&mut *w.rest.lock().unwrap());
        rest.sort();
        let all = rest.len();
        let whole = w.looked.swap(0, Ordering::Relaxed);
        w.say(Stage::Closer, all, true);
        let at = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads(4) {
                s.spawn(|| {
                    calmly();
                    while !w.stopped() && !ask.enough.load(Ordering::Relaxed) {
                        let Some((_, _, p)) = rest.get(at.fetch_add(1, Ordering::Relaxed)) else { return };
                        if let Some(pids) = users(p).filter(|v| !v.is_empty()) {
                            w.found.lock().unwrap().add(p, &pids);
                        }
                        w.looked.fetch_add(1, Ordering::Relaxed);
                        w.say(Stage::Closer, all, false);
                    }
                });
            }
        });
        cut = w.looked.load(Ordering::Relaxed) < all || whole > all;
        w.looked.store(whole, Ordering::Relaxed);
    }
    let n = w.looked.load(Ordering::Relaxed);
    (w.found.into_inner().unwrap(), n, cut)
}

/// The search, then an eye on what it found until it's let go of.
fn watch(paths: &[PathBuf], ask: &Ask, tell: &(dyn Fn(Report) + Send + Sync)) {
    let stopped = || ask.stop.load(Ordering::Relaxed);
    let mut how = How::First;
    loop {
        ask.enough.store(false, Ordering::Relaxed);
        ask.again.store(false, Ordering::Relaxed);
        let (mut found, looked, cut) = look(paths, ask, tell, how);
        if stopped() {
            return;
        }
        let done = |found: &mut Found| tell(Report { stage: Stage::Done, looked, all: looked, holders: found.list(), cut, there: paths.iter().any(|p| p.exists()) });
        done(&mut found);
        // A few files alone can be asked about again and again.
        let few = paths.len() <= 4 && paths.iter().all(|p| p.is_file());
        let mut asked = Instant::now();
        // Asking takes Windows a while: ten times as long is left between.
        let mut pause = Duration::from_millis(2500);
        loop {
            for _ in 0..6 {
                std::thread::sleep(Duration::from_millis(100));
                if stopped() {
                    return;
                }
            }
            if ask.again.load(Ordering::Relaxed) {
                how = How::Closely;
                break;
            }
            if found.of.is_empty() && !few {
                continue;
            }
            let left = if found.of.is_empty() { false } else { gone(&mut found) };
            if !left && asked.elapsed() < pause {
                continue;
            }
            let was: Vec<(u32, usize)> = found.of.iter().map(|(p, i)| (*p, i.len())).collect();
            let began = Instant::now();
            let sure = refresh(&mut found, if few { paths } else { &[] });
            pause = Duration::from_millis(2500).max(began.elapsed() * 10);
            asked = Instant::now();
            let is: Vec<(u32, usize)> = found.of.iter().map(|(p, i)| (*p, i.len())).collect();
            if !few && (found.of.is_empty() || !sure) {
                // All gone, or one let go of what it was asked about: the
                // folder is gone through once more.
                how = How::Quiet;
                break;
            }
            if left || was != is {
                done(&mut found);
            }
        }
    }
}

/// Takes out the programs that ended. Whether there were any.
fn gone(found: &mut Found) -> bool {
    let now = crate::mixer::processes();
    let n = found.of.len();
    let known = &found.known;
    found.of.retain(|pid, _| now.contains_key(pid) && known.get(pid).is_none_or(|h| h.born == 0 || crate::mixer::started(*pid).is_none_or(|b| b == h.born)));
    found.of.len() != n
}

/// Asks again about two things of each that uses some (and `also`). False:
/// one lets go of those, and what it still uses isn't known.
fn refresh(found: &mut Found, also: &[PathBuf]) -> bool {
    let mut items: BTreeSet<PathBuf> = also.iter().cloned().collect();
    for v in found.of.values() {
        items.extend(v.iter().take(2).cloned());
    }
    let had: HashMap<u32, usize> = found.of.iter().map(|(p, v)| (*p, v.len())).collect();
    for p in items.into_iter().take(12) {
        // (Deleted: nobody uses it.)
        let pids = users(&p).unwrap_or_default();
        for (pid, v) in found.of.iter_mut() {
            if !pids.contains(pid) {
                v.remove(&p);
            }
        }
        found.add(&p, &pids);
    }
    let sure = found.of.iter().all(|(p, v)| v.is_empty() || had.get(p).is_none_or(|n| v.len() + 2 > *n));
    found.of.retain(|_, v| !v.is_empty());
    sure
}

/// Is any of them in use now? A short answer, before deleting or moving.
pub fn free(paths: &[PathBuf]) -> bool {
    paths.iter().all(|p| if p.is_dir() { p.parent().is_none() || taken(p, true) != Taken::Yes } else { users(p).unwrap_or_default().is_empty() })
}

/// A disk, Windows' own folders, or one that holds everybody's things: never
/// offered for deleting or moving.
pub fn precious(p: &Path) -> bool {
    let low = |p: &Path| p.to_string_lossy().trim_end_matches('\\').replace('/', "\\").to_lowercase();
    let p = low(p);
    let var = |v: &str| std::env::var_os(v).map(|d| low(Path::new(&d)));
    if Path::new(&p).parent().is_none() || p.len() <= 2 {
        return true;
    }
    if var("SystemRoot").is_some_and(|w| p == w || p.starts_with(&format!("{w}\\"))) {
        return true;
    }
    // Any of these, and what they are in.
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramData", "USERPROFILE", "APPDATA", "LOCALAPPDATA"].iter().filter_map(|v| var(v)).any(|d| d == p || d.starts_with(&format!("{p}\\")))
}

/// Runs `f` for each window at the top level.
fn each_window(mut f: impl FnMut(HWND)) {
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    unsafe extern "system" fn one(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let f = unsafe { &mut *(l.0 as *mut &mut dyn FnMut(HWND)) };
        f(h);
        true.into()
    }
    let mut g: &mut dyn FnMut(HWND) = &mut f;
    unsafe {
        let _ = EnumWindows(Some(one), LPARAM(&mut g as *mut _ as isize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::{Child, Command, Stdio};

    fn place(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("inputforge-locks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub").join("deep")).unwrap();
        d
    }

    fn ping(exe: &Path, dir: &Path) -> Child {
        Command::new(exe).args(["-n", "30", "127.0.0.1"]).current_dir(dir).stdout(Stdio::null()).spawn().unwrap()
    }

    /// The search's reports until it's done with a look.
    fn run(paths: Vec<PathBuf>) -> (Search, std::sync::mpsc::Receiver<Report>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        (search(paths, move |r| drop(tx.lock().unwrap().send(r))), rx)
    }

    fn until(rx: &std::sync::mpsc::Receiver<Report>, want: impl Fn(&Report) -> bool) -> Report {
        let end = Instant::now() + Duration::from_secs(25);
        loop {
            let r = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("it never said so");
            if want(&r) {
                return r;
            }
        }
    }

    #[test]
    fn finds_who_and_sees_them_go() {
        let d = place("who");
        for i in 0..300 {
            std::fs::write(d.join("sub").join(format!("{i}.txt")), "x").unwrap();
        }
        let exe = d.join("sub").join("runs.exe");
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &exe).unwrap();
        // One that runs from there, one that works in a folder of it.
        let mut a = ping(&exe, &std::env::temp_dir());
        let mut b = ping(Path::new(r"C:\Windows\System32\PING.EXE"), &d.join("sub").join("deep"));
        // And one file kept by this process.
        let kept = d.join("sub").join("7.txt");
        let keep = std::fs::OpenOptions::new().read(true).share_mode(0).open(&kept).unwrap();
        std::thread::sleep(Duration::from_millis(300));

        assert_eq!(users(&kept), Some(vec![std::process::id()]));
        assert_eq!(users(&d.join("sub").join("8.txt")), Some(vec![]));
        assert_eq!((taken(&kept, false), taken(&d.join("sub").join("8.txt"), false)), (Taken::Yes, Taken::No));
        assert!(!free(&[kept.clone()]) && free(&[d.join("sub").join("8.txt")]));

        let (s, rx) = run(vec![d.clone()]);
        let r = until(&rx, |r| r.stage == Stage::Done);
        let of = |pid: u32| r.holders.iter().find(|h| h.pid == pid).map(|h| h.items.clone());
        assert_eq!(of(a.id()), Some(vec![exe.clone()]));
        assert_eq!(of(b.id()), Some(vec![d.join("sub").join("deep")]));
        assert_eq!(of(std::process::id()), Some(vec![kept.clone()]));
        assert_eq!((r.holders.len(), r.looked), (3, 304));
        assert_eq!(r.holders.iter().find(|h| h.pid == a.id()).unwrap().kind, Kind::Behind);

        // They go one by one, and it says so by itself.
        let h = r.holders.iter().find(|h| h.pid == a.id()).unwrap().clone();
        close::force(&h).unwrap();
        a.wait().unwrap();
        until(&rx, |r| r.stage == Stage::Done && r.holders.len() == 2);
        b.kill().unwrap();
        b.wait().unwrap();
        drop(keep);
        until(&rx, |r| r.stage == Stage::Done && r.holders.is_empty());
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// One that lets others delete the file is still seen, by the closer look.
    #[test]
    fn looks_closer_when_nobody_was_found() {
        let d = place("closer");
        for i in 0..20 {
            std::fs::write(d.join(format!("{i}.txt")), "x").unwrap();
        }
        let kept = d.join("3.txt");
        let keep = std::fs::OpenOptions::new().read(true).share_mode(7).open(&kept).unwrap();
        assert_eq!(taken(&kept, false), Taken::No);
        let (_s, rx) = run(vec![d.clone()]);
        let r = until(&rx, |r| r.stage == Stage::Done);
        assert_eq!(r.holders.iter().map(|h| (h.pid, h.items.clone())).collect::<Vec<_>>(), vec![(std::process::id(), vec![kept])]);
        drop(keep);
        until(&rx, |r| r.stage == Stage::Done && r.holders.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// What Windows can't lose is known as such; an ordinary program isn't.
    #[test]
    fn knows_what_windows_needs() {
        let all = close::services();
        assert!(all.len() > 10);
        // The one behind most of Windows' services.
        let (pid, s) = all.iter().find(|(_, s)| s.iter().any(|x| x.0 == "DcomLaunch")).unwrap();
        assert_eq!(about(*pid, s.clone()).kind, Kind::Windows);
        assert_eq!(about(4, vec![]).kind, Kind::Windows);
        assert_eq!(about(std::process::id(), vec![]).kind, Kind::Ours);
        assert_eq!(close::vital(std::process::id()), Some(false));
        // Only the decision: nothing here may try to end a real one.
        assert!(close::may_end(Kind::Windows, Some(false)).is_err() && close::may_end(Kind::Ours, Some(false)).is_err());
        assert!(close::may_end(Kind::Service, Some(true)).is_err() && close::may_end(Kind::App, None).is_err());
        assert!(close::may_end(Kind::App, Some(false)).is_ok() && close::may_end(Kind::Service, Some(false)).is_ok());
    }

    #[test]
    fn never_offers_to_delete_these() {
        for p in [r"C:\", "C:", r"C:\Windows", r"c:\windows\System32\x.dll", r"C:\Program Files", r"C:\Users"] {
            assert!(precious(Path::new(p)), "{p}");
        }
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        assert!(precious(&home) && precious(&home.join("AppData")) && !precious(&home.join("Desktop").join("x.txt")));
        for p in [r"C:\Program Files\App", r"D:\a", r"C:\Windowsill"] {
            assert!(!precious(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn long_paths_and_shares() {
        let s = |p: &str| String::from_utf16_lossy(&wide(Path::new(p))).trim_end_matches('\0').to_string();
        assert_eq!(s(r"C:\a/b"), r"\\?\C:\a\b");
        assert_eq!(s(r"\\pc\share\x"), r"\\?\UNC\pc\share\x");
        assert_eq!(s(r"\\?\C:\a"), r"\\?\C:\a");
        // Deeper than Windows' old limit.
        let mut d = place("long");
        for _ in 0..9 {
            d = d.join("a folder with a rather long name to go past it");
        }
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("x.txt");
        std::fs::write(&f, "x").unwrap();
        let _keep = std::fs::OpenOptions::new().read(true).share_mode(1).open(&f).unwrap();
        assert_eq!((taken(&f, false), users(&f)), (Taken::Yes, Some(vec![std::process::id()])));
    }
}
