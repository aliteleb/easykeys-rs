//! The clipboard history window (ui/clips.slint): opens where you type, lists
//! what was copied with a preview of the one picked, and pastes it back into
//! the app that was in front.
//!
//! - Search (notes and app names too), by kind, and by tab: all, pinned, or a group.
//! - Pick several (Ctrl / Shift) to paste them together, one per line.
//! - Paste as plain text, or changed: upper / lower / title case, trimmed, one line.
//! - Edit a clip's text, give it a note, pin it, put it in a group.
//! - The window remembers its size; any click in another app closes it.

use super::{ClipRow, ClipTab, ClipsWindow, Theme};
use crate::clips::{Clip, Kind};
use crate::i18n::tr;
use slint::platform::Key;
use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY};
use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, SetForegroundWindow};

/// Tabs: every clip, the pinned ones, or a group (its id).
const ALL: i64 = -1;
const PINNED: i64 = -2;
/// Thumbnails in the list, in pixels.
const THUMB: u32 = 84;
/// Rows put in the list at a time; more come as it scrolls.
const PAGE: usize = 40;
/// A preview shows this much text at most.
const PREVIEW_CHARS: usize = 20_000;

enum Naming {
    None,
    New(Vec<u64>),
    Rename(u64),
}

struct Cw {
    win: ClipsWindow,
    hwnd: isize,
    /// The window to paste into.
    target: isize,
    open: bool,
    all: Vec<Clip>,
    /// What the list shows: indexes into `all`.
    shown: Vec<usize>,
    /// How many of them are in the list so far.
    limit: usize,
    /// Moved by hand: it opens there again (not at the text cursor).
    placed: bool,
    cur: usize,
    sel: HashSet<u64>,
    anchor: usize,
    tab: i64,
    kind: i32,
    /// Newest added first, instead of last used first.
    by_added: bool,
    /// Since it opened: it came to the front, and how often it was asked to.
    front_seen: bool,
    front_tries: u8,
    query: String,
    preview: bool,
    thumbs: HashMap<u64, SharedPixelBuffer<Rgba8Pixel>>,
    loading: bool,
    big: Option<(u64, Image)>,
    model: Rc<VecModel<ClipRow>>,
    watch: slint::Timer,
    edit_id: u64,
    naming: Naming,
}

thread_local! {
    static CW: RefCell<Option<Cw>> = const { RefCell::new(None) };
    /// Taking a development picture: no focus or taskbar changes.
    static SHOOTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the window's state; if it's busy (a callback came back in), a moment later.
fn with(f: impl FnOnce(&mut Cw) + 'static) {
    let f = RefCell::new(Some(f));
    let done = CW.with(|cell| match cell.try_borrow_mut() {
        Ok(mut g) => {
            if let (Some(c), Some(f)) = (g.as_mut(), f.borrow_mut().take()) {
                f(c);
            }
            true
        }
        Err(_) => false,
    });
    if !done && let Some(f) = f.into_inner() {
        slint::Timer::single_shot(std::time::Duration::from_millis(1), move || with(f));
    }
}

// ---------------------------------------------------------------- opening

/// Opens the window where the user types (from any thread). Open already: closes it.
pub fn open() {
    let target = unsafe { GetForegroundWindow() };
    let at = unsafe { anchor(target) };
    let target = target.0 as isize;
    let _ = slint::invoke_from_event_loop(move || show(target, at));
}

/// Something new was copied: an open window shows it.
pub fn changed() {
    let _ = slint::invoke_from_event_loop(|| {
        with(|c| {
            if c.open {
                c.reload();
            }
        })
    });
}

/// Under the text cursor of the app in front, else at the mouse pointer.
unsafe fn anchor(target: HWND) -> POINT {
    unsafe {
        let tid = GetWindowThreadProcessId(target, None);
        let mut gi = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(tid, &mut gi).is_ok() && !gi.hwndCaret.is_invalid() {
            let mut p = POINT { x: gi.rcCaret.left, y: gi.rcCaret.bottom };
            let _ = ClientToScreen(gi.hwndCaret, &mut p);
            if p.x != 0 || p.y != 0 {
                return POINT { x: p.x, y: p.y + 6 };
            }
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        p
    }
}

/// Puts the window in front, taking the focus from the app that has it.
fn bring_front(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        // A key press of our own first: Windows only lets the app that had the
        // last input take the focus.
        let nothing = [
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), ..Default::default() } } },
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: KEYEVENTF_KEYUP, ..Default::default() } } },
        ];
        SendInput(&nothing, size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(HWND(hwnd as _));
    }
}

fn hwnd_of(win: &ClipsWindow) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match win.window().window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// "width,height[,x,y]": its size (logical), and where it was put (screen
/// pixels) once moved by hand.
fn saved_place() -> ((f32, f32), Option<POINT>) {
    let v = crate::app::app().store.lock().unwrap().setting_str("ClipWindow");
    let n: Vec<f32> = v.split(',').filter_map(|s| s.trim().parse::<f32>().ok()).collect();
    let size = match n.get(0..2) {
        Some([w, h]) if *w >= 460.0 && *h >= 360.0 => (*w, *h),
        _ => (780.0, 540.0),
    };
    let at = match n.get(2..4) {
        Some([x, y]) => Some(POINT { x: *x as i32, y: *y as i32 }),
        _ => None,
    };
    (size, at)
}

fn show(target: isize, at: POINT) {
    let exists = CW.with(|c| c.borrow().is_some());
    if !exists {
        let Ok(win) = super::without_taskbar(ClipsWindow::new) else { return };
        wire(&win);
        let model = Rc::new(VecModel::default());
        win.set_rows(model.clone().into());
        let cw = Cw {
            win,
            hwnd: 0,
            target: 0,
            open: false,
            all: Vec::new(),
            shown: Vec::new(),
            limit: PAGE,
            placed: false,
            cur: 0,
            sel: HashSet::new(),
            anchor: 0,
            tab: ALL,
            kind: 0,
            by_added: false,
            front_seen: false,
            front_tries: 0,
            query: String::new(),
            preview: crate::app::app().store.lock().unwrap().setting_bool("ClipPreview", true),
            thumbs: HashMap::new(),
            loading: false,
            big: None,
            model,
            watch: slint::Timer::default(),
            edit_id: 0,
            naming: Naming::None,
        };
        CW.with(|c| *c.borrow_mut() = Some(cw));
    }
    with(move |c| {
        if c.open {
            // The shortcut again: closes it.
            c.hide();
            return;
        }
        c.target = target;
        c.begin(at);
    });
}

impl Cw {
    fn begin(&mut self, at: POINT) {
        // The app's look and language.
        let (style, rtl) = {
            let s = crate::app::app().store.lock().unwrap();
            let name = s.setting_str("UiTheme");
            (super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32, crate::i18n::is_arabic())
        };
        let theme = self.win.global::<Theme>();
        theme.set_style(style);
        theme.set_rtl(rtl);
        self.query.clear();
        self.tab = ALL;
        self.kind = 0;
        self.by_added = crate::app::app().store.lock().unwrap().setting_str("ClipSort") == "Added";
        self.win.set_sort(self.by_added as i32);
        self.sel.clear();
        self.cur = 0;
        self.anchor = 0;
        self.win.set_query(SharedString::new());
        self.win.set_editing(false);
        self.win.set_naming(false);
        self.win.set_preview_on(self.preview);
        self.all = crate::clips::list(self.by_added);
        self.filter();
        // The rows from last time go: what's copied since sits on top now.
        self.render();
        self.pick(0, false, false);
        self.load_thumbs();

        // Where: where it was put by hand, else under the text cursor; kept on a screen.
        let ((lw, lh), placed) = saved_place();
        let on_screen = placed.filter(|p| unsafe { !windows::Win32::Graphics::Gdi::MonitorFromPoint(POINT { x: p.x + 40, y: p.y + 20 }, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONULL).is_invalid() });
        let at = on_screen.unwrap_or(at);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let dpi = unsafe {
            let m = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(m, &mut mi);
            let (mut x, mut y) = (96u32, 96u32);
            let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(m, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut x, &mut y);
            x
        };
        let s = dpi as f32 / 96.0;
        let (w, h) = ((lw * s) as i32, (lh * s) as i32);
        let wa = mi.rcWork;
        let (x, y) = if on_screen.is_some() {
            (at.x.clamp(wa.left, (wa.right - w).max(wa.left)), at.y.clamp(wa.top, (wa.bottom - h).max(wa.top)))
        } else {
            (at.x.clamp(wa.left + 8, (wa.right - w - 8).max(wa.left)), if at.y + h + 8 <= wa.bottom { at.y } else { (at.y - h - 40).max(wa.top + 8) })
        };
        self.placed = on_screen.is_some();
        self.win.window().set_size(slint::LogicalSize::new(lw, lh));
        self.win.window().set_position(slint::PhysicalPosition::new(x, y));
        let _ = self.win.show();
        self.open = true;
        self.hwnd = hwnd_of(&self.win);
        if SHOOTING.with(|s| s.get()) {
            return;
        }
        if self.hwnd != 0 {
            self.decorate();
        }
        bring_front(self.hwnd);
        self.win.invoke_focus_search();
        // A click in another app closes it. But first it must have come to the
        // front: the very first time, the window is still being made (no
        // handle yet, or Windows hasn't let it take the focus), and it closed
        // itself at once, so the shortcut seemed to do nothing.
        self.front_seen = false;
        self.front_tries = 0;
        self.watch.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(150), || {
            with(|c| {
                if !c.open {
                    return;
                }
                if ours(unsafe { GetForegroundWindow() }) {
                    c.front_seen = true;
                    return;
                }
                if !c.front_seen && c.front_tries < 8 {
                    c.front_tries += 1;
                    if c.hwnd == 0 {
                        c.hwnd = hwnd_of(&c.win);
                        if c.hwnd != 0 {
                            c.decorate();
                        }
                    }
                    bring_front(c.hwnd);
                    c.win.invoke_focus_search();
                    return;
                }
                c.hide();
            })
        });
    }

    /// Rounded corners and a thin edge, no taskbar button.
    fn decorate(&self) {
        use slint::winit_030::WinitWindowAccessor;
        use slint::winit_030::winit::platform::windows::WindowExtWindows;
        self.win.window().with_winit_window(|w| w.set_skip_taskbar(true));
        let h = HWND(self.hwnd as _);
        let look = crate::overlay::look();
        unsafe {
            use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute};
            let round: u32 = 2;
            let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
            let edge: u32 = (look.line.2 as u32 + 0x18) << 16 | (look.line.1 as u32 + 0x18) << 8 | (look.line.0 as u32 + 0x18);
            let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &edge as *const _ as _, 4);
        }
    }

    fn hide(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.watch.stop();
        // Its size, and where it is once moved by hand, for next time.
        let sz = self.win.window().size();
        let k = self.win.window().scale_factor().max(0.5);
        let mut size = format!("{},{}", (sz.width as f32 / k).round(), (sz.height as f32 / k).round());
        if self.placed {
            let p = self.win.window().position();
            size = format!("{size},{},{}", p.x, p.y);
        }
        let _ = self.win.hide();
        self.big = None;
        if crate::app::app().store.lock().unwrap().setting_str("ClipWindow") != size {
            let _ = crate::api::edit(|doc| {
                doc["Settings"]["ClipWindow"] = serde_json::json!(size);
                Ok(())
            });
        }
    }

    // ---------------------------------------------------------------- the list

    fn reload(&mut self) {
        let cur_id = self.current().map(|c| c.id);
        self.all = crate::clips::list(self.by_added);
        let ids: HashSet<u64> = self.all.iter().map(|c| c.id).collect();
        self.sel.retain(|id| ids.contains(id));
        self.filter();
        if let Some(i) = cur_id.and_then(|id| self.shown.iter().position(|&k| self.all[k].id == id)) {
            self.cur = i;
        }
        self.cur = self.cur.min(self.shown.len().saturating_sub(1));
        if self.sel.is_empty()
            && let Some(id) = self.current().map(|c| c.id)
        {
            self.sel.insert(id);
        }
        self.load_thumbs();
        self.render();
    }

    fn filter(&mut self) {
        let words: Vec<String> = self.query.to_lowercase().split_whitespace().map(str::to_string).collect();
        self.shown = (0..self.all.len())
            .filter(|&i| {
                let c = &self.all[i];
                let tab = match self.tab {
                    ALL => true,
                    PINNED => c.pinned,
                    g => c.group == g as u64,
                };
                let kind = match self.kind {
                    1 => c.kind == Kind::Text,
                    2 => c.kind == Kind::Image,
                    3 => c.kind == Kind::Files,
                    _ => true,
                };
                if !tab || !kind {
                    return false;
                }
                let hay = format!("{}\n{}\n{}", c.text, c.note, c.app).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect();
        self.cur = self.cur.min(self.shown.len().saturating_sub(1));
        self.limit = PAGE.max(self.cur + PAGE / 2);
    }

    /// Puts more rows in the list: a page, or up to row `upto`.
    fn more(&mut self, upto: usize) {
        let want = (self.limit + PAGE).max(upto + PAGE / 2).min(self.shown.len());
        if want <= self.limit {
            return;
        }
        let from = self.model.row_count();
        self.limit = want;
        for n in from..want {
            let mut r = self.row(n);
            r.top = self.model.row_data(n.wrapping_sub(1)).map(|p| p.top + row_height(&p)).unwrap_or(0);
            self.model.push(r);
        }
        self.load_thumbs();
    }

    /// The time the list is in order of: added, or last used.
    fn when(&self, c: &Clip) -> i64 {
        if self.by_added { c.created } else { c.time }
    }

    /// Last used first, or newest added first; saved for next time.
    fn set_sort(&mut self, by_added: bool) {
        if by_added == self.by_added {
            return;
        }
        self.by_added = by_added;
        self.win.set_sort(by_added as i32);
        self.reload();
        self.pick(0, false, false);
        let _ = crate::api::edit(move |doc| {
            doc["Settings"]["ClipSort"] = serde_json::json!(if by_added { "Added" } else { "Used" });
            Ok(())
        });
    }

    fn current(&self) -> Option<&Clip> {
        self.shown.get(self.cur).map(|&i| &self.all[i])
    }

    /// The picked clips, in the order shown (the current one if none).
    fn picked(&self) -> Vec<Clip> {
        let v: Vec<Clip> = self.shown.iter().map(|&i| &self.all[i]).filter(|c| self.sel.contains(&c.id)).cloned().collect();
        if v.is_empty() { self.current().cloned().into_iter().collect() } else { v }
    }

    fn picked_ids(&self) -> Vec<u64> {
        self.picked().iter().map(|c| c.id).collect()
    }

    fn row(&self, n: usize) -> ClipRow {
        let c = &self.all[self.shown[n]];
        let groups = crate::clips::groups();
        let (thumb, has_thumb) = match self.thumbs.get(&c.id) {
            Some(px) if c.kind == Kind::Image => (Image::from_rgba8(px.clone()), true),
            _ => (Image::default(), false),
        };
        ClipRow {
            id: c.id as i32,
            kind: match c.kind {
                Kind::Text => 0,
                Kind::Image => 1,
                Kind::Files => 2,
            },
            title: title_of(c).into(),
            detail: detail_of(c, self.when(c)).into(),
            note: c.note.clone().into(),
            group: groups.iter().find(|g| g.id == c.group).map(|g| g.name.clone()).unwrap_or_default().into(),
            thumb,
            has_thumb,
            pinned: c.pinned,
            selected: self.sel.contains(&c.id),
            num: n as i32 + 1,
            rtl: crate::overlay::rtl_first(&c.text),
            // A heading above the first clip of each day.
            day: if n == 0 || day_of(self.when(&self.all[self.shown[n - 1]])) != day_of(self.when(c)) { day_name(self.when(c)).into() } else { SharedString::new() },
            top: 0,
        }
    }

    /// Everything: rows, tabs, counts, the preview.
    fn render(&mut self) {
        let mut y = 0;
        let rows: Vec<ClipRow> = (0..self.shown.len().min(self.limit))
            .map(|n| {
                let mut r = self.row(n);
                r.top = y;
                y += row_height(&r);
                r
            })
            .collect();
        self.model.set_vec(rows);
        let mut tabs = vec![
            ClipTab { id: ALL as i32, name: tr("All").into(), count: self.all.len() as i32 },
            ClipTab { id: PINNED as i32, name: tr("Pinned").into(), count: self.all.iter().filter(|c| c.pinned).count() as i32 },
        ];
        for g in crate::clips::groups() {
            tabs.push(ClipTab { id: g.id as i32, name: g.name.into(), count: self.all.iter().filter(|c| c.group == g.id).count() as i32 });
        }
        self.win.set_tabs(Rc::new(VecModel::from(tabs)).into());
        self.win.set_tab(self.tab as i32);
        self.win.set_kind(self.kind);
        self.win.set_total(self.all.len() as i32);
        self.marks();
    }

    /// Only what's picked changed: the rows' marks, the preview.
    fn marks(&mut self) {
        for n in 0..self.model.row_count().min(self.shown.len()) {
            let Some(mut r) = self.model.row_data(n) else { continue };
            let on = self.sel.contains(&self.all[self.shown[n]].id);
            if r.selected != on {
                r.selected = on;
                self.model.set_row_data(n, r);
            }
        }
        self.win.set_current(self.cur as i32);
        self.win.set_selected_count(self.sel.len() as i32);
        self.win.set_scroll_tick(self.win.get_scroll_tick() + 1);
        self.preview();
    }

    fn preview(&mut self) {
        let Some(c) = self.current().cloned() else {
            self.win.set_pv_any(false);
            return;
        };
        let w = &self.win;
        w.set_pv_any(true);
        w.set_pv_pinned(c.pinned);
        w.set_pv_note(c.note.clone().into());
        let when = full_time(self.when(&c));
        let from = if c.app.is_empty() { String::new() } else { format!("{}  ·  ", c.app) };
        match c.kind {
            Kind::Text => {
                let n = c.text.lines().count();
                w.set_pv_title(if n > 1 { crate::trf!("Text · {} lines", n) } else { crate::trf!("Text · {} characters", c.text.chars().count()) }.into());
                let mut t: String = c.text.chars().take(PREVIEW_CHARS).collect();
                if t.len() < c.text.len() {
                    t.push('…');
                }
                w.set_pv_text(t.into());
                w.set_pv_rtl(crate::overlay::rtl_first(&c.text));
                w.set_pv_is_image(false);
            }
            Kind::Files => {
                let n = c.text.lines().count();
                w.set_pv_title(if n == 1 { tr("1 file") } else { crate::trf!("{} files", n) }.into());
                w.set_pv_text(c.text.clone().into());
                w.set_pv_rtl(false);
                w.set_pv_is_image(false);
            }
            Kind::Image => {
                w.set_pv_title(crate::trf!("Picture · {} × {}", c.w, c.h).into());
                if self.preview && self.big.as_ref().map(|b| b.0) != Some(c.id) {
                    let img = std::fs::read(crate::clips::image_path(c.id))
                        .ok()
                        .and_then(|b| crate::clips::load_png(&b))
                        .map(|(iw, ih, rgba)| Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&rgba, iw, ih)))
                        .unwrap_or_default();
                    self.big = Some((c.id, img));
                }
                let w = &self.win;
                w.set_pv_image(self.big.as_ref().filter(|b| b.0 == c.id).map(|b| b.1.clone()).unwrap_or_default());
                w.set_pv_is_image(true);
            }
        }
        self.win.set_pv_info(format!("{from}{when}").into());
    }

    /// Small pictures for the list, made on another thread.
    fn load_thumbs(&mut self) {
        if self.loading {
            return;
        }
        // Only the rows in the list so far.
        let want: Vec<u64> = self.shown.iter().take(self.limit).map(|&i| &self.all[i]).filter(|c| c.kind == Kind::Image && !self.thumbs.contains_key(&c.id)).map(|c| c.id).collect();
        if want.is_empty() {
            return;
        }
        self.loading = true;
        std::thread::spawn(move || {
            let made: Vec<(u64, u32, Vec<u8>)> = want.into_iter().filter_map(|id| thumb(id).map(|px| (id, THUMB, px))).collect();
            let _ = slint::invoke_from_event_loop(move || {
                with(move |c| {
                    c.loading = false;
                    for (id, size, px) in made {
                        c.thumbs.insert(id, SharedPixelBuffer::clone_from_slice(&px, size, size));
                    }
                    if c.open {
                        // Only the rows that were waiting for theirs.
                        for n in 0..c.model.row_count() {
                            if let Some(mut r) = c.model.row_data(n)
                                && r.kind == 1
                                && !r.has_thumb
                                && let Some(px) = c.thumbs.get(&(r.id as u64))
                            {
                                r.thumb = Image::from_rgba8(px.clone());
                                r.has_thumb = true;
                                c.model.set_row_data(n, r);
                            }
                        }
                        // Scrolled on while these were made.
                        c.load_thumbs();
                    }
                })
            });
        });
    }

    // ---------------------------------------------------------------- picking

    /// Makes row `n` the current one; `extend` (Shift) picks the rows between,
    /// `toggle` (Ctrl) adds or removes it.
    fn pick(&mut self, n: usize, extend: bool, toggle: bool) {
        if self.shown.is_empty() {
            self.sel.clear();
            self.cur = 0;
            self.marks();
            return;
        }
        let n = n.min(self.shown.len() - 1);
        if n + 3 >= self.limit {
            self.more(n);
        }
        let id = self.all[self.shown[n]].id;
        if extend {
            let (a, b) = (self.anchor.min(n), self.anchor.max(n));
            self.sel = (a..=b).map(|k| self.all[self.shown[k]].id).collect();
        } else if toggle {
            if !self.sel.remove(&id) {
                self.sel.insert(id);
            }
            if self.sel.is_empty() {
                self.sel.insert(id);
            }
            self.anchor = n;
        } else {
            self.sel = HashSet::from([id]);
            self.anchor = n;
        }
        self.cur = n;
        self.marks();
    }

    fn step(&mut self, by: i64, extend: bool) {
        if self.shown.is_empty() {
            return;
        }
        let n = (self.cur as i64 + by).clamp(0, self.shown.len() as i64 - 1) as usize;
        self.pick(n, extend, false);
    }

    fn key(&mut self, text: &str, ctrl: bool, shift: bool, alt: bool) -> bool {
        let is = |k: Key| text == SharedString::from(k).as_str();
        let empty = self.query.is_empty();
        if is(Key::UpArrow) {
            self.step(-1, shift);
        } else if is(Key::DownArrow) {
            self.step(1, shift);
        } else if is(Key::PageUp) {
            self.step(-8, shift);
        } else if is(Key::PageDown) {
            self.step(8, shift);
        } else if (is(Key::Home) || is(Key::End)) && (ctrl || empty) {
            let n = if is(Key::Home) { 0 } else { self.shown.len().saturating_sub(1) };
            self.pick(n, shift, false);
        } else if is(Key::Return) {
            if alt {
                self.edit();
            } else {
                self.paste(if shift { "plain" } else { "paste" });
            }
        } else if is(Key::Escape) {
            if empty {
                self.hide();
            } else {
                self.search(String::new());
                self.win.set_query(SharedString::new());
            }
        } else if is(Key::Delete) && (empty || shift) {
            self.delete();
        } else if is(Key::F2) {
            self.edit();
        } else if is(Key::F3) {
            self.toggle_preview();
        } else if is(Key::F7) {
            self.new_group();
        } else if is(Key::Tab) && ctrl {
            self.next_tab(if shift { -1 } else { 1 });
        } else if ctrl && !alt && text.chars().count() == 1 {
            let ch = text.chars().next().unwrap_or(' ').to_ascii_lowercase();
            match ch {
                'p' => self.pin(),
                'g' => self.new_group(),
                'a' if empty => {
                    self.sel = self.shown.iter().map(|&i| self.all[i].id).collect();
                    self.marks();
                }
                'c' if empty => self.paste("copy"),
                '1'..='9' => {
                    let n = ch as usize - '1' as usize;
                    if n < self.shown.len() {
                        self.pick(n, false, false);
                        self.paste(if shift { "plain" } else { "paste" });
                    }
                }
                _ => return false,
            }
        } else {
            return false;
        }
        true
    }

    fn search(&mut self, q: String) {
        self.query = q;
        self.filter();
        self.cur = 0;
        self.render();
        self.pick(0, false, false);
    }

    fn set_tab(&mut self, t: i64) {
        self.tab = t;
        self.filter();
        self.cur = 0;
        self.render();
        self.pick(0, false, false);
    }

    fn next_tab(&mut self, by: i64) {
        let mut ids = vec![ALL, PINNED];
        ids.extend(crate::clips::groups().iter().map(|g| g.id as i64));
        let at = ids.iter().position(|t| *t == self.tab).unwrap_or(0) as i64;
        let n = ids.len() as i64;
        self.set_tab(ids[((at + by) % n + n) as usize % ids.len()]);
    }

    fn toggle_preview(&mut self) {
        self.preview = !self.preview;
        self.win.set_preview_on(self.preview);
        self.preview();
        let on = self.preview;
        let _ = crate::api::edit(move |doc| {
            doc["Settings"]["ClipPreview"] = serde_json::json!(on);
            Ok(())
        });
    }

    // ---------------------------------------------------------------- doing

    /// Pastes what's picked into the app in front: as it is, as plain text,
    /// or changed ("upper", "lower", "title", "trim", "oneline"). "copy" only
    /// puts it on the clipboard.
    fn paste(&mut self, how: &str) {
        let picked = self.picked();
        if picked.is_empty() {
            return;
        }
        let (clip, plain) = if picked.len() == 1 && matches!(how, "paste" | "plain" | "copy") {
            (picked[0].clone(), how == "plain")
        } else {
            // Several, or changed: one text of their own.
            let parts: Vec<&str> = picked.iter().filter(|c| c.kind != Kind::Image).map(|c| c.text.as_str()).collect();
            if parts.is_empty() {
                return;
            }
            let text = change(&parts.join("\n"), how);
            crate::clips::skip_next(&text);
            let mut c = picked[0].clone();
            c.kind = Kind::Text;
            c.text = text;
            c.html = None;
            c.rtf = None;
            (c, true)
        };
        let target = if how == "copy" { 0 } else { self.target };
        crate::clips::used(&picked.iter().map(|c| c.id).collect::<Vec<_>>());
        self.hide();
        std::thread::spawn(move || {
            if target == 0 {
                crate::clips::put(&clip, plain);
            } else {
                // A moment for the window to go and the app to take the focus again.
                std::thread::sleep(std::time::Duration::from_millis(40));
                crate::clips::paste(&clip, plain, HWND(target as _));
            }
        });
    }

    /// Row `n` is dragged out of the window (with the others picked, if
    /// it's one of them): pictures and files as files, else the text.
    fn drag_out(&mut self, n: usize) {
        let Some(id) = self.shown.get(n).map(|&i| self.all[i].id) else { return };
        if !self.sel.contains(&id) {
            self.pick(n, false, false);
        }
        let picked = self.picked();
        let mut files = Vec::new();
        for c in &picked {
            match c.kind {
                Kind::Image => files.extend(drag_file(c)),
                Kind::Files => files.extend(c.text.lines().map(std::path::PathBuf::from)),
                Kind::Text => {}
            }
        }
        let what = if files.is_empty() {
            let parts: Vec<&str> = picked.iter().map(|c| c.text.as_str()).collect();
            super::dragout::Payload::Text(parts.join("\n"))
        } else {
            super::dragout::Payload::Files(files)
        };
        let ids: Vec<u64> = picked.iter().map(|c| c.id).collect();
        let picture = drag_picture(&picked, self.win.window().scale_factor());
        super::dragout::start(HWND(self.hwnd as _), what, picture, move |dropped| {
            with(move |c| {
                // Windows took the button's release: the list must not think it's still held.
                c.win.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
                if dropped {
                    crate::clips::used(&ids);
                    c.reload();
                }
            })
        });
    }

    fn pin(&mut self) {
        let picked = self.picked();
        let on = !picked.iter().all(|c| c.pinned);
        crate::clips::set_pinned(&picked.iter().map(|c| c.id).collect::<Vec<_>>(), on);
        self.reload();
    }

    fn delete(&mut self) {
        let ids = self.picked_ids();
        if ids.is_empty() {
            return;
        }
        let at = self.cur;
        crate::clips::remove(&ids);
        self.sel.clear();
        self.all = crate::clips::list(self.by_added);
        self.filter();
        self.render();
        self.pick(at, false, false);
    }

    fn edit(&mut self) {
        let Some(c) = self.current().cloned() else { return };
        self.edit_id = c.id;
        self.win.set_ed_can_text(c.kind == Kind::Text);
        self.win.set_ed_text(if c.kind == Kind::Text { c.text.into() } else { SharedString::new() });
        self.win.set_ed_note(c.note.into());
        self.win.set_editing(true);
    }

    fn edit_save(&mut self) {
        let text = self.win.get_ed_can_text().then(|| self.win.get_ed_text().to_string());
        crate::clips::edit(self.edit_id, text, self.win.get_ed_note().to_string());
        self.win.set_editing(false);
        self.reload();
        self.win.invoke_focus_search();
    }

    fn new_group(&mut self) {
        self.naming = Naming::New(self.picked_ids());
        self.win.set_name_title(tr("New group").into());
        self.win.set_name_text(SharedString::new());
        self.win.set_naming(true);
    }

    fn name_save(&mut self) {
        let name = self.win.get_name_text().trim().to_string();
        if name.is_empty() {
            return;
        }
        match std::mem::replace(&mut self.naming, Naming::None) {
            Naming::New(ids) => {
                let id = crate::clips::new_group(&name, &ids);
                self.win.set_naming(false);
                self.all = crate::clips::list(self.by_added);
                self.set_tab(id as i64);
            }
            Naming::Rename(id) => {
                crate::clips::rename_group(id, &name);
                self.win.set_naming(false);
                self.reload();
            }
            Naming::None => self.win.set_naming(false),
        }
        self.win.invoke_focus_search();
    }

    fn act(&mut self, what: &str) {
        let (verb, arg) = what.split_once(':').unwrap_or((what, ""));
        let id: i64 = arg.parse().unwrap_or(0);
        match verb {
            "paste" | "plain" | "upper" | "lower" | "title" | "trim" | "oneline" | "copy" => self.paste(verb),
            "pin" => self.pin(),
            "delete" => self.delete(),
            "edit" => self.edit(),
            "preview" => self.toggle_preview(),
            "close" => self.hide(),
            "settings" => {
                self.hide();
                super::with(|u| {
                    u.show();
                    // Straight to the clipboard history's own settings.
                    u.st().set_tool_sel(9);
                    u.go("tools", "");
                });
            }
            "new-group" => self.new_group(),
            "move" => {
                crate::clips::move_to(&self.picked_ids(), id.max(0) as u64);
                self.reload();
            }
            "rename-group" => {
                if let Some(g) = crate::clips::groups().into_iter().find(|g| g.id as i64 == id) {
                    self.naming = Naming::Rename(g.id);
                    self.win.set_name_title(tr("Rename group").into());
                    self.win.set_name_text(g.name.into());
                    self.win.set_naming(true);
                }
            }
            "delete-group" => {
                crate::clips::remove_group(id as u64);
                if self.tab == id {
                    self.tab = ALL;
                }
                self.reload();
            }
            _ => {}
        }
    }
}

fn wire(win: &ClipsWindow) {
    win.on_key(|t, ctrl, shift, alt| {
        let t = t.to_string();
        CW.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(|c| c.key(&t, ctrl, shift, alt))).unwrap_or(false))
    });
    win.on_search(|q| {
        let q = q.to_string();
        with(move |c| c.search(q))
    });
    win.on_row_press(|n, right, ctrl, shift| {
        with(move |c| {
            let n = n.max(0) as usize;
            let id = c.shown.get(n).map(|&i| c.all[i].id);
            if right && id.is_some_and(|id| c.sel.contains(&id)) {
                // Right-click on what's picked: keep it all picked.
                c.cur = n;
                c.marks();
            } else {
                c.pick(n, shift && !right, ctrl && !right);
            }
            c.win.invoke_focus_search();
        })
    });
    win.on_more(|| with(|c| {
        let n = c.limit;
        c.more(n);
    }));
    win.on_row_drag(|n| with(move |c| c.drag_out(n.max(0) as usize)));
    win.on_set_sort(|v| with(move |c| c.set_sort(v == 1)));
    let weak = win.as_weak();
    win.on_right_again(move |x, y| {
        let weak = weak.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(1), move || {
            if let Some(w) = weak.upgrade() {
                super::right_click(w.window(), x, y);
            }
        });
    });
    win.on_row_double(|n| {
        with(move |c| {
            c.pick(n.max(0) as usize, false, false);
            c.paste("paste");
        })
    });
    win.on_set_tab(|t| with(move |c| c.set_tab(t as i64)));
    win.on_set_kind(|k| {
        with(move |c| {
            c.kind = k;
            c.filter();
            c.render();
            c.pick(0, false, false);
        })
    });
    win.on_act(|a| {
        let a = a.to_string();
        with(move |c| c.act(&a))
    });
    win.on_edit_save(|| with(|c| c.edit_save()));
    win.on_name_save(|| with(|c| c.name_save()));
    win.on_drag(|| {
        with(|c| {
            c.placed = true;
            use slint::winit_030::WinitWindowAccessor;
            c.win.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        })
    });
    win.on_resize(|d| {
        with(move |c| {
            use slint::winit_030::WinitWindowAccessor;
            use slint::winit_030::winit::window::ResizeDirection as R;
            let dir = match d {
                0 => R::North,
                1 => R::South,
                2 => R::West,
                3 => R::East,
                4 => R::NorthWest,
                5 => R::NorthEast,
                6 => R::SouthWest,
                _ => R::SouthEast,
            };
            c.win.window().with_winit_window(|w| {
                let _ = w.drag_resize_window(dir);
            });
        })
    });
}

/// Whether a window is one of InputForge's own (the history, its menus).
fn ours(h: HWND) -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    !h.is_invalid() && pid == std::process::id()
}

// ---------------------------------------------------------------- words

fn title_of(c: &Clip) -> String {
    match c.kind {
        Kind::Files => c.text.lines().map(|f| f.rsplit(['\\', '/']).next().unwrap_or(f)).collect::<Vec<_>>().join(", "),
        Kind::Image => tr("Picture"),
        Kind::Text => {
            let line = c.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            line.chars().take(200).collect()
        }
    }
}

fn detail_of(c: &Clip, t: i64) -> String {
    let mut parts = Vec::new();
    if !c.app.is_empty() {
        parts.push(c.app.clone());
    }
    parts.push(ago(t));
    match c.kind {
        Kind::Text => {
            let n = c.text.lines().count();
            parts.push(if n > 1 { crate::trf!("{} lines", n) } else { crate::trf!("{} characters", c.text.chars().count()) });
        }
        Kind::Image => parts.push(format!("{} × {}", c.w, c.h)),
        Kind::Files => {
            let n = c.text.lines().count();
            parts.push(if n == 1 { tr("1 file") } else { crate::trf!("{} files", n) });
        }
    }
    parts.join("  ·  ")
}

/// The text icon (ui/icons.slint: text-doc).
const TEXT_ICON: &str = "M14,17H7V15H14M17,13H7V11H17M17,9H7V7H17M19,3H5C3.89,3 3,3.89 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19V5C21,3.89 20.1,3 19,3Z";

/// What shows under the pointer while clips are dragged: a card with the
/// picture (or the text icon), and a second card behind it when there are several.
fn drag_picture(picked: &[Clip], k: f32) -> Option<super::dragout::Picture> {
    use tiny_skia::{Color, FillRule, FilterQuality, Paint, Pattern, Pixmap, SpreadMode, Stroke, Transform};
    let first = picked.first()?;
    let k = k.max(1.0);
    let card = (76.0 * k).round();
    let back = if picked.len() > 1 { (8.0 * k).round() } else { 0.0 };
    let size = (card + back + 2.0 * k).ceil() as u32;
    let mut pm = Pixmap::new(size, size)?;
    let r = 13.0 * k;
    let paint = |c: Color| {
        let mut p = Paint::default();
        p.set_color(c);
        p.anti_alias = true;
        p
    };
    let edge = Stroke { width: 1.0 * k, ..Default::default() };
    let panel = Color::from_rgba8(0x23, 0x26, 0x2e, 0xf2);
    let line = Color::from_rgba8(0xff, 0xff, 0xff, 0x30);
    let (x0, y0) = (k, k + back);
    if back > 0.0 {
        let p = crate::overlay::rounded(x0 + back, k, card, card, r)?;
        pm.fill_path(&p, &paint(Color::from_rgba8(0x1b, 0x1e, 0x25, 0xe6)), FillRule::Winding, Transform::identity(), None);
        pm.stroke_path(&p, &paint(line), &edge, Transform::identity(), None);
    }
    let front = crate::overlay::rounded(x0, y0, card, card, r)?;
    pm.fill_path(&front, &paint(panel), FillRule::Winding, Transform::identity(), None);
    let picture = (first.kind == Kind::Image).then(|| thumb(first.id)).flatten().and_then(|mut px| {
        // tiny-skia draws premultiplied colors.
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u16;
            for c in &mut p[..3] {
                *c = (*c as u16 * a / 255) as u8;
            }
        }
        Pixmap::from_vec(px, tiny_skia::IntSize::from_wh(THUMB, THUMB)?)
    });
    if let Some(t) = picture {
        let s = card / THUMB as f32;
        let mut p = Paint::default();
        p.anti_alias = true;
        p.shader = Pattern::new(t.as_ref(), SpreadMode::Pad, FilterQuality::Bicubic, 1.0, Transform::from_scale(s, s).post_translate(x0, y0));
        pm.fill_path(&front, &p, FillRule::Winding, Transform::identity(), None);
    } else if let Some(icon) = crate::overlay::svg::parse(TEXT_ICON) {
        let s = 34.0 * k / 24.0;
        let at = Transform::from_scale(s, s).post_translate(x0 + (card - 34.0 * k) / 2.0, y0 + (card - 34.0 * k) / 2.0);
        pm.fill_path(&icon, &paint(Color::from_rgba8(0x3f, 0xa9, 0xff, 0xff)), FillRule::Winding, at, None);
    }
    pm.stroke_path(&front, &paint(line), &edge, Transform::identity(), None);
    let at = ((x0 + card / 2.0) as i32, (y0 + card / 2.0) as i32);
    Some(super::dragout::Picture { w: size, h: size, rgba: pm.take(), at })
}

/// A picture as a file to drop somewhere, named by when it was copied
/// ("Clipboard picture 2026-12-06 14.05.09.png") in a folder of our own
/// under Temp: the file the history keeps is named by number.
fn drag_file(c: &Clip) -> Option<std::path::PathBuf> {
    let src = crate::clips::image_path(c.id);
    if !src.exists() {
        return None;
    }
    let dir = std::env::temp_dir().join("InputForge").join("Drag");
    let _ = std::fs::create_dir_all(&dir);
    let t = local(c.created).unwrap_or_default();
    let mut name = format!("{} {:04}-{:02}-{:02} {:02}.{:02}.{:02}", tr("Clipboard picture"), t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    // Not a character Windows refuses in a file name, nor the right-to-left mark.
    name.retain(|ch| !"<>:\"/\\|?*\u{200F}".contains(ch));
    let out = dir.join(format!("{name}.png"));
    if !out.exists() || std::fs::metadata(&out).map(|m| m.len()).ok() != std::fs::metadata(&src).map(|m| m.len()).ok() {
        std::fs::copy(&src, &out).ok()?;
    }
    Some(out)
}

/// How tall a row is drawn (ui/clips.slint: row-h, plus the day heading).
fn row_height(r: &ClipRow) -> i32 {
    62 + if r.day.is_empty() { 0 } else { 30 }
}

/// The local date and time of a clip.
fn local(t: i64) -> Option<windows::Win32::Foundation::SYSTEMTIME> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = (t.max(0) as u64 + 11_644_473_600) * 10_000_000;
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe { (FileTimeToSystemTime(&f, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok()).then_some(local) }
}

/// The local day a clip was copied on (year, month, day).
fn day_of(t: i64) -> (u16, u16, u16) {
    local(t).map(|l| (l.wYear, l.wMonth, l.wDay)).unwrap_or_default()
}

/// "Today", "Yesterday", or the date in the app's language ("Thursday, 3 December 2026").
fn day_name(t: i64) -> String {
    let d = day_of(t);
    if d == day_of(now()) {
        return tr("Today");
    }
    if d == day_of(now() - 86_400) {
        return tr("Yesterday");
    }
    let Some(st) = local(t) else { return String::new() };
    let arabic = crate::i18n::is_arabic();
    let locale = windows::core::HSTRING::from(if arabic { "ar-EG" } else { "en-GB" });
    let same_year = d.0 == day_of(now()).0;
    let fmt = windows::core::HSTRING::from(match (arabic, same_year) {
        (_, true) => "dddd، d MMMM",
        (_, false) => "dddd، d MMMM yyyy",
    });
    let fmt = if arabic { fmt } else { windows::core::HSTRING::from(fmt.to_string().replace('،', ",")) };
    let mut buf = [0u16; 128];
    let n = unsafe { windows::Win32::Globalization::GetDateFormatEx(&locale, windows::Win32::Globalization::ENUM_DATE_FORMATS_FLAGS(0), Some(&st), &fmt, Some(&mut buf), None) };
    if n <= 1 {
        return format!("{}-{:02}-{:02}", d.0, d.1, d.2);
    }
    String::from_utf16_lossy(&buf[..n as usize - 1])
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn ago(t: i64) -> String {
    let d = (now() - t).max(0);
    match d {
        0..60 => tr("now"),
        60..3600 => crate::trf!("{}m", d / 60),
        3600..86400 => crate::trf!("{}h", d / 3600),
        _ => crate::trf!("{}d", d / 86400),
    }
}

/// "5 Dec 2026, 15:42" in local time.
fn full_time(t: i64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = (t as u64 + 11_644_473_600) * 10_000_000;
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&f, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return ago(t);
        }
    }
    format!("{} · {}-{:02}-{:02} {:02}:{:02}", ago(t), local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute)
}

/// Text changed for "paste changed".
pub(crate) fn change(text: &str, how: &str) -> String {
    match how {
        "upper" => text.to_uppercase(),
        "lower" => text.to_lowercase(),
        "title" => text
            .split_inclusive(char::is_whitespace)
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + &ch.as_str().to_lowercase(),
                    None => String::new(),
                }
            })
            .collect(),
        "trim" => text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n").trim().to_string(),
        "oneline" => text.split_whitespace().collect::<Vec<_>>().join(" "),
        _ => text.to_string(),
    }
}

/// A square thumbnail of a saved picture, cut to fill it.
/// A picture's small square copy, from the file made the first time.
fn thumb(id: u64) -> Option<Vec<u8>> {
    let cached = crate::clips::thumb_path(id);
    if let Ok(b) = std::fs::read(&cached)
        && b.len() == (THUMB * THUMB * 4) as usize
    {
        return Some(b);
    }
    let out = make_thumb(id)?;
    let _ = std::fs::write(&cached, &out);
    Some(out)
}

fn make_thumb(id: u64) -> Option<Vec<u8>> {
    let bytes = std::fs::read(crate::clips::image_path(id)).ok()?;
    let (w, h, rgba) = crate::clips::load_png(&bytes)?;
    let size = THUMB;
    let k = (w.min(h) as f32 / size as f32).max(1e-3);
    let (ox, oy) = ((w as f32 - size as f32 * k) / 2.0, (h as f32 - size as f32 * k) / 2.0);
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let sx = ((ox + (x as f32 + 0.5) * k) as u32).min(w - 1);
            let sy = ((oy + (y as f32 + 0.5) * k) as u32).min(h - 1);
            let s = ((sy * w + sx) * 4) as usize;
            let o = ((y * size + x) * 4) as usize;
            out[o..o + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    /// Saves the drag pictures (one text clip, several) to look at.
    #[test]
    #[ignore]
    fn drag_pictures() {
        use crate::clips::{Clip, Kind};
        let c = Clip { id: 0, kind: Kind::Text, text: "hi".into(), html: None, rtf: None, w: 0, h: 0, time: 0, created: 0, pinned: false, app: String::new(), hash: 0, note: String::new(), group: 0 };
        let dir = std::env::var("SHOT_DIR").unwrap_or_else(|_| ".".into());
        for (n, list) in [(1, vec![c.clone()]), (3, vec![c.clone(), c.clone(), c])] {
            let p = super::drag_picture(&list, 1.5).unwrap();
            let png = crate::sysinfo::encode_png(p.w, p.h, &p.rgba);
            std::fs::write(format!("{dir}/drag{n}.png"), png).unwrap();
        }
    }
    #[test]
    #[ignore]
    fn day_names() {
        let t = super::now();
        for d in [0, 1, 3, 400] {
            println!("{}", super::day_name(t - d * 86_400));
        }
    }

    use super::change;

    #[test]
    fn paste_changed() {
        assert_eq!(change("hello world", "upper"), "HELLO WORLD");
        assert_eq!(change("HELLO World", "lower"), "hello world");
        assert_eq!(change("hello wORLD\nnew line", "title"), "Hello World\nNew Line");
        assert_eq!(change("  a   b \n\n  c  ", "trim"), "a b\n\nc");
        assert_eq!(change("a\n b\tc", "oneline"), "a b c");
    }
}

/// Development: the window with made-up clips, saved as a picture (`--shot clips <png> [ar]`).
pub fn shot(out: String, arabic: bool) {
    SHOOTING.with(|s| s.set(true));
    show(0, POINT { x: 100, y: 100 });
    slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
        with(move |c| {
            c.watch.stop();
            let t = now();
            let clip = |id: u64, kind: Kind, text: &str, app: &str, ago: i64, pinned: bool, note: &str, group: u64| Clip {
                id,
                kind,
                text: text.into(),
                html: None,
                rtf: None,
                w: 1920,
                h: 1080,
                time: t - ago,
                created: t - ago,
                pinned,
                app: app.into(),
                hash: 0,
                note: note.into(),
                group,
            };
            c.all = vec![
                clip(1, Kind::Text, "Sara Ahmed\n12 Nile Street, Cairo", "chrome", 50000, true, "Home address", 0),
                clip(2, Kind::Text, "git commit -m \"Clipboard history\"", "WindowsTerminal", 30, false, "", 0),
                clip(3, Kind::Text, "مرحبا بكم في InputForge، أسرع طريقة للاختصارات", "chrome", 400, false, "", 0),
                clip(4, Kind::Files, "C:\\Users\\me\\Pictures\\shot.png\nC:\\Users\\me\\notes.txt", "explorer", 900, false, "", 0),
                clip(5, Kind::Image, "1920 × 1080", "InputForge", 2000, false, "", 0),
                clip(6, Kind::Text, "Thanks for reaching out! I'll get back to you within a day.", "OUTLOOK", 7200, false, "Reply", 9),
                clip(7, Kind::Text, "https://github.com/aliteleb/easykeys-rs", "msedge", 86400 * 2, false, "", 0),
            ];
            c.all.sort_by(|a, b| b.time.cmp(&a.time));
            c.win.set_tabs(Rc::new(VecModel::from(vec![])).into());
            c.filter();
            c.render();
            let mut tabs: Vec<ClipTab> = (0..c.win.get_tabs().row_count()).filter_map(|i| c.win.get_tabs().row_data(i)).collect();
            tabs.push(ClipTab { id: 9, name: if arabic { "ردود جاهزة".into() } else { "Replies".into() }, count: 1 });
            c.win.set_tabs(Rc::new(VecModel::from(tabs)).into());
            c.sel = HashSet::from([3, 2]);
            c.cur = 2;
            c.marks();
            c.win.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
            // With the right-click menu open, and a submenu.
            c.win.set_menu_x(160.0);
            c.win.set_menu_y(250.0);
            c.win.set_menu(1);
            c.win.set_sub(2);
            c.win.set_sub_y(203.0);
        });
        // INPUTFORGE_CLICKS: used by hand first.
        let wait = super::clicks(700, |f| {
            if let Some(w) = CW.with(|c| c.borrow().as_ref().map(|c| c.win.clone_strong())) {
                f(w.window());
            }
        });
        slint::Timer::single_shot(std::time::Duration::from_millis(wait.max(1200)), move || {
            with(move |c| {
                if let Ok(img) = c.win.window().take_snapshot() {
                    let png = crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes());
                    let _ = std::fs::write(&out, png);
                }
                crate::end();
            })
        });
    });
}
