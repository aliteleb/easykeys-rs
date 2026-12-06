//! The system monitor (ui/statsbar.slint): a bar of live readings above the
//! taskbar, which readings and where set on the Tools page, and the panel it
//! opens with the details and "free memory". The readings come from
//! src/monitor.rs.

use super::{StatItem, StatsBar, StatsPanel, Theme};
use crate::i18n::tr;
use crate::monitor::{self, Sample};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, SetForegroundWindow};

/// The readings, in the order they show (ids saved in "MonItems").
pub const IDS: [&str; 7] = ["cpu", "ram", "gpu", "down", "up", "disk", "battery"];
const DEFAULT_ITEMS: [&str; 5] = ["cpu", "ram", "gpu", "down", "up"];
pub const RATES: [u64; 3] = [500, 1000, 2000];
pub const AUTO: [i64; 4] = [0, 80, 85, 90];
/// The black backing's strength, percent (0: none).
pub const BACKING: [i64; 5] = [0, 25, 50, 75, 100];
const BAR_H: f32 = 22.0;
const PANEL_W: f32 = 380.0;
/// Automatic freeing waits this long after the last time.
const AUTO_GAP: Duration = Duration::from_secs(600);

#[derive(Clone, PartialEq, Debug)]
pub struct Cfg {
    pub on: bool,
    pub items: Vec<String>,
    /// 0 left, 1 center, 2 right, above the taskbar.
    pub place: i64,
    /// Where it was dragged to (physical pixels), if it was.
    pub pos: Option<(i32, i32)>,
    pub rate: u64,
    pub hide_full: bool,
    /// The bar can be dragged with the mouse.
    pub drag: bool,
    /// A black backing behind the text, percent.
    pub backing: i64,
    /// Frees memory by itself above this percent (0: never).
    pub auto: i64,
}

/// Taking a development picture: on whatever the settings say.
static SHOOTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn cfg() -> Cfg {
    let s = crate::app::app().store.lock().unwrap();
    let st = s.settings();
    let int = |k: &str, d: i64| st.get(k).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(d);
    let items = match st.get("MonItems").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|i| IDS.contains(&i.as_str())).collect(),
        None => DEFAULT_ITEMS.iter().map(|s| s.to_string()).collect(),
    };
    let pos = st.get("MonPos").and_then(Value::as_array).and_then(|a| Some((a.first()?.as_i64()? as i32, a.get(1)?.as_i64()? as i32)));
    Cfg {
        on: s.setting_bool("MonOn", false) || SHOOTING.load(std::sync::atomic::Ordering::Relaxed),
        items,
        place: int("MonPlace", 2).clamp(0, 2),
        pos,
        rate: RATES.iter().copied().find(|r| *r as i64 == int("MonRate", 1000)).unwrap_or(1000),
        hide_full: s.setting_bool("MonHideFull", true),
        drag: s.setting_bool("MonDrag", false),
        backing: BACKING.iter().copied().find(|b| *b == int("MonBacking", 0)).unwrap_or(0),
        auto: AUTO.iter().copied().find(|a| *a == int("MonAutoFree", 0)).unwrap_or(0),
    }
}

struct Sb {
    bar: StatsBar,
    panel: StatsPanel,
    cfg: Cfg,
    panel_open: bool,
    /// Hidden because a full-screen app is in front.
    covered: bool,
    watch: slint::Timer,
    drag: slint::Timer,
    freeing: bool,
    last_free: Option<Instant>,
    note: String,
}

thread_local! {
    static SB: RefCell<Option<Sb>> = const { RefCell::new(None) };
}

fn with_sb<R>(f: impl FnOnce(&mut Sb) -> R) -> Option<R> {
    SB.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// Shows, hides or redraws it to match the settings. Call after they change.
pub fn sync() {
    let c = cfg();
    if !c.on {
        with_sb(|s| {
            s.cfg = c.clone();
            let _ = s.bar.hide();
            let _ = s.panel.hide();
            s.panel_open = false;
            s.watch.stop();
        });
        monitor::run(false, c.rate, tick);
        return;
    }
    let exists = SB.with(|c| c.borrow().is_some());
    if !exists {
        let (Ok(bar), Ok(panel)) = super::without_taskbar(|| (StatsBar::new(), StatsPanel::new())) else { return };
        bar.on_open_panel(|| toggle_panel());
        bar.on_start_drag(start_drag);
        bar.on_free(|| free(false));
        panel.on_free(|| free(false));
        panel.on_dismiss(close_panel);
        panel.on_settings(|| {
            close_panel();
            super::with(|u| {
                u.show();
                u.st().set_tool_sel(10);
                u.go("tools", "");
            });
        });
        SB.with(|cell| {
            *cell.borrow_mut() = Some(Sb {
                bar,
                panel,
                cfg: c.clone(),
                panel_open: false,
                covered: false,
                watch: slint::Timer::default(),
                drag: slint::Timer::default(),
                freeing: false,
                last_free: None,
                note: String::new(),
            })
        });
    }
    with_sb(|s| {
        s.cfg = c.clone();
        theme(&s.bar.global::<Theme>());
        theme(&s.panel.global::<Theme>());
        s.panel.set_free_note(note(s).into());
        s.bar.set_backing(c.backing as f32 / 100.0);
        if !s.covered {
            let _ = s.bar.show();
            decorate(s.bar.window(), false);
            // A new side takes effect at once, not with the next new reading.
            let shown: Vec<String> = s.bar.get_items().iter().map(|i| i.id.to_string()).collect();
            if !shown.is_empty() {
                place_bar(s, &shown);
            }
        }
    });
    monitor::run(true, c.rate, tick);
    update();
}

fn theme(t: &Theme) {
    let style = {
        let s = crate::app::app().store.lock().unwrap();
        let name = s.setting_str("UiTheme");
        super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32
    };
    t.set_style(style);
    t.set_rtl(crate::i18n::is_arabic());
}

fn note(s: &Sb) -> String {
    if !s.note.is_empty() {
        return s.note.clone();
    }
    if s.cfg.auto > 0 {
        crate::trf!("Frees memory by itself above {}%", s.cfg.auto)
    } else {
        tr("Takes back memory that open programs aren't using")
    }
}

/// A new reading (from the monitor thread).
fn tick(_: Sample) {
    let _ = slint::invoke_from_event_loop(update);
}

/// The path of a graph `w`×`h` for values 0–1, newest on the right:
/// (the line, the area under it).
fn graph(vals: &[f32], w: f32, h: f32) -> (String, String) {
    if vals.len() < 2 {
        return (String::new(), String::new());
    }
    let step = w / (monitor::HISTORY - 1) as f32;
    let n = vals.len();
    let pts: Vec<(f32, f32)> = vals.iter().enumerate().map(|(i, v)| (w - (n - 1 - i) as f32 * step, h - 1.5 - v.clamp(0.0, 1.0) * (h - 4.0))).collect();
    let mut line = format!("M{:.1},{:.1}", pts[0].0, pts[0].1);
    for (x, y) in &pts[1..] {
        line.push_str(&format!(" L{x:.1},{y:.1}"));
    }
    let area = format!("{line} L{w:.1},{h:.1} L{:.1},{h:.1} Z", pts[0].0);
    (line, area)
}

fn level(pct: f32) -> i32 {
    if pct >= 90.0 {
        2
    } else if pct >= 75.0 {
        1
    } else {
        0
    }
}

/// One reading, drawn `w`×`h`.
fn item(id: &str, hist: &[Sample], w: f32, h: f32) -> Option<StatItem> {
    let s = hist.last()?;
    let pct = |v: f32| format!("{v:.0}%");
    let (icon, label, value, sub, tint, lvl, vals): (SharedString, String, String, String, Color, i32, Vec<f32>);
    let ic = |f: fn(&super::Icons) -> SharedString| SB.with(|c| c.borrow().as_ref().map(|s| f(&s.bar.global::<super::Icons>())).unwrap_or_default());
    match id {
        "cpu" => {
            icon = ic(|i| i.get_chip());
            label = tr("CPU");
            value = pct(s.cpu);
            sub = crate::trf!("Highest {}", pct(hist.iter().map(|x| x.cpu).fold(0.0, f32::max)));
            tint = Color::from_rgb_u8(0x00, 0xb4, 0xff);
            lvl = level(s.cpu);
            vals = hist.iter().map(|x| x.cpu / 100.0).collect();
        }
        "ram" => {
            icon = ic(|i| i.get_ram());
            label = tr("Memory");
            value = pct(s.ram());
            sub = crate::trf!("{} of {}", monitor::size(s.ram_used as f64), monitor::size(s.ram_total as f64));
            tint = Color::from_rgb_u8(0xb8, 0xa6, 0xff);
            lvl = level(s.ram());
            vals = hist.iter().map(|x| x.ram() / 100.0).collect();
        }
        "gpu" => {
            if s.gpu < 0.0 {
                return None;
            }
            icon = ic(|i| i.get_gpu());
            label = tr("Graphics");
            value = pct(s.gpu);
            sub = if s.vram > 0 { crate::trf!("{} video memory", monitor::size(s.vram as f64)) } else { tr("Graphics card") };
            tint = Color::from_rgb_u8(0x5f, 0xf0, 0xe0);
            lvl = level(s.gpu);
            vals = hist.iter().map(|x| x.gpu.max(0.0) / 100.0).collect();
        }
        "down" | "up" => {
            let down = id == "down";
            let get = |x: &Sample| if down { x.down } else { x.up };
            // Scaled to the busiest moment of the last minute (at least 128 KB/s).
            let top = hist.iter().map(get).fold(128.0 * 1024.0, f64::max);
            icon = ic(if down { |i: &super::Icons| i.get_arrow_down() } else { |i: &super::Icons| i.get_arrow_up() });
            label = if down { tr("Download") } else { tr("Upload") };
            value = monitor::rate(get(s));
            sub = crate::trf!("Highest {}", monitor::rate(hist.iter().map(get).fold(0.0, f64::max)));
            tint = if down { Color::from_rgb_u8(0x3f, 0xd2, 0x7a) } else { Color::from_rgb_u8(0xff, 0x9a, 0x2e) };
            lvl = 0;
            vals = hist.iter().map(|x| (get(x) / top) as f32).collect();
        }
        "disk" => {
            icon = ic(|i| i.get_disk());
            label = tr("Disk");
            value = pct(s.disk);
            sub = crate::trf!("Read {} · Write {}", monitor::rate(s.disk_read), monitor::rate(s.disk_write));
            tint = Color::from_rgb_u8(0xf6, 0xb9, 0x3b);
            lvl = level(s.disk);
            vals = hist.iter().map(|x| x.disk / 100.0).collect();
        }
        "battery" => {
            if s.battery < 0 {
                return None;
            }
            icon = ic(|i| i.get_battery());
            label = tr("Battery");
            value = format!("{}%", s.battery);
            sub = if s.charging { tr("Charging") } else { tr("On battery") };
            tint = if s.battery <= 15 && !s.charging { Color::from_rgb_u8(0xff, 0x5a, 0x6a) } else { Color::from_rgb_u8(0x3f, 0xd2, 0x7a) };
            lvl = if s.battery <= 15 && !s.charging { 2 } else if s.battery <= 30 && !s.charging { 1 } else { 0 };
            vals = hist.iter().map(|x| x.battery.max(0) as f32 / 100.0).collect();
        }
        _ => return None,
    }
    let (line, area) = graph(&vals, w, h);
    Some(StatItem {
        id: id.into(),
        icon,
        label: label.into(),
        value: value.into(),
        sub: sub.into(),
        tint,
        level: lvl,
        line: line.into(),
        area: area.into(),
    })
}

/// New readings: the bar, the panel if open, full-screen apps, automatic freeing.
fn update() {
    let hist = monitor::history();
    if hist.is_empty() {
        return;
    }
    let Some(c) = with_sb(|s| s.cfg.clone()) else { return };
    if !c.on {
        return;
    }
    let bar: Vec<StatItem> = c.items.iter().filter_map(|id| item(id, &hist, 0.0, 0.0)).collect();
    let panel_open = with_sb(|s| s.panel_open).unwrap_or(false);
    let panel: Vec<StatItem> = if panel_open { IDS.iter().filter_map(|id| item(id, &hist, 171.0, 52.0)).collect() } else { Vec::new() };
    let full = c.hide_full && full_screen_in_front();
    let shown: Vec<String> = bar.iter().map(|i| i.id.to_string()).collect();
    let n = bar.len();
    with_sb(|s| {
        let size_changed = s.bar.get_items().row_count() != n;
        s.bar.set_items(ModelRc::new(VecModel::from(bar)));
        if panel_open {
            s.panel.set_items(ModelRc::new(VecModel::from(panel)));
        }
        let mut back = false;
        if full != s.covered {
            s.covered = full;
            if full {
                let _ = s.bar.hide();
            } else {
                let _ = s.bar.show();
                decorate(s.bar.window(), false);
                back = true;
            }
        }
        // Shown again after a full-screen app: put it back in its place too.
        if (size_changed || back || !s.bar.window().is_visible()) && !s.covered {
            place_bar(s, &shown);
        }
    });
    // Freeing by itself, at most every ten minutes.
    let s = hist.last().copied().unwrap_or_default();
    if c.auto > 0 && s.ram() >= c.auto as f32 && with_sb(|s| !s.freeing && s.last_free.is_none_or(|t| t.elapsed() > AUTO_GAP)).unwrap_or(false) {
        free(true);
    }
}

use slint::Model;

/// Its size for these readings (ui/statsbar.slint: Reading, the free button).
fn bar_size(ids: &[String]) -> (f32, f32) {
    let readings: f32 = ids.iter().map(|id| if id == "down" || id == "up" { 91.0 } else { 63.0 }).sum();
    (readings + ids.len() as f32 * 4.0 + 4.0, BAR_H)
}

fn monitor_of(at: POINT) -> (RECT, f32) {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let m = MonitorFromPoint(at, if at.x == i32::MIN { MONITOR_DEFAULTTOPRIMARY } else { MONITOR_DEFAULTTONEAREST });
        let _ = GetMonitorInfoW(m, &mut mi);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(m, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (mi.rcWork, x as f32 / 96.0)
    }
}

/// Above the taskbar on the main screen (left, middle or right), or where it was dragged.
fn place_bar(s: &Sb, ids: &[String]) {
    let (lw, lh) = bar_size(ids);
    s.bar.window().set_size(slint::LogicalSize::new(lw, lh));
    let probe = s.cfg.pos.map(|(x, y)| POINT { x, y }).unwrap_or(POINT { x: i32::MIN, y: 0 });
    let (wa, scale) = monitor_of(probe);
    let (w, h) = ((lw * scale) as i32, (lh * scale) as i32);
    let (x, y) = match s.cfg.pos {
        Some((x, y)) => (x.clamp(wa.left, (wa.right - w).max(wa.left)), y.clamp(wa.top, (wa.bottom - h).max(wa.top))),
        None => {
            let x = match s.cfg.place {
                // Right against the screen's edge.
                0 => wa.left,
                1 => (wa.left + wa.right - w) / 2,
                _ => wa.right - w,
            };
            // Right on the taskbar's edge, like its own text.
            (x, wa.bottom - h)
        }
    };
    s.bar.window().set_position(slint::PhysicalPosition::new(x, y));
}

fn hwnd_of(w: &slint::Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// No taskbar button, rounded, a thin edge; the bar never takes the focus.
fn decorate(win: &slint::Window, focusable: bool) {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::platform::windows::WindowExtWindows;
    // The style alone doesn't take back a button the taskbar already shows.
    win.with_winit_window(|w| w.set_skip_taskbar(true));
    let hwnd = hwnd_of(win);
    if hwnd == 0 {
        return;
    }
    let look = crate::overlay::look();
    unsafe {
        use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute};
        use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW};
        let h = HWND(hwnd as _);
        let mut ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        ex = (ex | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
        if !focusable {
            ex |= WS_EX_NOACTIVATE.0;
        }
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
        let off: u32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const _ as _, 4);
        // The panel: rounded with a thin edge. The bar: just its text, no frame at all.
        let round: u32 = if focusable { 2 } else { 1 };
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let edge: u32 = if focusable { (look.line.2 as u32 + 0x18) << 16 | (look.line.1 as u32 + 0x18) << 8 | (look.line.0 as u32 + 0x18) } else { 0xFFFF_FFFE };
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &edge as *const _ as _, 4);
    }
}

/// A game or video filling the screen it's on (not the desktop).
fn full_screen_in_front() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let mut class = [0u16; 64];
        let n = windows::Win32::UI::WindowsAndMessaging::GetClassNameW(fg, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str()) {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi);
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// Dragged with the mouse: Windows moves it; where it ends up is kept.
fn start_drag() {
    with_sb(|s| {
        if !s.cfg.drag {
            return;
        }
        use slint::winit_030::WinitWindowAccessor;
        s.bar.window().with_winit_window(|w| {
            let _ = w.drag_window();
        });
        let start = s.bar.window().position();
        s.drag.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            let down = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x01) } < 0;
            if down {
                return;
            }
            with_sb(|s| {
                s.drag.stop();
                let p = s.bar.window().position();
                if p != start {
                    s.cfg.pos = Some((p.x, p.y));
                    super::with(move |u| super::settings::set(u, "MonPos".into(), json!([p.x, p.y])));
                }
            });
        });
    });
}

fn toggle_panel() {
    if with_sb(|s| s.panel_open).unwrap_or(false) {
        close_panel();
        return;
    }
    with_sb(|s| s.panel_open = true);
    update();
    with_sb(|s| {
        let n = s.panel.get_items().row_count();
        let rows = n.div_ceil(2) as f32;
        let lh = 28.0 + 30.0 + 10.0 + rows * 122.0 + 48.0;
        s.panel.set_free_note(note(s).into());
        s.panel.set_freeing(s.freeing);
        // Next to the bar, on the side with room.
        let bp = s.bar.window().position();
        let bs = s.bar.window().size();
        let (wa, scale) = monitor_of(POINT { x: bp.x, y: bp.y });
        let (w, h) = ((PANEL_W * scale) as i32, (lh * scale) as i32);
        let gap = (8.0 * scale) as i32;
        let right_side = bp.x + bs.width as i32 / 2 > (wa.left + wa.right) / 2;
        let x = if right_side { bp.x + bs.width as i32 - w } else { bp.x };
        let y = if bp.y - h - gap >= wa.top { bp.y - h - gap } else { bp.y + bs.height as i32 + gap };
        let x = x.clamp(wa.left + 4, (wa.right - w - 4).max(wa.left));
        let y = y.clamp(wa.top + 4, (wa.bottom - h - 4).max(wa.top));
        s.panel.window().set_size(slint::LogicalSize::new(PANEL_W, lh));
        s.panel.window().set_position(slint::PhysicalPosition::new(x, y));
        let _ = s.panel.show();
        decorate(s.panel.window(), true);
        let hwnd = hwnd_of(s.panel.window());
        unsafe {
            let _ = SetForegroundWindow(HWND(hwnd as _));
        }
        // Closes when something else is clicked (once it had the focus).
        let seen = std::cell::Cell::new(false);
        let since = Instant::now();
        let bar = hwnd_of(s.bar.window());
        s.watch.start(slint::TimerMode::Repeated, Duration::from_millis(150), move || {
            let front = unsafe { GetForegroundWindow() }.0 as isize;
            if front == hwnd {
                seen.set(true);
            } else if front != bar && (seen.get() || since.elapsed() > Duration::from_millis(1500)) {
                close_panel();
            }
        });
    });
}

fn close_panel() {
    let _ = slint::invoke_from_event_loop(|| {
        with_sb(|s| {
            if s.panel_open {
                s.panel_open = false;
                s.watch.stop();
                let _ = s.panel.hide();
            }
        });
    });
}

/// Frees memory (the panel's button, its shortcut, or by itself).
pub fn free(auto: bool) {
    let _ = slint::invoke_from_event_loop(move || {
        let started = with_sb(|s| {
            if s.freeing {
                return false;
            }
            s.freeing = true;
            s.last_free = Some(Instant::now());
            s.panel.set_freeing(true);
            s.bar.set_freeing(true);
            true
        });
        // The monitor isn't on: free anyway (its shortcut), just without the panel.
        if started == Some(false) {
            return;
        }
        std::thread::spawn(move || {
            let f = monitor::free_memory();
            let _ = slint::invoke_from_event_loop(move || {
                let text = crate::trf!("{} freed from {} programs", monitor::size(f.bytes as f64), f.programs);
                with_sb(|s| {
                    s.freeing = false;
                    s.note = text.clone();
                    s.panel.set_freeing(false);
                    s.bar.set_freeing(false);
                    s.panel.set_free_note(text.clone().into());
                });
                let title = if auto { tr("Memory freed by itself") } else { tr("Memory freed") };
                crate::overlay::notice(crate::overlay::Notice { title, text, color: None, warn: false });
            });
        });
    });
}

/// The bar on or off (its shortcut, the tray menu).
pub fn toggle() {
    let _ = slint::invoke_from_event_loop(|| {
        let on = !cfg().on;
        super::with(move |u| super::settings::set(u, "MonOn".into(), json!(on)));
    });
}

/// A development picture of the bar and the panel (`--shot monitor <png> [ar]`).
pub fn shot(out: String) {
    SHOOTING.store(true, std::sync::atomic::Ordering::Relaxed);
    sync();
    slint::Timer::single_shot(Duration::from_millis(9000), move || {
        toggle_panel();
        slint::Timer::single_shot(Duration::from_millis(1200), move || {
            with_sb(|s| {
                s.watch.stop();
                let bar = s.bar.window().take_snapshot();
                let panel = s.panel.window().take_snapshot();
                if let (Ok(b), Ok(p)) = (bar, panel) {
                    // The panel with the bar under it.
                    let w = b.width().max(p.width());
                    let h = b.height() + p.height() + 10;
                    let mut px = vec![0u8; (w * h * 4) as usize];
                    let mut put = |img: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, oy: u32| {
                        for y in 0..img.height() {
                            for x in 0..img.width() {
                                let i = ((y * img.width() + x) * 4) as usize;
                                let o = (((y + oy) * w + x) * 4) as usize;
                                px[o..o + 4].copy_from_slice(&img.as_bytes()[i..i + 4]);
                            }
                        }
                    };
                    put(&p, 0);
                    put(&b, p.height() + 10);
                    let _ = std::fs::write(&out, crate::sysinfo::encode_png(w, h, &px));
                }
            });
            std::process::exit(0);
        });
    });
}
