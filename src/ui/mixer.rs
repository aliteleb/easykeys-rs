//! The volume mixer's panel (ui/mixer.slint): opens over its icon next to the
//! clock, closes when something else is clicked. The sound itself is
//! src/mixer.

use super::{MixApp, MixDevice, MixerPanel, Theme, Ui, statsbar};
use crate::i18n::tr;
use crate::mixer;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, GetForegroundWindow, GetWindowRect, SetForegroundWindow};

struct Mx {
    panel: MixerPanel,
    devices: Rc<VecModel<MixDevice>>,
    /// Apart from the devices: changing one of those draws its apps anew.
    peaks: Rc<VecModel<f32>>,
    /// The devices that the app whose list is open plays on.
    on: Rc<VecModel<bool>>,
    open: bool,
    /// Asked for before the first reading was there.
    opening: bool,
    closed: Option<Instant>,
    height: f32,
    watch: slint::Timer,
}

thread_local! {
    static MX: RefCell<Option<Mx>> = const { RefCell::new(None) };
    /// The icon's volume as drawn last.
    static ICON: std::cell::Cell<Option<(i32, bool)>> = const { std::cell::Cell::new(None) };
}

const WIDTH: f32 = 572.0;

fn with_mx<R>(f: impl FnOnce(&mut Mx) -> R) -> Option<R> {
    MX.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// The shortcut, the icon and the page's button. From any thread.
pub fn toggle() {
    let _ = slint::invoke_from_event_loop(|| super::with(toggle_now));
}

fn toggle_now(u: &mut Ui) {
    if !build() {
        return;
    }
    if with_mx(|m| m.open || m.opening).unwrap_or(true) {
        close();
        return;
    }
    // The click on the icon that took its focus closed it just now.
    if with_mx(|m| m.closed.is_some_and(|t| t.elapsed() < Duration::from_millis(400))).unwrap_or(false) {
        return;
    }
    mixer::show(true);
    if mixer::state().is_empty() {
        with_mx(|m| m.opening = true);
    } else {
        open(u);
    }
}

fn build() -> bool {
    if MX.with(|c| c.borrow().is_some()) {
        return true;
    }
    let Ok(panel) = super::without_taskbar(MixerPanel::new) else { return false };
    let devices = Rc::new(VecModel::default());
    panel.set_devices(ModelRc::from(devices.clone()));
    let peaks = Rc::new(VecModel::default());
    panel.set_peaks(ModelRc::from(peaks.clone()));
    let on = Rc::new(VecModel::default());
    panel.set_spread_on(ModelRc::from(on.clone()));
    panel.on_spread(|| super::with(changed));
    panel.on_volume(|d, v| mixer::volume(&d, v as f32 / 100.0));
    panel.on_step(|d, n| {
        if let Some(x) = mixer::state().iter().find(|x| x.id == d.as_str()) {
            mixer::volume(&d, stepped(x.volume, n));
        }
    });
    panel.on_mute(|d| {
        if let Some(x) = mixer::state().iter().find(|x| x.id == d.as_str()) {
            mixer::mute(&d, !x.mute);
        }
    });
    panel.on_main(|d| mixer::set_main(&d));
    panel.on_call(|id, name, kind| {
        let Some(d) = self::devices().into_iter().find(|d| d.id == id.as_str()) else { return };
        // The mark that Arabic texts begin with isn't part of the name.
        let name = name.trim_matches(|c: char| c.is_whitespace() || c == '\u{200f}');
        let name = if name == d.given { "" } else { name };
        mixer::call(&id, name, (!d.mic).then_some(kind == 1));
        super::with(changed);
    });
    panel.on_app_volume(|k, d, v| mixer::app_volume(&k, &d, v as f32 / 100.0));
    panel.on_app_step(|k, d, n| {
        if let Some(a) = app(&k, Some(&d)) {
            mixer::app_volume(&k, &d, stepped(a.volume, n));
        }
    });
    panel.on_app_mute(|k, d| {
        if let Some(a) = app(&k, Some(&d)) {
            mixer::app_mute(&k, &d, !a.mute);
        }
    });
    panel.on_app_auto(|k| {
        if let Some(a) = app(&k, None) {
            mixer::auto(&k, !a.auto);
        }
    });
    panel.on_app_pin(|k, on| mixer::pin(&k, on));
    panel.on_app_move(|k, from, to| mixer::move_app(&k, &from, &to));
    panel.on_app_also(|k, d, on| mixer::also(&k, &d, on));
    panel.on_settings(|| {
        close();
        options();
    });
    panel.on_dismiss(close);
    MX.with(|c| *c.borrow_mut() = Some(Mx { panel, devices, peaks, on, open: false, opening: false, closed: None, height: 0.0, watch: slint::Timer::default() }));
    true
}

/// Its page in Tools.
pub fn options() {
    super::with(|u| {
        u.show();
        u.st().set_tool_sel(15);
        u.go("tools", "");
    });
}

/// An app as it is on this device, or on its own one.
fn app(key: &str, device: Option<&str>) -> Option<mixer::App> {
    mixer::state().into_iter().filter(|d| device.is_none_or(|x| d.id == x)).flat_map(|d| d.apps).find(|a| a.key == key && (device.is_some() || !a.copy))
}

/// One turn of the wheel: 2%, or 10% past 100, and a stop right at 100.
pub fn stepped(v: f32, n: i32) -> f32 {
    let now = (v * 100.0).round();
    let past = now > 100.0 || (now == 100.0 && n > 0);
    let next = now + n as f32 * if past { 10.0 } else { 2.0 };
    if (now < 100.0) == (next > 100.0) && now != 100.0 { 1.0 } else { next / 100.0 }
}

fn open(u: &mut Ui) {
    fill(u);
    let hwnd = with_mx(|m| {
        m.opening = false;
        m.open = true;
        let t = m.panel.global::<Theme>();
        let style = {
            let s = crate::app::app().store.lock().unwrap();
            let name = s.setting_str("UiTheme");
            super::settings::THEMES.iter().position(|t| *t == name).unwrap_or(0) as i32
        };
        t.set_style(style);
        t.set_rtl(crate::i18n::is_arabic());
        m.height = 0.0;
        place(m);
        let _ = m.panel.show();
        statsbar::decorate(m.panel.window(), true);
        let hwnd = statsbar::hwnd_of(m.panel.window());
        unsafe {
            let _ = SetForegroundWindow(HWND(hwnd as _));
        }
        hwnd
    });
    let Some(hwnd) = hwnd else { return };
    // Closes when something else is clicked (once it had the focus).
    let seen = std::cell::Cell::new(false);
    let since = Instant::now();
    with_mx(|m| {
        m.watch.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            let front = unsafe { GetForegroundWindow() }.0 as isize;
            if front == hwnd {
                seen.set(true);
            } else if seen.get() || since.elapsed() > Duration::from_millis(1500) {
                close();
            }
        });
    });
}

fn close() {
    let _ = slint::invoke_from_event_loop(|| {
        with_mx(|m| {
            if m.open || m.opening {
                m.open = false;
                m.opening = false;
                m.closed = Some(Instant::now());
                m.panel.set_naming(Default::default());
                m.panel.invoke_spread_close();
                m.watch.stop();
                let _ = m.panel.hide();
                mixer::show(false);
            }
        });
    });
}

/// Made ahead of its first opening, when its icon is on.
pub fn ready(u: &mut Ui) {
    if super::traytools::chosen(u).iter().any(|x| x == "mixer") {
        build();
    }
    changed(u);
}

/// Something changed (Event::Mixer; 30 times a second while it's open).
pub fn changed(u: &mut Ui) {
    mixer::TOLD.store(false, std::sync::atomic::Ordering::Relaxed);
    let main = mixer::main_volume();
    if ICON.with(|i| i.replace(main)) != main {
        super::traytools::sync(u);
    }
    super::traymenu::changed(u);
    if with_mx(|m| m.opening).unwrap_or(false) {
        open(u);
    } else if with_mx(|m| m.open).unwrap_or(false) {
        fill(u);
        with_mx(place);
    }
}

/// The devices as they are now (made-up ones in a development picture).
pub fn devices() -> Vec<mixer::Device> {
    if !DEMO.with(|d| d.get()) {
        return mixer::state();
    }
    let mut v = demo();
    if let (Some((volume, mute)), Some(d)) = (DEMO_MAIN.with(|m| m.get()), v.iter_mut().find(|d| d.main && !d.mic)) {
        (d.volume, d.mute) = (volume, mute);
    }
    v.iter_mut().for_each(mixer::dress);
    v
}

pub fn set_volume(d: &mixer::Device, v: f32) {
    if !demo_set(v, d.mute && v == 0.0) {
        mixer::volume(&d.id, v);
    }
}

pub fn set_mute(d: &mixer::Device, on: bool) {
    if !demo_set(d.volume, on) {
        mixer::mute(&d.id, on);
    }
}

/// In a development picture nothing of the PC's own is touched.
fn demo_set(volume: f32, mute: bool) -> bool {
    if DEMO.with(|d| d.get()) {
        DEMO_MAIN.with(|m| m.set(Some((volume, mute))));
        super::with(|u| super::traymenu::changed(u));
        return true;
    }
    false
}

pub fn demo_on() {
    DEMO.with(|d| d.set(true));
}

fn percent(v: f32) -> i32 {
    (v * 100.0).round() as i32
}

/// The rows, changed in place: a slider being held stays the one it is.
fn fill(u: &mut Ui) {
    let mut state = devices();
    ONLY.with(|o| {
        if !o.borrow().is_empty() {
            state.iter_mut().for_each(|d| d.apps.retain(|a| a.key.contains(o.borrow().as_str())));
        }
    });
    // The list of one app's devices.
    let listed = with_mx(|m| m.panel.get_spread_key()).unwrap_or_default();
    let on: Vec<bool> = state.iter().map(|d| d.apps.iter().any(|a| a.key == listed.as_str())).collect();
    let speakers = state.iter().filter(|d| !d.mic).count() as i32;
    let keys: Vec<String> = state.iter().flat_map(|d| d.apps.iter().filter(|a| a.copy).map(|a| a.key.clone())).collect();
    let peaks: Vec<f32> = state.iter().map(|d| d.peak.min(1.0)).collect();
    let rows: Vec<(MixDevice, Vec<MixApp>)> = state
        .into_iter()
        .map(|d| {
            let apps = d
                .apps
                .into_iter()
                .map(|a| {
                    let system = a.key == mixer::SYSTEM;
                    let icon = u.icon(&a.path);
                    MixApp {
                        name: if system { tr("System sounds") } else { a.name }.into(),
                        has_icon: icon.is_some(),
                        icon: icon.unwrap_or_default(),
                        volume: percent(a.volume),
                        mute: a.mute,
                        peak: a.peak.min(1.0),
                        auto: a.auto,
                        gain: if a.auto && a.playing && !a.mute { crate::trf!("{} dB automatic", format!("{:+.0}", a.gain).replace("-0", "0").replace("+0", "0")) } else { String::new() }.into(),
                        pinned: a.pinned,
                        away: a.away,
                        playing: a.playing,
                        blocked: a.blocked,
                        copy: a.copy,
                        shared: keys.contains(&a.key),
                        fault: a.fault,
                        system,
                        key: a.key.into(),
                    }
                })
                .collect();
            let row = MixDevice {
                id: d.id.into(),
                name: d.name.into(),
                given: d.given.into(),
                about: d.about.into(),
                kind: if d.mic { 2 } else { d.headphones as i32 },
                main: d.main,
                volume: percent(d.volume),
                mute: d.mute,
                apps: ModelRc::default(),
            };
            (row, apps)
        })
        .collect();
    with_mx(|m| {
        let same = m.devices.row_count() == rows.len()
            && m.devices.iter().zip(&rows).all(|(old, (new, apps))| old.id == new.id && old.apps.row_count() == apps.len() && old.apps.iter().zip(apps).all(|(a, b)| a.key == b.key));
        // Nothing moves away under the pointer that holds it.
        if !same && m.panel.get_busy() {
            return;
        }
        put(&m.peaks, peaks);
        m.panel.set_speakers(speakers);
        if !listed.is_empty() && !on.contains(&true) {
            // The app has ended.
            m.panel.invoke_spread_close();
        }
        put(&m.on, on);
        while m.devices.row_count() > rows.len() {
            m.devices.remove(m.devices.row_count() - 1);
        }
        for (i, (mut row, apps)) in rows.into_iter().enumerate() {
            let old = m.devices.row_data(i);
            row.apps = match &old {
                Some(o) if o.id == row.id => o.apps.clone(),
                _ => ModelRc::new(VecModel::<MixApp>::default()),
            };
            if let Some(list) = row.apps.as_any().downcast_ref::<VecModel<MixApp>>() {
                while list.row_count() > apps.len() {
                    list.remove(list.row_count() - 1);
                }
                for (j, a) in apps.into_iter().enumerate() {
                    match list.row_data(j) {
                        Some(x) if x == a => {}
                        Some(_) => list.set_row_data(j, a),
                        None => list.push(a),
                    }
                }
            }
            match old {
                Some(o) if o == row => {}
                Some(_) => m.devices.set_row_data(i, row),
                None => m.devices.push(row),
            }
        }
    });
}

/// Changes only what is different: the rest isn't drawn again.
fn put<T: Clone + PartialEq + 'static>(model: &VecModel<T>, now: Vec<T>) {
    if model.row_count() != now.len() {
        return model.set_vec(now);
    }
    for (i, x) in now.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&x) {
            model.set_row_data(i, x);
        }
    }
}

/// Its height, and over the icon (or the clock), on the taskbar's edge.
fn place(m: &mut Mx) {
    let cards: Vec<f32> = m.devices.iter().map(|d| 84.0 + d.apps.row_count() as f32 * 44.0 + if d.apps.row_count() > 0 { 9.0 } else { 0.0 }).collect();
    let want: f32 = 52.0 + cards.iter().sum::<f32>() + 10.0 * cards.len().saturating_sub(1) as f32 + 38.0;
    let at = super::traytools::place("mixer").or_else(clock).unwrap_or(POINT { x: i32::MIN, y: 0 });
    let (wa, scale) = statsbar::monitor_of(at);
    let gap = (8.0 * scale) as i32;
    let lh = want.min((wa.bottom - wa.top - 2 * gap) as f32 / scale);
    if m.height == lh {
        return;
    }
    m.height = lh;
    let (w, h) = ((WIDTH * scale) as i32, (lh * scale) as i32);
    let x = (at.x.max(wa.left) - w / 2).clamp(wa.left + gap, (wa.right - w - gap).max(wa.left));
    let y = if at.y < wa.top { wa.top + gap } else { wa.bottom - h - gap };
    m.panel.window().set_size(slint::LogicalSize::new(WIDTH, lh));
    if !DEMO.with(|d| d.get()) {
        m.panel.window().set_position(slint::PhysicalPosition::new(x, y));
    }
}

/// The middle of the taskbar's corner with the clock.
fn clock() -> Option<POINT> {
    use windows::core::w;
    unsafe {
        let bar = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let corner = FindWindowExW(Some(bar), None, w!("TrayNotifyWnd"), None).ok()?;
        let mut r = RECT::default();
        GetWindowRect(corner, &mut r).ok()?;
        Some(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 })
    }
}

// ---------------------------------------------------------------- pictures

thread_local! {
    static DEMO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DEMO_MAIN: std::cell::Cell<Option<(f32, bool)>> = const { std::cell::Cell::new(None) };
    /// Only the app with this in its path is shown.
    static ONLY: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Made-up devices for a development picture.
fn demo() -> Vec<mixer::Device> {
    let app = |key: &str, name: &str, path: &str, volume: f32, peak: f32| mixer::App { key: key.into(), name: name.into(), path: path.into(), volume, peak, playing: peak > 0.0, ..Default::default() };
    let dev = |id: &str, name: &str, about: &str, volume: f32, peak: f32, apps: Vec<mixer::App>| mixer::Device { id: id.into(), name: name.into(), about: about.into(), volume, peak, apps, ..Default::default() };
    vec![
        mixer::Device {
            main: true,
            ..dev(
                "a",
                "Speakers",
                "Realtek(R) Audio",
                0.62,
                0.3,
                vec![
                    mixer::App { pinned: true, ..app("b", "Microsoft Edge", r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", 0.8, 0.35) },
                    mixer::App { auto: true, gain: 6.2, ..app("c", "Notepad", r"C:\Windows\System32\notepad.exe", 1.0, 0.2) },
                    app("d", "A quiet game with a long name", r"C:\Windows\explorer.exe", 2.2, 0.5),
                    app(mixer::SYSTEM, "", "", 0.5, 0.0),
                ],
            )
        },
        mixer::Device {
            headphones: true,
            ..dev(
                "b",
                "Headphones",
                "USB Audio",
                0.4,
                0.1,
                vec![mixer::App { copy: true, ..app("c", "Notepad", r"C:\Windows\System32\notepad.exe", 0.45, 0.2) }, mixer::App { pinned: true, away: true, mute: true, ..app("e", "Command Prompt", r"C:\Windows\System32\cmd.exe", 0.6, 0.0) }, mixer::App { blocked: true, ..app("f", "Launcher", r"C:\Windows\regedit.exe", 1.4, 0.0) }],
            )
        },
        dev("c", "Living room TV", "HDMI Audio", 0.5, 0.0, vec![]),
        mixer::Device { mic: true, main: true, ..dev("m", "Microphone", "BY-V", 0.9, 0.05, vec![]) },
    ]
}

/// `--shot mixer <png> [ar] [real[:name]]`: made-up devices, or with `real` the
/// ones there are (and one app only); INPUTFORGE_CLICKS happen on the panel.
pub fn shot(u: &mut Ui, out: String, arg: &str) {
    let real = arg.starts_with("real");
    ONLY.with(|o| *o.borrow_mut() = arg.split_once(':').map(|x| x.1.to_string()).unwrap_or_default());
    DEMO.with(|d| d.set(!real));
    if !build() {
        return crate::end();
    }
    mixer::show(real);
    slint::Timer::single_shot(Duration::from_millis(1200), || super::with(|u| changed_shot(u)));
    let wait = super::clicks(2600, |f| {
        with_panel(f);
    });
    let _ = u;
    slint::Timer::single_shot(Duration::from_millis(wait), move || {
        with_panel(&|w| match w.take_snapshot() {
            Ok(img) => {
                let _ = std::fs::write(&out, crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes()));
            }
            Err(e) => eprintln!("snapshot: {e}"),
        });
        if real {
            let mut t = String::new();
            for d in mixer::state() {
                t += &format!("{}{} | {} | {}% mute {} peak {:.4}\n", if d.main { "* " } else { "  " }, d.name, d.about, percent(d.volume), d.mute, d.peak);
                for a in d.apps.iter().filter(|a| ONLY.with(|o| a.key.contains(o.borrow().as_str()))) {
                    t += &format!("      {} {}% mute {} peak {:.4} auto {} ({:+.1} dB) pinned {} playing {} blocked {} copy {} fault {}\n", a.name, percent(a.volume), a.mute, a.peak, a.auto, a.gain, a.pinned, a.playing, a.blocked, a.copy, a.fault);
                }
            }
            let _ = std::fs::write(out.replace(".png", ".txt"), t);
        }
        crate::end();
    });
}

fn changed_shot(u: &mut Ui) {
    // Its icons come from another thread: twice.
    fill(u);
    with_mx(|m| {
        m.panel.window().set_position(slint::LogicalPosition::new(-4000.0, -4000.0));
        let t = m.panel.global::<Theme>();
        t.set_rtl(crate::i18n::is_arabic());
        place(m);
        let _ = m.panel.show();
        m.open = true;
    });
    slint::Timer::single_shot(Duration::from_millis(900), || super::with(fill));
}

/// The panel's window, without holding on to it: a click calls back here.
fn with_panel(f: &dyn Fn(&slint::Window)) {
    if let Some(p) = with_mx(|m| m.panel.clone_strong()) {
        f(p.window());
    }
}

#[cfg(test)]
mod tests {
    use super::stepped;

    #[test]
    fn wheel_stops_at_100() {
        let go = |v: i32, n| (stepped(v as f32 / 100.0, n) * 100.0).round() as i32;
        assert_eq!([go(50, 1), go(50, -1), go(99, 1), go(100, 1), go(100, -1), go(105, -1), go(110, -1), go(120, 1)], [52, 48, 100, 110, 98, 100, 100, 130]);
    }
}
