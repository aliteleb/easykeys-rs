//! The whiteboard's window: the latest designs, the open board and the tools,
//! all on one screen.
//! It's a port of InkForge (the same boards and files), as a tool: its window
//! is made once and kept while it's closed, so it opens at once; the board and
//! its pictures are let go of a few minutes after closing.
//!
//! Its state is apart from the main window's (`super::Ui`), so neither waits
//! for the other. Files are read and written one after another on a thread
//! of their own, so an older save never lands on a newer one.

mod canvas;
pub mod editor;
mod export;
pub mod images;

use super::{BoardApi as Api, BoardCard, BoardChartPreset as ChartPreset, BoardChartRow as ChartRow, BoardKeyRow as KeyRow, BoardPort as Port, BoardState as State, BoardTpl as TplCard, BoardWindow, Theme};
use crate::board::model::*;
use crate::board::store::{self, Settings};
use crate::board::{chart, files, pen, templates, text};
use crate::i18n::tr;
use editor::Editor;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic, SW_RESTORE, ShowWindow};

/// The top bar's height with its line, and the tools' width with theirs
/// (ui/board/window.slint, editor.slint).
const BAR: f32 = 51.0;
const TOOLS: f32 = 137.0;
/// The side list's, with its line.
const LIST: f32 = 185.0;

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

/// Its window, 0 until Windows has made it.
static BOARD_HWND: AtomicIsize = AtomicIsize::new(0);
/// It's open (or minimized), not closed.
static OPEN: AtomicBool = AtomicBool::new(false);
/// How long after closing the board it showed is let go of.
const KEEP: Duration = Duration::from_secs(5 * 60);

/// Runs `f` with the whiteboard's state, if it's open; if it's busy (a
/// callback re-entered), a moment later.
pub(crate) fn with(f: impl FnOnce(&mut Ui) + 'static) {
    let f = RefCell::new(Some(f));
    let done = UI.with(|cell| match cell.try_borrow_mut() {
        Ok(mut g) => {
            if let (Some(ui), Some(f)) = (g.as_mut(), f.borrow_mut().take()) {
                f(ui);
            }
            true
        }
        Err(_) => false,
    });
    if !done && let Some(f) = f.into_inner() {
        slint::Timer::single_shot(Duration::from_millis(1), move || with(f));
    }
}

/// Runs `job` on a worker thread, then `done` with its result on the UI thread.
fn spawn<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut Ui, T) + Send + 'static) {
    std::thread::spawn(move || {
        let r = job();
        let _ = slint::invoke_from_event_loop(move || with(move |u| done(u, r)));
    });
}

type Job = Box<dyn FnOnce() + Send>;
static KEEPER: Mutex<Option<Sender<Job>>> = Mutex::new(None);

/// Runs `job` on the thread that reads and writes the boards, after those before it.
fn keeper(job: impl FnOnce() + Send + 'static) {
    let mut g = KEEPER.lock().unwrap();
    let tx = g.get_or_insert_with(|| {
        let (tx, rx) = channel::<Job>();
        let _ = std::thread::Builder::new().name("boards".into()).spawn(move || {
            while let Ok(j) = rx.recv() {
                j();
            }
        });
        tx
    });
    let _ = tx.send(Box::new(job));
}

/// The same, then `done` with its result on the UI thread.
fn keep<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut Ui, T) + Send + 'static) {
    keeper(move || {
        let r = job();
        let _ = slint::invoke_from_event_loop(move || with(move |u| done(u, r)));
    });
}

/// Waits until what was given to the keeper is written (5 seconds at most).
fn settle() {
    if KEEPER.lock().unwrap().is_none() {
        return;
    }
    let (tx, rx) = channel();
    keeper(move || {
        let _ = tx.send(());
    });
    if rx.recv_timeout(Duration::from_secs(5)).is_err() {
        crate::log::warn("whiteboard: the last changes are still being written");
    }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// The chart being made or changed in the chart dialog.
struct ChartEdit {
    id: Option<String>,
    chart: Chart,
}

/// What was asked for while the board on the screen isn't saved.
#[derive(Clone)]
enum Next {
    Board(String),
    New,
    File(PathBuf),
    Close,
}

pub struct Ui {
    pub win: BoardWindow,
    pub ed: Option<Editor>,
    ed_serial: u64,
    pub settings: Settings,
    search: String,
    /// The boards in the side list, as the search finds them.
    found: Vec<store::Entry>,
    /// The ones on screen (from, to).
    view: (usize, usize),
    thumbs: HashMap<String, (i64, Image)>,
    thumbs_loading: HashSet<String>,
    /// The board the delete dialog is about.
    target: String,
    /// Goes up with each board asked for: one that comes after another was
    /// asked for isn't shown.
    asked: u64,
    /// Boards that couldn't be read: not opened by themselves again.
    broken: HashSet<String>,
    /// When the list was last filled ("2 h ago" gets older).
    listed: Instant,
    chart: Option<ChartEdit>,
    toast_seq: u64,
    /// The app's theme (Theme.style).
    style: i32,
    /// What's drawn is being written (not over an older one).
    saving: bool,
    /// Waits for the answer to "save the changes?".
    next: Option<Next>,
    /// Keeps what isn't saved apart, while it's open.
    tick: slint::Timer,
    /// Goes up with each opening and closing.
    shown: u64,
    /// The board that was open, let go of since: opened again with the window.
    left: Option<String>,
    /// The canvas: where it starts from the window's left, and its size.
    canvas_x: f32,
    canvas: (f32, f32),
    /// The templates' pictures are drawn (or being drawn).
    tpl_drawn: bool,
    /// Runs only while the laser's trail fades.
    laser: slint::Timer,
}

// ---------------------------------------------------------------- opening and closing

/// The tool: opens the whiteboard, brings it to the front, or puts it away
/// when it's in front already.
pub fn toggle() {
    let front = unsafe { GetForegroundWindow() }.0 as isize;
    let _ = slint::invoke_from_event_loop(move || {
        if OPEN.load(Ordering::Relaxed) && front != 0 && front == BOARD_HWND.load(Ordering::Relaxed) {
            close();
        } else {
            open(None);
        }
    });
}

/// Made ahead of the first time it's asked for, for who uses it: a shortcut
/// or an icon is set for it, or there are boards.
pub(super) fn ready(u: &mut super::Ui) {
    let used = super::traytools::chosen(u).iter().any(|x| x == "board") || !super::tools::first_use(u, "Whiteboard").is_empty() || !store::list().is_empty();
    // After `u` is free again: `build` looks at the main window's state too.
    if used {
        slint::Timer::single_shot(Duration::ZERO, || {
            make();
        });
    }
}

/// Its window, if it isn't there yet.
fn make() -> bool {
    if UI.with(|c| c.try_borrow().map(|g| g.is_some()).unwrap_or(true)) {
        return true;
    }
    match build() {
        Ok(()) => true,
        Err(e) => {
            crate::log::warn(&format!("whiteboard: {e}"));
            false
        }
    }
}

/// Opens it (on the UI thread), with a board file if there is one.
pub fn open(file: Option<PathBuf>) {
    let asked = Instant::now();
    if !make() {
        return;
    }
    let with_file = file.is_some();
    with(move |u| u.show(!with_file));
    front(0);
    let took = asked.elapsed().as_millis();
    if took > 250 {
        crate::log::warn(&format!("the whiteboard took {took} ms to open"));
    }
    if let Some(p) = file {
        with(move |u| u.open_file(&p));
    }
}

/// Puts it in front, once Windows has made its window.
fn front(tries: u32) {
    let found = UI.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|u| hwnd_of(&u.win)))).unwrap_or(0);
    if found == 0 {
        if tries < 100 {
            slint::Timer::single_shot(Duration::from_millis(15), move || front(tries + 1));
        }
        return;
    }
    tell_windows(found);
    unsafe {
        let h = HWND(found as _);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
    }
    super::clips::bring_front(found);
}

/// What Windows is told about its window, once.
fn tell_windows(hwnd: isize) {
    if BOARD_HWND.swap(hwnd, Ordering::Relaxed) != hwnd {
        super::decorate(hwnd);
        edge(hwnd);
        super::caption::install(hwnd, true);
        super::stop_raw_keyboard();
        pen::install(hwnd);
    }
    files::set_owner(hwnd);
}

/// The thin edge of the clipboard history's window.
pub(super) fn edge(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DwmSetWindowAttribute};
    let (r, g, b) = crate::overlay::look().line;
    let edge = (b as u32 + 0x18) << 16 | (g as u32 + 0x18) << 8 | (r as u32 + 0x18);
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as _), DWMWA_BORDER_COLOR, &edge as *const _ as _, 4);
    }
}

fn build() -> Result<(), slint::PlatformError> {
    let win = BoardWindow::new()?;
    wire(&win);
    win.window().on_close_requested(|| {
        close_asked();
        slint::CloseRequestResponse::KeepWindowShown
    });
    let mut settings = store::load_settings();
    let first = !settings.imported_old;
    if first {
        // The tools as they were set in InkForge.
        if let Some(old) = store::old_settings() {
            settings = Settings { imported_old: false, ..old };
        }
    }
    if !settings.small {
        // From before its window was a small one.
        (settings.win, settings.maximized, settings.small) = (None, false, true);
    }
    if let Some((x, y, w, h)) = settings.win.filter(|p| on_a_screen(*p)) {
        win.window().set_position(slint::PhysicalPosition::new(x, y));
        win.window().set_size(slint::PhysicalSize::new(w, h));
    } else {
        centered(&win);
    }
    win.global::<State>().set_on_top(settings.on_top);
    win.global::<State>().set_list_on(!settings.list_off);
    let name = crate::app::app().store.lock().unwrap().setting_str("UiTheme");
    let style = super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32;
    let mut ui = Ui {
        win,
        ed: None,
        ed_serial: 0,
        settings,
        search: String::new(),
        found: Vec::new(),
        view: (0, 0),
        thumbs: HashMap::new(),
        thumbs_loading: HashSet::new(),
        target: String::new(),
        asked: 0,
        broken: HashSet::new(),
        listed: Instant::now(),
        chart: None,
        toast_seq: 0,
        style,
        saving: false,
        next: None,
        tick: slint::Timer::default(),
        shown: 0,
        left: None,
        canvas_x: 0.0,
        canvas: (0.0, 0.0),
        tpl_drawn: false,
        laser: slint::Timer::default(),
    };
    ui.look();
    ui.load_templates();
    ui.fill_list();
    UI.with(|c| *c.borrow_mut() = Some(ui));
    if first {
        keep(store::import_old, |u, n| {
            u.settings.imported_old = true;
            u.save_settings();
            if n > 0 {
                crate::log::info(&format!("whiteboard: {n} boards brought in from InkForge"));
                u.fill_list();
                u.toast(&crate::trf!("Your boards from InkForge are here: {}", n));
            }
            if OPEN.load(Ordering::Relaxed) {
                u.begin();
            }
        });
    }
    Ok(())
}

/// The first time: its size, in the middle of the screen the mouse is on.
fn centered(win: &BoardWindow) {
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
    let r = mi.rcWork;
    let k = dpi as f32 / 96.0;
    let (w, h) = (((880.0 * k) as i32).min(r.right - r.left), ((560.0 * k) as i32).min(r.bottom - r.top));
    win.window().set_position(slint::PhysicalPosition::new((r.left + r.right - w) / 2, (r.top + r.bottom - h) / 2));
    win.window().set_size(slint::PhysicalSize::new(w.max(1) as u32, h.max(1) as u32));
}

/// Whether a window there would show on one of the screens.
fn on_a_screen((x, y, w, h): (i32, i32, u32, u32)) -> bool {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    let r = windows::Win32::Foundation::RECT { left: x + 60, top: y, right: x + w as i32 - 60, bottom: y + 60 };
    w > 400 && h > 300 && !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_invalid()
}

/// Puts it away: the board stays as it is, saved or not, so the next opening
/// goes on with it.
fn close() {
    let _ = slint::invoke_from_event_loop(|| with(|u| u.hide()));
}

/// Its close button (or Alt+F4): what isn't saved is asked about first.
fn close_asked() {
    let _ = slint::invoke_from_event_loop(|| {
        with(|u| {
            if u.ask_first(Next::Close) {
                // It may be minimized.
                slint::Timer::single_shot(Duration::ZERO, || front(0));
            } else {
                u.hide();
            }
        })
    });
}

/// Before a backup: what's on the open board is written.
pub fn settled() {
    with(|u| {
        if let Some(e) = u.ed.as_mut() {
            e.save_due |= e.doc.dirty;
        }
        u.tick();
    });
    settle();
}

/// InputForge is closing: what's on the board is written first.
pub fn leave() {
    UI.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut()
            && let Some(u) = g.as_mut()
        {
            u.close_board();
            if OPEN.load(Ordering::Relaxed) {
                u.keep_place();
            }
            let _ = u.win.hide();
        }
    });
    settle();
}

/// The theme or the language changed.
pub fn restyle(style: i32) {
    with(move |u| {
        u.style = style;
        let ar = u.win.global::<Theme>().get_rtl();
        u.look();
        if ar != crate::i18n::is_arabic() {
            u.load_templates();
            u.fill_list();
        }
    });
}

/// The shortcut that opens it, for its settings.
pub(super) fn keys(k: String) {
    if BOARD_HWND.load(Ordering::Relaxed) != 0 || UI.with(|c| c.try_borrow().map_or(true, |g| g.is_some())) {
        with(move |u| u.st().set_open_keys(k.into()));
    }
}

impl Ui {
    pub fn st(&self) -> State<'_> {
        self.win.global::<State>()
    }

    pub fn toast(&mut self, text: &str) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.st().set_toast(text.into());
        slint::Timer::single_shot(Duration::from_millis(2600), move || {
            with(move |u| {
                if u.toast_seq == seq {
                    u.st().set_toast("".into());
                }
            })
        });
    }

    /// The app's theme and language, on this window.
    fn look(&mut self) {
        let ar = crate::i18n::is_arabic();
        let t = self.win.global::<Theme>();
        t.set_rtl(ar);
        t.set_style(self.style);
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        s.set_dark_board(self.settings.dark_board);
        s.set_shortcuts(model(shortcuts()));
        super::with(|m| keys(super::tools::first_use(m, "Whiteboard")));
        if let Some(e) = self.ed.as_mut() {
            e.dark = self.settings.dark_board;
            e.rtl = ar;
            e.refresh(&self.win);
        }
    }

    fn save_settings(&mut self) {
        if let Some(e) = &self.ed {
            self.settings.opts = e.opts.clone();
        }
        let s = self.settings.clone();
        keeper(move || store::save_settings(&s));
    }

    pub fn toggle_maximized(&mut self) {
        let m = !self.win.window().is_maximized();
        self.win.window().set_maximized(m);
        self.st().set_maximized(m);
    }

    /// Where the window is, for next time.
    fn keep_place(&mut self) {
        let w = self.win.window();
        if !w.is_minimized() {
            self.settings.maximized = w.is_maximized();
            let (p, s) = (w.position(), w.size());
            if !self.settings.maximized && s.width > 400 && s.height > 300 {
                self.settings.win = Some((p.x, p.y, s.width, s.height));
            }
        }
        self.save_settings();
    }

    /// Shows it; `begin`: with a board on it (not when a file is about to open).
    fn show(&mut self, begin: bool) {
        if OPEN.swap(true, Ordering::Relaxed) {
            return;
        }
        self.shown += 1;
        // Fonts are read off the UI thread.
        text::warm_up();
        self.tick.start(slint::TimerMode::Repeated, Duration::from_millis(700), || with(|u| u.tick()));
        // "2 h ago" is longer ago now.
        self.fill_list();
        // (The boards from InkForge come first, the first time.)
        if begin && self.settings.imported_old {
            self.begin();
        }
        let _ = self.win.show();
        // What changed while it was closed is drawn now.
        self.win.window().request_redraw();
        self.win.window().set_maximized(self.settings.maximized);
        self.st().set_maximized(self.settings.maximized);
    }

    fn hide(&mut self) {
        if !OPEN.swap(false, Ordering::Relaxed) {
            return;
        }
        if let Some(e) = self.ed.as_mut() {
            e.commit_edit(&self.win);
            e.save_due |= e.doc.dirty;
        }
        self.tick();
        self.tick.stop();
        if self.next.take().is_some() {
            self.st().set_dialog(0);
        }
        self.laser.stop();
        self.keep_place();
        let _ = self.win.hide();
        files::set_owner(0);
        self.shown += 1;
        let n = self.shown;
        slint::Timer::single_shot(KEEP, move || {
            with(move |u| {
                if u.shown == n {
                    u.let_go();
                }
            })
        });
    }

    /// Closed for a while: only the window stays, not what it showed.
    fn let_go(&mut self) {
        if let Some(e) = &self.ed {
            self.left = Some(e.doc.board.id.clone());
        }
        self.close_board();
        self.wipe();
        self.thumbs.clear();
        self.load_templates();
        self.fill_list();
        text::forget();
        crate::board::render::forget_pictures();
        // The saving thread's too (it drew the small pictures).
        keeper(text::forget);
    }

    // ------------------------------------------------------------ the side list

    /// A board to start with, when there's none on the screen: the one that
    /// was there last, the newest, or a new one.
    fn begin(&mut self) {
        if self.ed.is_some() {
            return;
        }
        let all = store::list();
        let ok = |id: &String| !self.broken.contains(id) && all.iter().any(|e| e.id == *id);
        let last = [self.left.take().unwrap_or_default(), self.settings.last.clone()].into_iter().find(ok);
        match last.or_else(|| all.iter().map(|e| e.id.clone()).find(ok)) {
            Some(id) => self.open_board(&id),
            None => self.new_board(),
        }
    }

    /// Nothing of a board stays on the canvas.
    fn wipe(&mut self) {
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        for f in [State::set_base, State::set_lift, State::set_live] {
            f(&s, Image::default());
        }
        s.set_ink(ModelRc::default());
        s.set_lift_on(false);
        s.set_live_on(false);
        s.set_sel_on(false);
        s.set_bar_on(false);
        s.set_edit_on(false);
        s.set_ctx_on(false);
        s.set_bar_pop("".into());
        s.set_fly("".into());
    }

    fn load_templates(&mut self) {
        let ar = crate::i18n::is_arabic();
        let names: Vec<(String, String)> = templates::LIST.iter().map(|t| (t.key.to_string(), if ar { t.name_ar } else { t.name_en }.to_string())).collect();
        let cards: Vec<TplCard> = names.iter().map(|(k, n)| TplCard { key: k.into(), name: n.into(), preview: Image::default() }).collect();
        self.st().set_templates(model(cards));
        self.tpl_drawn = false;
    }

    /// The templates' pictures, the first time they're looked at.
    fn draw_templates(&mut self) {
        if std::mem::replace(&mut self.tpl_drawn, true) {
            return;
        }
        let ar = crate::i18n::is_arabic();
        spawn(
            move || {
                templates::LIST
                    .iter()
                    .map(|t| {
                        let items = templates::instantiate(t.key, ar, 0.0, 0.0);
                        let pm = crate::board::render::render_items(&items, &HashMap::new(), "#ffffff", &crate::board::render::ExportOpts { scale: 1.0, pad: 30.0, fit: Some((440, 260)), transparent: false });
                        pm.map(|p| {
                            let mut b = SharedPixelBuffer::<slint::Rgba8Pixel>::new(p.width(), p.height());
                            b.make_mut_bytes().copy_from_slice(p.data());
                            b
                        })
                    })
                    .collect::<Vec<_>>()
            },
            |u, pics| {
                let m = u.st().get_templates();
                for (i, p) in pics.into_iter().enumerate() {
                    if let (Some(p), Some(mut c)) = (p, m.row_data(i)) {
                        c.preview = Image::from_rgba8_premultiplied(p);
                        m.set_row_data(i, c);
                    }
                }
            },
        );
    }

    /// The list again: what the search finds, newest first.
    pub fn fill_list(&mut self) {
        self.listed = Instant::now();
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        if !s.get_naming().is_empty() && !s.get_naming_top() {
            // A name is being typed in it.
            return;
        }
        let q = self.search.to_lowercase();
        let mut all = store::list();
        // A new board with nothing on it yet isn't kept anywhere, but it's open.
        if let Some(b) = self.ed.as_ref().map(|e| &e.doc.board)
            && !all.iter().any(|x| x.id == b.id)
        {
            all.insert(0, store::Entry { id: b.id.clone(), name: b.name.clone(), created: b.created, updated: b.updated, unsaved: true });
        }
        s.set_board_count(all.len() as i32);
        let picked = self.found.get(s.get_pick().max(0) as usize).map(|e| e.id.clone());
        let found: Vec<store::Entry> = all.into_iter().filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q)).collect();
        let same = found.len() == self.found.len() && found.iter().zip(&self.found).all(|(a, b)| a.id == b.id);
        self.found = found;
        let cards: Vec<BoardCard> = self.found.iter().map(|e| self.card(e)).collect();
        if same {
            // Only the lines that changed.
            let m = s.get_boards();
            for (i, c) in cards.into_iter().enumerate() {
                if m.row_data(i).as_ref() != Some(&c) {
                    m.set_row_data(i, c);
                }
            }
        } else {
            // The same board stays picked, wherever it is now.
            let at = picked.and_then(|id| self.found.iter().position(|e| e.id == id)).unwrap_or(0);
            s.set_boards(model(cards));
            s.set_pick(at as i32);
        }
        self.load_thumbs();
    }

    fn card(&self, e: &store::Entry) -> BoardCard {
        let thumb = self.thumbs.get(&e.id).map(|t| t.1.clone()).filter(|i| i.size().width > 0);
        BoardCard { id: e.id.as_str().into(), name: e.name.as_str().into(), when: when(e.updated).into(), unsaved: e.unsaved, has_thumb: thumb.is_some(), thumb: thumb.unwrap_or_default() }
    }

    /// Reads the pictures of the boards on screen (and a row around them);
    /// ones far from there are let go of, so hundreds of boards stay light.
    fn load_thumbs(&mut self) {
        let (from, to) = (self.view.0.saturating_sub(5), (self.view.1 + 5).min(self.found.len()));
        if from >= to {
            return;
        }
        if self.thumbs.len() > 80 {
            let near: HashSet<&str> = self.found[from.saturating_sub(20)..(to + 20).min(self.found.len())].iter().map(|e| e.id.as_str()).collect();
            let far: Vec<String> = self.thumbs.keys().filter(|k| !near.contains(k.as_str())).cloned().collect();
            for id in far {
                self.thumbs.remove(&id);
                self.show_card(&id);
            }
        }
        // (The open board's comes as it's saved: see `save_now`.)
        let open = self.ed.as_ref().map(|e| e.doc.board.id.as_str());
        let want: Vec<(String, i64)> = self.found[from..to]
            .iter()
            .filter(|e| self.thumbs.get(&e.id).is_none_or(|t| t.0 != e.updated && open != Some(e.id.as_str())) && !self.thumbs_loading.contains(&e.id))
            .map(|e| (e.id.clone(), e.updated))
            .collect();
        if want.is_empty() {
            return;
        }
        self.thumbs_loading.extend(want.iter().map(|w| w.0.clone()));
        std::thread::spawn(move || {
            for (id, at) in want {
                let img = std::fs::read(store::thumb_path(&id)).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|i| i.to_rgb8());
                let buf = img.map(|i| SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(i.as_raw(), i.width(), i.height()));
                let _ = slint::invoke_from_event_loop(move || {
                    with(move |u| {
                        u.thumbs_loading.remove(&id);
                        // None yet: not asked for again for this version.
                        u.thumbs.insert(id.clone(), (at, buf.map(Image::from_rgb8).unwrap_or_default()));
                        u.show_card(&id);
                    })
                });
            }
        });
    }

    /// One card again (its picture came, or went).
    fn show_card(&self, id: &str) {
        if let Some(i) = self.found.iter().position(|e| e.id == id) {
            self.st().get_boards().set_row_data(i, self.card(&self.found[i]));
        }
    }

    fn new_board(&mut self) {
        let win = self.win.clone_strong();
        if let Some(e) = self.ed.as_mut()
            && e.doc.board.items.is_empty()
            && e.doc.board.name == tr("Untitled board")
        {
            // It's one already.
            e.set_tool(&win, "pen");
            self.push_opts();
            self.focus();
            self.toast(&tr("This board is still empty."));
            return;
        }
        if self.ask_first(Next::New) {
            return;
        }
        self.asked += 1;
        let mut b = Board::new(&tr("Untitled board"));
        b.bg = "grid".into();
        self.show_board(store::Opened { board: b, unsaved: false, on_disk: false });
        self.fill_list();
    }

    // ------------------------------------------------------------ saved or not

    /// What's on the board isn't saved: asks what to do with it, and `next`
    /// waits for the answer. False: there's nothing to ask.
    fn ask_first(&mut self, next: Next) -> bool {
        let win = self.win.clone_strong();
        let Some(e) = self.ed.as_mut() else { return false };
        e.commit_edit(&win);
        if !e.doc.unsaved {
            return false;
        }
        let s = win.global::<State>();
        s.set_confirm_name(e.doc.board.name.as_str().into());
        s.set_fly("".into());
        s.set_dialog(11);
        self.next = Some(next);
        true
    }

    fn go(&mut self, next: Next) {
        match next {
            Next::Board(id) => self.open_board(&id),
            Next::New => self.new_board(),
            Next::File(p) => self.open_file(&p),
            Next::Close => self.hide(),
        }
    }

    /// What was drawn since the last save is let go of; its file stays as it is.
    fn let_go_of_changes(&mut self) {
        let Some(e) = self.ed.take() else { return };
        self.settings.opts = e.opts.clone();
        self.saving = false;
        let id = e.doc.board.id.clone();
        if e.doc.on_disk {
            self.left = Some(id.clone());
        }
        self.st().set_open_id("".into());
        keep(move || store::drop_draft(&id), |u, _| u.fill_list());
    }

    /// The Save button: the board goes to its file, then `next`.
    fn save_now(&mut self, next: Option<Next>) {
        let win = self.win.clone_strong();
        let Some(e) = self.ed.as_mut() else { return };
        e.commit_edit(&win);
        e.doc.board.updated = now_ms();
        e.doc.board.view = Some(e.view);
        e.doc.mark_saved();
        (e.doc.dirty, e.save_due, e.view_due) = (false, false, false);
        let b = e.doc.board.clone();
        let id = b.id.clone();
        win.global::<State>().set_save_state(1);
        keep(
            move || {
                let r = store::commit(&b);
                (r.is_ok().then_some(b), r)
            },
            move |u, (b, r)| {
                let win = u.win.clone_strong();
                if let Some(e) = u.ed.as_mut().filter(|e| e.doc.board.id == id) {
                    match &r {
                        Ok(()) => e.doc.on_disk = true,
                        Err(_) => e.doc.mark_unsaved(),
                    }
                    e.show_saved(&win);
                    if r.is_err() {
                        // Kept apart, at least.
                        (e.doc.dirty, e.save_due) = (true, true);
                        win.global::<State>().set_save_state(2);
                    }
                }
                if let Err(err) = r {
                    crate::log::warn(&format!("whiteboard: saving failed: {err}"));
                    u.toast(&tr("Saving failed"));
                    return;
                }
                u.toast(&tr("Saved"));
                u.fill_list();
                if let Some(b) = b {
                    u.draw_thumb(b);
                }
                if let Some(n) = next {
                    u.go(n);
                }
            },
        );
    }

    /// A saved board's small picture for the list.
    fn draw_thumb(&self, b: Board) {
        keep(
            move || {
                let jpg = crate::board::render::thumbnail(&b);
                store::save_thumb(&b.id, jpg.as_deref());
                let img = jpg.and_then(|j| image::load_from_memory(&j).ok()).map(|i| i.to_rgb8());
                (b.id, b.updated, img.map(|i| SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(i.as_raw(), i.width(), i.height())))
            },
            |u, (id, at, buf)| {
                u.thumbs.insert(id.clone(), (at, buf.map(Image::from_rgb8).unwrap_or_default()));
                u.show_card(&id);
            },
        );
    }

    /// The keys go to the board.
    fn focus(&self) {
        let s = self.st();
        s.set_board_focus(s.get_board_focus().wrapping_add(1));
    }

    pub fn open_board(&mut self, id: &str) {
        let here = self.ed.as_ref().is_some_and(|e| e.doc.board.id == id);
        if !here && self.ask_first(Next::Board(id.to_string())) {
            return;
        }
        // Whatever was asked for before isn't wanted any more.
        self.asked += 1;
        let asked = self.asked;
        if here {
            self.focus();
            return;
        }
        let id = id.to_string();
        keep(move || (store::open(&id), id), move |u, (r, id)| {
            if u.asked != asked {
                return;
            }
            match r {
                Ok(b) => u.show_board(b),
                Err(e) => {
                    crate::log::warn(&format!("open board: {e}"));
                    u.toast(&tr("This board couldn't be opened."));
                    u.broken.insert(id);
                    u.begin();
                }
            }
        });
    }

    /// A board file from disk: copied in as a new board, then opened.
    pub fn open_file(&mut self, p: &Path) {
        let p = p.to_path_buf();
        if self.ask_first(Next::File(p.clone())) {
            return;
        }
        self.asked += 1;
        keep(
            move || {
                let t = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
                let mut b = Board::from_json(&t)?;
                b.id = uid();
                if b.name.trim().is_empty() {
                    b.name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                }
                b.updated = now_ms();
                store::save(&b)?;
                Ok::<Board, String>(b)
            },
            |u, r| match r {
                Ok(board) => u.show_board(store::Opened { board, unsaved: false, on_disk: true }),
                Err(e) => {
                    crate::log::warn(&format!("open file: {e}"));
                    u.toast(&tr("That file isn't a board InputForge can read."));
                    u.begin();
                }
            },
        );
    }

    fn show_board(&mut self, o: store::Opened) {
        self.close_board();
        self.ed_serial += 1;
        let serial = self.ed_serial;
        let done = move |d: canvas::Done| {
            let _ = slint::invoke_from_event_loop(move || {
                with(move |u| {
                    if u.ed_serial == serial
                        && let Some(e) = u.ed.as_mut()
                    {
                        e.picture(&u.win, d);
                    }
                })
            });
        };
        let dark = self.settings.dark_board;
        let mut e = Editor::new(o.board, self.settings.opts.clone(), dark, crate::i18n::is_arabic(), done);
        e.doc.on_disk = o.on_disk;
        if o.unsaved {
            e.doc.mark_unsaved();
        }
        self.wipe();
        self.settings.last = e.doc.board.id.clone();
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        s.set_dialog(0);
        s.set_naming("".into());
        s.set_open_id(e.doc.board.id.as_str().into());
        s.set_stats(e.stats().into());
        e.sync(&self.win);
        let tool = e.opts.tool.clone();
        e.set_tool(&self.win, &tool);
        self.ed = Some(e);
        self.push_opts();
        let k = self.win.window().scale_factor();
        let (w, h) = (self.win.window().size().width as f32 / k, self.win.window().size().height as f32 / k);
        if let Some(e) = self.ed.as_mut() {
            e.dpr = k;
            if self.canvas.0 > 2.0 {
                e.resized(&self.win, self.canvas.0, self.canvas.1, k);
            } else {
                // Until the canvas is laid out and tells its size.
                (e.w, e.h) = (w - TOOLS - LIST, h - BAR - 35.0);
            }
            e.refresh(&self.win);
        }
        self.focus();
    }

    /// Closes the open board; what isn't saved is kept apart, for the next time.
    fn close_board(&mut self) {
        let Some(mut e) = self.ed.take() else { return };
        e.commit_edit(&self.win);
        self.settings.opts = e.opts.clone();
        e.doc.board.view = Some(e.view);
        let (unsaved, on_disk, looked) = (e.doc.unsaved, e.doc.on_disk, e.save_due || e.view_due);
        let mut b = e.doc.board.clone();
        keep(
            move || {
                let r = if unsaved {
                    b.updated = now_ms();
                    store::save_draft(&b)
                } else {
                    store::drop_draft(&b.id);
                    if on_disk && looked { store::save_view(&b) } else { Ok(()) }
                };
                if let Err(err) = r {
                    crate::log::warn(&format!("whiteboard: closing a board: {err}"));
                }
                if !unsaved && on_disk && !store::thumb_path(&b.id).exists() {
                    store::save_thumb(&b.id, crate::board::render::thumbnail(&b).as_deref());
                    return Some(b.id);
                }
                None
            },
            |u, drawn| {
                if let Some(id) = drawn {
                    u.thumbs.remove(&id);
                }
                u.fill_list();
            },
        );
        self.st().set_open_id("".into());
        self.saving = false;
        crate::board::render::forget_pictures();
    }

    /// The tool options as the window shows them.
    fn push_opts(&self) {
        let Some(e) = &self.ed else { return };
        let o = &e.opts;
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        s.set_tool(o.tool.as_str().into());
        s.set_pen_color(o.pen_color.as_str().into());
        s.set_pen_size(o.pen_size);
        s.set_hl_color(o.hl_color.as_str().into());
        s.set_hl_size(o.hl_size);
        s.set_ink_shape(o.ink_shape);
        s.set_shape(o.shape.as_str().into());
        s.set_shape_fill(o.shape_fill.as_str().into());
        s.set_shape_stroke(o.shape_stroke.as_str().into());
        s.set_shape_sw(o.shape_sw);
        s.set_line_color(o.line_color.as_str().into());
        s.set_line_sw(o.line_sw);
        s.set_line_start(o.line_start);
        s.set_line_end(o.line_end);
        s.set_line_dash(o.line_dash);
        s.set_sticky_color(o.sticky_color.as_str().into());
        s.set_text_color(o.text_color.as_str().into());
        s.set_text_size(o.text_size);
        s.set_text_bold(o.text_bold);
        s.set_emoji(o.emoji.as_str().into());
    }

    // ------------------------------------------------------------ keeping

    /// What changed is kept apart from the board's file, which only the Save
    /// button changes; where the board is looked at goes with the board.
    fn tick(&mut self) {
        let Some(e) = self.ed.as_mut() else { return };
        if (e.save_due || e.view_due) && !self.saving && e.editing.is_none() {
            let changed = std::mem::take(&mut e.doc.dirty);
            (e.save_due, e.view_due) = (false, false);
            e.doc.board.view = Some(e.view);
            let (unsaved, on_disk) = (e.doc.unsaved, e.doc.on_disk);
            let mut b = e.doc.board.clone();
            self.saving = true;
            let write = move || {
                if unsaved {
                    b.updated = now_ms();
                    return store::save_draft(&b);
                }
                store::drop_draft(&b.id);
                if on_disk { store::save_view(&b) } else { Ok(()) }
            };
            keep(write, move |u, r| {
                u.saving = false;
                if changed {
                    u.fill_list();
                }
                if !OPEN.load(Ordering::Relaxed) {
                    // Closed meanwhile: what came after this is written now.
                    u.tick();
                }
                if let Err(err) = r {
                    crate::log::warn(&format!("whiteboard: keeping what isn't saved: {err}"));
                }
            });
        }
        if let Some(e) = &self.ed {
            self.st().set_stats(e.stats().into());
        }
        if self.listed.elapsed() > Duration::from_secs(60) {
            self.fill_list();
        }
    }

    /// The open board as it is now can be read by what comes next on the
    /// boards' thread (before it's copied or written elsewhere).
    fn write_now(&self) {
        if let Some(e) = self.ed.as_ref().filter(|e| e.doc.unsaved || !e.doc.on_disk) {
            let mut b = e.doc.board.clone();
            b.updated = now_ms();
            keeper(move || {
                let _ = store::save_draft(&b);
            });
        }
    }

    // ------------------------------------------------------------ actions

    fn act(&mut self, a: &str, v: &str) {
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        match a {
            // The window and the side list.
            "on-top" => {
                self.settings.on_top = !self.settings.on_top;
                s.set_on_top(self.settings.on_top);
                self.save_settings();
            }
            "list" => {
                self.settings.list_off = !self.settings.list_off;
                s.set_list_on(!self.settings.list_off);
                self.save_settings();
            }
            "save" => {
                self.save_now(None);
                self.focus();
            }
            // The answers to "save the changes?".
            "save-go" => {
                s.set_dialog(0);
                let next = self.next.take();
                self.save_now(next);
            }
            "drop-go" => {
                s.set_dialog(0);
                if let Some(next) = self.next.take() {
                    self.let_go_of_changes();
                    if matches!(next, Next::Close) {
                        self.wipe();
                    }
                    self.go(next);
                }
            }
            "stay" => {
                s.set_dialog(0);
                self.next = None;
                self.focus();
            }
            "new-board" => self.new_board(),
            "open-board" => self.open_board(v),
            "open-file" => {
                let (title, kind) = (tr("Open a board"), tr("Boards"));
                spawn(move || files::open(&title, &[(kind, "*.inkb;*.wboard;*.json")], false), |u, list| {
                    if let Some(p) = list.into_iter().next() {
                        u.open_file(&p);
                    }
                });
            }
            // In the bar ("": the open one), or where it is in the list.
            "ask-rename" => {
                let open = self.ed.as_ref().map(|e| (e.doc.board.id.clone(), e.doc.board.name.clone()));
                let which = if v.is_empty() { open } else { self.found.iter().find(|e| e.id == v).map(|e| (e.id.clone(), e.name.clone())) };
                if let Some((id, name)) = which {
                    s.set_rename_text(name.into());
                    s.set_naming_top(v.is_empty());
                    s.set_naming(id.into());
                }
            }
            "rename" => {
                let (id, name) = (s.get_naming().to_string(), v.trim().to_string());
                if id.is_empty() {
                    return;
                }
                s.set_naming("".into());
                self.focus();
                if let Some(e) = self.ed.as_mut().filter(|e| e.doc.board.id == id) {
                    if !name.is_empty() && e.doc.board.name != name {
                        e.doc.board.name = name.clone();
                        // The name is in its file at once; what's drawn waits for Save.
                        if e.doc.on_disk {
                            e.doc.board.updated = now_ms();
                            e.doc.dirty |= e.doc.unsaved;
                            e.save_due |= e.doc.unsaved;
                            keep(move || store::rename(&id, &name), |u, _| u.fill_list());
                        } else {
                            e.doc.touch();
                            e.save_due = true;
                        }
                        e.sync(&self.win);
                        e.show_saved(&self.win);
                        self.tick();
                    }
                } else if !name.is_empty() && self.found.iter().any(|e| e.id == id && e.name != name) {
                    keep(move || store::rename(&id, &name), |u, _| u.fill_list());
                }
                self.fill_list();
            }
            "duplicate-board" => {
                let id = v.to_string();
                let word = tr("copy");
                self.write_now();
                keep(move || store::duplicate(&id, &word), |u, _| u.fill_list());
            }
            "save-board-file" => {
                let (id, title, kind) = (v.to_string(), tr("Save the board as a file"), tr("Board file"));
                self.write_now();
                spawn(
                    move || {
                        settle();
                        let b = store::open(&id).ok()?.board;
                        let p = files::save(&title, &b.name, &[(kind, "*.inkb")], "inkb")?;
                        Some(std::fs::write(p, b.to_file_json()).is_ok())
                    },
                    |u, r| {
                        if let Some(ok) = r {
                            u.toast(&if ok { tr("Saved") } else { tr("Saving failed") });
                        }
                    },
                );
            }
            "ask-delete" => {
                self.target = v.to_string();
                let name = store::list().into_iter().find(|e| e.id == v).map(|e| e.name).unwrap_or_default();
                s.set_confirm_name(name.into());
                s.set_dialog(3);
            }
            "delete-board" => {
                s.set_dialog(0);
                let id = std::mem::take(&mut self.target);
                if id.is_empty() {
                    return;
                }
                let open = self.ed.as_ref().is_some_and(|e| e.doc.board.id == id);
                // The one after it takes its place.
                let next = self.found.iter().position(|e| e.id == id).and_then(|i| self.found.get(i + 1).or_else(|| i.checked_sub(1).and_then(|i| self.found.get(i)))).map(|e| e.id.clone());
                if open {
                    // As it is now, so it comes back whole from the Recycle Bin.
                    self.write_now();
                    self.ed = None;
                    self.asked += 1;
                    self.saving = false;
                    self.wipe();
                    s.set_open_id("".into());
                    s.set_board_name("".into());
                    self.left = next;
                }
                keep(move || store::delete(&id), |u, r| {
                    if let Err(e) = r {
                        crate::log::warn(&format!("delete: {e}"));
                        u.toast(&tr("The board couldn't be deleted."));
                    }
                    u.fill_list();
                    u.begin();
                });
            }

            // Settings.
            "dark-board" => {
                self.settings.dark_board = !self.settings.dark_board;
                self.save_settings();
                self.look();
            }
            "open-data" => files::reveal(&store::dir()),
            // Its page in the main window, for the shortcut.
            "tool-page" => {
                s.set_fly("".into());
                super::with(|m| {
                    m.show();
                    m.st().set_tool_sel(16);
                    m.go("tools", "");
                });
            }

            // The board's look.
            "board-bg" | "board-bg-color" => {
                if let Some(e) = self.ed.as_mut() {
                    e.doc.checkpoint();
                    if a == "board-bg" {
                        e.doc.board.bg = v.into();
                    } else {
                        e.doc.board.bg_color = v.into();
                    }
                    e.doc.touch();
                    e.doc.recheck();
                    e.save_due = true;
                    e.refresh(&self.win);
                }
            }

            // Tools.
            "tool" => {
                // The keys go to the board (they may be in the list's search, or
                // in an item that's typed in).
                if let Some(e) = self.ed.as_mut() {
                    e.commit_edit(&self.win);
                }
                self.focus();
                match v {
                    "image" => {
                        s.set_fly("".into());
                        images::pick();
                    }
                    "table" | "templates" => {
                        if v == "templates" {
                            self.draw_templates();
                        }
                        s.set_bar_pop("".into());
                        s.set_fly(if s.get_fly() == v { "".into() } else { v.into() });
                    }
                    "chart" => {
                        s.set_fly("".into());
                        self.open_chart_editor(None);
                    }
                    _ => {
                        let has_opts = matches!(v, "pen" | "highlighter" | "eraser" | "shape" | "line" | "sticky" | "text" | "stamp");
                        if let Some(e) = self.ed.as_mut() {
                            e.set_tool(&self.win, v);
                        }
                        // Its options come with it; another click puts them away.
                        s.set_bar_pop("".into());
                        s.set_fly(if has_opts && s.get_fly() != v { v.into() } else { "".into() });
                    }
                }
                self.save_settings();
            }
            "pen-color" | "hl-color" | "pen-size" | "hl-size" | "ink-shape" | "shape" | "shape-fill" | "shape-stroke" | "shape-sw" | "line-color" | "line-sw" | "line-start" | "line-end" | "line-dash" | "sticky-color" | "text-color" | "text-size" | "text-bold" | "emoji" => {
                if let Some(e) = self.ed.as_mut() {
                    let o = &mut e.opts;
                    let n: f32 = v.parse().unwrap_or(0.0);
                    match a {
                        "pen-color" => o.pen_color = v.into(),
                        "hl-color" => o.hl_color = v.into(),
                        "pen-size" => o.pen_size = n,
                        "hl-size" => o.hl_size = n,
                        "ink-shape" => o.ink_shape = !o.ink_shape,
                        "shape" => o.shape = v.into(),
                        "shape-fill" => o.shape_fill = v.into(),
                        "shape-stroke" => o.shape_stroke = v.into(),
                        "shape-sw" => o.shape_sw = n,
                        "line-color" => o.line_color = v.into(),
                        "line-sw" => o.line_sw = n,
                        "line-start" => o.line_start = !o.line_start,
                        "line-end" => o.line_end = !o.line_end,
                        "line-dash" => o.line_dash = !o.line_dash,
                        "sticky-color" => o.sticky_color = v.into(),
                        "text-color" => o.text_color = v.into(),
                        "text-size" => o.text_size = n,
                        "text-bold" => o.text_bold = !o.text_bold,
                        _ => o.emoji = v.into(),
                    }
                    if a == "shape" {
                        e.set_tool(&self.win, "shape");
                    }
                    if a == "emoji" {
                        e.set_tool(&self.win, "stamp");
                    }
                }
                self.push_opts();
                self.save_settings();
            }
            "pick-color" => {
                let cur = match v {
                    "pen-color" => s.get_pen_color(),
                    "hl-color" => s.get_hl_color(),
                    "shape-fill" => s.get_shape_fill(),
                    "shape-stroke" => s.get_shape_stroke(),
                    "line-color" => s.get_line_color(),
                    "text-color" => s.get_text_color(),
                    "sel-color" => s.get_sel_color(),
                    "sel-fill" => s.get_sel_fill(),
                    _ => SharedString::new(),
                };
                let cur = if cur.starts_with('#') { cur } else { "#4f6bed".into() };
                s.set_pick_hex(cur);
                s.set_pick_for(v.into());
            }
            "pick-done" => {
                let hex = v.trim().to_string();
                let hex = if hex.starts_with('#') { hex } else { format!("#{hex}") };
                if crate::board::render::parse_color(&hex).is_none() {
                    self.toast(&tr("That isn't a color (try #4f6bed)."));
                    return;
                }
                let target = s.get_pick_for().to_string();
                s.set_pick_for("".into());
                self.act(&target, &hex);
            }

            // The selection.
            "sel-color" | "sel-fill" | "sel-size" | "sel-shape" | "sel-bold" | "sel-dash" | "sel-arrow-start" | "sel-arrow-end" | "sel-font" | "sel-center" => {
                if let Some(e) = self.ed.as_mut() {
                    e.sel_set(&self.win, a, v);
                }
            }
            "table" => {
                if let Some(e) = self.ed.as_mut() {
                    e.table_op(&self.win, v);
                }
            }
            "edit-text" => {
                if let Some(e) = self.ed.as_mut() {
                    let sel = e.doc.selected();
                    if sel.len() == 1 {
                        let it = sel[0].clone();
                        match &it.kind {
                            Kind::Table(_) => e.start_edit(&self.win, &it.id, Some((0, 0)), false),
                            _ if it.editable() => e.start_edit(&self.win, &it.id, None, false),
                            _ => {}
                        }
                    }
                }
            }
            "edit-chart" => {
                let id = self.ed.as_ref().and_then(|e| e.doc.selected().first().map(|i| i.id.clone()));
                self.open_chart_editor(id);
            }
            "duplicate" | "lock" | "delete" | "front" | "back" | "group" | "ungroup" | "select-all" | "undo" | "redo" | "copy" | "cut" | "clear-ink" => {
                s.set_bar_pop("".into());
                s.set_dialog(0);
                let Some(e) = self.ed.as_mut() else { return };
                match a {
                    "duplicate" => e.doc.duplicate(30.0),
                    "lock" => e.doc.toggle_lock(),
                    "delete" => {
                        e.doc.delete_selected();
                    }
                    "front" => e.doc.reorder(true),
                    "back" => e.doc.reorder(false),
                    "group" => e.doc.group(true),
                    "ungroup" => e.doc.group(false),
                    "select-all" => {
                        e.set_tool(&self.win, "select");
                        e.doc.select_all();
                    }
                    "undo" | "redo" => {
                        if a == "undo" { e.undo(&self.win) } else { e.redo(&self.win) }
                        s.set_board_focus(s.get_board_focus().wrapping_add(1));
                    }
                    "copy" => e.copy(&self.win, false),
                    "cut" => e.copy(&self.win, true),
                    _ => {
                        e.doc.clear_ink();
                    }
                }
                e.save_due |= e.doc.dirty;
                e.refresh(&self.win);
            }
            "paste-here" => {
                s.set_ctx_on(false);
                if let Some(e) = self.ed.as_mut() {
                    e.paste(e.pointer_world);
                }
            }
            "note-here" => {
                s.set_ctx_on(false);
                if let Some(e) = self.ed.as_mut() {
                    let (x, y) = e.pointer_world.unwrap_or_else(|| e.center());
                    e.new_sticky(&self.win, x, y);
                }
            }
            "copy-image" => {
                s.set_ctx_on(false);
                s.set_bar_pop("".into());
                if let Some(w) = self.export_what(true) {
                    spawn(move || export::copy_picture(&w), |u, r| u.toast(&if r { tr("Copied as a picture") } else { tr("Copying failed") }));
                }
            }
            "export-selection" => {
                s.set_ctx_on(false);
                s.set_bar_pop("".into());
                s.set_export_sel_only(true);
                s.set_fly_y(0.0);
                s.set_fly("export".into());
            }
            "export" => self.export(v),

            // View.
            "zoom-in" | "zoom-out" | "zoom-reset" | "zoom-fit" => {
                if let Some(e) = self.ed.as_mut() {
                    let (cx, cy) = (e.w / 2.0, e.h / 2.0);
                    match a {
                        "zoom-in" => e.zoom_at(&self.win, cx, cy, e.view.z * 1.2),
                        "zoom-out" => e.zoom_at(&self.win, cx, cy, e.view.z / 1.2),
                        "zoom-reset" => e.zoom_at(&self.win, cx, cy, 1.0),
                        _ => e.fit(&self.win),
                    }
                }
            }

            // Inserting.
            "insert-template" => {
                s.set_fly("".into());
                if let Some(e) = self.ed.as_mut() {
                    let items = templates::instantiate(v, e.rtl, 0.0, 0.0);
                    if e.doc.board.items.is_empty() {
                        // The board starts as this template, and takes its name.
                        if e.doc.board.name == tr("Untitled board")
                            && let Some(t) = templates::LIST.iter().find(|t| t.key == v)
                        {
                            e.doc.board.name = if e.rtl { t.name_ar } else { t.name_en }.to_string();
                        }
                        e.add_centered(&self.win, items, Some((0.0, 0.0)));
                        e.doc.sel.clear();
                        e.sync(&self.win);
                        e.fit(&self.win);
                    } else {
                        e.add_centered(&self.win, items, None);
                        if let Some(bb) = e.bbox_of_selection() {
                            e.show_rect(&self.win, bb);
                        }
                    }
                }
                self.push_opts();
                self.focus();
            }
            "insert-table" => {
                s.set_fly("".into());
                let (rows, cols, header) = (s.get_table_rows().clamp(1, 60) as usize, s.get_table_cols().clamp(1, 30) as usize, s.get_table_header());
                if let Some(e) = self.ed.as_mut() {
                    let (cw, rh) = (150.0, 44.0);
                    let t = Table {
                        x: 0.0,
                        y: 0.0,
                        w: cw * cols as f32,
                        h: rh * rows as f32,
                        rows,
                        cols,
                        cells: vec![vec![String::new(); cols]; rows],
                        header,
                        header_color: "#4f6bed".into(),
                        font_size: 15.0,
                        rtl: e.rtl.then_some(true),
                    };
                    e.add_centered(&self.win, vec![Item::new(Kind::Table(t))], None);
                }
            }
            "chart-preset" | "chart-kind" | "chart-title" | "chart-add-row" | "chart-del-row" | "chart-add-series" | "chart-del-series" => self.chart_change(a, v),
            "chart-done" => self.chart_done(),
            _ => crate::log::warn(&format!("unknown action {a} {v}")),
        }
    }

    // ------------------------------------------------------------ charts

    pub fn open_chart_editor(&mut self, id: Option<String>) {
        let ar = crate::i18n::is_arabic();
        let existing = id.as_ref().and_then(|id| self.ed.as_ref()?.doc.get(id)).and_then(|i| match &i.kind {
            Kind::Chart(c) => Some(c.clone()),
            _ => None,
        });
        let chart = existing.clone().unwrap_or_else(|| {
            let p = chart::presets(ar).into_iter().next().unwrap();
            Chart { x: 0.0, y: 0.0, w: 520.0, h: 340.0, chart_type: p.chart_type.into(), title: p.title, labels: p.labels, series: p.series, colors: None }
        });
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        s.set_chart_presets(model(chart::presets(ar).into_iter().map(|p| ChartPreset { key: p.key.into(), name: p.name.into(), kind: p.chart_type.into() }).collect()));
        s.set_chart_editing(existing.is_some());
        self.chart = Some(ChartEdit { id: existing.is_some().then_some(id).flatten(), chart });
        self.push_chart(true);
        s.set_dialog(6);
    }

    /// The chart dialog's fields and preview; `grid` also rebuilds the grid
    /// (not while typing in it, or the cursor would jump).
    fn push_chart(&self, grid: bool) {
        let Some(ce) = &self.chart else { return };
        let c = &ce.chart;
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        if grid {
            s.set_chart_kind(c.chart_type.as_str().into());
            s.set_chart_title(c.title.as_str().into());
            s.set_chart_series(model(c.series.iter().map(|x| SharedString::from(x.name.as_str())).collect()));
            let rows: Vec<ChartRow> = c
                .labels
                .iter()
                .enumerate()
                .map(|(i, l)| ChartRow { label: l.as_str().into(), values: model(c.series.iter().map(|x| SharedString::from(x.values.get(i).map(|v| chart::fmt_num(*v)).unwrap_or_default())).collect()) })
                .collect();
            s.set_chart_rows(model(rows));
        }
        let item = Item::new(Kind::Chart(c.clone()));
        let pm = crate::board::render::render_items(std::slice::from_ref(&item), &HashMap::new(), "#ffffff", &crate::board::render::ExportOpts { scale: 1.0, pad: 0.0, fit: Some((520, 340)), transparent: true });
        if let Some(p) = pm {
            let mut b = SharedPixelBuffer::<slint::Rgba8Pixel>::new(p.width(), p.height());
            b.make_mut_bytes().copy_from_slice(p.data());
            s.set_chart_preview(Image::from_rgba8_premultiplied(b));
        }
    }

    fn chart_change(&mut self, a: &str, v: &str) {
        let ar = crate::i18n::is_arabic();
        let Some(ce) = self.chart.as_mut() else { return };
        let c = &mut ce.chart;
        let mut grid = true;
        match a {
            "chart-preset" => {
                if let Some(p) = chart::presets(ar).into_iter().find(|p| p.key == v) {
                    c.chart_type = p.chart_type.into();
                    c.title = p.title;
                    c.labels = p.labels;
                    c.series = p.series;
                }
            }
            "chart-kind" => c.chart_type = v.into(),
            "chart-title" => {
                c.title = v.into();
                grid = false;
            }
            "chart-add-row" if c.labels.len() < 24 => {
                c.labels.push(format!("{} {}", tr("Item"), c.labels.len() + 1));
                for s in &mut c.series {
                    s.values.push(0.0);
                }
            }
            "chart-del-row" if c.labels.len() > 1 => {
                c.labels.pop();
                for s in &mut c.series {
                    s.values.truncate(c.labels.len());
                }
            }
            "chart-add-series" if c.series.len() < 6 => {
                let n = c.labels.len();
                c.series.push(Series { name: format!("{} {}", tr("Series"), c.series.len() + 1), values: vec![0.0; n], color: None });
            }
            "chart-del-series" if c.series.len() > 1 => {
                c.series.pop();
            }
            _ => {}
        }
        self.push_chart(grid);
    }

    fn chart_cell(&mut self, row: i32, col: i32, text: &str) {
        let Some(ce) = self.chart.as_mut() else { return };
        let c = &mut ce.chart;
        let r = row.max(0) as usize;
        if col < 0 {
            if let Some(l) = c.labels.get_mut(r) {
                *l = text.to_string();
            }
        } else if let Some(s) = c.series.get_mut(col as usize) {
            let v: f64 = text.trim().replace(',', "").replace('٫', ".").parse().unwrap_or(0.0);
            if s.values.len() <= r {
                s.values.resize(r + 1, 0.0);
            }
            s.values[r] = v;
        }
        self.push_chart(false);
    }

    fn chart_done(&mut self) {
        self.st().set_dialog(0);
        let Some(ce) = self.chart.take() else { return };
        let Some(e) = self.ed.as_mut() else { return };
        match ce.id {
            Some(id) => {
                e.doc.checkpoint();
                if let Some(it) = e.doc.get_mut(&id)
                    && let Kind::Chart(c) = &mut it.kind
                {
                    let (x, y, w, h) = (c.x, c.y, c.w, c.h);
                    *c = ce.chart;
                    (c.x, c.y, c.w, c.h) = (x, y, w, h);
                }
                e.doc.changed();
                e.save_due = true;
                e.refresh(&self.win);
            }
            None => e.add_centered(&self.win, vec![Item::new(Kind::Chart(ce.chart))], None),
        }
    }

    // ------------------------------------------------------------ export

    fn export_what(&self, only_sel: bool) -> Option<export::What> {
        let e = self.ed.as_ref()?;
        let items: Vec<Item> = if only_sel && !e.doc.sel.is_empty() { e.doc.selected().into_iter().cloned().collect() } else { e.doc.board.items.clone() };
        if items.is_empty() {
            return None;
        }
        Some(export::What { items, assets: e.doc.board.assets.clone(), bg_color: e.doc.board.bg_color.clone(), name: e.doc.board.name.clone() })
    }

    fn export(&mut self, kind: &str) {
        let win = self.win.clone_strong();
        let s = win.global::<State>();
        let only = s.get_export_sel_only() && s.get_has_sel();
        s.set_fly("".into());
        let Some(w) = self.export_what(only) else {
            self.toast(&tr("The board is empty."));
            return;
        };
        if kind == "clip" {
            spawn(move || export::copy_picture(&w), |u, r| u.toast(&if r { tr("Copied as a picture") } else { tr("Copying failed") }));
            return;
        }
        let (label, pat, ext) = match kind {
            "png" => (tr("PNG picture"), "*.png", "png"),
            "jpg" => (tr("JPG picture"), "*.jpg", "jpg"),
            "pdf" => (tr("PDF document"), "*.pdf", "pdf"),
            _ => (tr("Board file"), "*.inkb", "inkb"),
        };
        let board = self.ed.as_ref().map(|e| e.doc.board.clone());
        let title = tr("Export");
        spawn(
            move || {
                let Some(path) = files::save(&title, &w.name, &[(label, pat)], ext) else { return Ok(false) };
                let data = match ext {
                    "png" => export::png(&w)?,
                    "jpg" => export::jpeg(&w)?,
                    "pdf" => export::pdf(&w)?,
                    _ => export::board_file(board.as_ref().ok_or("no board")?, &w, only).into_bytes(),
                };
                std::fs::write(&path, data).map_err(|e| e.to_string())?;
                Ok::<bool, String>(true)
            },
            |u, r| match r {
                Ok(true) => u.toast(&tr("Exported")),
                Ok(false) => {}
                Err(e) => {
                    crate::log::warn(&format!("export: {e}"));
                    u.toast(&tr("Export failed"));
                }
            },
        );
    }

    // ------------------------------------------------------------ keys

    /// A key with Ctrl while something is typed in (an item, the search, a
    /// name), before the text box has it; true: it's taken care of.
    fn text_key(&mut self, text: &str, mods: i32) -> bool {
        // (Ctrl+Alt writes letters on some keyboards.)
        let Some(k) = latin(text).filter(|_| mods & 5 == 1) else { return false };
        let win = self.win.clone_strong();
        if k == 's' {
            self.save_now(None);
            return true;
        }
        if k == 'z'
            && mods & 2 == 0
            && let Some(e) = self.ed.as_mut()
            && e.untouched(&win)
        {
            // Nothing typed to take back: the board's last step is, so a
            // sticky note that was just put there goes.
            e.undo(&win);
            return true;
        }
        if text.to_lowercase() == k.to_string() {
            return false;
        }
        // The text box knows its keys by their Latin letters only.
        let k: SharedString = k.to_string().into();
        slint::Timer::single_shot(Duration::ZERO, move || {
            use slint::platform::{Key, WindowEvent};
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
            // With Ctrl, which may have been let go of by now: it's not a letter to write.
            let ctrl: SharedString = Key::Control.into();
            let w = win.window();
            w.dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
            w.dispatch_event(WindowEvent::KeyPressed { text: k.clone() });
            w.dispatch_event(WindowEvent::KeyReleased { text: k });
            if unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) } >= 0 {
                w.dispatch_event(WindowEvent::KeyReleased { text: ctrl });
            }
        });
        true
    }

    fn key(&mut self, text: &str, mods: i32) -> bool {
        let ctrl = mods & 1 != 0;
        // The same keys whatever language the keyboard is on.
        let same = latin(text).filter(|_| ctrl || !text.is_ascii()).map(String::from);
        let text = same.as_deref().unwrap_or(text);
        let k = text.to_lowercase();
        if ctrl && k == "s" {
            self.save_now(None);
            return true;
        }
        if ctrl && k == "e" && self.ed.is_some() {
            let s = self.st();
            s.set_export_sel_only(false);
            s.set_fly_y(0.0);
            s.set_fly("export".into());
            return true;
        }
        if ctrl && (k == "n" || k == "o") {
            self.act(if k == "n" { "new-board" } else { "open-file" }, "");
            return true;
        }
        // F2
        if text == "\u{F705}" {
            self.act("ask-rename", "");
            return true;
        }
        if text == "?" && self.ed.as_ref().is_some_and(|e| e.editing.is_none()) {
            self.st().set_dialog(8);
            return true;
        }
        let Some(e) = self.ed.as_mut() else { return false };
        let r = e.key(&self.win, text, mods);
        let tool = e.opts.tool.clone();
        if self.st().get_tool() != tool.as_str() {
            self.st().set_tool(tool.into());
            // (The options of the one before.)
            self.st().set_fly("".into());
        }
        r
    }
}

/// A keyboard language to read keys with instead of the one in use, for checks.
static LAYOUT: AtomicIsize = AtomicIsize::new(0);

/// The Latin letter (or sign) on the key that writes `text`: shortcuts are the
/// same keys on an Arabic keyboard, where Z writes "ئ".
fn latin(text: &str) -> Option<char> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, HKL};
    let at = LAYOUT.load(Ordering::Relaxed);
    latin_on(text, if at != 0 { HKL(at as _) } else { unsafe { GetKeyboardLayout(0) } })
}

fn latin_on(text: &str, layout: windows::Win32::UI::Input::KeyboardAndMouse::HKL) -> Option<char> {
    let mut it = text.encode_utf16();
    // One character that's written (Esc, Ctrl and the arrows aren't).
    let (Some(c), None) = (it.next(), it.next()) else { return None };
    if c < 0x21 || c == 0x7f || (0xE000..0xF900).contains(&c) {
        return None;
    }
    let r = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanExW(c, layout) };
    if r == -1 {
        return None;
    }
    let shift = r as u16 & 0x100 != 0;
    match r as u16 & 0xFF {
        k @ 0x30..=0x39 => Some(k as u8 as char),
        k @ 0x41..=0x5A => Some((k as u8 as char).to_ascii_lowercase()),
        0xBB => Some('='),
        0xBD => Some('-'),
        0xBF if shift => Some('?'),
        0xDB => Some('['),
        0xDD => Some(']'),
        _ => None,
    }
}

/// The time a board changed, the way people say it.
fn when(ms: i64) -> String {
    let ago = (now_ms() - ms).max(0) / 1000;
    if ago < 60 {
        return tr("Just now");
    }
    if ago < 3600 {
        return crate::trf!("{} min ago", ago / 60);
    }
    if ago < 86400 {
        return crate::trf!("{} h ago", ago / 3600);
    }
    let days = ago / 86400;
    if days == 1 {
        return tr("Yesterday");
    }
    if days < 7 {
        return crate::trf!("{} days ago", days);
    }
    // The date (y-m-d from days since 1970).
    let z = ms / 86_400_000 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{d}/{m}/{y}")
}

fn shortcuts() -> Vec<KeyRow> {
    let rows: [(&str, &str); 25] = [
        ("V", crate::i18n::mark("Select")),
        ("H / Space", crate::i18n::mark("Pan")),
        ("P", crate::i18n::mark("Pen")),
        ("I", crate::i18n::mark("Highlighter")),
        ("E", crate::i18n::mark("Eraser")),
        ("L", crate::i18n::mark("Lasso")),
        ("R", crate::i18n::mark("Shapes")),
        ("A", crate::i18n::mark("Line / arrow")),
        ("N", crate::i18n::mark("Sticky note")),
        ("T", crate::i18n::mark("Text box")),
        ("K", crate::i18n::mark("Laser pointer")),
        ("Ctrl+S", crate::i18n::mark("Save")),
        ("Ctrl+Z / Ctrl+Y", crate::i18n::mark("Undo / redo")),
        ("Ctrl+C / X / V", crate::i18n::mark("Copy / cut / paste")),
        ("Ctrl+D", crate::i18n::mark("Duplicate")),
        ("Ctrl+G", crate::i18n::mark("Group / ungroup")),
        ("Ctrl+A", crate::i18n::mark("Select all")),
        ("Del", crate::i18n::mark("Delete")),
        ("[ / ]", crate::i18n::mark("Send to back / bring to front")),
        ("Shift", crate::i18n::mark("Straight lines, even shapes")),
        ("Alt + drag", crate::i18n::mark("Drag a copy")),
        ("Ctrl + wheel", crate::i18n::mark("Zoom")),
        ("Ctrl+0 / Ctrl+1", crate::i18n::mark("Fit / 100%")),
        ("Ctrl+N", crate::i18n::mark("New board")),
        ("F2", crate::i18n::mark("Rename")),
    ];
    rows.iter().map(|(k, w)| KeyRow { keys: (*k).into(), what: tr(w).into() }).collect()
}

fn hwnd_of(win: &BoardWindow) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match win.window().window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Files dropped on the window (WM_DROPFILES, from pen.rs's subclass).
pub fn files_dropped(paths: Vec<PathBuf>, x: f32, y: f32) {
    with(move |u| {
        let at = u.ed.as_ref().map(|e| {
            // Window pixels to board: the canvas starts under the top bar,
            // beside the list (the tools, in Arabic).
            let k = u.win.window().scale_factor();
            e.view.to_world(x / k - u.canvas_x, y / k - BAR)
        });
        images::dropped(paths, at);
    });
}

fn wire(win: &BoardWindow) {
    let api = win.global::<Api>();
    api.on_minimize({
        let w = win.as_weak();
        move || {
            if let Some(w) = w.upgrade() {
                w.window().set_minimized(true);
            }
        }
    });
    api.on_maximize(|| with(|u| u.toggle_maximized()));
    api.on_close(close_asked);
    api.on_act(|a, v| {
        let (a, v) = (a.to_string(), v.to_string());
        with(move |u| u.act(&a, &v));
    });
    api.on_parse_color(|s| editor::to_slint(s.trim()));
    api.on_pointer(|k, b, x, y, m| {
        with(move |u| {
            if let Some(e) = u.ed.as_mut() {
                e.pointer(&u.win, k, b, x, y, m);
                if e.opts.tool == "laser" && !u.laser.running() {
                    u.laser.start(slint::TimerMode::Repeated, Duration::from_millis(16), || {
                        with(|u| {
                            if !u.ed.as_mut().is_some_and(|e| e.update_laser(&u.win)) {
                                u.laser.stop();
                            }
                        })
                    });
                }
            }
        })
    });
    api.on_wheel(|dx, dy, x, y, m| {
        with(move |u| {
            if let Some(e) = u.ed.as_mut() {
                e.wheel(&u.win, -dx, -dy, x, y, m);
            }
        })
    });
    api.on_canvas_size(|x, w, h| {
        with(move |u| {
            let k = u.win.window().scale_factor();
            u.canvas_x = x;
            u.canvas = (w, h);
            if let Some(e) = u.ed.as_mut() {
                e.resized(&u.win, w, h, k);
            }
        })
    });
    api.on_key(|t, m| UI.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(|u| u.key(&t, m)))).unwrap_or(false));
    api.on_text_key(|t, m| UI.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(|u| u.text_key(&t, m)))).unwrap_or(false));
    api.on_edit_changed(|t| {
        let t = t.to_string();
        with(move |u| {
            if let Some(e) = u.ed.as_mut() {
                e.edit_changed(&u.win, &t);
            }
        })
    });
    api.on_edit_done(|d| {
        with(move |u| {
            if let Some(e) = u.ed.as_mut() {
                if d == 0 {
                    e.commit_edit(&u.win);
                } else {
                    e.edit_next_cell(&u.win, d);
                }
            }
        })
    });
    api.on_boards_view(|from, to| {
        with(move |u| {
            u.view = (from.max(0) as usize, to.max(0) as usize);
            u.load_thumbs();
        })
    });
    api.on_search_changed(|t| {
        let t = t.to_string();
        with(move |u| {
            u.search = t;
            u.fill_list();
        })
    });
    api.on_chart_cell(|r, c, t| {
        let t = t.to_string();
        with(move |u| u.chart_cell(r, c, &t));
    });
    api.on_chart_series_name(|i, t| {
        let t = t.to_string();
        with(move |u| {
            if let Some(ce) = u.chart.as_mut()
                && let Some(s) = ce.chart.series.get_mut(i.max(0) as usize)
            {
                s.name = t;
            }
            u.push_chart(false);
        })
    });
}

/// Development: `--shot board <png> ar|en <page>[,<template>][,neon][,dark]`:
/// home (the newest of made-up boards), blank, board, or one of the panels
/// and drawings below, off screen, with boards in a folder of their own.
pub(super) fn shot(out: String, arg: &str) {
    let mut parts = arg.split(',').map(str::to_string);
    let page = parts.next().filter(|p| !p.is_empty()).unwrap_or_else(|| "home".into());
    let more: Vec<String> = parts.collect();
    let arabic = crate::i18n::is_arabic();
    let dir = std::env::temp_dir().join(format!("inputforge-board-{}", std::process::id()));
    store::keep_in(dir.clone());
    store::save_settings(&Settings { imported_old: true, small: true, dark_board: more.iter().any(|m| m == "dark"), ..Default::default() });
    if page != "blank" {
        // Boards of the first templates, a few hours apart.
        let n = if page == "many" { 300 } else { 7 };
        for i in 0..n {
            let t = &templates::LIST[i % templates::LIST.len()];
            let mut b = Board::new(if arabic { t.name_ar } else { t.name_en });
            if i < 15 {
                b.items = templates::instantiate(t.key, arabic, 0.0, 0.0);
            }
            b.updated = now_ms() - (i as i64 + 1) * 17_000_000;
            let _ = store::save(&b);
            if i < 15 {
                store::save_thumb(&b.id, crate::board::render::thumbnail(&b).as_deref());
            }
        }
    }
    if page == "open" {
        try_open(dir, 0);
        return;
    }
    if let Err(e) = build() {
        eprintln!("whiteboard: {e}");
        crate::end();
    }
    let page2 = page.clone();
    with(move |u| {
        if more.iter().any(|m| m == "neon") {
            u.win.global::<Theme>().set_style(1);
        }
        let (w, h) = std::env::var("INPUTFORGE_SIZE").ok().and_then(|v| v.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))).unwrap_or((880.0, 560.0));
        u.win.window().set_size(slint::LogicalSize::new(w, h));
        u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
        let made = !matches!(page.as_str(), "home" | "many" | "homemenu" | "naming" | "blank" | "delete" | "switch");
        u.show(!made);
        if !made {
            let page = page.clone();
            slint::Timer::single_shot(Duration::from_millis(1400), move || {
                with(move |u| {
                    let id = u.found.get(1).map(|e| e.id.clone()).unwrap_or_default();
                    match page.as_str() {
                        "homemenu" => {
                            let s = u.st();
                            (s.set_menu_x(90.0), s.set_menu_y(260.0), s.set_menu_id(id.into()), s.set_menu_on(true));
                        }
                        "naming" => u.act("ask-rename", &id),
                        "delete" => u.act("ask-delete", &id),
                        // Drawn on, then boards picked faster than they open:
                        // what was drawn must still be there.
                        "switch" => {
                            let first = u.found[0].id.clone();
                            let Some(e) = u.ed.as_mut() else { return };
                            let win = u.win.clone_strong();
                            let was = e.doc.board.items.len();
                            e.set_tool(&win, "pen");
                            e.pointer(&win, 0, 1, 100.0, 40.0, 0);
                            e.pointer(&win, 2, 1, 200.0, 60.0, 0);
                            e.pointer(&win, 2, 1, 300.0, 40.0, 0);
                            e.pointer(&win, 1, 1, 300.0, 40.0, 0);
                            // Leaving asks, and nothing goes until it's answered.
                            u.open_board(&id);
                            println!("switch: asked: {}, still there: {}", u.st().get_dialog() == 11, u.ed.as_ref().is_some_and(|e| e.doc.board.id == first));
                            u.act("stay", "");
                            u.act("save", "");
                            for (ms, to) in [(0, &id), (0, &first), (0, &id), (2, &first), (9, &id), (12, &first), (30, &id), (31, &first), (33, &id), (34, &first)] {
                                let to = to.clone();
                                slint::Timer::single_shot(Duration::from_millis(ms), move || with(move |u| u.open_board(&to)));
                            }
                            slint::Timer::single_shot(Duration::from_millis(1000), move || {
                                settle();
                                let kept = store::load(&first).map_or(0, |b| b.items.len());
                                with(move |u| {
                                    let e = u.ed.as_ref().unwrap();
                                    println!("switch: {was} items, one drawn; the first board is open: {}, {} on it, {kept} in its file", e.doc.board.id == first, e.doc.board.items.len());
                                })
                            });
                        }
                        _ => {}
                    }
                })
            });
            return;
        }
        let mut b = Board::new(if arabic { "لوحة تجريبية" } else { "Demo board" });
        b.bg = "dots".into();
        let k = more.iter().find(|m| templates::LIST.iter().any(|t| t.key == m.as_str())).cloned().unwrap_or_else(|| "brainstorm".into());
        b.items = templates::instantiate(&k, arabic, 0.0, 0.0);
        u.show_board(store::Opened { board: b, unsaved: false, on_disk: false });
        if let Some(e) = u.ed.as_mut() {
            e.set_tool(&u.win, "select");
        }
        let win = u.win.clone_strong();
        let s = win.global::<State>();
        match page.as_str() {
            "rename" => u.act("ask-rename", ""),
            "templates" => u.act("tool", "templates"),
            "table" | "export" | "settings" | "bg" => s.set_fly(page.as_str().into()),
            "chart" => u.open_chart_editor(None),
            "shortcuts" => s.set_dialog(8),
            "clear" => s.set_dialog(10),
            "color" => u.act("pick-color", "pen-color"),
            // Draws with the pointer as a person would: a pen stroke, a
            // rectangle, a sticky moved, text typed (checks the editor's paths).
            "draw" => {
                later(|u| {
                    let Some(e) = u.ed.as_mut() else { return };
                    let w = u.win.clone_strong();
                    e.set_tool(&w, "pen");
                    e.pointer(&w, 0, 1, 300.0, 600.0, 0);
                    for i in 0..60 {
                        let a = i as f32 / 59.0 * std::f32::consts::TAU;
                        e.pointer(&w, 2, 1, 360.0 + 60.0 * a.cos(), 600.0 + 40.0 * a.sin(), 0);
                    }
                    e.pointer(&w, 1, 1, 420.0, 600.0, 0);
                    e.set_tool(&w, "shape");
                    e.pointer(&w, 0, 1, 520.0, 560.0, 0);
                    e.pointer(&w, 2, 1, 600.0, 620.0, 0);
                    e.pointer(&w, 2, 1, 680.0, 680.0, 0);
                    e.pointer(&w, 1, 1, 680.0, 680.0, 0);
                    // Move the first sticky by 120 px.
                    e.set_tool(&w, "select");
                    let st = e.doc.board.items.iter().find(|i| matches!(i.kind, Kind::Sticky(_))).map(crate::board::geom::bbox);
                    if let Some(bb) = st {
                        let (x, y) = e.view.to_screen(bb.cx(), bb.cy());
                        e.pointer(&w, 0, 1, x, y, 0);
                        e.pointer(&w, 2, 1, x + 60.0, y + 10.0, 0);
                        e.pointer(&w, 2, 1, x + 120.0, y + 20.0, 0);
                        e.pointer(&w, 1, 1, x + 120.0, y + 20.0, 0);
                    }
                    // Text.
                    e.set_tool(&w, "text");
                    e.pointer(&w, 0, 1, 800.0, 620.0, 0);
                    e.pointer(&w, 1, 1, 800.0, 620.0, 0);
                    w.global::<State>().set_edit_text("Hello InputForge مرحبا".into());
                    e.edit_changed(&w, "Hello InputForge مرحبا");
                    e.commit_edit(&w);
                    println!("items after drawing: {}, undo: {}", e.doc.board.items.len(), e.doc.can_undo());
                });
            }
            // A stroke still being drawn, or lifted: the two pictures must match.
            "ink" | "inkup" | "resize" | "resizeup" | "typeresize" => {
                let typing = page == "typeresize";
                let up = page.ends_with("up") || typing;
                let text_only = page.contains("resize");
                later(move |u| {
                    let Some(e) = u.ed.as_mut() else { return };
                    let w = u.win.clone_strong();
                    if !text_only {
                    e.set_tool(&w, "pen");
                    e.opts.pen_size = 16.0;
                    e.pointer(&w, 0, 1, 90.0, 150.0, 0);
                    for i in 0..80 {
                        let t = i as f32 / 79.0;
                        e.pointer(&w, 2, 1, 90.0 + 1000.0 * t, 150.0 + 120.0 * (t * 9.0).sin(), 0);
                    }
                    if up {
                        e.pointer(&w, 1, 1, 1090.0, 150.0 + 120.0 * 9f32.sin(), 0);
                    }
                    return;
                    }
                    // A text box widened from its right handle.
                    e.set_tool(&w, "text");
                    e.pointer(&w, 0, 1, 300.0, 500.0, 0);
                    e.pointer(&w, 1, 1, 300.0, 500.0, 0);
                    w.global::<State>().set_edit_text("Ali".into());
                    e.edit_changed(&w, "Ali");
                    if !typing {
                        e.commit_edit(&w);
                        e.set_tool(&w, "select");
                    }
                    let bb = e.doc.selected().first().map(|i| crate::board::geom::bbox(i));
                    if let Some(bb) = bb {
                        let (x, y) = e.view.to_screen(bb.right(), bb.cy());
                        e.pointer(&w, 0, 1, x, y, 0);
                        e.pointer(&w, 2, 1, x + 150.0, y, 0);
                        e.pointer(&w, 2, 1, x + 300.0, y, 0);
                        if up {
                            e.pointer(&w, 1, 1, x + 300.0, y, 0);
                        }
                    }
                });
            }
            // Lines fastened to boxes and to each other.
            "ports" | "links" | "linkslive" | "group" => {
                let page3 = page.clone();
                later(move |u| {
                    let Some(e) = u.ed.as_mut() else { return };
                    let w = u.win.clone_strong();
                    use crate::board::links::port;
                    let grab = |e: &mut Editor, id: &str, side: &str| {
                        let it = e.doc.get(id).unwrap().clone();
                        let (x, y) = port(&it, side).unwrap();
                        let (sx, sy) = e.view.to_screen(x, y);
                        let (ox, oy) = crate::board::links::outward(side);
                        (sx + ox * 20.0, sy + oy * 20.0)
                    };
                    let shape_at = |e: &mut Editor, x: f32, y: f32| -> String {
                        e.set_tool(&w, "shape");
                        e.pointer(&w, 0, 1, x, y, 0);
                        e.pointer(&w, 1, 1, x, y, 0);
                        e.doc.board.items.last().unwrap().id.clone()
                    };
                    let a = shape_at(e, 250.0, 300.0);
                    e.set_tool(&w, "select");
                    // Hover the box: its pull handles show.
                    e.pointer(&w, 2, 0, 250.0, 300.0, 0);
                    if page3 == "ports" {
                        return;
                    }
                    let (gx, gy) = grab(e, &a, "e");
                    e.pointer(&w, 2, 0, gx, gy, 0);
                    e.pointer(&w, 0, 1, gx, gy, 0);
                    e.pointer(&w, 2, 1, 500.0, 330.0, 0);
                    e.pointer(&w, 2, 1, 650.0, 360.0, 0);
                    e.pointer(&w, 1, 1, 650.0, 360.0, 0);
                    let l1 = e.doc.board.items.last().unwrap().id.clone();
                    let b = shape_at(e, 950.0, 520.0);
                    e.set_tool(&w, "select");
                    e.pointer(&w, 2, 0, 950.0, 520.0, 0);
                    let (gx, gy) = grab(e, &b, "w");
                    e.pointer(&w, 2, 0, gx, gy, 0);
                    e.pointer(&w, 0, 1, gx, gy, 0);
                    e.pointer(&w, 2, 1, 760.0, 420.0, 0);
                    // Near the first line's free end: it fastens there.
                    e.pointer(&w, 2, 1, 655.0, 364.0, 0);
                    e.pointer(&w, 1, 1, 655.0, 364.0, 0);
                    if page3 == "group" {
                        e.doc.set_selection([a.clone(), b.clone()]);
                        e.doc.group(true);
                        e.doc.set_selection([a.clone()]);
                        println!("group: picking one box selects {}", e.doc.sel.len());
                    }
                    // Move the first box down.
                    let it = e.doc.get(&a).unwrap().clone();
                    let bb = crate::board::geom::bbox(&it);
                    let (x, y) = e.view.to_screen(bb.cx(), bb.cy());
                    e.pointer(&w, 2, 0, x, y, 0);
                    e.pointer(&w, 0, 1, x, y, 0);
                    e.pointer(&w, 2, 1, x + 20.0, y + 80.0, 0);
                    e.pointer(&w, 2, 1, x + 40.0, y + 170.0, 0);
                    if page3 != "linkslive" {
                        e.pointer(&w, 1, 1, x + 40.0, y + 170.0, 0);
                    } else {
                        let st = w.global::<State>();
                        println!("lift on {} at {:?},{:?}  live on {}  sel y {:?}", st.get_lift_on(), st.get_lift_x(), st.get_lift_y(), st.get_live_on(), st.get_sel_y());
                    }
                    for it in &e.doc.board.items {
                        if let Kind::Line(l) = &it.kind {
                            println!("line {} from {:?} to {:?} ({:.0},{:.0})-({:.0},{:.0})", &it.id[..4], l.from.as_ref().map(|k| (&k.id[..4], &k.side)), l.to.as_ref().map(|k| (&k.id[..4], &k.side)), l.x1, l.y1, l.x2, l.y2);
                        } else {
                            println!("item {}", &it.id[..4]);
                        }
                    }
                    let _ = (l1, b);
                });
            }
            // Pans in small steps (each picture reuses the last one's pixels).
            "pan" => {
                for i in 1..=12 {
                    slint::Timer::single_shot(Duration::from_millis(300 + i * 70), move || {
                        with(move |u| {
                            if let Some(e) = u.ed.as_mut() {
                                let w = u.win.clone_strong();
                                e.wheel(&w, 13.0, 7.0, 0.0, 0.0, 0);
                            }
                        })
                    });
                }
            }
            // fly-pen, fly-shape, fly-line…
            p if p.starts_with("fly-") => {
                if let Some(e) = u.ed.as_mut() {
                    e.set_tool(&u.win, &p[4..]);
                }
                s.set_fly(p[4..].into());
            }
            // sel-shape, sel-line…: the bar over a selected one.
            p if p.starts_with("sel-") => {
                let kind = p[4..].to_string();
                later(move |u| {
                    let Some(e) = u.ed.as_mut() else { return };
                    let id = e.doc.board.items.iter().find(|i| i.type_name() == kind).map(|i| i.id.clone());
                    e.doc.set_selection(id);
                    e.refresh(&u.win);
                });
            }
            "menu" | "select" => {
                if page == "menu" {
                    s.set_ctx_x(300.0);
                    s.set_ctx_y(200.0);
                    s.set_ctx_sel(true);
                    s.set_ctx_on(true);
                }
                if let Some(e) = u.ed.as_mut() {
                    let id = e.doc.board.items.iter().find(|i| matches!(i.kind, Kind::Sticky(_))).map(|i| i.id.clone());
                    if let Some(id) = id {
                        e.doc.set_selection([id]);
                    }
                    e.refresh(&u.win);
                }
            }
            _ => {}
        }
    });
    if page2 == "live" {
        try_live(out, dir);
        return;
    }
    if page2 == "save" {
        try_save(dir);
        return;
    }
    slint::Timer::single_shot(Duration::from_millis(1500), move || {
        with(move |u| {
            if page2 == "select"
                && let Some(e) = u.ed.as_mut()
            {
                e.fit(&u.win);
            }
        })
    });
    // INPUTFORGE_CLICKS: clicks and typing first (see super::clicks).
    let ready = super::clicks(1700, |f| {
        if let Some(w) = UI.with(|c| c.try_borrow().ok().and_then(|c| c.as_ref().map(|u| u.win.clone_strong()))) {
            f(w.window());
        }
    });
    slint::Timer::single_shot(Duration::from_millis(ready + 1100), move || {
        with(move |u| {
            match u.win.window().take_snapshot() {
                Ok(img) => {
                    let _ = std::fs::write(&out, crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes()));
                }
                Err(e) => eprintln!("snapshot: {e}"),
            }
            if let Some(e) = &u.ed {
                println!("{} · {:.1} ms a picture", e.stats(), e.last_render_ms);
            }
            settle();
            let _ = std::fs::remove_dir_all(&dir);
            crate::end();
        })
    });
}

/// Development: `--shot board <png> ar live`: the window as people use it, off
/// screen: a stroke with the mouse, a picture dropped on it, a tool's key,
/// then closed. Prints what came of each.
fn try_live(out: String, dir: PathBuf) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let at = |ms: u64, f: Box<dyn FnOnce(&mut Ui)>| slint::Timer::single_shot(Duration::from_millis(ms), move || with(f));
    // Through the window, as Windows sends them (not inside `with`).
    let send = |ms: u64, e: Vec<WindowEvent>| {
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            let win = UI.with(|c| c.borrow().as_ref().map(|u| u.win.clone_strong()));
            for e in e {
                if let Some(w) = &win {
                    w.window().dispatch_event(e);
                }
            }
        })
    };
    let pos = |x: f32, y: f32| slint::LogicalPosition::new(x, y);
    at(300, Box::new(|u| {
        // Open, as `show` leaves it.
        OPEN.store(true, Ordering::Relaxed);
        tell_windows(hwnd_of(&u.win));
        let win = u.win.clone_strong();
        if let Some(e) = u.ed.as_mut() {
            e.set_tool(&win, "pen");
        }
    }));
    let mut line = vec![WindowEvent::PointerMoved { position: pos(300.0, 460.0) }, WindowEvent::PointerPressed { position: pos(300.0, 460.0), button: PointerEventButton::Left }];
    line.extend((1..=30).map(|i| WindowEvent::PointerMoved { position: pos(300.0 + i as f32 * 10.0, 460.0) }));
    line.push(WindowEvent::PointerReleased { position: pos(600.0, 460.0), button: PointerEventButton::Left });
    send(700, line);
    at(1000, Box::new(|u| {
        let Some(e) = &u.ed else { return };
        let Some(it) = e.doc.board.items.last() else { return };
        let b = crate::board::geom::bbox(it);
        // Where the mouse went, whichever way round the window is.
        let (x, y) = (b.x * e.view.z + e.view.x, b.y * e.view.z + e.view.y + BAR);
        let x = x + u.canvas_x;
        println!("stroke: {} from ({x:.0}, {y:.0}), {:.0} wide", it.type_name(), b.w * e.view.z);
    }));
    let pic = dir.join("dropped.png");
    let _ = std::fs::create_dir_all(&dir);
    let _ = image::RgbaImage::from_pixel(200, 120, image::Rgba([240, 90, 40, 255])).save(&pic);
    at(1100, Box::new(move |u| {
        // As Explorer drops it: DROPFILES, then the names.
        use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
        let mut b: Vec<u8> = [20u32, 640, 420, 0, 1].iter().flat_map(|n| n.to_le_bytes()).collect();
        b.extend(pic.to_string_lossy().encode_utf16().chain([0, 0]).flat_map(|c| c.to_le_bytes()));
        unsafe {
            if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, b.len()) {
                std::ptr::copy_nonoverlapping(b.as_ptr(), GlobalLock(g) as *mut u8, b.len());
                let _ = GlobalUnlock(g);
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(hwnd_of(&u.win) as _)), windows::Win32::UI::WindowsAndMessaging::WM_DROPFILES, windows::Win32::Foundation::WPARAM(g.0 as usize), Default::default());
            }
        }
    }));
    at(2200, Box::new(|u| {
        let Some(e) = &u.ed else { return };
        println!("dropped: {}", e.doc.board.items.last().map_or("nothing", |i| i.type_name()));
    }));
    // The Tab-less keys: N for a sticky note, V back to selecting.
    send(2300, vec![WindowEvent::KeyPressed { text: "n".into() }, WindowEvent::KeyReleased { text: "n".into() }]);
    at(2500, Box::new(move |u| {
        u.act("save", "");
        println!("after N: {}", u.ed.as_ref().map_or("", |e| e.opts.tool.as_str()));
        if let Ok(img) = u.win.window().take_snapshot() {
            let _ = std::fs::write(&out, crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes()));
        }
        println!("open: {} MB", memory());
        close();
    }));
    slint::Timer::single_shot(Duration::from_millis(4500), move || {
        settle();
        let saved = store::list().first().and_then(|e| store::load(&e.id).ok()).map_or(0, |b| b.items.len());
        println!("closed: {}, saved with {saved} items, its picture: {}, {} MB", !OPEN.load(Ordering::Relaxed), store::list().first().is_some_and(|e| store::thumb_path(&e.id).exists()), memory());
        let _ = std::fs::remove_dir_all(&dir);
        crate::end();
    });
}

/// Development: `--shot board - ar save`: undoing with an Arabic keyboard, and
/// what's in a board's file before and after saving, through the window as
/// people do it. Prints a line for each.
fn try_save(dir: PathBuf) {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayoutList, HKL};
    let mut on = [HKL::default(); 16];
    let n = unsafe { GetKeyboardLayoutList(Some(&mut on)) } as usize;
    let arabic = on[..n.min(16)].iter().find(|h| h.0 as usize & 0x3FF == 1);
    println!("an Arabic keyboard: {}", arabic.is_some());
    LAYOUT.store(arabic.map_or(0, |h| h.0 as isize), Ordering::Relaxed);
    let z: &'static str = if arabic.is_some() { "\u{626}" } else { "z" };

    fn ok(what: &str, got: impl std::fmt::Debug, want: impl std::fmt::Debug) {
        let (got, want) = (format!("{got:?}"), format!("{want:?}"));
        println!("{}", if got == want { format!("ok     {what}: {got}") } else { format!("WRONG  {what}: {got}, not {want}") });
    }
    // Through the window (not inside `with`).
    fn send(list: Vec<WindowEvent>) {
        let win = UI.with(|c| c.borrow().as_ref().map(|u| u.win.clone_strong())).unwrap();
        for e in list {
            win.window().dispatch_event(e);
        }
    }
    fn press(text: SharedString) -> [WindowEvent; 2] {
        [WindowEvent::KeyPressed { text: text.clone() }, WindowEvent::KeyReleased { text }]
    }
    fn ctrl(key: &str) {
        let c: SharedString = Key::Control.into();
        let [a, b] = press(key.into());
        send(vec![WindowEvent::KeyPressed { text: c.clone() }, a, b, WindowEvent::KeyReleased { text: c }]);
    }
    fn at(x: f32, y: f32) -> slint::LogicalPosition {
        slint::LogicalPosition::new(x, y)
    }
    fn click(x: f32, y: f32) {
        let button = PointerEventButton::Left;
        send(vec![WindowEvent::PointerMoved { position: at(x, y) }, WindowEvent::PointerPressed { position: at(x, y), button }, WindowEvent::PointerReleased { position: at(x, y), button }]);
    }
    fn stroke(y: f32) {
        with(|u| u.act("tool", "pen"));
        let button = PointerEventButton::Left;
        let mut v = vec![WindowEvent::PointerMoved { position: at(300.0, y) }, WindowEvent::PointerPressed { position: at(300.0, y), button }];
        v.extend((1..=20).map(|i| WindowEvent::PointerMoved { position: at(300.0 + i as f32 * 12.0, y) }));
        v.push(WindowEvent::PointerReleased { position: at(540.0, y), button });
        send(v);
    }
    fn note(x: f32, y: f32) {
        with(|u| u.act("tool", "sticky"));
        click(x, y);
    }
    // Items on the board, whether it's all saved, typing in one of them.
    fn now(u: &Ui) -> (usize, bool, bool) {
        u.ed.as_ref().map_or((0, false, false), |e| (e.doc.board.items.len(), !e.doc.unsaved, e.editing.is_some()))
    }
    fn state(u: &Ui) -> i32 {
        u.st().get_save_state()
    }
    // Items in a board's file, and whether something is kept apart from it.
    fn file(id: &str) -> (usize, bool) {
        settle();
        (store::load(id).map_or(0, |b| b.items.len()), store::list().iter().any(|e| e.id == id && e.unsaved))
    }
    let (n, demo, other, m) = UI.with(|c| {
        let c = c.borrow();
        let u = c.as_ref().unwrap();
        let b = &u.ed.as_ref().unwrap().doc.board;
        let other = store::list()[0].id.clone();
        (b.items.len(), b.id.clone(), other.clone(), store::load(&other).unwrap().items.len())
    });
    let (d, o) = (demo.clone(), other.clone());
    let typed = std::rc::Rc::new(RefCell::new(0usize));
    let (typed2, typed3) = (typed.clone(), typed.clone());
    let mut steps: Vec<Box<dyn FnOnce()>> = Vec::new();
    let mut step = |f: Box<dyn FnOnce()>| steps.push(f);
    step(Box::new(|| with(|u| {
        OPEN.store(true, Ordering::Relaxed);
        u.tick.start(slint::TimerMode::Repeated, Duration::from_millis(700), || with(|u| u.tick()));
    })));
    // Undoing.
    step(Box::new(|| stroke(500.0)));
    step(Box::new(move || {
        with(move |u| ok("drawn", (now(u), state(u)), ((n + 1, false, false), 3)));
        ctrl(z);
    }));
    step(Box::new(move || {
        with(move |u| ok("Ctrl+Z takes the stroke back", (now(u), state(u)), ((n, true, false), 4)));
        note(420.0, 495.0);
    }));
    step(Box::new(move || {
        with(move |u| ok("a sticky note, ready to type in", now(u), (n + 1, false, true)));
        ctrl(z);
    }));
    step(Box::new(move || {
        with(move |u| ok("Ctrl+Z before typing takes it away", now(u), (n, true, false)));
        note(420.0, 495.0);
    }));
    step(Box::new(|| send("hello".chars().flat_map(|c| press(SharedString::from(c.to_string()))).collect())));
    step(Box::new(|| click(300.0, 80.0)));
    step(Box::new(move || {
        with(move |u| ok("typed, then a click beside it", now(u), (n + 1, false, false)));
        ctrl(z);
    }));
    step(Box::new(move || {
        with(move |u| ok("Ctrl+Z right after", now(u), (n, true, false)));
        note(420.0, 495.0);
    }));
    step(Box::new(|| send("hello".chars().flat_map(|c| press(SharedString::from(c.to_string()))).collect())));
    step(Box::new(move || {
        with(move |u| *typed2.borrow_mut() = u.st().get_edit_text().len());
        ctrl(z);
    }));
    step(Box::new(move || {
        with(move |u| ok("Ctrl+Z while typing takes letters back", (*typed3.borrow(), u.st().get_edit_text().len() < 5, now(u).2), (5, true, true)));
        click(300.0, 80.0);
    }));
    step(Box::new(|| with(|u| {
        // The button does the same.
        u.act("undo", "");
        u.act("board-bg", "lines");
    })));
    step(Box::new(move || {
        with(move |u| ok("another background", (now(u), u.st().get_board_bg().to_string()), ((n, false, false), "lines")));
        ctrl(z);
    }));
    step(Box::new(move || {
        with(move |u| ok("Ctrl+Z brings the old one back", (now(u), u.st().get_board_bg().to_string()), ((n, true, false), "dots")));
        stroke(500.0);
    }));
    // Leaving a new board with something on it.
    let id = o.clone();
    step(Box::new(move || with(move |u| u.act("open-board", &id))));
    let id = d.clone();
    step(Box::new(move || {
        with(move |u| ok("another board picked: it asks", (u.st().get_dialog(), u.st().get_open_id() == id.as_str(), file(&id).0), (11, true, 0)));
        send(press(Key::Escape.into()).into());
    }));
    let (id, to) = (d.clone(), o.clone());
    step(Box::new(move || with(move |u| {
        ok("Esc stays", (u.st().get_dialog(), u.st().get_open_id() == id.as_str(), now(u)), (0, true, (n + 1, false, false)));
        u.act("open-board", &to);
    })));
    step(Box::new(|| send(press(Key::Return.into()).into())));
    let (id, to) = (d.clone(), o.clone());
    step(Box::new(move || {
        with(move |u| ok("Enter saves and goes", (u.st().get_dialog(), u.st().get_open_id() == to.as_str(), file(&id), now(u), state(u)), (0, true, (n + 1, false), (m, true, false), 0)));
        stroke(500.0);
    }));
    // Leaving without saving.
    let (id, to) = (o.clone(), d.clone());
    step(Box::new(move || with(move |u| {
        u.tick();
        ok("drawn on it: its file is as it was", (file(&id), now(u)), ((m, true), (m + 1, false, false)));
        u.act("open-board", &to);
        u.act("drop-go", "");
    })));
    let (id, to) = (o.clone(), d.clone());
    step(Box::new(move || {
        with(move |u| ok("not saved: gone, and the other is open", (file(&id), u.st().get_open_id() == to.as_str(), now(u)), ((m, false), true, (n + 1, true, false))));
        stroke(480.0);
    }));
    // InputForge closes (or the computer goes off) before it's saved.
    let id = d.clone();
    step(Box::new(move || with(move |u| {
        u.tick();
        ok("kept apart from its file", (file(&id), now(u)), ((n + 1, true), (n + 2, false, false)));
        u.let_go();
        u.begin();
    })));
    step(Box::new(move || {
        with(move |u| {
            ok("opened again: it's there, not saved", (now(u), state(u)), ((n + 2, false, false), 3));
            // (As `close_asked`, which also brings the window to the front.)
            u.ask_first(Next::Close);
        });
    }));
    step(Box::new(|| with(|u| {
        ok("the close button asks", (u.st().get_dialog(), OPEN.load(Ordering::Relaxed)), (11, true));
        u.act("drop-go", "");
    })));
    step(Box::new(|| with(|u| {
        ok("not saved: closed", OPEN.load(Ordering::Relaxed), false);
        OPEN.store(true, Ordering::Relaxed);
        u.begin();
    })));
    step(Box::new(move || {
        with(move |u| ok("opened again: as it was saved", (now(u), state(u)), ((n + 1, true, false), 0)));
        stroke(480.0);
    }));
    // Saving, by the key and the button.
    step(Box::new(move || ctrl(if arabic_s() { "\u{633}" } else { "s" })));
    let id = d.clone();
    step(Box::new(move || {
        with(move |u| ok("Ctrl+S", (file(&id), now(u), state(u), store::thumb_path(&id).exists()), ((n + 2, false), (n + 2, true, false), 0, true)));
        ctrl(z);
    }));
    let id = d.clone();
    step(Box::new(move || {
        with(move |u| {
            ok("Ctrl+Z after saving", (now(u), state(u)), ((n + 1, false, false), 3));
            u.act("save", "");
        });
        with(move |u| ok("the Save button", (file(&id), now(u)), ((n + 1, false), (n + 1, true, false))));
        // Putting it away with its shortcut doesn't ask; it stays as it is.
        stroke(480.0);
    }));
    let id = d.clone();
    step(Box::new(move || with(move |u| {
        u.hide();
        ok("put away: nothing asked, its file is as it was", (u.st().get_dialog(), file(&id), now(u)), (0, (n + 1, true), (n + 2, false, false)));
    })));
    step(Box::new(move || {
        settle();
        let _ = std::fs::remove_dir_all(&dir);
        println!("done");
        crate::end();
    }));
    for (i, f) in steps.into_iter().enumerate() {
        slint::Timer::single_shot(Duration::from_millis(600 + i as u64 * 450), f);
    }
}

fn arabic_s() -> bool {
    LAYOUT.load(Ordering::Relaxed) != 0
}

/// Development: `--shot board <png> ar open`: how long it takes to be made,
/// to show the first time, to show again, and with its board let go of.
fn try_open(dir: PathBuf, n: u32) {
    let asked = Instant::now();
    if n == 0 {
        make();
        println!("made in {} ms", asked.elapsed().as_millis());
        with(|u| u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0)));
        // As when it's made ahead: Windows makes its window meanwhile.
        slint::Timer::single_shot(Duration::from_millis(1500), move || try_open(dir, 1));
        return;
    }
    thread_local! {
        static DRAWN: RefCell<Vec<Instant>> = const { RefCell::new(Vec::new()) };
    }
    with(move |u| {
        // (Set once; later ones are refused.)
        let _ = u.win.window().set_rendering_notifier(|s, _| {
            if matches!(s, slint::RenderingState::AfterRendering) {
                DRAWN.with(|d| d.borrow_mut().push(Instant::now()));
            }
        });
        if n == 3 {
            u.let_go();
        }
        DRAWN.with(|d| d.borrow_mut().clear());
        let asked = Instant::now();
        u.show(true);
        println!("{n}: shown after {} ms", asked.elapsed().as_millis());
    });
    slint::Timer::single_shot(Duration::from_millis(1200), move || {
        with(move |u| {
            let picture = u.st().get_base().size();
            let drawn: Vec<u128> = DRAWN.with(|d| d.borrow().iter().take(6).map(|t| (*t - asked).as_millis()).collect());
            println!("{n}: drawn after {drawn:?} ms; board's picture {} px wide, {} MB", picture.width, memory());
        });
        slint::Timer::single_shot(Duration::from_millis(500), || with(|u| u.hide()));
        slint::Timer::single_shot(Duration::from_millis(1200), move || {
            println!("{n}: closed, {} MB", memory());
            if n == 3 {
                settle();
                let _ = std::fs::remove_dir_all(&dir);
                crate::end();
            }
            try_open(dir, n + 1);
        });
    });
}

/// The program's own memory, MB.
fn memory() -> u64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    let mut m = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    let _ = unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, m.cb) };
    m.PrivateUsage as u64 / 1_048_576
}

/// Runs `f` once the current callback is over.
fn later(f: impl FnOnce(&mut Ui) + 'static) {
    slint::Timer::single_shot(Duration::ZERO, move || with(f));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shortcuts are the same keys on an Arabic keyboard (one of this
    /// computer's; nothing is switched).
    #[test]
    fn keys_on_an_arabic_keyboard() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayoutList, HKL};
        let mut on = [HKL::default(); 16];
        let n = unsafe { GetKeyboardLayoutList(Some(&mut on)) } as usize;
        let of = |lang: usize| on[..n.min(16)].iter().copied().find(|h| h.0 as usize & 0x3FF == lang);
        if let Some(ar) = of(1) {
            for (text, key) in [("\u{626}", 'z'), ("\u{633}", 's'), ("\u{634}", 'a'), ("\u{624}", 'c'), ("\u{631}", 'v'), ("\u{621}", 'x'), ("0", '0')] {
                assert_eq!(latin_on(text, ar), Some(key), "{text}");
            }
        } else {
            println!("no Arabic keyboard here");
        }
        if let Some(en) = of(9) {
            for (text, key) in [("z", 'z'), ("Z", 'z'), ("s", 's'), ("=", '='), ("?", '?'), ("[", '[')] {
                assert_eq!(latin_on(text, en), Some(key), "{text}");
            }
            // Keys that don't write anything stay what they are.
            for text in ["\u{1b}", "\u{7f}", "\u{8}", "\u{F700}", "\u{F705}", " ", "space-up", ""] {
                assert_eq!(latin_on(text, en), None, "{text:?}");
            }
        }
    }
}
