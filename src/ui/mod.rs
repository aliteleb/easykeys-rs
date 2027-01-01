//! The window (Slint) and the tray icon. InputForge lives in the tray; the
//! window is shown and hidden. All UI state lives here, on the main thread;
//! the Slint files only draw it and call back into `Api`.

mod caption;
mod gamepad;
mod games;
mod deepscan;
mod emulation;
mod account;
mod addgame;
mod big;
pub(crate) mod board;
mod hardware;
mod home;
pub(crate) mod keys;
mod macros;
pub(crate) mod mixer;
mod monbar;
mod storelogo;
pub(crate) mod profiles;
mod recorder;
mod dragout;
mod lit;
pub(crate) mod locks;
mod perf;
pub(crate) mod settings;
mod tools;
pub(crate) mod clips;
mod traymenu;
mod traytools;
pub(crate) mod statsbar;

slint::include_modules!();

use crate::app::app;
use crate::engine::engine;
use crate::events::Event as EngineEvent;
use serde_json::Value;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tray_icon::menu::{CheckMenuItem, MenuEvent};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The open window, to own dialogs (null when hidden).
pub fn main_hwnd() -> windows::Win32::Foundation::HWND {
    windows::Win32::Foundation::HWND(MAIN_HWND.load(std::sync::atomic::Ordering::Relaxed) as _)
}

/// The main window is open.
pub fn main_open() -> bool {
    !main_hwnd().is_invalid()
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

/// Work on the UI thread longer than this is logged with where it came from:
/// the UI thread only draws and answers; anything slower belongs on a worker.
const SLOW_UI: std::time::Duration = std::time::Duration::from_millis(4);

/// Runs `f` with the UI state. If it's busy (a callback re-entered), `f` runs
/// a moment later instead.
#[track_caller]
pub(crate) fn with(f: impl FnOnce(&mut Ui) + 'static) {
    let at = std::panic::Location::caller();
    let f = RefCell::new(Some(f));
    let done = UI.with(|cell| match cell.try_borrow_mut() {
        Ok(mut g) => {
            if let (Some(ui), Some(f)) = (g.as_mut(), f.borrow_mut().take()) {
                let t = std::time::Instant::now();
                f(ui);
                let took = t.elapsed();
                if took > SLOW_UI {
                    crate::log::warn(&format!("slow on the UI thread: {:.1} ms at {}:{} (page {})", took.as_secs_f64() * 1000.0, at.file(), at.line(), ui.page));
                }
            }
            true
        }
        Err(_) => false,
    });
    if !done && let Some(f) = f.into_inner() {
        slint::Timer::single_shot(std::time::Duration::from_millis(1), move || with(f));
    }
}

/// Runs `job` on a worker thread, then `done` with its result on the UI thread.
pub(crate) fn spawn<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut Ui, T) + Send + 'static) {
    std::thread::spawn(move || {
        let r = job();
        let _ = slint::invoke_from_event_loop(move || with(move |u| done(u, r)));
    });
}

pub(crate) fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// A list shown on the page. Rows that didn't change keep their elements
/// (and any text being typed in them).
pub(crate) struct List<T: Clone + PartialEq + 'static>(Rc<VecModel<T>>);

impl<T: Clone + PartialEq + 'static> List<T> {
    fn new() -> Self {
        List(Rc::new(VecModel::default()))
    }
    pub fn model(&self) -> Rc<VecModel<T>> {
        self.0.clone()
    }
    pub fn rc(&self) -> ModelRc<T> {
        ModelRc::from(self.0.clone())
    }
    /// Changes rows in place, adding or removing only at the end, so rows
    /// that stay keep their elements (and only new ones play their entrance).
    pub fn set(&self, rows: Vec<T>) {
        let n = rows.len();
        while self.0.row_count() > n {
            self.0.remove(self.0.row_count() - 1);
        }
        let have = self.0.row_count();
        for (i, r) in rows.into_iter().enumerate() {
            if i >= have {
                self.0.push(r);
            } else if self.0.row_data(i).as_ref() != Some(&r) {
                self.0.set_row_data(i, r);
            }
        }
    }
}

pub(crate) struct Lists {
    pub home_profiles: List<ProfileRow>,
    pub profiles: List<ProfileRow>,
    pub pe_bindings: List<BindingRow>,
    pub pe_buttons: List<ButtonRow>,
    pub pe_hw: List<ButtonRow>,
    pub pe_cmds: List<PickItem>,
    pub set_mic_ind: List<SettingRow>,
    pub pk_history: List<slint::Color>,
    pub pk_history_text: List<SharedString>,
    pub tool_uses: List<SharedString>,
    pub guide_a: List<GuideCard>,
    pub guide_b: List<GuideCard>,
    pub pe_mouse: List<bool>,
    pub pe_mouse_down: List<bool>,
    pub np_windows: List<WinRow>,
    pub bd_keys: List<Chip>,
    pub bd_items: List<PickItem>,
    pub macros: List<MacroRow>,
    pub me_sections: List<SectionRow>,
    pub me_steps: Vec<List<StepRow>>,
    pub kp_items: List<PickItem>,
    pub set_general: List<SettingRow>,
    pub set_mic: List<SettingRow>,
    pub set_ind: List<SettingRow>,
    pub toasts: List<ToastRow>,
    pub find_rows: List<FindRow>,
    pub games: List<GameCard>,
    pub recs: List<RecRow>,
}

pub(crate) struct Ui {
    pub win: AppWindow,
    pub lists: Lists,
    tray: Option<TrayIcon>,
    pause_item: Option<CheckMenuItem>,
    pub doc: Value,
    pub lit: lit::Lit,
    pub page: String,
    pub arg: String,
    icons: HashMap<String, Option<Image>>,
    icons_loading: HashSet<String>,
    toast_seq: i32,
    toasts: Vec<ToastRow>,
    pub mic: Option<bool>,
    pub confirm: Option<Box<dyn FnOnce(&mut Ui)>>,
    /// Runs before leaving a page; false keeps the user there.
    pub leave_guard: Option<fn(&mut Ui, Box<dyn FnOnce(&mut Ui)>) -> bool>,
    /// Pages visited before this one, for the back arrow.
    history: Vec<(String, String)>,
    going_back: bool,
    pub p: profiles::State,
    pub m: macros::State,
    pub hw: hardware::State,
    pub g: games::State,
    pub em: emulation::State,
    pub dp: deepscan::State,
    pub ag: addgame::State,
    pub rec: recorder::State,
    /// Big Picture, while it is open.
    pub bp: Option<big::Big>,
    /// Title bar search results: (is a macro, name).
    found: Vec<(bool, String)>,
    /// A newer version found on GitHub.
    pub release: Option<crate::update::Release>,
    /// InputForge crashed last time: said once the window shows.
    crash: Option<String>,
}

/// Development: shows `page` off screen, saves a picture of it and quits.
pub fn shot(page: &str, arg: &str, out: &str, arabic: bool) {
    let (page, arg, out) = (page.to_string(), arg.to_string(), out.to_string());
    SHOT.with(|s| *s.borrow_mut() = Some((page, arg, out, arabic)));
    run(true, None);
}

thread_local! {
    static SHOT: RefCell<Option<(String, String, String, bool)>> = const { RefCell::new(None) };
    static LAST_FRAME: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// The main window just drew a frame.
pub(crate) fn main_frame_drawn() {
    LAST_FRAME.with(|f| f.set(Some(std::time::Instant::now())));
}

/// The main window is moving (scrolling, an animation): its frames come one
/// after another. The other windows wait with what isn't urgent, since each
/// of their frames would cost the main window one.
pub(crate) fn main_busy() -> bool {
    LAST_FRAME.with(|f| f.get()).is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(150))
}

/// Runs `f` now, or, while the main window is moving, once it has stopped
/// (for what isn't urgent: another window's redraw, a refresh). `key` keeps
/// one waiting copy per job, however often it's asked for meanwhile.
pub(crate) fn when_idle(key: &'static str, f: impl Fn() + 'static) {
    thread_local! {
        static WAITING: RefCell<std::collections::HashSet<&'static str>> = RefCell::new(std::collections::HashSet::new());
    }
    if !main_busy() {
        f();
        return;
    }
    if !WAITING.with(|w| w.borrow_mut().insert(key)) {
        return;
    }
    fn later(key: &'static str, f: Box<dyn Fn()>) {
        slint::Timer::single_shot(std::time::Duration::from_millis(120), move || {
            if main_busy() {
                later(key, f);
            } else {
                WAITING.with(|w| w.borrow_mut().remove(key));
                f();
            }
        });
    }
    later(key, Box::new(f));
}

fn take_shot() {
    let Some((page, arg, out, arabic)) = SHOT.with(|s| s.borrow().clone()) else { return };
    if page == "monitor" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        statsbar::shot(out);
        return;
    }
    if page == "tray" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        traymenu::shot(out, arg == "mixer");
        return;
    }
    // Started hidden, as with Windows: do the hooks see keys over its windows?
    if page == "rawkeys" {
        clips::open();
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
            let _ = std::fs::write(&out, format!("raw keyboard input: {}\n", if raw_keyboard() { "on" } else { "off" }));
            crate::end();
        });
        return;
    }
    if page == "snipclips" {
        clips::try_snip(out);
        return;
    }
    if page == "memory" {
        with(|u| {
            u.win.window().set_size(slint::LogicalSize::new(1400.0, 860.0));
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        clips::try_memory(out);
        return;
    }
    if page == "drawclips" {
        clips::try_draw(out, arg);
        return;
    }
    if page == "trayclicks" {
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        traymenu::ready();
        traymenu::try_clicks(out);
        return;
    }
    if page == "mixer" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        with(move |u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
            mixer::shot(u, out, &arg);
        });
        return;
    }
    if page == "board" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        board::shot(out, &arg);
        return;
    }
    if page == "locks" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        locks::shot(out, arg);
        return;
    }
    if page == "big" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        big::shot(out, arg);
        return;
    }
    if page == "clips" {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        // The main window too, off screen: quitting without it ever shown hangs.
        with(|u| {
            u.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            let _ = u.win.show();
        });
        clips::shot(out, arabic, arg);
        return;
    }
    let wait = if page == "emulators" || (page == "deep" && !arg.is_empty()) || page == "find" || page == "add-game" { 12000 } else if page == "game" { 6000 } else { 2500 };
    with(move |u| {
        crate::i18n::set(if arabic { "ar" } else { "en" });
        u.win.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
        // INPUTFORGE_ONSCREEN: on the screen (timings as the user sees them).
        let at = if std::env::var_os("INPUTFORGE_ONSCREEN").is_some() { 40.0 } else { -4000.0 };
        u.win.window().set_position(slint::LogicalPosition::new(at, at));
        // INPUTFORGE_FULL: full screen, as the app is mostly used.
        if std::env::var_os("INPUTFORGE_FULL").is_some() {
            u.win.window().set_maximized(true);
        }
        let _ = u.win.show();
    });
    if out.ends_with(".txt") {
        perf::run(page, out);
        return;
    }
    with(move |u| {
        // INPUTFORGE_SIZE=1600x1800: the window's size for the picture.
        if let Some((w, h)) = std::env::var("INPUTFORGE_SIZE").ok().and_then(|v| v.split_once('x').map(|(w, h)| (w.parse::<f32>().ok(), h.parse::<f32>().ok()))) {
            if let (Some(w), Some(h)) = (w, h) {
                u.win.window().set_size(slint::LogicalSize::new(w, h));
            }
        }
        if page == "add-game" {
            u.go("games", "");
            addgame::shot(u, &arg);
        } else if page == "find" {
            u.go("game", &arg);
            addgame::open_edit(u, &arg);
        } else if page == "select" {
            // Choosing several games, three ticked.
            u.go("games", "");
            games::select_shot(u);
        } else if page == "edit" {
            u.go("game", &arg);
            u.render();
            games::edit_shot(u);
        } else if page == "time" {
            // The "Edit play time" window (`+` after the id: changed before).
            u.go("game", arg.trim_end_matches('+'));
            u.render();
            games::time_shot(u, arg.ends_with('+'));
        } else if page == "account" {
            // The signed-in account's statistics, made up: "<id>+<look>".
            let (id, look) = arg.split_once('+').unwrap_or((&arg, ""));
            account::shot(u, look);
            u.go("game", id);
            u.render();
        } else if page == "pick" {
            // The window asking which store to play a game from.
            u.go("game", &arg);
            games::pick_shot(u, &arg);
        } else if page == "emulators" {
            // The emulators window; with a folder (arg), setting it up.
            u.go("games", "");
            emulation::shot(u, &arg);
        } else if page == "deep" {
            // Searching the disks: where to look, or ("run:folder") the results.
            u.go("games", "");
            deepscan::shot(u, &arg);
        } else if page == "tools" && !arg.is_empty() {
            // `--shot tools <png> [ar] <n>`: the tool with that number open.
            u.st().set_tool_sel(arg.trim_end_matches('+').parse().unwrap_or(0));
            u.go("tools", "");
            if arg.ends_with('+') {
                recorder::shot(u);
            }
        } else if page == "profile" && arg.ends_with("#pad") {
            // `--shot profile <png> [ar] <name>#pad`: on its Gamepad tab.
            u.go("profile", arg.trim_end_matches("#pad"));
            u.st().set_pe_tab(1);
        } else {
            u.go(&page, &arg);
        }
    });
    let wait = clicks(wait, |f| {
        if let Some(w) = UI.with(|c| c.borrow().as_ref().map(|u| u.win.clone_strong())) {
            f(w.window());
        }
    });
    slint::Timer::single_shot(std::time::Duration::from_millis(wait), move || {
        with(move |u| {
            u.render();
            match u.win.window().take_snapshot() {
                Ok(img) => {
                    let png = crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes());
                    let _ = std::fs::write(&out, png);
                }
                Err(e) => eprintln!("snapshot: {e}"),
            }
            recorder::leave(u);
            crate::end();
        })
    });
}

/// INPUTFORGE_CLICKS="120,300 400,80>600,80 wait2000 type:New_name": before
/// the picture, clicks and drags at these points of the hidden window, and
/// typing over what a text box has, then Enter (the real pointer and keyboard
/// aren't touched). Returns when the picture can be taken, in milliseconds.
fn clicks(start: u64, on: fn(&dyn Fn(&slint::Window))) -> u64 {
    use slint::platform::{PointerEventButton, WindowEvent};
    let Ok(list) = std::env::var("INPUTFORGE_CLICKS") else { return start };
    let point = |s: &str| s.split_once(',').and_then(|(x, y)| Some(slint::LogicalPosition::new(x.parse().ok()?, y.parse().ok()?)));
    let mut at = start;
    for item in list.split_whitespace() {
        if let Some(ms) = item.strip_prefix("wait") {
            at += ms.parse().unwrap_or(0);
            continue;
        }
        let later = |at: u64, events: Vec<WindowEvent>| {
            slint::Timer::single_shot(std::time::Duration::from_millis(at), move || {
                on(&|w| {
                    for e in &events {
                        let _ = w.try_dispatch_event(e.clone());
                    }
                });
            });
        };
        if let Some(text) = item.strip_prefix("type:") {
            use slint::platform::Key;
            let (down, up) = (|t: &SharedString| WindowEvent::KeyPressed { text: t.clone() }, |t: &SharedString| WindowEvent::KeyReleased { text: t.clone() });
            let (ctrl, all): (SharedString, SharedString) = (Key::Control.into(), "a".into());
            let mut v = vec![down(&ctrl), down(&all), up(&all), up(&ctrl)];
            for k in text.chars().map(|c| SharedString::from(if c == '_' { ' ' } else { c })).chain([Key::Return.into()]) {
                v.extend([down(&k), up(&k)]);
            }
            at += 40;
            later(at, v);
            at += 350;
            continue;
        }
        // "key:Down": one of these keys.
        if let Some(name) = item.strip_prefix("key:") {
            use slint::platform::Key;
            let k: SharedString = match name {
                "Up" => Key::UpArrow,
                "Down" => Key::DownArrow,
                "Enter" => Key::Return,
                "Delete" => Key::Delete,
                "F2" => Key::F2,
                _ => Key::Escape,
            }
            .into();
            at += 40;
            later(at, vec![WindowEvent::KeyPressed { text: k.clone() }, WindowEvent::KeyReleased { text: k }]);
            at += 100;
            continue;
        }
        // "hide" closes the window to the clock, "show" opens it again (only
        // where nobody sees it: it comes to the front).
        if item == "hide" || item == "show" {
            let show = item == "show";
            at += 40;
            slint::Timer::single_shot(std::time::Duration::from_millis(at), move || {
                with(move |u| {
                    if show {
                        u.show();
                    } else {
                        let _ = u.win.hide();
                        u.on_hide();
                    }
                })
            });
            at += 350;
            continue;
        }
        // "wheel:120,300,-2": two steps down there.
        if let Some((at_point, n)) = item.strip_prefix("wheel:").and_then(|w| w.rsplit_once(',')) {
            if let (Some(position), Ok(n)) = (point(at_point), n.parse::<i32>()) {
                later(at + 40, vec![WindowEvent::PointerMoved { position }]);
                for i in 0..n.unsigned_abs() as u64 {
                    later(at + 80 + i * 60, vec![WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 * n.signum() as f32 }]);
                }
                at += 400 + n.unsigned_abs() as u64 * 60;
            }
            continue;
        }
        // "right:100,150": a right-click, as Windows sends it.
        if let Some(position) = item.strip_prefix("right:").and_then(point) {
            let button = PointerEventButton::Right;
            for e in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
                at += 40;
                later(at, vec![e]);
            }
            at += 200;
            continue;
        }
        // "double:100,150": a double-click.
        if let Some(position) = item.strip_prefix("double:").and_then(point) {
            let button = PointerEventButton::Left;
            for e in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
                at += 40;
                later(at, vec![e]);
            }
            at += 200;
            continue;
        }
        // "hold:100,150>100,300": a drag that isn't let go.
        let (item, held) = item.strip_prefix("hold:").map_or((item, false), |i| (i, true));
        let (from, to) = item.split_once('>').unwrap_or((item, item));
        let (Some(from), Some(to)) = (point(from), point(to)) else { continue };
        let button = PointerEventButton::Left;
        let events = [
            WindowEvent::PointerMoved { position: from },
            WindowEvent::PointerPressed { position: from, button },
            WindowEvent::PointerMoved { position: slint::LogicalPosition::new((from.x + to.x) / 2.0, (from.y + to.y) / 2.0) },
            WindowEvent::PointerMoved { position: to },
            WindowEvent::PointerReleased { position: to, button },
        ];
        for e in events.into_iter().take(if held { 4 } else { 5 }) {
            at += 40;
            later(at, vec![e]);
        }
        at += 350;
    }
    at + 500
}

thread_local! {
    static NO_TASKBAR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A right-click at a point of the page, as if by the mouse (`right-again`:
/// the one that closed a menu goes on to what's under it).
fn right_click(w: &slint::Window, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (position, button) = (slint::LogicalPosition::new(x, y), PointerEventButton::Right);
    for e in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
        let _ = w.try_dispatch_event(e);
    }
}

/// The wheel at this point of the screen turns the mixer's volume.
pub(crate) fn wheel_here(x: i32, y: i32) -> bool {
    traytools::wheel_here(x, y)
}

/// Makes windows that never get a taskbar button, not even for a moment as
/// they first appear (the bar, its panel, the clipboard, the tray menu).
pub(crate) fn without_taskbar<T>(make: impl FnOnce() -> T) -> T {
    NO_TASKBAR.with(|n| n.set(true));
    let made = make();
    NO_TASKBAR.with(|n| n.set(false));
    made
}

/// `file`: a whiteboard file to open, in place of the main window.
pub fn run(start_hidden: bool, file: Option<std::path::PathBuf>) -> ! {
    crate::priority::windows();
    {
        use slint::winit_030::winit::{event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows};
        let mut b = EventLoop::<slint::winit_030::SlintEvent>::with_user_event();
        b.with_msg_hook(|msg| own_key(msg as *const windows::Win32::UI::WindowsAndMessaging::MSG));
        let sel = slint::BackendSelector::new().backend_name("winit".into()).with_winit_event_loop_builder(b).with_winit_window_attributes_hook(|a| {
            use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
            if NO_TASKBAR.with(|n| n.get()) { a.with_skip_taskbar(true) } else { a }
        });
        if let Err(e) = sel.select() {
            crate::log::warn(&format!("winit backend: {e}"));
        }
    }
    let win = AppWindow::new().expect("window");
    // Now, not when the main window first shows: started with Windows it may
    // never show, and the clipboard history still opens.
    stop_raw_keyboard();
    let lists = Lists {
        home_profiles: List::new(),
        profiles: List::new(),
        pe_bindings: List::new(),
        pe_buttons: List::new(),
        pe_hw: List::new(),
        pe_cmds: List::new(),
        set_mic_ind: List::new(),
        pk_history: List::new(),
        pk_history_text: List::new(),
        tool_uses: List::new(),
        guide_a: List::new(),
        guide_b: List::new(),
        pe_mouse: List::new(),
        pe_mouse_down: List::new(),
        np_windows: List::new(),
        bd_keys: List::new(),
        bd_items: List::new(),
        macros: List::new(),
        me_sections: List::new(),
        me_steps: vec![List::new(), List::new(), List::new()],
        kp_items: List::new(),
        set_general: List::new(),
        set_mic: List::new(),
        set_ind: List::new(),
        toasts: List::new(),
        find_rows: List::new(),
        games: List::new(),
        recs: List::new(),
    };
    {
        let s = win.global::<State>();
        s.set_home_profiles(lists.home_profiles.rc());
        s.set_profiles(lists.profiles.rc());
        s.set_pe_bindings(lists.pe_bindings.rc());
        s.set_pe_buttons(lists.pe_buttons.rc());
        s.set_pe_hw(lists.pe_hw.rc());
        s.set_pe_cmds(lists.pe_cmds.rc());
        s.set_set_mic_ind(lists.set_mic_ind.rc());
        s.set_pk_history(lists.pk_history.rc());
        s.set_pk_history_text(lists.pk_history_text.rc());
        s.set_tool_uses(lists.tool_uses.rc());
        s.set_guide_a(lists.guide_a.rc());
        s.set_guide_b(lists.guide_b.rc());
        s.set_pe_mouse_bound(lists.pe_mouse.rc());
        s.set_pe_mouse_down(lists.pe_mouse_down.rc());
        s.set_np_windows(lists.np_windows.rc());
        s.set_bd_keys(lists.bd_keys.rc());
        s.set_bd_items(lists.bd_items.rc());
        s.set_macros(lists.macros.rc());
        s.set_me_sections(lists.me_sections.rc());
        s.set_kp_items(lists.kp_items.rc());
        s.set_set_general(lists.set_general.rc());
        s.set_set_mic(lists.set_mic.rc());
        s.set_set_ind(lists.set_ind.rc());
        s.set_toasts(lists.toasts.rc());
        s.set_find_rows(lists.find_rows.rc());
        s.set_games(lists.games.rc());
        s.set_rec_rows(lists.recs.rc());
        s.set_version(env!("CARGO_PKG_VERSION").into());
    }
    win.window().on_close_requested(|| {
        with(|u| u.on_hide());
        slint::CloseRequestResponse::HideWindow
    });
    wire(&win);

    let mut ui = Ui {
        win,
        lists,
        tray: None,
        pause_item: None,
        doc: Value::Null,
        lit: lit::Lit::default(),
        page: "home".into(),
        arg: String::new(),
        icons: HashMap::new(),
        icons_loading: HashSet::new(),
        toast_seq: 0,
        toasts: Vec::new(),
        mic: None,
        confirm: None,
        leave_guard: None,
        history: Vec::new(),
        going_back: false,
        p: Default::default(),
        m: Default::default(),
        hw: Default::default(),
        g: Default::default(),
        em: Default::default(),
        dp: Default::default(),
        ag: Default::default(),
        rec: Default::default(),
        bp: None,
        found: Vec::new(),
        release: None,
        crash: crate::log::take_crash(),
    };
    ui.reload_doc();
    // Until one is picked in Settings: the language Windows uses.
    let code = match ui.doc["settings"]["UiLanguage"].as_str() {
        Some(lang) => crate::i18n::LANGUAGES.iter().find(|(n, _)| *n == lang).map(|(_, c)| *c).unwrap_or("en"),
        None => crate::i18n::system(),
    };
    if code != "en" {
        crate::i18n::set(code);
    }
    ui.build_tray();
    UI.with(|c| *c.borrow_mut() = Some(ui));
    // The monitor bar; timings may ask for it (INPUTFORGE_START=bar).
    let bar_asked = std::env::var("INPUTFORGE_START").is_ok_and(|v| v.split(',').any(|k| k == "bar" || k == "all"));
    if SHOT.with(|s| s.borrow().is_none()) || bar_asked {
        statsbar::sync();
    }

    crate::events::set_sink(|e| {
        let _ = slint::invoke_from_event_loop(move || with(move |u| u.on_engine(e)));
    });
    let last = std::cell::Cell::new(None::<std::time::Instant>);
    crate::single_instance::listen(move || {
        // "Who's using this?" in a folder. With several files selected, one
        // start may have brought another's too: that one comes with nothing.
        let who = crate::locks::explorer::take();
        if !who.is_empty() {
            last.set(Some(std::time::Instant::now()));
            let _ = slint::invoke_from_event_loop(move || locks::open_paths(who));
            return;
        }
        // A board opened from its folder, or only InputForge again.
        let files = crate::single_instance::take_files();
        if files.is_empty() && last.get().is_some_and(|t| t.elapsed().as_secs() < 4) {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || match files.into_iter().last() {
            Some(f) => board::open(Some(f)),
            None => with(|u| u.show()),
        });
    });
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(|e: MenuEvent| {
        let id = e.id.0.clone();
        let _ = slint::invoke_from_event_loop(move || with(move |u| u.on_menu(&id)));
    })));
    TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
        match e {
            // The mixer's: the wheel over it (src/engine/hook.rs). Clicks come from
            // `traytools::listen`.
            TrayIconEvent::Enter { id, rect, .. } | TrayIconEvent::Move { id, rect, .. } => traytools::pointer_on(&id.0, Some(rect)),
            TrayIconEvent::Leave { id, .. } => traytools::pointer_on(&id.0, None),
            _ => {}
        }
    }));

    if SHOT.with(|s| s.borrow().is_none()) || std::env::var_os("INPUTFORGE_FRAMES").is_some() {
        perf::watch();
    }
    if SHOT.with(|s| s.borrow().is_some()) {
        take_shot();
        let _ = slint::run_event_loop_until_quit();
        crate::end();
    }
    // The mixer's panel, ready before its first click. (A development build
    // reads all its pages for that, a few seconds: before the window shows.)
    if cfg!(feature = "live-ui") {
        with(mixer::ready);
        traymenu::ready();
        with(board::ready);
    } else {
        slint::Timer::single_shot(std::time::Duration::from_millis(2500), || when_idle("tray menu", traymenu::ready));
        slint::Timer::single_shot(std::time::Duration::from_secs(4), || when_idle("mixer panel", || with(mixer::ready)));
        slint::Timer::single_shot(std::time::Duration::from_secs(6), || when_idle("whiteboard", || with(board::ready)));
    }
    std::thread::spawn(locks::menu);
    let who = crate::locks::explorer::take();
    if let Some(f) = file {
        slint::Timer::single_shot(std::time::Duration::ZERO, move || board::open(Some(f)));
    } else if !who.is_empty() {
        slint::Timer::single_shot(std::time::Duration::ZERO, move || locks::open_paths(who));
    } else if !start_hidden {
        with(|u| u.show());
    }
    settings::watch_updates();
    let _ = slint::run_event_loop_until_quit();
    crate::end();
}

/// Connects every `Api` callback to its handler.
fn wire(win: &AppWindow) {
    let api = win.global::<Api>();
    macro_rules! on {
        ($name:ident, |$u:ident $(, $a:ident : $t:ty)*| $body:expr) => {
            api.$name(move |$($a: $t),*| {
                $(let $a = $a.clone();)*
                with(move |$u| { $body; })
            });
        };
    }
    api.on_right_again(|x, y| {
        // Once the closed menu is out of the way.
        slint::Timer::single_shot(std::time::Duration::from_millis(1), move || {
            if let Some(w) = UI.with(|c| c.try_borrow().ok().and_then(|c| c.as_ref().map(|u| u.win.clone_strong()))) {
                right_click(w.window(), x, y);
            }
        });
    });
    on!(on_go, |u, page: SharedString, arg: SharedString| u.go(page.as_str(), arg.as_str()));
    on!(on_set_paused, |u, v: bool| {
        engine().set_paused(v);
        u.push_status();
    });
    on!(on_pin, |u, name: SharedString| profiles::lock(u, name.as_str()));
    on!(on_back, |u| u.back());
    on!(on_toggle_mic, |u| u.toggle_mic());
    on!(on_close_modal, |u| u.close_modal());
    on!(on_confirm, |u, yes: bool| {
        let f = u.confirm.take();
        u.set_modal("");
        if yes && let Some(f) = f {
            f(u);
        }
    });
    on!(on_win_min, |u| u.win.window().set_minimized(true));
    on!(on_win_max, |u| u.toggle_maximized());
    on!(on_win_close, |u| {
        u.on_hide();
        let _ = u.win.hide();
    });
    on!(on_find, |u, q: SharedString| u.find(q.as_str()));
    on!(on_find_pick, |u, i: i32| {
        if let Some((is_macro, name)) = u.found.get(i.max(0) as usize).cloned() {
            u.st().set_find_text(SharedString::new());
            u.find("");
            u.go(if is_macro { "macro" } else { "profile" }, &name);
        }
    });
    profiles::wire(&api);
    macros::wire(&api);
    hardware::wire(&api);
    home::wire(&api);
    gamepad::wire(&api);
    settings::wire(&api);
    tools::wire(&api);
    recorder::wire(&api);
    games::wire(&api);
    account::wire(&api);
    emulation::wire(&api);
    deepscan::wire(&api);
    addgame::wire(&api);
}

impl Ui {
    pub fn st(&self) -> State<'_> {
        self.win.global::<State>()
    }

    // ------------------------------------------------------------ window

    pub fn show(&mut self) {
        let _ = self.win.show();
        self.grab_hwnd();
        // The native window may only exist once the event loop has run.
        slint::Timer::single_shot(std::time::Duration::from_millis(60), || with(|u| u.grab_hwnd()));
        self.reload_doc();
        if let Some(c) = self.crash.take() {
            crate::log::info(&format!("told the user about the last crash: {c}"));
            self.toast(&crate::i18n::tr("InputForge closed because of an error last time. Details are in the log (Settings › Open log)."), 2);
        }
        if self.mic.is_none() {
            spawn(crate::mic::is_muted, |u, m| {
                u.mic = Some(m);
                u.push_status();
            });
        }
        if self.page == "game" {
            // Its pictures went while the window was closed.
            let id = self.arg.clone();
            games::open_detail(self, &id);
        }
        self.render();
    }

    /// Remembers the native window (dark title bar, icon) and brings it to the front.
    fn grab_hwnd(&mut self) {
        let hwnd = hwnd_of(&self.win);
        if hwnd == 0 {
            return;
        }
        if hwnd != MAIN_HWND.swap(hwnd, std::sync::atomic::Ordering::Relaxed) {
            decorate(hwnd);
            caption::install(hwnd, false);
            stop_raw_keyboard();
            // What moves on the page starts moving again.
            recorder::changed(self);
        }
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};
            let h = windows::Win32::Foundation::HWND(hwnd as _);
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }

    /// The window was closed: it hides; anything in progress stops.
    fn on_hide(&mut self) {
        MAIN_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
        self.stop_recording();
        recorder::close(self);
        if self.hw.learn != 0 {
            hardware::learn_stop(self);
        }
        self.close_modal();
        // Up to 100 MB of backgrounds: not for a window nobody sees. (Not at
        // once: opened again soon, it's as it was.)
        slint::Timer::single_shot(std::time::Duration::from_secs(60), || {
            if !main_open() {
                with(games::put_away);
            }
        });
    }

    fn build_tray(&mut self) {
        self.add_tray(true);
    }

    /// `fixed`: with an id of its own, so Windows keeps where the user put it.
    fn add_tray(&mut self, fixed: bool) {
        // The one before goes first: they have the same id.
        self.tray = None;
        let mut b = TrayIconBuilder::new().with_tooltip(tooltip());
        if let Ok(icon) = tray_icon::Icon::from_resource(1, None) {
            b = b.with_icon(icon);
        }
        if fixed {
            b = b.with_guid(traytools::guid("app"));
        }
        match b.build() {
            Ok(t) => {
                traytools::listen(t.window_handle() as isize, 0);
                self.tray = Some(t);
                traytools::settle();
            }
            Err(e) => crate::log::warn(&format!("tray icon failed: {e}")),
        }
        if fixed {
            // Windows can turn an id down (a copy that was just ended still
            // has it), and nothing says so: the icon simply isn't there.
            slint::Timer::single_shot(std::time::Duration::from_secs(3), || {
                with(|u| {
                    let taskbar = unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.is_ok();
                    if taskbar && u.tray.as_ref().is_none_or(|t| t.rect().is_none()) {
                        crate::log::warn("the taskbar icon didn't show with its own id: without it");
                        u.add_tray(false);
                    }
                })
            });
        }
    }

    fn on_menu(&mut self, id: &str) {
        match id {
            "open" => self.show(),
            "big" => big::open(self),
            "pause" => engine().set_paused(!engine().is_paused()),
            "quit" => self.quit(),
            _ => {}
        }
    }

    /// Closes InputForge: everything it changed goes back first.
    pub fn quit(&mut self) {
        self.on_hide();
        let _ = self.win.hide();
        self.tray = None;
        traytools::clear();
        engine().set_paused(true);
        board::leave();
        recorder::leave(self);
        crate::recorder::shutdown();
        crate::mixer::shutdown();
        crate::hardware::shutdown();
        crate::gamepad::shutdown();
        crate::hardware::rgb::set_enabled(false);
        crate::engine::macros::settle();
        let _ = slint::quit_event_loop();
    }

    // ------------------------------------------------------------ data

    pub fn reload_doc(&mut self) {
        if let Ok(d) = crate::api::handle("doc", &Value::Null) {
            self.doc = d;
        }
    }

    pub fn profiles(&self) -> Vec<Value> {
        self.doc["profiles"].as_array().cloned().unwrap_or_default()
    }
    pub fn macros(&self) -> Vec<Value> {
        self.doc["macros"].as_array().cloned().unwrap_or_default()
    }
    // Only the one found is copied, not the whole list (a page of shortcuts
    // looks up a macro for each of them).
    pub fn find_profile(&self, name: &str) -> Option<Value> {
        self.doc["profiles"].as_array()?.iter().find(|p| p["Name"].as_str() == Some(name)).cloned()
    }
    pub fn find_macro(&self, name: &str) -> Option<Value> {
        self.doc["macros"].as_array()?.iter().find(|m| m["Name"].as_str() == Some(name)).cloned()
    }

    /// Calls the API on this thread; failures become a toast. Returns the
    /// result, and takes a new document when the call returns one.
    pub fn call(&mut self, cmd: &str, msg: Value, ok_text: &str) -> Option<Value> {
        match crate::api::handle(cmd, &msg) {
            Ok(v) => {
                if v.get("profiles").is_some() && v.get("macros").is_some() {
                    self.doc = v.clone();
                }
                if !ok_text.is_empty() {
                    self.toast(ok_text, 1);
                }
                Some(v)
            }
            Err(e) => {
                self.toast(&e, 2);
                None
            }
        }
    }

    // ------------------------------------------------------------ icons

    /// An app's icon, if loaded; otherwise starts loading it.
    pub fn icon(&mut self, path: &str) -> Option<Image> {
        if path.is_empty() {
            return None;
        }
        if let Some(i) = self.icons.get(path) {
            return i.clone();
        }
        if self.icons_loading.insert(path.to_string()) {
            let p = path.to_string();
            // Store and system apps keep their icon as a PNG in the package, not in the exe.
            spawn(
                move || {
                    let logo = crate::sysinfo::package_logo(&p);
                    let px = if logo.is_none() { crate::sysinfo::icon_rgba(&p) } else { None };
                    (p, logo, px)
                },
                |u, (p, logo, px)| {
                    let img = match (logo, px) {
                        (Some(f), _) => Image::load_from_path(&f).ok(),
                        (None, Some((w, h, px))) => {
                            let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&px, w, h);
                            Some(Image::from_rgba8(buf))
                        }
                        _ => None,
                    };
                    if img.is_some() {
                        u.icons.insert(p, img);
                        u.render();
                    }
                },
            );
        }
        None
    }

    pub fn profile_row(&mut self, p: &Value) -> ProfileRow {
        let name = p["Name"].as_str().unwrap_or("").to_string();
        let builtin = p["Group"] == "BuiltIn";
        let path = p["AppLocation"].as_str().unwrap_or("").to_string();
        let icon = if builtin { None } else { self.icon(&path) };
        let status_active = engine().active_profile();
        let pinned = app().pinned();
        let icons = self.win.global::<Icons>();
        ProfileRow {
            letter: name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
            glyph: if !builtin {
                SharedString::new()
            } else if name == "System" {
                icons.get_settings()
            } else {
                icons.get_monitor()
            },
            color: parse_color(p["Color"].as_str().unwrap_or("")),
            has_icon: icon.is_some(),
            icon: icon.unwrap_or_default(),
            active: name == status_active,
            pinned: pinned.as_deref() == Some(&name),
            builtin,
            pad: p["Gamepad"].is_object(),
            bindings: p["Configurations"].as_array().map(|a| a.len()).unwrap_or(0) as i32,
            sub: profile_sub(p).into(),
            name: name.into(),
        }
    }

    // ------------------------------------------------------------ navigation

    /// The page before this one (or the list a profile or macro came from).
    pub fn back(&mut self) {
        let (page, arg) = match self.history.pop() {
            Some(p) => p,
            None if self.page == "macro" => ("macros".into(), String::new()),
            None if self.page == "profile" => ("profiles".into(), String::new()),
            None => ("home".into(), String::new()),
        };
        // A guard may still say no (unsaved changes): then nothing was left.
        let before = self.history.len();
        self.going_back = true;
        self.go(&page, &arg);
        if self.page != page || self.arg != arg {
            self.going_back = false;
            self.history.truncate(before);
            self.history.push((page, arg));
        }
    }

    pub fn go(&mut self, page: &str, arg: &str) {
        if let Some(guard) = self.leave_guard {
            let (page, arg) = (page.to_string(), arg.to_string());
            if !guard(self, Box::new(move |u| u.go_now(&page, &arg))) {
                return;
            }
        }
        self.go_now(page, arg);
    }

    fn go_now(&mut self, page: &str, arg: &str) {
        self.leave_guard = None;
        self.stop_recording();
        self.close_modal();
        if !std::mem::take(&mut self.going_back) && (self.page != page || self.arg != arg) {
            self.history.push((self.page.clone(), self.arg.clone()));
            if self.history.len() > 40 {
                self.history.remove(0);
            }
        }
        if page != "profile" || arg != self.arg {
            self.st().set_pe_query(SharedString::new());
            // Opened from the Gamepad page: on its Gamepad tab.
            self.st().set_pe_tab(if self.page == "gamepad" { 1 } else { 0 });
        }
        if page != "games" {
            games::select_mode(self, false);
        }
        if page != "tools" {
            recorder::close(self);
        }
        self.page = page.to_string();
        self.arg = arg.to_string();
        self.lit.reset();
        self.lit.clear();
        self.st().set_typing(false);
        match page {
            "macro" => macros::open_editor(self, arg),
            "gamepad" => gamepad::open(self),
            "games" => games::open(self),
            "game" => games::open_detail(self, arg),
            _ => {}
        }
        // The page fades in: shown faded out first, then faded in a moment
        // later (the newest opening only).
        self.st().set_page_in(false);
        self.win.global::<Theme>().set_page_in(false);
        self.st().set_page(page.into());
        self.render();
        thread_local!(static OPENING: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
        let n = OPENING.with(|o| {
            o.set(o.get() + 1);
            o.get()
        });
        slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
            if OPENING.with(|o| o.get()) == n {
                with(|u| {
                    u.st().set_page_in(true);
                    u.win.global::<Theme>().set_page_in(true);
                });
            }
        });
    }

    pub fn set_modal(&self, m: &str) {
        self.st().set_modal(m.into());
    }

    pub fn close_modal(&mut self) {
        if self.p.bd.is_some() {
            self.stop_recording();
            self.p.bd = None;
        }
        self.confirm = None;
        if self.hw.learn != 0 {
            hardware::learn_stop(self);
        }
        self.set_modal("");
    }

    pub fn ask(&mut self, text: &str, yes: &str, then: impl FnOnce(&mut Ui) + 'static) {
        self.ask_with("", "", 2, text, yes, then);
    }

    /// `ask` with its own title, an icon (on it and its yes button), and the
    /// yes button's kind (2 red for something lost, 1 accent otherwise).
    pub fn ask_with(&mut self, title: &str, icon: &str, kind: i32, text: &str, yes: &str, then: impl FnOnce(&mut Ui) + 'static) {
        self.confirm = Some(Box::new(then));
        let s = self.st();
        s.set_confirm_title(title.into());
        s.set_confirm_icon(icon.into());
        s.set_confirm_kind(kind);
        s.set_confirm_text(text.into());
        s.set_confirm_yes(yes.into());
        self.set_modal("confirm");
    }

    // ------------------------------------------------------------ drawing

    pub fn push_status(&mut self) {
        home::note_profile(self);
        let s = self.st();
        s.set_active(engine().active_profile().into());
        s.set_paused(engine().is_paused());
        s.set_pinned(app().pinned().unwrap_or_default().into());
        s.set_mic(match self.mic {
            None => -1,
            Some(true) => 1,
            Some(false) => 0,
        });
        s.set_compact(truthy(&self.doc["settings"]["AutoHideSideMenu"]));
        if let Some(t) = &self.tray {
            traytools::set_tip(t, "app", &tooltip());
        }
        if let Some(item) = &self.pause_item {
            item.set_checked(engine().is_paused());
        }
        traytools::sync(self);
    }

    /// Redraws the status and the page in front.
    pub fn render(&mut self) {
        self.push_status();
        self.push_crumbs();
        settings::push_theme(self);
        crate::engine::WATCH_MOUSE.store(self.page == "profile", std::sync::atomic::Ordering::Relaxed);
        crate::engine::EDITING.store(matches!(self.page.as_str(), "profile" | "macro" | "guide"), std::sync::atomic::Ordering::Relaxed);
        crate::engine::WATCH_KEYS.store(matches!(self.page.as_str(), "profile" | "guide"), std::sync::atomic::Ordering::Relaxed);
        if self.page != "macro" {
            macros::KEYS_FOCUS.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        // Home data is cheap and also feeds the About page.
        let profiles = self.profiles();
        let s = self.st();
        s.set_n_profiles(profiles.iter().filter(|p| p["Group"] != "BuiltIn").count() as i32);
        s.set_n_macros(self.macros().len() as i32);
        s.set_n_bindings(profiles.iter().map(|p| p["Configurations"].as_array().map(|a| a.len()).unwrap_or(0)).sum::<usize>() as i32);
        s.set_n_maps(self.doc["hardwareMaps"].as_array().map(|a| a.len()).unwrap_or(0) as i32);
        match self.page.as_str() {
            "home" => home::render(self),
            "profiles" => profiles::render_list(self),
            "profile" => {
                profiles::render_editor(self);
                hardware::render(self);
                if self.st().get_pe_tab() == 1 {
                    gamepad::render_profile(self);
                }
            }
            "macros" => macros::render_list(self),
            "macro" => macros::render_editor(self),
            "gamepad" => gamepad::render(self),
            "settings" => settings::render(self),
            "tools" => tools::render(self),
            "guide" => tools::render_guide(self),
            "games" => games::render_list(self),
            "game" => games::render_detail(self),
            _ => {}
        }
        if self.st().get_modal() == "new-profile" {
            profiles::render_new(self);
        }
        if self.p.bd.is_some() {
            profiles::render_binding(self);
        }
    }

    pub fn toggle_maximized(&mut self) {
        let m = !self.win.window().is_maximized();
        self.win.window().set_maximized(m);
        self.st().set_maximized(m);
    }

    /// Where you are, for the title bar.
    fn push_crumbs(&mut self) {
        let sub = match self.page.as_str() {
            "profile" if self.arg == "Desktop" || self.arg == "System" => crate::i18n::tr(&self.arg),
            "profile" => self.arg.clone(),
            "macro" => self.st().get_me_name().to_string(),
            "game" => games::crumb(&self.arg),
            _ => String::new(),
        };
        let (crumb, page) = match self.page.as_str() {
            "profiles" | "profile" => (crate::i18n::tr("Profiles"), "profiles"),
            "macros" | "macro" => (crate::i18n::tr("Macros"), "macros"),
            "gamepad" => (crate::i18n::tr("Gamepad"), "gamepad"),
            "settings" => (crate::i18n::tr("Settings"), "settings"),
            "tools" => (crate::i18n::tr("Tools"), "tools"),
            "guide" => (crate::i18n::tr("Shortcut guide"), "guide"),
            "games" | "game" => (crate::i18n::tr("Games"), "games"),
            _ => (crate::i18n::tr("Home"), "home"),
        };
        let s = self.st();
        s.set_crumb(crumb.as_str().into());
        s.set_crumb_page(page.into());
        s.set_crumb_sub(sub.trim().into());
        s.set_maximized(self.win.window().is_maximized());
    }

    /// Title bar search: profiles, then macros, names starting with the
    /// text first.
    fn find(&mut self, q: &str) {
        let q = q.trim().to_lowercase();
        self.found.clear();
        if q.is_empty() {
            self.lists.find_rows.set(Vec::new());
            return;
        }
        let rank = |name: &str| {
            let n = name.to_lowercase();
            if n.starts_with(&q) { Some(0) } else if n.contains(&q) { Some(1) } else { None }
        };
        let mut profiles: Vec<(i32, Value)> = self.profiles().into_iter().filter_map(|p| rank(p["Name"].as_str().unwrap_or("")).map(|r| (r, p))).collect();
        profiles.sort_by_key(|x| x.0);
        let mut macros: Vec<(i32, Value)> = self.macros().into_iter().filter_map(|m| rank(m["Name"].as_str().unwrap_or("")).map(|r| (r, m))).collect();
        macros.sort_by_key(|x| x.0);
        let mut rows = Vec::new();
        for (_, p) in profiles.into_iter().take(5) {
            let r = self.profile_row(&p);
            self.found.push((false, r.name.to_string()));
            rows.push(FindRow { kind: 0, name: r.name, sub: crate::trf!("Profile · {}", r.sub).into(), letter: r.letter, glyph: r.glyph, color: r.color, icon: r.icon, has_icon: r.has_icon });
        }
        let icon = self.win.global::<Icons>().get_macro();
        for (_, m) in macros.into_iter().take(8 - rows.len().min(5)) {
            let name = m["Name"].as_str().unwrap_or("").to_string();
            let kind = if m["Group"] == "BuiltIn" { crate::i18n::tr("Built-in command") } else if !m["Profile"].as_str().unwrap_or("").is_empty() { crate::i18n::tr("Command") } else { crate::i18n::tr("Macro") };
            self.found.push((true, name.clone()));
            rows.push(FindRow { kind: 1, name: name.into(), sub: format!("{kind} · {}", macros::type_name(m["Type"].as_str().unwrap_or(""))).into(), glyph: icon.clone(), ..Default::default() });
        }
        self.lists.find_rows.set(rows);
    }

    // ------------------------------------------------------------ toasts

    /// kind: 0 info, 1 good, 2 problem
    pub fn toast(&mut self, text: &str, kind: i32) {
        self.toast_seq += 1;
        let id = self.toast_seq;
        self.toasts.push(ToastRow { id, text: text.into(), kind });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        self.lists.toasts.set(self.toasts.clone());
        let ms = if kind == 2 { 3800 } else { 2200 };
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
            with(move |u| {
                u.toasts.retain(|t| t.id != id);
                u.lists.toasts.set(u.toasts.clone());
            })
        });
    }

    pub(crate) fn toggle_mic(&mut self) {
        spawn(crate::mic::toggle_mute, |u, muted| {
            u.mic = Some(muted);
            crate::events::emit(EngineEvent::MicMuted(muted));
            u.push_status();
        });
    }

    // ------------------------------------------------------------ recording

    pub fn stop_recording(&mut self) {
        let was = self.p.bd.as_ref().is_some_and(|b| b.recording) || self.m.ed.as_ref().is_some_and(|e| e.recording);
        if let Some(b) = self.p.bd.as_mut() {
            b.recording = false;
        }
        if let Some(e) = self.m.ed.as_mut() {
            e.recording = false;
        }
        if was {
            engine().set_capture(false);
            self.render();
        }
    }

    // ------------------------------------------------------------ engine

    fn on_engine(&mut self, ev: EngineEvent) {
        match ev {
            EngineEvent::Captured { key, down } => {
                let (device, k) = match key {
                    crate::data::Key::Kb(vk) => ("Keyboard".to_string(), vk.to_string()),
                    crate::data::Key::Mouse(n) => ("Mouse".to_string(), n),
                    crate::data::Key::Pad(n) => ("Gamepad".to_string(), n),
                };
                if self.p.bd.as_ref().is_some_and(|b| b.recording) {
                    // Clicks on this window's own buttons aren't a binding.
                    if k == "LButton" && click_in_window() {
                        return;
                    }
                    profiles::captured(self, &device, &k, down);
                } else if self.m.ed.as_ref().is_some_and(|e| e.recording) {
                    macros::captured(self, &device, &k, down);
                }
            }
            EngineEvent::Hardware { name, down } => hardware::pressed(self, &name, down),
            EngineEvent::Pressed { key, down } => {
                let (device, k) = match key {
                    crate::data::Key::Kb(vk) => ("Keyboard".to_string(), vk.to_string()),
                    crate::data::Key::Mouse(n) => ("Mouse".to_string(), n),
                    crate::data::Key::Pad(n) => ("Gamepad".to_string(), n),
                };
                // Not while typing in a search box or with a dialog open (a release still counts).
                let busy = self.st().get_modal() != "" || (device == "Keyboard" && self.st().get_typing());
                if matches!(self.page.as_str(), "guide" | "profile") && (!down || !busy) {
                    lit::input(self, device, k, down);
                }
            }
            EngineEvent::MouseButton { name, down } => profiles::mouse_pressed(self, &name, down),
            EngineEvent::Learn(v) => hardware::learn_event(self, v),
            EngineEvent::MicMuted(m) => {
                self.mic = Some(m);
                self.push_status();
            }
            // No page shows the library yet.
            EngineEvent::Library => {
                if !big::alone(self) {
                    games::changed(self);
                }
                big::changed(self);
            }
            EngineEvent::Nav(n) => big::pad(self, n),
            EngineEvent::Mixer => mixer::changed(self),
            EngineEvent::Recorder => {
                self.push_status();
                recorder::changed(self);
            }
            EngineEvent::DataChanged => {
                self.reload_doc();
                self.render();
            }
            EngineEvent::Profile(_) | EngineEvent::Paused(_) => {
                // The Gamepad tab says whether its setup is on now.
                if self.page == "home" || self.page == "profiles" || (self.page == "profile" && self.st().get_pe_tab() == 1) {
                    self.render();
                } else {
                    self.push_status();
                }
            }
        }
    }
}

// ---------------------------------------------------------------- helpers

/// Keys typed while this window is in front. The input hook doesn't see them
/// then, so while recording they go to the engine from here (and don't reach
/// the page), and Insert still pauses. True swallows the message.
/// winit asks Windows for raw keyboard input. While a window of a process
/// that does that is in front, Windows skips that process's own low-level
/// keyboard hook, so InputForge couldn't block keys (Win+D minimized
/// everything while recording a binding), run shortcuts over its own windows
/// (a screenshot of the clipboard history), or see Ctrl+` let go of after it
/// opened that window. Slint doesn't use raw keys, so they're turned off.
fn stop_raw_keyboard() {
    use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
    let dev = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_REMOVE, hwndTarget: Default::default() };
    if unsafe { RegisterRawInputDevices(&[dev], size_of::<RAWINPUTDEVICE>() as u32) }.is_err() {
        crate::log::warn("turning off raw keyboard input failed");
    }
}

/// Whether this process asks for raw keyboard input now.
fn raw_keyboard() -> bool {
    use windows::Win32::UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE};
    let mut n = 16u32;
    let mut v = [RAWINPUTDEVICE::default(); 16];
    let got = unsafe { GetRegisteredRawInputDevices(Some(v.as_mut_ptr()), &mut n, size_of::<RAWINPUTDEVICE>() as u32) };
    got != u32::MAX && v[..(got as usize).min(16)].iter().any(|d| d.usUsagePage == 1 && d.usUsage == 6)
}

fn own_key(msg: *const windows::Win32::UI::WindowsAndMessaging::MSG) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VSC_TO_VK_EX, MapVirtualKeyW};
    use windows::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP};
    let m = unsafe { &*msg };
    let down = match m.message {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return false,
    };
    let lp = m.lParam.0 as u32;
    let ext = lp & (1 << 24) != 0;
    let mut vk = m.wParam.0 as u16;
    // Left/right versions, as the hook reports them.
    vk = match vk {
        0x10 => unsafe { MapVirtualKeyW((lp >> 16) & 0xFF, MAPVK_VSC_TO_VK_EX) as u16 },
        0x11 => if ext { 0xA3 } else { 0xA2 },
        0x12 => if ext { 0xA5 } else { 0xA4 },
        v => v,
    };
    if vk == 0 {
        return false;
    }
    // The hook sees every key first; if this one got past it, the hook is gone.
    if down && !crate::engine::hook::saw(m.time) {
        crate::engine::hook::missed(vk);
    }
    // Ctrl shortcuts on macro steps, by key code so any keyboard language works.
    if down && macros::KEYS_FOCUS.load(std::sync::atomic::Ordering::Relaxed) && !engine().is_capturing() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
        let held = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        if held(VK_CONTROL)
            && !held(VK_MENU)
            && let Some(what) = macros::ctrl_key(vk, held(VK_SHIFT))
        {
            with(move |u| macros::shortcut(u, what));
            return true;
        }
    }
    let e = engine();
    if e.is_capturing() || vk == crate::engine::PAUSE_VK {
        e.on_input(crate::data::Key::Kb(vk), down);
        return true;
    }
    false
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

pub fn parse_color(s: &str) -> slint::Color {
    let h = s.trim_start_matches('#');
    if h.len() >= 6
        && let Ok(n) = u32::from_str_radix(&h[..6], 16)
    {
        return slint::Color::from_rgb_u8((n >> 16) as u8, (n >> 8) as u8, n as u8);
    }
    slint::Color::from_rgb_u8(0x3d, 0x8b, 0xff)
}

pub fn color_hex(c: slint::Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue())
}

pub fn file_name(p: &str) -> String {
    p.rsplit(['\\', '/']).next().unwrap_or("").to_string()
}

pub fn stem(p: &str) -> String {
    let f = file_name(p);
    match f.rfind('.') {
        Some(i) if i > 0 => f[..i].to_string(),
        _ => f,
    }
}

pub fn profile_sub(p: &Value) -> String {
    let name = p["Name"].as_str().unwrap_or("");
    if name == "System" {
        return crate::i18n::tr("Always on, under every profile");
    }
    if p["Group"] == "BuiltIn" {
        return crate::i18n::tr("When no app profile matches");
    }
    if p["DetectionMethod"] == "Title" {
        return crate::trf!("Window title “{}”", p["AppName"].as_str().unwrap_or(""));
    }
    let f = file_name(p["AppLocation"].as_str().unwrap_or(""));
    if f.is_empty() { crate::i18n::tr("No app") } else { f }
}

fn tooltip() -> String {
    if engine().is_paused() {
        crate::trf!("InputForge - [{}] (paused)", engine().active_profile())
    } else {
        format!("InputForge - [{}]", engine().active_profile())
    }
}

fn hwnd_of(win: &AppWindow) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = win.window().window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Dark title bar and the app icon.
fn decorate(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTSIZE, LoadImageW, SendMessageW, WM_SETICON};
    let h = HWND(hwnd as _);
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as _, size_of::<i32>() as u32);
        // Rounded corners on Windows 11, like windows with a normal frame.
        let round: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(h, windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const i32 as _, size_of::<i32>() as u32);
        if let Ok(module) = GetModuleHandleW(None)
            && let Ok(icon) = LoadImageW(Some(module.into()), windows::core::PCWSTR(1 as _), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE)
        {
            SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(icon.0 as isize)));
            SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(icon.0 as isize)));
        }
    }
}

/// Whether the mouse is over this window (a click there is on our UI).
fn click_in_window() -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetCursorPos, WindowFromPoint};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        let w = GetAncestor(WindowFromPoint(pt), GA_ROOT);
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, Some(&mut pid));
        !w.is_invalid() && pid == std::process::id()
    }
}
