//! The taskbar icon's right-click menu (ui/traymenu.slint): the app's own
//! look and language instead of the plain Windows menu, with the tools that
//! are handy from anywhere (screenshot, color picker…) and their shortcuts.

use super::{Icons, Theme, TrayItem, TrayMenu};
use crate::engine::engine;
use crate::i18n::tr;
use slint::{ComponentHandle, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, SetForegroundWindow};

struct Tm {
    win: TrayMenu,
    open: bool,
    watch: slint::Timer,
}

thread_local! {
    static TM: RefCell<Option<Tm>> = const { RefCell::new(None) };
}

static MENU_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

const ROW: f32 = 36.0;
const SEP: f32 = 9.0;
const HEAD: f32 = 48.0;
const PAD: f32 = 12.0;
const WIDTH: f32 = 280.0;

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

fn items(u: &super::Ui, win: &TrayMenu) -> Vec<TrayItem> {
    let ic = win.global::<Icons>();
    let it = |id: &str, text: String, icon: SharedString, keys: String, check: i32, sep: bool| TrayItem {
        id: id.into(),
        text: text.into(),
        icon,
        keys: keys.into(),
        check,
        sep,
        danger: false,
    };
    let paused = engine().is_paused();
    let rec = crate::recorder::state();
    let screen = crate::recorder::cfg().screen;
    let mut v = vec![
        it("open", tr("Open InputForge"), ic.get_home(), String::new(), -1, false),
        it("big", tr("Big Picture"), ic.get_joystick(), String::new(), -1, false),
        it("snip", tr("Screenshot"), ic.get_screenshot(), keys_for(u, "Screenshot"), -1, true),
        it("ocr", tr("Copy text from screen"), ic.get_ocr(), keys_for(u, "Copy Text From Screen"), -1, false),
        it("pick", tr("Pick color"), ic.get_eyedropper(), keys_for(u, "Pick Color"), -1, false),
        it("clips", tr("Clipboard history"), ic.get_clipboard(), keys_for(u, "Clipboard History"), -1, false),
        it("mouse", tr("Find my mouse"), ic.get_cursor(), keys_for(u, "Find My Mouse"), -1, false),
        it("mic", tr("Mute mic"), ic.get_mic_off(), keys_for(u, "Mute Mic"), u.mic.unwrap_or(false) as i32, true),
        it("awake", tr("Keep awake"), ic.get_light(), keys_for(u, "Keep Awake"), crate::tools::awake() as i32, false),
        it("monitor", tr("System monitor"), ic.get_pulse(), keys_for(u, "System Monitor"), super::statsbar::cfg().on as i32, false),
        it("rec", if screen { tr("Record the screen") } else { tr("Record the sound") }, if screen { ic.get_monitor() } else { ic.get_wave() }, keys_for(u, "Start or Stop Recording"), rec.recording as i32, false),
        it("pause", tr("Pause"), ic.get_pause(), "Insert".into(), paused as i32, false),
    ];
    // Only while the last minutes are kept.
    if rec.keeping && let Some(i) = v.iter().position(|x| x.id == "rec") {
        v.insert(i + 1, it("last", tr("Save the last minutes"), ic.get_history(), keys_for(u, "Save Last Minutes"), -1, false));
    }
    if let Some(i) = v.iter().position(|x| x.id == "pause") {
        v.insert(i, it("recs", tr("My recordings"), ic.get_list(), String::new(), -1, false));
    }
    let mut quit = it("quit", tr("Exit"), ic.get_close(), String::new(), -1, true);
    quit.danger = true;
    v.push(quit);
    v
}

/// Opens it by the pointer (the icon was right-clicked). Open already: closes it.
pub fn open(u: &super::Ui) {
    let exists = TM.with(|c| c.borrow().is_some());
    if !exists {
        let Ok(win) = super::without_taskbar(TrayMenu::new) else { return };
        win.on_pick(|id| {
            let id = id.to_string();
            // Gone at once (no fade), so a screenshot doesn't catch it.
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
                let h = HWND(MENU_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
                let _ = ShowWindow(h, SW_HIDE);
            }
            hide();
            // The screen redraws without it (one frame) before the tool looks.
            unsafe {
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
            run(&id);
        });
        win.on_dismiss(hide);
        TM.with(|c| *c.borrow_mut() = Some(Tm { win, open: false, watch: slint::Timer::default() }));
    }
    let (style, rtl) = {
        let s = crate::app::app().store.lock().unwrap();
        let name = s.setting_str("UiTheme");
        (super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32, crate::i18n::is_arabic())
    };
    let mut at = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut at);
    }
    let shown_items = TM.with(|c| {
        let g = c.borrow();
        let t = g.as_ref().unwrap();
        items(u, &t.win)
    });
    let paused = engine().is_paused();
    TM.with(|c| {
        let mut g = c.borrow_mut();
        let t = g.as_mut().unwrap();
        if t.open {
            drop(g);
            hide();
            return;
        }
        let theme = t.win.global::<Theme>();
        theme.set_style(style);
        theme.set_rtl(rtl);
        let lh = PAD + HEAD + shown_items.iter().map(|i| ROW + if i.sep { SEP } else { 0.0 }).sum::<f32>();
        t.win.set_items(Rc::new(VecModel::from(shown_items)).into());
        t.win.set_paused(paused);
        t.win.set_status(if paused { tr("Paused").into() } else { tr("Running now").into() });
        place(&t.win, at, lh, rtl);
        let _ = t.win.show();
        t.open = true;
        let hwnd = hwnd_of(&t.win);
        MENU_HWND.store(hwnd, std::sync::atomic::Ordering::Relaxed);
        decorate(&t.win, hwnd);
        unsafe {
            let _ = SetForegroundWindow(HWND(hwnd as _));
        }
        // A click anywhere else closes it (once it has had the focus).
        let seen = std::cell::Cell::new(false);
        let since = std::time::Instant::now();
        t.watch.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(120), move || {
            let front = unsafe { GetForegroundWindow() }.0 as isize;
            if front == hwnd {
                seen.set(true);
            } else if seen.get() || since.elapsed().as_millis() > 1500 {
                hide();
            }
        });
    });
}

fn hide() {
    let _ = slint::invoke_from_event_loop(|| {
        TM.with(|c| {
            if let Ok(mut g) = c.try_borrow_mut()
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

/// Next to the pointer, opening away from the screen's edge (the taskbar).
fn place(win: &TrayMenu, at: POINT, lh: f32, rtl: bool) {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let dpi = unsafe {
        let m = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(m, &mut mi);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(m, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut x, &mut y);
        x
    };
    let s = dpi as f32 / 96.0;
    let (w, h) = ((WIDTH * s) as i32, (lh * s) as i32);
    let wa = mi.rcWork;
    let x = if rtl { at.x - w } else { at.x };
    let x = if x + w > wa.right { at.x - w } else if x < wa.left { at.x } else { x };
    let y = if at.y + h > wa.bottom { at.y - h } else { at.y };
    let x = x.clamp(wa.left + 4, (wa.right - w - 4).max(wa.left));
    let y = y.clamp(wa.top + 4, (wa.bottom - h - 4).max(wa.top));
    win.window().set_size(slint::LogicalSize::new(WIDTH, lh));
    win.window().set_position(slint::PhysicalPosition::new(x, y));
}

fn hwnd_of(win: &TrayMenu) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match win.window().window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Rounded corners and a thin edge, no taskbar button.
fn decorate(win: &TrayMenu, hwnd: isize) {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::platform::windows::WindowExtWindows;
    win.window().with_winit_window(|w| w.set_skip_taskbar(true));
    let look = crate::overlay::look();
    unsafe {
        use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute};
        let h = HWND(hwnd as _);
        // No fade in or out: it shows and goes at once.
        let off: u32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const _ as _, 4);
        let round: u32 = 2;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let edge: u32 = (look.line.2 as u32 + 0x18) << 16 | (look.line.1 as u32 + 0x18) << 8 | (look.line.0 as u32 + 0x18);
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &edge as *const _ as _, 4);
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
        "free" => crate::tools::run("FreeMem", ""),
        "rec" => crate::tools::run("Record", ""),
        "last" => crate::tools::run("SaveLast", ""),
        "recs" => super::with(super::recorder::open_list),
        "pause" => {
            engine().set_paused(!engine().is_paused());
            super::with(|u| u.push_status());
        }
        "quit" => super::with(|u| u.quit()),
        _ => {}
    }
}

/// A development picture of it (`--shot tray <png> ar|en`).
pub fn shot(out: String) {
    super::with(|u| open(u));
    slint::Timer::single_shot(std::time::Duration::from_millis(900), move || {
        TM.with(|c| {
            let g = c.borrow();
            let t = g.as_ref().unwrap();
            t.watch.stop();
            if let Ok(img) = t.win.window().take_snapshot() {
                let png = crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes());
                let _ = std::fs::write(&out, png);
            }
        });
        crate::end();
    });
}
