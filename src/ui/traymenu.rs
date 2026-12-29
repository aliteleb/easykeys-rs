//! The taskbar icon's right-click menu (ui/traymenu.slint): the app's own
//! look and language instead of the plain Windows menu, with the volume and
//! the tools that are handy from anywhere (screenshot, color picker…).

use super::{Icons, Theme, TrayItem, TrayMenu};
use crate::engine::engine;
use crate::i18n::tr;
use slint::{ComponentHandle, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetWindowRect, SetForegroundWindow};

struct Tm {
    win: TrayMenu,
    open: bool,
    /// The one that is open: the volume icon's, and where it was clicked.
    sound: bool,
    at: POINT,
    watch: slint::Timer,
}

thread_local! {
    static TM: RefCell<Option<Tm>> = const { RefCell::new(None) };
}

static MENU_HWND: AtomicIsize = AtomicIsize::new(0);
/// Which opening this is: a closing meant for the one before doesn't touch it.
static OPENED: AtomicU32 = AtomicU32::new(0);

const ROW: f32 = 31.0;
const SEP: f32 = 11.0;
const STRIP: f32 = 55.0;
/// The volume, the edges and the room around the rows.
const AROUND: f32 = 87.0;
/// Its least width, and the most (names and shortcuts can be long).
const WIDTH: f32 = 300.0;
const WIDEST: f32 = 440.0;

/// What a menu has: rows, then one or two lines of pictures.
struct Parts {
    rows: Vec<TrayItem>,
    tools: Vec<TrayItem>,
    last: Vec<TrayItem>,
}

/// The shortcut set for a tool in the System profile, if any.
pub(super) fn keys_for(u: &super::Ui, name: &str) -> String {
    for p in u.profiles() {
        if p["Name"].as_str() != Some("System") {
            continue;
        }
        for c in p["Configurations"].as_array().into_iter().flatten() {
            if c["Type"] != "KeysToKey" && c["Macro"].as_str() == Some(name) {
                return super::profiles::key_labels(c).join(" + ");
            }
        }
    }
    String::new()
}

fn item(id: &str, text: String, icon: SharedString, keys: String, check: i32, sep: bool) -> TrayItem {
    TrayItem { id: id.into(), text: text.into(), sub: SharedString::new(), icon, keys: keys.into(), check, sep, danger: false }
}

/// One with its picture above its name.
fn picture_of(id: &str, text: String, icon: SharedString) -> TrayItem {
    item(id, text, icon, String::new(), -1, false)
}

fn app_parts(u: &super::Ui, win: &TrayMenu) -> Parts {
    let ic = win.global::<Icons>();
    let rec = crate::recorder::state();
    let screen = crate::recorder::cfg().screen;
    let mut rows = vec![
        item("mic", tr("Mute mic"), ic.get_mic_off(), keys_for(u, "Mute Mic"), u.mic.unwrap_or(false) as i32, false),
        item("awake", tr("Keep awake"), ic.get_light(), keys_for(u, "Keep Awake"), crate::tools::awake() as i32, false),
        item("monitor", tr("System monitor"), ic.get_pulse(), keys_for(u, "System Monitor"), super::statsbar::cfg().on as i32, false),
        item("rec", if screen { tr("Record the screen") } else { tr("Record the sound") }, if screen { ic.get_monitor() } else { ic.get_wave() }, keys_for(u, "Start or Stop Recording"), rec.recording as i32, false),
        item("pause", tr("Pause"), ic.get_pause(), "Insert".into(), engine().is_paused() as i32, false),
    ];
    // Only while the last minutes are kept.
    if rec.keeping {
        rows.push(item("last", tr("Save the last minutes"), ic.get_history(), keys_for(u, "Save Last Minutes"), -1, true));
    }
    rows.push(item("recs", tr("My recordings"), ic.get_list(), String::new(), -1, !rec.keeping));
    rows.push(item("mixer", tr("Volume mixer"), ic.get_volume(), keys_for(u, "Volume Mixer"), -1, false));
    rows.push(item("board", tr("Whiteboard"), ic.get_draw(), keys_for(u, "Whiteboard"), -1, false));
    let tools = vec![
        picture_of("snip", tr("Screenshot"), ic.get_screenshot()),
        picture_of("ocr", tr("Copy text"), ic.get_ocr()),
        picture_of("pick", tr("Pick color"), ic.get_eyedropper()),
        picture_of("clips", tr("Clipboard"), ic.get_clipboard()),
        picture_of("mouse", tr("Find mouse"), ic.get_cursor()),
    ];
    let last = vec![
        picture_of("open", "InputForge".into(), ic.get_home()),
        picture_of("big", tr("Big Picture"), ic.get_joystick()),
        TrayItem { danger: true, ..picture_of("quit", tr("Exit"), ic.get_close()) },
    ];
    Parts { rows, tools, last }
}

/// The volume icon's own menu: the devices to play on, and what goes with sound.
fn sound_parts(u: &super::Ui, win: &TrayMenu) -> Parts {
    let ic = win.global::<Icons>();
    let devices = super::mixer::devices();
    let mut rows = Vec::new();
    for mic in [false, true] {
        let mut all: Vec<_> = devices.iter().filter(|d| d.mic == mic).collect();
        // One microphone is no choice.
        if mic && all.len() < 2 {
            continue;
        }
        // Each keeps its place whichever is the default.
        all.sort_by_key(|d| (d.name.to_lowercase(), d.id.clone()));
        for (i, d) in all.into_iter().enumerate() {
            // What it's part of, only to tell two of the same name apart.
            let twin = devices.iter().any(|x| x.mic == mic && x.id != d.id && x.name == d.name);
            let sub = if twin { d.about.as_str().into() } else { SharedString::new() };
            rows.push(TrayItem { sub, ..item(&format!("device:{}", d.id), d.name.clone(), SharedString::new(), String::new(), if d.main { 2 } else { 3 }, mic && i == 0) });
        }
    }
    let first = rows.is_empty();
    rows.extend([
        item("mic", tr("Mute mic"), ic.get_mic_off(), keys_for(u, "Mute Mic"), u.mic.unwrap_or(false) as i32, !first),
        item("mixer", tr("Volume mixer"), ic.get_volume(), keys_for(u, "Volume Mixer"), -1, false),
        item("mix-options", tr("The mixer's options"), ic.get_settings(), String::new(), -1, false),
        item("win-sound", tr("Windows sound settings"), ic.get_monitor(), String::new(), -1, true),
        item("win-mixer", tr("Windows volume mixer"), ic.get_advanced(), String::new(), -1, false),
    ]);
    let last = vec![
        picture_of("win-play", tr("Playback devices"), ic.get_speaker()),
        picture_of("win-rec", tr("Recording devices"), ic.get_mic()),
        picture_of("open", "InputForge".into(), ic.get_home()),
    ];
    Parts { rows, tools: Vec::new(), last }
}

/// The device whose volume is on top.
fn main_device() -> Option<crate::mixer::Device> {
    super::mixer::devices().into_iter().find(|d| d.main && !d.mic)
}

fn show_volume(win: &TrayMenu) {
    let main = main_device();
    win.set_none(main.is_none());
    win.set_volume(main.as_ref().map_or(0, |d| (d.volume * 100.0).round() as i32));
    win.set_mute(main.as_ref().is_some_and(|d| d.mute));
    win.set_name(main.map(|d| d.name).unwrap_or_else(|| tr("Volume mixer")).into());
}

/// Fills it with what there is now and puts it where it was clicked.
fn fill(u: &super::Ui, t: &Tm) {
    let rtl = crate::i18n::is_arabic();
    let Parts { rows, tools, last } = if t.sound { sound_parts(u, &t.win) } else { app_parts(u, &t.win) };
    let strips = if tools.is_empty() { 1.0 } else { 2.0 };
    let high = AROUND + STRIP * strips + rows.iter().map(|i| ROW + if i.sep { SEP } else { 0.0 }).sum::<f32>();
    // The names under the pictures share the width evenly.
    let named = |v: &Vec<TrayItem>, each: f32| v.iter().map(|i| 8.0 + i.text.chars().count() as f32 * each).fold(0.0, f32::max) * v.len() as f32;
    let wide = rows.iter().map(width_of).fold(WIDTH, f32::max).max(named(&tools, 5.7)).max(named(&last, 5.3)).min(WIDEST).ceil();
    let model = |v: Vec<TrayItem>| slint::ModelRc::from(Rc::new(VecModel::from(v)));
    t.win.set_items(model(rows));
    t.win.set_tools(model(tools));
    t.win.set_last(model(last));
    show_volume(&t.win);
    t.win.set_wide(wide);
    place(&t.win, t.at, wide, high, rtl);
}

/// The volume or the devices changed (Event::Mixer).
pub fn changed(u: &super::Ui) {
    TM.with(|c| {
        let g = c.borrow();
        let Some(t) = g.as_ref().filter(|t| t.open) else { return };
        let ids = |v: Vec<TrayItem>| v.into_iter().filter(|i| i.check >= 2).map(|i| (i.id, i.check)).collect::<Vec<_>>();
        if t.sound && ids(slint::Model::iter(&t.win.get_items()).collect()) != ids(sound_parts(u, &t.win).rows) {
            fill(u, t);
        } else {
            show_volume(&t.win);
        }
    });
}

/// An icon was right-clicked (`sound`: the volume one, with a menu of its own).
pub fn asked(sound: bool, at: POINT) {
    let _ = slint::invoke_from_event_loop(move || super::with(move |u| open(u, sound, at)));
}

/// Made ahead of the first right-click, which then doesn't wait for it.
pub fn ready() {
    build();
}

fn build() -> bool {
    if TM.with(|c| c.borrow().is_some()) {
        return true;
    }
    let Ok(win) = super::without_taskbar(TrayMenu::new) else { return false };
    win.on_pick(|id| {
        let id = id.to_string();
        // Gone at once (no fade), so a screenshot doesn't catch it.
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
            let _ = ShowWindow(HWND(MENU_HWND.load(Relaxed) as _), SW_HIDE);
        }
        hide();
        // The screen redraws without it (one frame) before the tool looks.
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        }
        run(&id);
    });
    win.on_dismiss(hide);
    // These leave it open.
    win.on_set_volume(|v| {
        if let Some(d) = main_device() {
            super::mixer::set_volume(&d, v as f32 / 100.0);
        }
    });
    win.on_step_volume(|n| {
        if let Some(d) = main_device() {
            super::mixer::set_volume(&d, super::mixer::stepped(d.volume, n).min(1.0));
        }
    });
    win.on_toggle_mute(|| {
        if let Some(d) = main_device() {
            super::mixer::set_mute(&d, !d.mute);
        }
    });
    TM.with(|c| *c.borrow_mut() = Some(Tm { win, open: false, sound: false, at: POINT::default(), watch: slint::Timer::default() }));
    true
}

/// Opens it at `at`. One that's open already gives way to the new one, so
/// every right-click ends with a menu.
fn open(u: &super::Ui, sound: bool, at: POINT) {
    if !build() {
        return;
    }
    let (style, rtl) = {
        let s = crate::app::app().store.lock().unwrap();
        let name = s.setting_str("UiTheme");
        (super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32, crate::i18n::is_arabic())
    };
    // Its volume follows in a moment if nobody asked for it before.
    crate::mixer::wake();
    TM.with(|c| {
        let mut g = c.borrow_mut();
        let t = g.as_mut().unwrap();
        OPENED.fetch_add(1, Relaxed);
        if t.open {
            t.watch.stop();
            let _ = t.win.hide();
        }
        let theme = t.win.global::<Theme>();
        theme.set_style(style);
        theme.set_rtl(rtl);
        (t.sound, t.at) = (sound, at);
        fill(u, t);
        let _ = t.win.show();
        t.open = true;
        let hwnd = hwnd_of(&t.win);
        MENU_HWND.store(hwnd, Relaxed);
        decorate(&t.win, hwnd);
        unsafe {
            let _ = SetForegroundWindow(HWND(hwnd as _));
        }
        let since = std::time::Instant::now();
        let mut keep = Keep::default();
        // What was pressed before it opened doesn't close it.
        pressed();
        t.watch.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(15), move || {
            let (click, escape) = pressed();
            let front = unsafe { GetForegroundWindow() }.0 as isize;
            match keep.next(front, hwnd, click && !pointer_in(hwnd), escape, since.elapsed().as_millis()) {
                Next::Stay => {}
                Next::Close => hide(),
                Next::Front => unsafe {
                    let _ = SetForegroundWindow(HWND(hwnd as _));
                },
            }
        });
    });
}

#[derive(Debug, PartialEq)]
enum Next {
    Stay,
    /// Ask for the focus again.
    Front,
    Close,
}

/// When an open menu closes: a click outside it, Escape, or the user going
/// to another window. Windows also moves the focus around by itself right
/// after a click by the clock (the hidden icons' panel closing, or no window
/// in front at all for a moment): that doesn't close it.
#[derive(Default)]
struct Keep {
    had_front: bool,
    lost: u32,
    asked: bool,
    /// The window in front when the menu never got there itself.
    other: Option<isize>,
}

impl Keep {
    fn next(&mut self, front: isize, menu: isize, click_outside: bool, escape: bool, ms: u128) -> Next {
        if click_outside || escape {
            return Next::Close;
        }
        if front == menu {
            (self.had_front, self.lost) = (true, 0);
            return Next::Stay;
        }
        if front == 0 {
            return Next::Stay;
        }
        self.lost += 1;
        if self.lost < 4 {
            return Next::Stay;
        }
        if ms < 700 {
            // Once: another program asking for it too would go on for ever.
            return if std::mem::replace(&mut self.asked, true) { Next::Stay } else { Next::Front };
        }
        if self.had_front {
            return Next::Close;
        }
        // It works without the focus as well, until the user goes elsewhere.
        if *self.other.get_or_insert(front) == front { Next::Stay } else { Next::Close }
    }
}

/// Whether a mouse button, and Escape, went down since the last time.
fn pressed() -> (bool, bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    thread_local!(static WAS: std::cell::Cell<[bool; 4]> = const { std::cell::Cell::new([false; 4]) });
    let now = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_ESCAPE].map(|k| unsafe { GetAsyncKeyState(k.0 as i32) } as u16);
    let was = WAS.replace(now.map(|v| v & 0x8000 != 0));
    // Down now and not before, or down and up again in between.
    let new = |i: usize| now[i] & 1 != 0 || (now[i] & 0x8000 != 0 && !was[i]);
    (new(0) || new(1) || new(2), new(3))
}

fn pointer_in(hwnd: isize) -> bool {
    let (mut p, mut r) = (POINT::default(), RECT::default());
    unsafe { GetCursorPos(&mut p).is_ok() && GetWindowRect(HWND(hwnd as _), &mut r).is_ok() && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom }
}

fn hide() {
    let mine = OPENED.load(Relaxed);
    let _ = slint::invoke_from_event_loop(move || {
        TM.with(|c| {
            if OPENED.load(Relaxed) == mine
                && let Ok(mut g) = c.try_borrow_mut()
                && let Some(t) = g.as_mut()
                && t.open
            {
                t.open = false;
                t.watch.stop();
                let _ = t.win.hide();
            }
        })
    });
}

/// About how wide a row is with nothing cut off.
fn width_of(i: &TrayItem) -> f32 {
    let n = |s: &SharedString, each: f32| if s.is_empty() { 0.0 } else { 11.0 + s.chars().count() as f32 * each };
    49.0 + n(&i.text, 6.1) + n(&i.sub, 5.2) + n(&i.keys, 5.0) + if matches!(i.check, 0 | 1) { 39.0 } else { 0.0 }
}

/// Next to the pointer, opening away from the screen's edge (the taskbar).
fn place(win: &TrayMenu, at: POINT, wide: f32, lh: f32, rtl: bool) {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let dpi = unsafe {
        let m = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(m, &mut mi);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(m, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut x, &mut y);
        x
    };
    let s = dpi as f32 / 96.0;
    let (w, h) = ((wide * s) as i32, (lh * s) as i32);
    let wa = mi.rcWork;
    let x = if rtl { at.x - w } else { at.x };
    let x = if x + w > wa.right { at.x - w } else if x < wa.left { at.x } else { x };
    let y = if at.y + h > wa.bottom { at.y - h } else { at.y };
    let x = x.clamp(wa.left + 4, (wa.right - w - 4).max(wa.left));
    let y = y.clamp(wa.top + 4, (wa.bottom - h - 4).max(wa.top));
    win.window().set_size(slint::LogicalSize::new(wide, lh));
    win.window().set_position(slint::PhysicalPosition::new(x, y));
}

fn hwnd_of(win: &TrayMenu) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match win.window().window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Sharp corners (its edge is drawn in the page), no taskbar button.
fn decorate(win: &TrayMenu, hwnd: isize) {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::platform::windows::WindowExtWindows;
    win.window().with_winit_window(|w| w.set_skip_taskbar(true));
    unsafe {
        use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute};
        let h = HWND(hwnd as _);
        // No fade in or out: it shows and goes at once.
        let off: u32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const _ as _, 4);
        let sharp = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &sharp as *const _ as _, 4);
    }
}

pub(super) fn run(id: &str) {
    match id {
        "open" => super::with(|u| u.show()),
        "big" => super::with(super::big::open),
        "snip" => crate::tools::run("Snip", ""),
        "ocr" => crate::tools::run("Ocr", ""),
        "pick" => crate::picker::open(),
        "clips" => crate::tools::run("Clips", ""),
        "mouse" => crate::tools::run("FindMouse", ""),
        "mic" => super::with(|u| u.toggle_mic()),
        "awake" => crate::tools::run("Awake", ""),
        "monitor" => super::statsbar::toggle(),
        "mixer" => crate::tools::run("Mixer", ""),
        "board" => crate::tools::run("Board", ""),
        "free" => crate::tools::run("FreeMem", ""),
        "rec" => crate::tools::run("Record", ""),
        "last" => crate::tools::run("SaveLast", ""),
        "recs" => super::with(super::recorder::open_list),
        "pause" => {
            engine().set_paused(!engine().is_paused());
            super::with(|u| u.push_status());
        }
        "mix-options" => super::mixer::options(),
        "win-sound" => crate::engine::macros::launch("ms-settings:sound", ""),
        "win-mixer" => crate::engine::macros::launch("ms-settings:apps-volume", ""),
        "win-play" => crate::engine::macros::launch("rundll32.exe", "shell32.dll,Control_RunDLL mmsys.cpl,,0"),
        "win-rec" => crate::engine::macros::launch("rundll32.exe", "shell32.dll,Control_RunDLL mmsys.cpl,,1"),
        "quit" => super::with(|u| u.quit()),
        id if id.starts_with("device:") => crate::mixer::set_main(&id[7..]),
        _ => {}
    }
}

/// A development picture of it (`--shot tray <png> ar|en [mixer]`), with
/// made-up devices; INPUTFORGE_CLICKS happen on it.
pub fn shot(out: String, sound: bool) {
    super::mixer::demo_on();
    slint::Timer::single_shot(std::time::Duration::from_millis(900), move || {
        super::with(move |u| {
            open(u, sound, POINT { x: 300, y: 300 });
            TM.with(|c| c.borrow().as_ref().unwrap().watch.stop());
        });
        let wait = super::clicks(900, |f| {
            if let Some(w) = TM.with(|c| c.borrow().as_ref().map(|t| t.win.clone_strong())) {
                f(w.window());
            }
        });
        slint::Timer::single_shot(std::time::Duration::from_millis(wait), move || picture(&out));
    });
}

fn picture(out: &str) {
    TM.with(|c| {
        let g = c.borrow();
        let t = g.as_ref().unwrap();
        t.watch.stop();
        if let Ok(img) = t.win.window().take_snapshot() {
            let png = crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes());
            let _ = std::fs::write(out, png);
        }
    });
    crate::end();
}

/// A development test (`--shot trayclicks <txt> en`): many right-clicks on
/// the icons, sent the way Windows sends them, with short and long gaps.
/// Tells how long each took to open the menu, and whether one was missed.
pub fn try_clicks(out: String) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, GWL_STYLE, GetWindowLongW, HWND_MESSAGE, PostMessageW, WM_RBUTTONUP, WS_VISIBLE};
    use windows::core::w;
    let icons: Vec<isize> = [0usize, 1, 12]
        .into_iter()
        .filter_map(|who| {
            let h = unsafe { CreateWindowExW(Default::default(), w!("STATIC"), w!(""), Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) }.ok()?;
            super::traytools::listen(h.0 as isize, who);
            Some(h.0 as isize)
        })
        .collect();
    crate::mixer::show(false);
    std::thread::spawn(move || {
        let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        // Not IsWindowVisible: on a desktop that isn't on the screen nothing is.
        let visible = || unsafe { GetWindowLongW(HWND(MENU_HWND.load(Relaxed) as _), GWL_STYLE) } as u32 & WS_VISIBLE.0 != 0;
        let click = |i: usize| unsafe {
            let _ = PostMessageW(Some(HWND(icons[i % icons.len()] as _)), 6002, WPARAM(0), LPARAM(WM_RBUTTONUP as isize));
        };
        wait(1500);
        let (mut took, mut missed, mut closed) = (Vec::new(), 0, 0);
        for i in 0..60usize {
            let (before, t) = (OPENED.load(Relaxed), std::time::Instant::now());
            click(i / 2);
            while (OPENED.load(Relaxed) == before || !visible()) && t.elapsed().as_millis() < 3000 {
                wait(1);
            }
            if OPENED.load(Relaxed) == before { missed += 1 } else { took.push(t.elapsed().as_secs_f64() * 1000.0) }
            wait([0, 5, 40, 130, 260, 30][i % 6]);
            closed += !visible() as i32;
        }
        // A burst with no waiting at all: the last one stays open.
        let before = OPENED.load(Relaxed);
        (0..20).for_each(click);
        wait(1500);
        let burst = OPENED.load(Relaxed) - before;
        let first = took.first().copied().unwrap_or(0.0);
        took.sort_by(f64::total_cmp);
        let text = format!(
            "60 clicks: missed {missed}, closed by itself {closed}; the first took {first:.0} ms, the middle one {:.0}, the slowest {:.0}\nburst of 20: opened {burst}, open after it {}\nstill open with nobody touching it: {}\n",
            took.get(took.len() / 2).copied().unwrap_or(0.0),
            took.last().copied().unwrap_or(0.0),
            visible(),
            { wait(1500); visible() }
        );
        let _ = std::fs::write(&out, text);
        crate::end();
    });
}

#[cfg(test)]
mod tests {
    use super::{Keep, Next};

    /// Runs one tick of 15 ms for each window in front (1 is the menu).
    fn run(fronts: &[(isize, usize)]) -> Vec<(u128, Next)> {
        let (mut k, mut ms, mut out) = (Keep::default(), 0, Vec::new());
        for &(front, ticks) in fronts {
            for _ in 0..ticks {
                ms += 15;
                match k.next(front, 1, false, false, ms) {
                    Next::Stay => {}
                    n => out.push((ms, n)),
                }
            }
        }
        out
    }

    #[test]
    fn stays_open_while_windows_moves_the_focus_by_itself() {
        // The panel of hidden icons closes just after the menu opens.
        assert_eq!(run(&[(1, 4), (0, 10), (1, 200)]), []);
        assert_eq!(run(&[(1, 4), (7, 2), (1, 200)]), []);
        assert_eq!(run(&[(1, 4), (7, 6), (1, 200)]), [(120, Next::Front)]);
    }

    #[test]
    fn stays_open_without_the_focus() {
        assert_eq!(run(&[(7, 400)]), [(60, Next::Front)]);
        // Until the user goes to another window.
        assert_eq!(run(&[(7, 100), (8, 1)]).last(), Some(&(1515, Next::Close)));
    }

    #[test]
    fn closes_when_the_user_leaves_it() {
        assert_eq!(run(&[(1, 100), (7, 4)]), [(1560, Next::Close)]);
        assert_eq!(Keep::default().next(1, 1, true, false, 30), Next::Close);
        assert_eq!(Keep::default().next(7, 1, false, true, 30), Next::Close);
    }
}
