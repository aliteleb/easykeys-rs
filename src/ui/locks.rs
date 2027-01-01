//! "Who's using this file?" (ui/locks.slint): the programs that keep a file
//! or a folder from being deleted or moved. The search is src/locks.
//!
//! - Opens from the right-click menu in a folder, or by its shortcut with
//!   what's selected in the folder in front (also behind Windows' own
//!   "file in use" message); or files are dropped on it.
//! - A program is asked to close as its own close button does, so it can
//!   offer to save; ended only by a button of its own, and a second click.
//! - "Delete when it's free" and "Move when it's free" wait for that moment.

use super::{Icons, List, LockRow, LocksWindow, Theme, Ui};
use crate::i18n::tr;
use crate::locks::{self, Holder, Kind, Report, Search, Stage, close, explorer};
use crate::trf;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

const WIDTH: f32 = 580.0;
/// Rows seen without scrolling, about.
const LIST: i32 = 372;
/// After this long, a program that was asked to close may be asking about saving.
const SLOW: Duration = Duration::from_secs(6);

#[derive(Clone, PartialEq, Debug)]
enum Then {
    Delete,
    Move(PathBuf),
}

struct Lx {
    win: LocksWindow,
    hwnd: isize,
    open: bool,
    rows: List<LockRow>,
    paths: Vec<PathBuf>,
    search: Option<Search>,
    /// Which search: a late word from the one before is left out.
    run: u64,
    report: Option<Report>,
    /// When a program was asked to close, and what went wrong, by its group.
    asked: HashMap<u32, Instant>,
    failed: HashMap<u32, String>,
    wide: HashSet<u32>,
    then: Option<Then>,
    busy: bool,
    /// How it ended, or a word on what went wrong.
    over: Option<String>,
    trouble: Option<String>,
    /// Where it was moved.
    now_at: Option<PathBuf>,
    /// When the right-click menu last sent something: several selected come one by one.
    from_menu: Option<Instant>,
    height: f32,
    tick: slint::Timer,
}

thread_local! {
    static LX: RefCell<Option<Lx>> = const { RefCell::new(None) };
    static SHOOTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn with_lx<R>(f: impl FnOnce(&mut Lx) -> R) -> Option<R> {
    LX.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// Runs `f` with both, and draws what came of it.
fn change(f: impl FnOnce(&mut Lx) + 'static) {
    super::with(|u| {
        with_lx(|l| {
            f(l);
            l.render(u);
        });
    });
}

// ---------------------------------------------------------------- opening

/// The shortcut, the icon and the page's button (from any thread): what's
/// selected in the folder in front. In front itself: closes.
pub fn toggle() {
    let front = explorer::front();
    std::thread::spawn(move || {
        let paths = explorer::selection_soon(front);
        let _ = slint::invoke_from_event_loop(move || {
            if with_lx(|l| l.open && l.hwnd == front).unwrap_or(false) {
                with_lx(Lx::hide);
                return;
            }
            show(paths, false);
        });
    });
}

/// From the right-click menu (another start of InputForge was given them).
pub fn open_paths(paths: Vec<PathBuf>) {
    show(paths, true);
}

fn show(paths: Vec<PathBuf>, menu: bool) {
    if !build() {
        return;
    }
    change(move |l| {
        let more = menu && l.open && l.from_menu.is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        l.from_menu = menu.then(Instant::now);
        if more {
            let mut all = l.paths.clone();
            all.extend(paths.into_iter().filter(|p| !l.paths.contains(p)));
            l.look(all);
        } else if !paths.is_empty() || !l.open || l.over.is_some() {
            l.look(paths);
        }
        l.appear();
    });
}

fn build() -> bool {
    if LX.with(|c| c.borrow().is_some()) {
        return true;
    }
    let win = match LocksWindow::new() {
        Ok(w) => w,
        Err(e) => {
            crate::log::warn(&format!("who's using it: {e}"));
            return false;
        }
    };
    win.on_act(|what, id| act(&what, id as u32));
    win.on_drag(|| {
        with_lx(|l| {
            use slint::winit_030::WinitWindowAccessor;
            l.win.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        });
    });
    win.window().on_close_requested(|| {
        slint::Timer::single_shot(Duration::ZERO, || {
            with_lx(Lx::hide);
        });
        slint::CloseRequestResponse::KeepWindowShown
    });
    let rows = List::new();
    win.set_rows(rows.rc());
    let l = Lx {
        win,
        hwnd: 0,
        open: false,
        rows,
        paths: Vec::new(),
        search: None,
        run: 0,
        report: None,
        asked: HashMap::new(),
        failed: HashMap::new(),
        wide: HashSet::new(),
        then: None,
        busy: false,
        over: None,
        trouble: None,
        now_at: None,
        from_menu: None,
        height: 0.0,
        tick: slint::Timer::default(),
    };
    LX.with(|c| *c.borrow_mut() = Some(l));
    true
}

/// Files dropped on the window come as a message to it.
unsafe extern "system" fn drops(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_DROPFILES {
        let (paths, _) = crate::board::pen::dropped(wp);
        slint::Timer::single_shot(Duration::ZERO, move || {
            change(move |l| {
                if !paths.is_empty() && !l.busy {
                    l.look(paths);
                }
            })
        });
        return LRESULT(0);
    }
    unsafe { windows::Win32::UI::Shell::DefSubclassProc(h, msg, wp, lp) }
}

/// Its line in the right-click menu, as the setting says. (A copy that tries
/// something out with data of its own leaves the menu alone.)
pub fn menu() {
    if std::env::var_os("INPUTFORGE_DATA").is_none() && std::env::var_os("INPUTFORGE_SECOND").is_none() {
        let on = crate::app::app().store.lock().unwrap().setting_bool("WhoMenu", true);
        let top = explorer::menu(on);
        let _ = slint::invoke_from_event_loop(move || super::with(move |u| u.st().set_who_menu_top(top)));
    }
}

// ---------------------------------------------------------------- the buttons

fn act(what: &str, id: u32) {
    match what {
        "close" => {
            slint::Timer::single_shot(Duration::ZERO, || {
                with_lx(Lx::hide);
            });
        }
        "settings" => {
            slint::Timer::single_shot(Duration::ZERO, || {
                with_lx(Lx::hide);
            });
            super::with(|u| {
                u.show();
                u.st().set_tool_sel(17);
                u.go("tools", "");
            });
        }
        "file" | "folder" => {
            let folder = what == "folder";
            pick(folder, if folder { tr("Choose a folder") } else { tr("Choose a file") }, |l, paths| l.look(paths));
        }
        "move" => pick(true, tr("Move it to"), |l, to| {
            if let Some(to) = to.into_iter().next() {
                l.wants(Then::Move(to));
            }
        }),
        "delete" => change(|l| l.wants(Then::Delete)),
        "cancel" => change(|l| l.then = None),
        "another" => change(|l| l.look(Vec::new())),
        "enough" => {
            with_lx(|l| l.search.as_ref().map(Search::enough));
        }
        "again" => change(|l| {
            if !l.paths.is_empty() && !l.busy {
                l.over = None;
                match &l.search {
                    Some(s) => s.again(),
                    None => l.look(l.paths.clone()),
                }
            }
        }),
        "open" => {
            if let Some(p) = with_lx(|l| l.now_at.clone().or(l.paths.first().cloned())).flatten() {
                reveal(p);
            }
        }
        "more" => change(move |l| {
            if !l.wide.remove(&id) {
                l.wide.insert(id);
            }
        }),
        "all" => change(|l| {
            for g in l.groups() {
                if g.lead().kind == Kind::App && !l.asked.contains_key(&g.id) && can_ask(g.lead()) {
                    l.ask(&g);
                }
            }
        }),
        "ask" => change(move |l| {
            if let Some(g) = l.groups().into_iter().find(|g| g.id == id) {
                l.ask(&g);
            }
        }),
        "show" => {
            if let Some(g) = with_lx(|l| l.groups().into_iter().find(|g| g.id == id)).flatten() {
                close::show(g.lead());
            }
        }
        "force" => change(move |l| {
            if let Some(g) = l.groups().into_iter().find(|g| g.id == id) {
                l.failed.remove(&id);
                work(id, move || g.all.iter().map(close::force).fold(Ok(()), |a, r| a.and(r)));
            }
        }),
        _ => {}
    }
}

/// Closes a program on a thread of its own (a service takes its time); what
/// went wrong is shown on its row.
fn work(id: u32, job: impl FnOnce() -> Result<(), String> + Send + 'static) {
    super::spawn(job, move |u, r| {
        with_lx(|l| {
            if let Err(e) = r {
                l.asked.remove(&id);
                l.failed.insert(id, e);
            }
            l.render(u);
        });
    });
}

fn pick(folder: bool, title: String, done: impl FnOnce(&mut Lx, Vec<PathBuf>) + Send + 'static) {
    let owner = with_lx(|l| l.hwnd).unwrap_or(0);
    super::spawn(
        move || explorer::choose(folder, &title, owner),
        move |u, paths| {
            if !paths.is_empty() {
                with_lx(|l| {
                    done(l, paths);
                    l.render(u);
                });
            }
        },
    );
}

/// Shows it selected in its folder; a disk is opened itself.
fn reveal(p: PathBuf) {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("explorer.exe");
    if p.parent().is_none() || !p.exists() {
        c.arg(p.ancestors().find(|a| a.is_dir()).unwrap_or(&p));
    } else {
        c.raw_arg(format!("/select,\"{}\"", p.display()));
    }
    let _ = c.spawn();
}

// ---------------------------------------------------------------- what it shows

/// A program with all its processes that use it.
struct Group {
    id: u32,
    all: Vec<Holder>,
}

impl Group {
    /// The one with the window, if it's among them.
    fn lead(&self) -> &Holder {
        self.all.iter().find(|h| h.pid == h.host).unwrap_or(&self.all[0])
    }
}

fn grouped(list: &[Holder]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for h in list {
        match out.iter_mut().find(|g| g.id == h.host) {
            Some(g) => g.all.push(h.clone()),
            None => out.push(Group { id: h.host, all: vec![h.clone()] }),
        }
    }
    out
}

/// Whether it can be asked to close (made-up ones for a picture: all that could).
fn can_ask(h: &Holder) -> bool {
    if SHOOTING.with(|s| s.get()) { matches!(h.kind, Kind::App | Kind::Explorer | Kind::Service) } else { close::can_ask(h) }
}

/// Kept left to right, also between Arabic words.
fn ltr(s: &str) -> String {
    format!("\u{200E}{s}\u{200E}")
}

impl Lx {
    fn groups(&self) -> Vec<Group> {
        self.report.as_ref().map(|r| grouped(&r.holders)).unwrap_or_default()
    }

    /// Starts looking for who uses `paths` (none: the first page).
    fn look(&mut self, paths: Vec<PathBuf>) {
        self.search = None;
        self.run += 1;
        self.report = None;
        self.asked.clear();
        self.failed.clear();
        self.wide.clear();
        self.then = None;
        self.over = None;
        self.trouble = None;
        self.now_at = None;
        self.paths = paths;
        if self.paths.is_empty() {
            return;
        }
        let run = self.run;
        self.search = Some(locks::search(self.paths.clone(), move |r| {
            let _ = slint::invoke_from_event_loop(move || {
                super::with(move |u| {
                    with_lx(|l| {
                        if l.run == run {
                            l.told(r);
                            l.render(u);
                        }
                    });
                })
            });
        }));
    }

    fn told(&mut self, r: Report) {
        let here: HashSet<u32> = r.holders.iter().map(|h| h.host).collect();
        self.asked.retain(|k, _| here.contains(k));
        self.failed.retain(|k, _| here.contains(k));
        let free = r.stage == Stage::Done && r.holders.is_empty() && r.there;
        self.report = Some(r);
        if free && self.then.is_some() {
            self.go();
        }
    }

    fn ask(&mut self, g: &Group) {
        self.failed.remove(&g.id);
        self.asked.insert(g.id, Instant::now());
        let h = g.lead().clone();
        work(g.id, move || close::ask(&h));
    }

    /// Delete or move: now, or once nobody uses it.
    fn wants(&mut self, t: Then) {
        if self.busy || self.over.is_some() || self.paths.iter().any(|p| locks::precious(p)) {
            return;
        }
        self.trouble = None;
        self.then = Some(t);
        if self.report.as_ref().is_some_and(|r| r.stage == Stage::Done && r.holders.is_empty()) {
            self.go();
        }
    }

    fn go(&mut self) {
        let Some(then) = self.then.clone() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        let (paths, owner, run) = (self.paths.clone(), self.hwnd, self.run);
        super::spawn(
            move || {
                let r = match &then {
                    Then::Delete => explorer::recycle(&paths, owner),
                    Then::Move(to) => explorer::move_to(&paths, to, owner),
                };
                (then, r)
            },
            move |u, (then, r)| {
                with_lx(|l| {
                    l.busy = false;
                    if l.run == run {
                        l.went(then, r);
                    }
                    l.render(u);
                });
            },
        );
    }

    /// How deleting or moving went.
    fn went(&mut self, then: Then, r: Result<(), Option<u32>>) {
        self.then = None;
        match r {
            Ok(()) => {
                self.search = None;
                self.report = None;
                self.over = Some(match then {
                    Then::Delete => tr("It's in the Recycle Bin."),
                    Then::Move(to) => {
                        let s = trf!("Moved to {}.", ltr(&super::file_name(&to.to_string_lossy())));
                        self.now_at = self.paths.first().and_then(|p| p.file_name()).map(|n| to.join(n));
                        s
                    }
                });
            }
            // Said no when Windows asked.
            Err(None) => {}
            Err(Some(5)) => self.trouble = Some(tr("Windows didn't allow it.")),
            Err(Some(n)) => {
                crate::log::info(&format!("who's using it: it couldn't be deleted or moved ({n})"));
                self.trouble = Some(tr("Something still keeps it. Looking closer…"));
                if let Some(s) = &self.search {
                    s.again();
                }
            }
        }
    }

    fn render(&mut self, u: &mut Ui) {
        let groups = self.groups();
        let ic = u.win.global::<Icons>();
        let signs = (ic.get_settings(), ic.get_tools());
        let mut rows = Vec::new();
        for g in &groups {
            let h = g.lead();
            let mut items: Vec<&PathBuf> = g.all.iter().flat_map(|h| &h.items).collect();
            items.sort();
            items.dedup();
            // From the folder that was asked about on.
            let short = |p: &PathBuf| {
                let r = self.paths.iter().find_map(|b| p.strip_prefix(b).ok()).map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
                if !r.is_empty() {
                    ltr(&r)
                } else if p.is_dir() {
                    tr("The folder itself")
                } else {
                    ltr(&super::file_name(&p.to_string_lossy()))
                }
            };
            let wide = self.wide.contains(&g.id);
            let n = if wide { 12 } else { 1 };
            let lines: Vec<String> = items.iter().take(n).map(|p| short(p)).collect();
            let rest = items.len().saturating_sub(lines.len());
            let waited = self.asked.get(&g.id).map(|t| t.elapsed());
            let failed = self.failed.get(&g.id);
            let services = || h.services.iter().map(|s| s.1.clone()).collect::<Vec<_>>().join(tr(", ").as_str());
            let note = match (failed, waited, h.kind) {
                (Some(e), ..) => e.clone(),
                (_, Some(t), Kind::App | Kind::Explorer) if t > SLOW => tr("Not closed yet: it may be asking you something."),
                (_, Some(_), _) => tr("Waiting for it to close…"),
                (.., Kind::App) => h.title.clone(),
                (.., Kind::Behind) if !h.by.is_empty() => trf!("Runs in the background, started from {}", h.by),
                (.., Kind::Behind) => tr("Runs in the background"),
                (.., Kind::Service) if h.services.len() > 1 => services(),
                (.., Kind::Service) => tr("A Windows service"),
                (.., Kind::Explorer) => tr("The desktop and the folder windows"),
                (.., Kind::Windows) => tr("A part of Windows. It mostly lets go by itself."),
                (.., Kind::Ours) => tr("InputForge itself has it open"),
            };
            let icon = u.icon(&h.path);
            let glyph = match h.kind {
                _ if icon.is_some() => Default::default(),
                Kind::Service => signs.1.clone(),
                Kind::Windows => signs.0.clone(),
                _ => Default::default(),
            };
            let shown = lines.len().max(1) as i32;
            rows.push(LockRow {
                id: g.id as i32,
                name: h.name.as_str().into(),
                note: note.into(),
                files: lines.join("\n").into(),
                more: if rest > 0 { trf!("and {} more", rest).into() } else { Default::default() },
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                letter: h.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                glyph,
                ask: match h.kind {
                    _ if !can_ask(h) => 0,
                    Kind::App => 1,
                    Kind::Service => 2,
                    Kind::Explorer => 3,
                    _ => 0,
                },
                force: match h.kind {
                    Kind::App | Kind::Behind => 1,
                    // (One that's shared would take the others down with it.)
                    Kind::Service if h.services.len() == 1 => 1,
                    Kind::Explorer => 2,
                    _ => 0,
                },
                waiting: waited.is_some(),
                can_show: h.kind == Kind::App,
                bad: failed.is_some(),
                h: 58 + 16 * shown,
            });
        }
        let tall = rows.iter().map(|r| r.h).sum::<i32>().min(LIST);
        self.rows.set(rows);
        let w = &self.win;
        w.set_list_h(tall);
        w.set_can_close_all(groups.iter().filter(|g| g.lead().kind == Kind::App && !self.asked.contains_key(&g.id) && can_ask(g.lead())).count() > 1);

        // What it's about.
        let first = self.paths.first();
        let disk = first.is_some_and(|p| p.parent().is_none());
        let name = match (self.paths.len(), first) {
            (0, _) | (_, None) => String::new(),
            (1, Some(p)) if disk => trf!("Disk {}", ltr(p.to_string_lossy().trim_end_matches('\\'))),
            (1, Some(p)) => ltr(&super::file_name(&p.to_string_lossy())),
            (n, _) => trf!("{} files and folders", n),
        };
        w.set_name(name.into());
        w.set_path(first.and_then(|p| p.parent()).map(|p| ltr(&p.to_string_lossy())).unwrap_or_default().into());
        w.set_is_folder(first.is_some_and(|p| p.is_dir()));
        w.set_can_act(self.over.is_none() && !self.busy && !self.paths.is_empty() && !self.paths.iter().any(|p| locks::precious(p)) && self.report.as_ref().is_none_or(|r| r.there));
        w.set_then(
            match &self.then {
                _ if self.busy => String::new(),
                Some(Then::Delete) => tr("It goes to the Recycle Bin once it's free. Keep this window open."),
                Some(Then::Move(to)) => trf!("It moves to {} once it's free. Keep this window open.", ltr(&super::file_name(&to.to_string_lossy()))),
                None => String::new(),
            }
            .into(),
        );
        w.set_keys(super::tools::first_use(u, "Who Uses This File").into());

        // How it stands.
        let mut way = -1.0;
        let (state, status) = match (&self.over, &self.report) {
            _ if self.paths.is_empty() => (0, String::new()),
            (Some(o), _) => (5, o.clone()),
            _ if self.busy => (6, tr("Working…")),
            (_, None) => (1, tr("Looking…")),
            (_, Some(r)) if !r.there => (5, tr("It isn't there any more.")),
            (_, Some(r)) => {
                let n = groups.len();
                if r.stage == Stage::Closer {
                    way = r.looked as f32 / r.all.max(1) as f32;
                }
                match (n, r.stage) {
                    (0, Stage::Looking) if r.looked > 0 => (1, trf!("Looking… {} files so far", r.looked)),
                    (0, Stage::Looking) => (1, tr("Looking…")),
                    (0, Stage::Closer) => (1, trf!("Nobody at first sight. Asking about each file: {} of {}", r.looked, r.all)),
                    (0, _) if self.trouble.is_some() => (4, self.trouble.clone().unwrap_or_default()),
                    (0, _) if r.cut => (4, tr("Nobody was found, but not every file was asked about.")),
                    (0, _) if disk => (3, tr("Nobody is using anything on it.")),
                    (0, _) => (3, tr("Nobody is using it. You can delete or move it now.")),
                    (1, _) => (2, tr("One program is using it")),
                    (n, _) => (2, trf!("{} programs are using it", n)),
                }
            }
        };
        w.set_state(state);
        w.set_status(status.into());
        w.set_way(way);

        // As tall as what's in it.
        let h = if state == 0 { 51.0 + 236.0 } else { 51.0 + 56.0 + 44.0 + tall as f32 + 1.0 + 52.0 };
        if h != self.height {
            self.height = h;
            w.window().set_size(slint::LogicalSize::new(WIDTH, h));
        }
    }

    fn appear(&mut self) {
        let theme = self.win.global::<Theme>();
        let style = {
            let s = crate::app::app().store.lock().unwrap();
            let name = s.setting_str("UiTheme");
            super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32
        };
        theme.set_style(style);
        theme.set_rtl(crate::i18n::is_arabic());
        if !self.open {
            self.height = 0.0;
            self.place();
            let _ = self.win.show();
            self.open = true;
            // How long a program has been asked, and icons that came in.
            self.tick.start(slint::TimerMode::Repeated, Duration::from_millis(500), || change(|_| {}));
        }
        if !SHOOTING.with(|s| s.get()) {
            front(0);
        }
        self.win.invoke_grab();
    }

    /// In the middle of the screen the pointer is on, with room to grow.
    fn place(&self) {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        let mut at = windows::Win32::Foundation::POINT::default();
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut dy) = (96u32, 96u32);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at);
            let m = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(m, &mut mi);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy);
        }
        let k = dpi as f32 / 96.0;
        let most = 51.0 + 56.0 + 44.0 + LIST as f32 + 53.0;
        let r = mi.rcWork;
        let (w, h) = ((WIDTH * k) as i32, (most * k) as i32);
        self.win.window().set_position(slint::PhysicalPosition::new((r.left + r.right - w) / 2, ((r.top + r.bottom - h) / 2).max(r.top)));
    }

    fn hide(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.tick.stop();
        self.look(Vec::new());
        let _ = self.win.hide();
    }
}

/// To the front, once Windows made the window.
fn front(tries: u32) {
    let found = LX.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|l| super::statsbar::hwnd_of(l.win.window())))).unwrap_or(0);
    if found == 0 {
        if tries < 100 {
            slint::Timer::single_shot(Duration::from_millis(15), move || front(tries + 1));
        }
        return;
    }
    if with_lx(|l| std::mem::replace(&mut l.hwnd, found) != found).unwrap_or(false) {
        super::decorate(found);
        super::board::edge(found);
        super::stop_raw_keyboard();
        let h = HWND(found as _);
        unsafe {
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(h, Some(drops), 0x9E8, 0);
        }
        crate::board::pen::take_drops(h);
    }
    super::clips::bring_front(found);
}

// ---------------------------------------------------------------- development pictures

/// `--shot locks <png> [ar] <what>`: empty, made (made-up programs), wait,
/// free, closer, over; or "real:<folder>": a real search, told to a .txt.
pub fn shot(out: String, what: String) {
    SHOOTING.with(|s| s.set(true));
    if !build() {
        return crate::end();
    }
    let real = what.strip_prefix("real:").map(PathBuf::from);
    let began = Instant::now();
    if let Some(p) = real.clone() {
        show(vec![p], false);
    } else {
        change(move |l| {
            l.appear();
            l.made(&what);
        });
    }
    off_screen();
    fn save(out: &str) {
        if let Some(w) = with_lx(|l| l.win.clone_strong()) {
            match w.window().take_snapshot() {
                Ok(img) => {
                    let _ = std::fs::write(out, crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes()));
                }
                Err(e) => eprintln!("snapshot: {e}"),
            }
        }
        crate::end();
    }
    fn off_screen() {
        with_lx(|l| l.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0)));
    }
    fn wait(out: String, began: Instant) {
        let done = with_lx(|l| l.report.as_ref().filter(|r| r.stage == Stage::Done).map(|r| (r.clone(), l.groups().len()))).flatten();
        match done {
            Some((r, groups)) => {
                let mut t = format!("{} ms, {} looked at, {} programs in {} rows, cut {}\n", began.elapsed().as_millis(), r.looked, r.holders.len(), groups, r.cut);
                for h in &r.holders {
                    t += &format!("{:?} {} | {} | host {} | {} items\n", h.kind, h.name, super::file_name(&h.path), h.host != h.pid, h.items.len());
                }
                let _ = std::fs::write(out.replace(".png", ".txt"), t);
                // (The icons come in a moment later.)
                slint::Timer::single_shot(Duration::from_millis(1600), move || save(&out));
            }
            None if began.elapsed() > Duration::from_secs(50) => save(&out),
            None => slint::Timer::single_shot(Duration::from_millis(50), move || wait(out, began)),
        }
    }
    if real.is_some() {
        wait(out, began);
    } else {
        slint::Timer::single_shot(Duration::from_millis(1800), move || {
            off_screen();
            save(&out);
        });
    }
}

impl Lx {
    /// Made-up programs for a picture.
    fn made(&mut self, what: &str) {
        if what == "empty" {
            return;
        }
        let base = PathBuf::from(r"D:\Projects\Summer trip");
        self.paths = vec![base.clone()];
        let h = |pid: u32, kind: Kind, name: &str, path: &str, title: &str, by: &str, items: &[&str]| Holder {
            pid,
            born: 0,
            name: name.into(),
            path: path.into(),
            title: title.into(),
            host: pid,
            host_born: 0,
            by: by.into(),
            kind,
            services: if kind == Kind::Service { vec![("WSearch".into(), name.into())] } else { Vec::new() },
            items: items.iter().map(|i| if i.is_empty() { base.clone() } else { base.join(i) }).collect(),
        };
        let all = vec![
            h(3_000_000_001, Kind::App, "Notepad", r"C:\Windows\System32\notepad.exe", "packing list.txt - Notepad", "", &["packing list.txt"]),
            h(3_000_000_002, Kind::Behind, "Windows Command Processor", r"C:\Windows\System32\cmd.exe", "", "Windows Terminal", &["", r"videos\beach.mp4", r"videos\boat.mp4", r"videos\night.mp4"]),
            h(3_000_000_003, Kind::Explorer, &tr("File Explorer"), r"C:\Windows\explorer.exe", "", "", &["photos"]),
            h(3_000_000_004, Kind::Service, "Windows Search", "", "", "", &["notes.docx"]),
            h(4, Kind::Windows, "Windows", "", "", "", &["disk image.vhdx"]),
        ];
        let some = |n: usize| all[..n].to_vec();
        let (stage, holders, looked, n) = match what {
            "free" | "over" => (Stage::Done, vec![], 1240, 1240),
            "closer" => (Stage::Closer, vec![], 312, 1240),
            "wait" => (Stage::Done, some(2), 1240, 1240),
            _ => (Stage::Done, some(5), 1240, 1240),
        };
        if what == "wait" {
            self.asked.insert(all[0].pid, Instant::now() - Duration::from_secs(8));
            self.wide.insert(all[1].pid);
            self.then = Some(Then::Delete);
        }
        if what == "over" {
            self.over = Some(tr("It's in the Recycle Bin."));
        }
        self.report = Some(Report { stage, looked, all: n, holders, cut: false, there: true });
    }
}
