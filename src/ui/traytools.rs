//! Tools with an icon of their own next to the clock: one click runs the tool
//! (a screenshot, the color picker…) without opening any menu. Which tools
//! have one is the "TrayTools" setting, a list of the ids below.

use super::{Icons, Ui};
use crate::i18n::tr;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::HashMap;
use tray_icon::{TrayIcon, TrayIconBuilder};

/// (id, the command's name for its shortcut, its label). The order is the
/// page's `tray` index.
pub const TOOLS: [(&str, &str, &str); 14] = [
    ("snip", "Screenshot", "Screenshot"),
    ("ocr", "Copy Text From Screen", "Copy text from screen"),
    ("pick", "Pick Color", "Pick color"),
    ("clips", "Clipboard History", "Clipboard history"),
    ("mouse", "Find My Mouse", "Find my mouse"),
    ("mic", "Mute Mic", "Mute mic"),
    ("awake", "Keep Awake", "Keep awake"),
    ("monitor", "System Monitor", "System monitor"),
    ("free", "Free Memory", "Free memory"),
    ("rec", "Start or Stop Recording", "Record"),
    ("last", "Save Last Minutes", "Save the last minutes"),
    ("mixer", "Volume Mixer", "Volume mixer"),
    ("board", "Whiteboard", "Whiteboard"),
    ("who", "Who Uses This File", "Who's using this file?"),
];

const PREFIX: &str = "tool:";

struct Shown {
    icon: TrayIcon,
    /// What it was last drawn as (taskbar theme, on/off, size), and its tooltip.
    look: String,
    tip: String,
}

thread_local! {
    static SHOWN: RefCell<HashMap<&'static str, Shown>> = RefCell::new(HashMap::new());
    static WATCH: slint::Timer = slint::Timer::default();
}

/// The ids turned on in the settings.
pub fn chosen(u: &Ui) -> Vec<String> {
    u.doc["settings"]["TrayTools"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

/// For the page: which of `TOOLS` are on.
pub fn flags(u: &Ui) -> Vec<bool> {
    let on = chosen(u);
    TOOLS.iter().map(|(id, _, _)| on.iter().any(|x| x == id)).collect()
}

/// Turns the tool at `index` on or off.
pub fn toggle(u: &mut Ui, index: usize) {
    let Some((id, _, _)) = TOOLS.get(index) else { return };
    let mut on = chosen(u);
    let adding = !on.iter().any(|x| x == id);
    if adding {
        on.push(id.to_string());
    } else {
        on.retain(|x| x != id);
    }
    on.sort_by_key(|x| TOOLS.iter().position(|t| t.0 == x));
    super::settings::set(u, "TrayTools".into(), serde_json::json!(on));
    if adding {
        if can_place() && on_taskbar() {
            u.toast(&tr("Added next to the clock."), 1);
        } else {
            u.toast(&tr("Added next to the clock. If you don't see it, it's under the arrow (^): drag it onto the taskbar."), 1);
        }
    }
}

/// Makes the icons match the settings and the tools' state.
pub fn sync(u: &Ui) {
    let mut on = chosen(u);
    // While recording there's always an icon, red, that stops it.
    let recording = crate::recorder::state().recording;
    if recording && !on.iter().any(|x| x == "rec") {
        on.push("rec".into());
    }
    let light = light_taskbar();
    let size = icon_size();
    let ic = u.win.global::<Icons>();
    let mut added = false;
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|id, _| on.iter().any(|x| x == id));
        for (who, (id, name, label)) in (1..).zip(TOOLS) {
            if !on.iter().any(|x| x == id) {
                continue;
            }
            let (path, tint, state) = match id {
                "snip" => (ic.get_screenshot(), None, None),
                "ocr" => (ic.get_ocr(), None, None),
                "pick" => (ic.get_eyedropper(), None, None),
                "clips" => (ic.get_clipboard(), None, None),
                "board" => (ic.get_draw(), None, None),
                "who" => (ic.get_lock(), None, None),
                "mixer" => {
                    let (v, mute) = crate::mixer::main_volume().unwrap_or((100, false));
                    // Windows' own picture for it (see `draw`), then ours in case it isn't there.
                    let (sign, ours) = match v {
                        _ if mute => ('\u{E74F}', ic.get_volume_off()),
                        0 => ('\u{E992}', ic.get_volume_low()),
                        1..=33 => ('\u{E993}', ic.get_volume_low()),
                        34..=66 => ('\u{E994}', ic.get_volume_mid()),
                        _ => ('\u{E995}', ic.get_volume()),
                    };
                    (format!("{sign}{ours}").into(), None, None)
                }
                "mouse" => (ic.get_mouse(), None, None),
                "mic" => {
                    let muted = u.mic.unwrap_or(false);
                    (if muted { ic.get_mic_off() } else { ic.get_mic() }, muted.then_some("#ff5a6a"), Some(muted))
                }
                "awake" => {
                    let on = crate::tools::awake();
                    (ic.get_monitor(), on.then_some("#f2c14e"), Some(on))
                }
                "monitor" => {
                    let on = super::statsbar::cfg().on;
                    (ic.get_pulse(), on.then_some("#4ea1ff"), Some(on))
                }
                "rec" => (if recording { ic.get_record() } else { ic.get_wave() }, recording.then_some("#ff3b4e"), Some(recording)),
                "last" => {
                    let on = crate::recorder::state().keeping;
                    (ic.get_history(), on.then_some("#4ea1ff"), Some(on))
                }
                _ => (ic.get_broom(), None, None),
            };
            let color = tint.unwrap_or(if light { "#1c1c1c" } else { "#ffffff" });
            let look = format!("{color}|{size}|{path}");
            let keys = super::traymenu::keys_for(u, name);
            let mut tip = tr(label);
            if let Some(on) = state {
                tip = format!("{tip}: {}", if on { tr("On") } else { tr("Off") });
            }
            if id == "mixer" && let Some((v, mute)) = crate::mixer::main_volume() {
                tip = format!("{tip}: {}", if mute { tr("Muted") } else { format!("{v}%") });
            }
            if !keys.is_empty() {
                tip = format!("{tip}  ({keys})");
            }
            let tip = format!("{tip}\nInputForge");
            match s.get_mut(id) {
                Some(sh) => {
                    if sh.look != look {
                        if let Some(icon) = draw(&path, color, size) {
                            let _ = sh.icon.set_icon(Some(icon));
                        }
                        sh.look = look;
                    }
                    if sh.tip != tip && set_tip(&sh.icon, id, &tip) {
                        sh.tip = tip;
                    }
                }
                None => {
                    added = true;
                    let mut b = TrayIconBuilder::new().with_id(format!("{PREFIX}{id}")).with_tooltip(&tip).with_guid(guid(id));
                    if let Some(icon) = draw(&path, color, size) {
                        b = b.with_icon(icon);
                    }
                    match b.build() {
                        Ok(icon) => {
                            listen(icon.window_handle() as isize, who);
                            s.insert(id, Shown { icon, look, tip });
                        }
                        // Taken by an InputForge in another folder: without
                        // the fixed id Windows doesn't keep its place, but it works.
                        Err(_) => {
                            let mut b = TrayIconBuilder::new().with_id(format!("{PREFIX}{id}")).with_tooltip(&tip);
                            if let Some(icon) = draw(&path, color, size) {
                                b = b.with_icon(icon);
                            }
                            match b.build() {
                                Ok(icon) => {
                                    listen(icon.window_handle() as isize, who);
                                    s.insert(id, Shown { icon, look, tip });
                                }
                                Err(e) => crate::log::warn(&format!("tray icon for {id} failed: {e}")),
                            }
                        }
                    }
                }
            }
        }
    });
    if added {
        settle();
    }
    // Their state also changes from shortcuts and the taskbar's theme.
    let any = !on.is_empty();
    WATCH.with(|t| {
        if any && !t.running() {
            t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(1500), || super::when_idle("tray tools", || super::with(|u| sync(u))));
        } else if !any && t.running() {
            t.stop();
        }
    });
}

/// Removes them all (on exit).
pub fn clear() {
    WATCH.with(|t| t.stop());
    SHOWN.with(|s| s.borrow_mut().clear());
}

/// A tool's icon was clicked.
fn clicked(tool: &'static str) {
    // Only a picture of the screen waits, for the hidden icons' panel to close.
    if matches!(tool, "snip" | "ocr" | "pick") {
        slint::Timer::single_shot(std::time::Duration::from_millis(120), move || super::traymenu::run(tool));
    } else {
        super::traymenu::run(tool);
    }
}

/// Whether the tray icon `id` is this tool's.
fn is(id: &str, tool: &str) -> bool {
    id.strip_prefix(PREFIX) == Some(tool)
}

/// The middle of a tool's icon on the screen.
pub fn place(tool: &str) -> Option<windows::Win32::Foundation::POINT> {
    let r = SHOWN.with(|s| s.borrow().get(tool).and_then(|x| x.icon.rect()))?;
    Some(windows::Win32::Foundation::POINT { x: r.position.x as i32 + r.size.width as i32 / 2, y: r.position.y as i32 + r.size.height as i32 / 2 })
}

/// The pointer came onto a tool's icon or left it: the wheel there is the
/// mixer's. The mouse hook asks `wheel_here`.
pub fn pointer_on(id: &str, rect: Option<tray_icon::Rect>) {
    use std::sync::atomic::Ordering::Relaxed;
    if is(id, "mixer") {
        let r = rect.map_or([0; 4], |r| [r.position.x as i32, r.position.y as i32, r.position.x as i32 + r.size.width as i32, r.position.y as i32 + r.size.height as i32]);
        for (a, v) in WHEEL.iter().zip(r) {
            a.store(v, Relaxed);
        }
    }
}

static WHEEL: [std::sync::atomic::AtomicI32; 4] = [const { std::sync::atomic::AtomicI32::new(0) }; 4];

/// Whether the wheel at this point turns the volume.
pub fn wheel_here(x: i32, y: i32) -> bool {
    let [l, t, r, b] = [0, 1, 2, 3].map(|i| WHEEL[i].load(std::sync::atomic::Ordering::Relaxed));
    x >= l && x < r && y >= t && y < b
}

/// Windows 11 keeps for each icon whether it's on the taskbar itself
/// ("IsPromoted" 1) or under the arrow (^), and a change shows at once.
const KEPT: &str = r"Control Panel\NotifyIconSettings";

/// Whether this Windows has that (Windows 10 doesn't).
pub fn can_place() -> bool {
    use crate::library::reg::{HKCU, Key, View};
    Key::open(HKCU, KEPT, View::Native).is_some()
}

/// The setting: our icons on the taskbar itself.
fn on_taskbar() -> bool {
    crate::app::app().store.lock().unwrap().setting_bool("TrayOnTaskbar", true)
}

/// Puts new icons on the taskbar, once Windows has noted them. One it has
/// a place for already stays there: the user may have dragged it away. Only
/// the first start with this ("TrayMoved") brings them all out, once.
pub fn settle() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if !on_taskbar() || BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let first = !crate::app::app().store.lock().unwrap().setting_bool("TrayMoved", false);
        let mut ours = 0;
        for ms in [300, 700, 2000] {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            ours = place_all(true, first);
        }
        if first && ours > 0 {
            let _ = crate::api::edit(|doc| {
                doc["Settings"]["TrayMoved"] = serde_json::json!(true);
                Ok(())
            });
        }
        BUSY.store(false, Relaxed);
    });
}

/// Every icon of ours onto the taskbar, or under the arrow (the setting changed).
pub fn move_all(on: bool) {
    std::thread::spawn(move || place_all(on, true));
}

/// `decided`: also the ones that have a place already. How many are ours.
fn place_all(on: bool, decided: bool) -> usize {
    use crate::library::reg::{HKCU, Key, View};
    use windows::Win32::System::Registry::{REG_DWORD, RegSetKeyValueW};
    use windows::core::{HSTRING, w};
    let Some(list) = Key::open(HKCU, KEPT, View::Native) else { return 0 };
    let mut ours = 0;
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    for name in list.subkeys() {
        let Some(k) = list.sub(&name) else { continue };
        if !k.string("ExecutablePath").is_some_and(|p| same_program(&p, &exe)) {
            continue;
        }
        ours += 1;
        let now = k.dword("IsPromoted");
        if now == Some(on as u32) || (now.is_some() && !decided) {
            continue;
        }
        let v = on as u32;
        let r = unsafe { RegSetKeyValueW(HKCU, &HSTRING::from(format!("{KEPT}\\{name}")), w!("IsPromoted"), REG_DWORD.0, Some(&v as *const u32 as _), 4) };
        if r.is_err() {
            crate::log::warn(&format!("an icon couldn't be put {}: {r:?}", if on { "on the taskbar" } else { "under the arrow" }));
        }
    }
    ours
}

/// Windows writes known folders as an id: `{6D809377-…}\InputForge\inputforge.exe`.
fn same_program(kept: &str, exe: &str) -> bool {
    let (kept, exe) = (kept.to_lowercase(), exe.to_lowercase());
    match kept.strip_prefix('{').and_then(|k| k.split_once('}')) {
        Some((_, tail)) => tail.len() > 1 && exe.ends_with(tail),
        None => kept == exe,
    }
}

/// The same id every start for this tool ("app": InputForge's own icon) and
/// this copy of the program, so Windows keeps it where the user put it.
pub fn guid(id: &str) -> u128 {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in format!("InputForge.tray.{id}|{exe}").bytes() {
        h ^= b as u128;
        h = h.wrapping_mul(0x0000000001000000000000000000013B);
    }
    h
}

/// Changes the text of the icon of `id`, shown when it's pointed at. The tray
/// library leaves the fixed id out of this one, and Windows then doesn't find
/// the icon: it's asked again with the id.
pub fn set_tip(icon: &TrayIcon, id: &str, tip: &str) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{NIF_GUID, NIF_TIP, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW};
    if icon.set_tooltip(Some(tip)).is_ok() {
        return true;
    }
    let mut nid = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: HWND(icon.window_handle() as _), uFlags: NIF_TIP | NIF_GUID, guidItem: windows::core::GUID::from_u128(guid(id)), ..Default::default() };
    let room = nid.szTip.len() - 1;
    let mut text = nid.szTip;
    text.iter_mut().zip(tip.encode_utf16().take(room)).for_each(|(to, c)| *to = c);
    nid.szTip = text;
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() }
}

/// An icon from its path. One that starts with a sign of Windows' own icon
/// font is drawn with that, so it looks like the ones around it.
fn draw(path: &str, color: &str, size: u32) -> Option<tray_icon::Icon> {
    use resvg::{tiny_skia, usvg};
    let mut path = path;
    if let Some(sign) = path.chars().next().filter(|c| ('\u{E000}'..='\u{F8FF}').contains(c)) {
        if let Some(rgba) = system_sign(sign, color, size) {
            return tray_icon::Icon::from_rgba(rgba, size, size).ok();
        }
        path = &path[sign.len_utf8()..];
    }
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="{color}" d="{path}"/></svg>"#);
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let mut px = tiny_skia::Pixmap::new(size, size)?;
    let s = size as f32 / 24.0;
    resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut px.as_mut());
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for p in px.pixels() {
        let c = p.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    tray_icon::Icon::from_rgba(rgba, size, size).ok()
}

/// A sign of Windows' icon font (11's, then 10's) as the taskbar draws it.
fn system_sign(sign: char, color: &str, size: u32) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::core::HSTRING;
    let rgb = u32::from_str_radix(color.trim_start_matches('#'), 16).ok()?;
    let (n, mut out) = (size as i32, None);
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: n, biHeight: -n, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp.into());
            for face in ["Segoe Fluent Icons", "Segoe MDL2 Assets"] {
                let font = CreateFontW(-n, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, &HSTRING::from(face));
                let before = SelectObject(dc, font.into());
                let mut name = [0u16; 64];
                let len = GetTextFaceW(dc, Some(&mut name)).max(1) as usize - 1;
                // Another font answers when this one isn't installed.
                let found = String::from_utf16_lossy(&name[..len.min(63)]) == face;
                if found {
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
                    let _ = TextOutW(dc, 0, 0, &[sign as u16]);
                    let _ = GdiFlush();
                    // White on black: how light a pixel is, is how much of it is covered.
                    let px = std::slice::from_raw_parts(bits as *const [u8; 4], (n * n) as usize);
                    out = Some(px.iter().flat_map(|p| [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, p[1]]).collect());
                }
                SelectObject(dc, before);
                let _ = DeleteObject(font.into());
                if found {
                    break;
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(dc);
    }
    out
}

// ------------------------------------------------------------ clicks

/// What the tray library asks Windows to send for an icon.
const FROM_ICON: u32 = 6002;

/// Takes the clicks on an icon straight from Windows' message to its hidden
/// window. The library drops a click when Windows can't tell where the icon
/// is just then (under the arrow, while its panel closes). `who`: 0 the app's
/// own icon, then `TOOLS` from 1.
pub fn listen(hwnd: isize, who: usize) {
    unsafe {
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(windows::Win32::Foundation::HWND(hwnd as _), Some(on_message), 0xEA53, who);
    }
}

unsafe extern "system" fn on_message(
    h: windows::Win32::Foundation::HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
    _: usize,
    who: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WM_LBUTTONUP, WM_MBUTTONUP, WM_RBUTTONUP};
    if msg == FROM_ICON {
        let tool = who.checked_sub(1).and_then(|i| TOOLS.get(i)).map(|t| t.0);
        match lp.0 as u32 {
            WM_RBUTTONUP => {
                let mut at = Default::default();
                let _ = unsafe { GetCursorPos(&mut at) };
                super::traymenu::asked(tool == Some("mixer"), at);
            }
            WM_LBUTTONUP => {
                let _ = slint::invoke_from_event_loop(move || match tool {
                    Some(tool) => clicked(tool),
                    None => super::with(|u| u.show()),
                });
            }
            WM_MBUTTONUP if tool == Some("mixer") => crate::mixer::mute_main(),
            _ => {}
        }
    }
    unsafe { windows::Win32::UI::Shell::DefSubclassProc(h, msg, wp, lp) }
}

/// The small icon size at the screen's scale (16 at 100%).
fn icon_size() -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    let n = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    if n > 0 { n as u32 } else { 16 }
}

/// The taskbar is light (Windows' "system" mode), so the icons are dark.
fn light_taskbar() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;
    let mut v: u32 = 0;
    let mut n = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as _),
            Some(&mut n),
        )
    };
    ok.is_ok() && v == 1
}

#[cfg(test)]
mod tests {
    use super::{guid, same_program, set_tip, system_sign};

    /// Needs the taskbar: cargo test -- --ignored text_of_an_icon
    #[test]
    #[ignore]
    fn text_of_an_icon_with_a_fixed_id_changes() {
        let picture = tray_icon::Icon::from_rgba(vec![0x80; 16 * 16 * 4], 16, 16).unwrap();
        let icon = tray_icon::TrayIconBuilder::new().with_tooltip("InputForge test").with_icon(picture).with_guid(guid("test")).build().unwrap();
        println!("the library alone: {:?}", icon.set_tooltip(Some("other")).is_ok());
        assert!(set_tip(&icon, "test", "InputForge test: 40%"));
        assert!(!set_tip(&icon, "another", "never"));
    }

    #[test]
    fn knows_its_own_icons() {
        let exe = r"C:\Program Files\InputForge\inputforge.exe";
        assert!(same_program(r"c:\program files\InputForge\InputForge.exe", exe));
        assert!(same_program(r"{6D809377-6AF0-444B-8957-A3773F02200E}\InputForge\inputforge.exe", exe));
        assert!(!same_program(r"{6D809377-6AF0-444B-8957-A3773F02200E}\Other\inputforge.exe", exe));
        assert!(!same_program(r"C:\Old\inputforge.exe", exe) && !same_program("", exe) && !same_program("{x}", exe));
    }

    /// Windows' own pictures for the volume, each level its own. With
    /// INPUTFORGE_SIGNS=<png>, also draws them in a row to look at.
    #[test]
    fn the_volume_has_a_picture_for_each_level() {
        let all: Vec<_> = ['\u{E74F}', '\u{E992}', '\u{E993}', '\u{E994}', '\u{E995}'].iter().map(|c| system_sign(*c, "#ffffff", 16).expect("Windows' icon font")).collect();
        let covered = |v: &Vec<u8>| v.chunks(4).map(|p| p[3] as u32).sum::<u32>();
        // Each wave more covers more of it.
        assert!(all[1..].windows(2).all(|w| covered(&w[0]) < covered(&w[1])));
        assert!(all.iter().all(|v| covered(v) > 255 * 16 && covered(v) < 255 * 200));
        if let Ok(out) = std::env::var("INPUTFORGE_SIGNS") {
            let (w, mut px) = (16 * all.len(), Vec::new());
            for y in 0..16 {
                for v in &all {
                    for x in 0..16 {
                        let a = v[(y * 16 + x) * 4 + 3];
                        px.extend([a, a, a, 255]);
                    }
                }
            }
            std::fs::write(out, crate::sysinfo::encode_png(w as u32, 16, &px)).unwrap();
        }
    }
}
