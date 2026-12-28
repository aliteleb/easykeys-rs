//! The recorder's part of the Tools page: its options, what's being recorded
//! now, and the recordings to play, copy, cut, rename and clear.

use super::{Api, RecRow, Ui, spawn, with};
use crate::i18n::tr;
use crate::recorder::preview::Preview;
use crate::recorder::shelf::{self, Take};
use crate::recorder::{self as rec, files};
use serde_json::json;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How many recordings the list starts with, and "Show more" adds.
const PAGE: usize = 25;
/// The recorder's number in the tools list.
const TOOL: i32 = 13;
/// "How light": size, pictures a second and clearness together.
const PRESETS: [(i64, i64, i64); 3] = [(0, 0, 0), (1, 2, 1), (2, 3, 2)];

type Pixels = SharedPixelBuffer<Rgba8Pixel>;

pub struct State {
    shown: usize,
    /// Every recording in the folder, newest first.
    takes: Vec<Take>,
    /// How long each file is, and a video's small picture, once read.
    lengths: HashMap<shelf::File, f64>,
    thumbs: HashMap<shelf::File, Image>,
    /// The open recording's length, and what plays it.
    secs: f64,
    player: Option<Preview>,
    /// Stops drawing the sound of one that isn't open any more.
    drawing: Arc<AtomicBool>,
    tick: slint::Timer,
    /// Looks at the folder now and then: when it last changed.
    look: slint::Timer,
    folder: Option<std::time::SystemTime>,
    levels: (f32, f32),
    /// Development: open the first one for a picture.
    shot: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            shown: PAGE,
            takes: Vec::new(),
            lengths: HashMap::new(),
            thumbs: HashMap::new(),
            secs: 0.0,
            player: None,
            drawing: Default::default(),
            tick: Default::default(),
            look: Default::default(),
            folder: None,
            levels: (0.0, 0.0),
            shot: false,
        }
    }
}

fn on_page(u: &Ui) -> bool {
    u.page == "tools" && u.st().get_tool_sel() == TOOL
}

/// Tools › Recorder › Recordings, from the menu next to the clock.
pub fn open_list(u: &mut Ui) {
    u.show();
    u.st().set_tool_sel(TOOL);
    u.st().set_rec_tab(1);
    u.go("tools", "");
    refresh(u);
}

/// The options (with every other tool's, when the page is drawn).
pub fn render(u: &mut Ui) {
    let c = rec::cfg();
    let names = ["Start or Stop Recording", "Save Last Minutes"];
    let suggest = names.iter().any(|n| super::tools::first_use(u, n).is_empty());
    let st = &u.doc["settings"];
    let int = |k: &str, d: i64| st[k].as_i64().unwrap_or(d) as i32;
    let video = (int("RecVidSize", 1), int("RecVidFps", 2), int("RecVidQuality", 1));
    let (what, format, quality, sound) = (int("RecWhat", 0), int("RecFormat", 0), int("RecQuality", 1), int("RecVidSound", 0));
    let copy_what = int("RecCopyWhat", 0);
    let s = u.st();
    s.set_rec_keep(c.keep);
    s.set_rec_minutes(c.minutes as i32);
    s.set_rec_mb(rec::memory_mb(&c) as i32);
    s.set_rec_what(what);
    s.set_rec_split(c.save.split);
    s.set_rec_format(format);
    s.set_rec_quality(quality);
    s.set_rec_screen(c.screen);
    s.set_rec_keep_screen(c.keep_screen);
    s.set_rec_keep_calm(c.calm);
    s.set_rec_vid_size(video.0);
    s.set_rec_vid_fps(video.1);
    s.set_rec_vid_quality(video.2);
    s.set_rec_vid_preset(PRESETS.iter().position(|p| (p.0 as i32, p.1 as i32, p.2 as i32) == video).map_or(-1, |i| i as i32));
    s.set_rec_vid_pointer(c.quality.pointer);
    s.set_rec_vid_sound(sound);
    s.set_rec_vid_mb(rec::video_mb_hour(&c) as i32);
    s.set_rec_copy(c.copy);
    s.set_rec_copy_what(copy_what);
    s.set_rec_history(c.history);
    s.set_rec_clean(c.clean as i32);
    s.set_rec_folder(format!("\u{200E}{}\u{200E}", c.save.folder.display()).into());
    s.set_rec_suggest(suggest);
    live(u);
}

/// An option changed on the page.
pub fn set(u: &mut Ui, key: &str, v: i32) {
    if key == "rec-vid-preset" {
        let p = PRESETS[v.clamp(0, 2) as usize];
        for (k, v) in [("RecVidSize", p.0), ("RecVidFps", p.1), ("RecVidQuality", p.2)] {
            super::settings::set(u, k.into(), json!(v));
        }
        return;
    }
    let (name, value) = match key {
        "rec-what" => ("RecWhat", json!(v.clamp(0, 2))),
        "rec-split" => ("RecSplit", json!(v != 0)),
        "rec-format" => ("RecFormat", json!(v.clamp(0, 5))),
        "rec-quality" => ("RecQuality", json!(v.clamp(0, 2))),
        "rec-minutes" => ("RecMinutes", json!(v.clamp(0, rec::MINUTES.len() as i32 - 1))),
        "rec-keep" => ("RecKeep", json!(v != 0)),
        "rec-screen" => ("RecScreen", json!(v != 0)),
        "rec-keep-screen" => ("RecKeepScreen", json!(v != 0)),
        "rec-keep-calm" => ("RecKeepCalm", json!(v != 0)),
        "rec-vid-size" => ("RecVidSize", json!(v.clamp(0, 2))),
        "rec-vid-fps" => ("RecVidFps", json!(v.clamp(0, 3))),
        "rec-vid-quality" => ("RecVidQuality", json!(v.clamp(0, 2))),
        "rec-vid-pointer" => ("RecVidPointer", json!(v != 0)),
        "rec-vid-sound" => ("RecVidSound", json!(v.clamp(0, 2))),
        "rec-copy" => ("RecCopy", json!(v != 0)),
        "rec-copy-what" => ("RecCopyWhat", json!(v.clamp(0, 2))),
        "rec-history" => ("RecHistory", json!(v != 0)),
        "rec-clean" => ("RecClean", json!(v.clamp(0, rec::CLEAN_DAYS.len() as i32 - 1))),
        _ => return,
    };
    super::settings::set(u, name.into(), value);
}

/// It started, stopped or saved something.
pub fn changed(u: &mut Ui) {
    live(u);
    if on_page(u) {
        refresh(u);
    }
}

// ---------------------------------------------------------------- what's going on now

/// Shows the time, the levels, the playing position and a video's picture,
/// and keeps doing so while any of them moves and the page is in front.
fn live(u: &mut Ui) {
    let now = rec::state();
    let (pc, mic) = rec::levels();
    // Quiet sounds show too (a square root), and the bar falls slowly.
    let shown = |new: f32, old: f32| new.sqrt().max(old * 0.8);
    u.rec.levels = (shown(pc, u.rec.levels.0), shown(mic, u.rec.levels.1));
    let playing = position(u);
    if let Some((w, h, rgba)) = u.rec.player.as_ref().and_then(|p| p.picture()) {
        u.st().set_rec_picture(Image::from_rgba8(Pixels::clone_from_slice(&rgba, w, h)));
    }
    let s = u.st();
    s.set_rec_on(now.recording);
    s.set_rec_live_screen(now.screen);
    s.set_rec_time(rec::clock(now.secs).into());
    s.set_rec_pc(u.rec.levels.0);
    s.set_rec_mic(u.rec.levels.1);
    s.set_rec_held(format!("\u{200E}{} · {:.0} MB\u{200E}", rec::clock(now.held as f64), now.held_mb).into());
    let visible = on_page(u) && !super::main_hwnd().0.is_null();
    // An open video can show a new picture without playing (a jump).
    let video = u.rec.player.is_some() && s.get_rec_has_picture();
    if visible && (now.recording || now.keeping || playing || video) {
        let every = Duration::from_millis(if playing && video { 30 } else if playing || video { 50 } else { 100 });
        if !u.rec.tick.running() || u.rec.tick.interval() != every {
            u.rec.tick.start(slint::TimerMode::Repeated, every, || with(live));
        }
    } else {
        u.rec.tick.stop();
    }
    if !visible {
        u.rec.look.stop();
    } else if !u.rec.look.running() {
        u.rec.look.start(slint::TimerMode::Repeated, Duration::from_secs(2), || with(look));
    }
}

/// Files that came, went or got another name in Explorer show in the list
/// too, without leaving the page.
fn look(u: &mut Ui) {
    if !on_page(u) || super::main_hwnd().0.is_null() {
        return u.rec.look.stop();
    }
    spawn(
        || std::fs::metadata(rec::cfg().save.folder).and_then(|m| m.modified()).ok(),
        |u, at| {
            if at != u.rec.folder {
                u.rec.folder = at;
                refresh(u);
            }
        },
    );
}

/// Follows the player; true while it plays.
fn position(u: &mut Ui) -> bool {
    let playing = u.st().get_rec_playing();
    if !playing || u.rec.secs <= 0.0 {
        return playing;
    }
    let Some((at, stopped)) = u.rec.player.as_ref().and_then(|p| p.position()) else { return false };
    let at = at / u.rec.secs;
    let (a, b) = (u.st().get_rec_a() as f64, u.st().get_rec_b() as f64);
    // At the end (or the end of the part), back to where it starts.
    if at >= b.min(0.9995) || (stopped && at > 0.98) {
        if let Some(p) = &u.rec.player {
            p.pause();
        }
        seek(u, a);
        u.st().set_rec_playing(false);
        return false;
    }
    let text = rec::clock(at * u.rec.secs);
    u.st().set_rec_pos(at as f32);
    u.st().set_rec_pos_text(text.into());
    true
}

fn seek(u: &mut Ui, at: f64) {
    let at = at.clamp(0.0, 1.0);
    if let Some(p) = &u.rec.player {
        p.seek(at * u.rec.secs);
    }
    u.st().set_rec_pos(at as f32);
    u.st().set_rec_pos_text(rec::clock(at * u.rec.secs).into());
}

// ---------------------------------------------------------------- the list

fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// The day it was made ("Today", "Yesterday" or the date) and the time, as
/// the user's Windows writes them.
fn when(time: u64) -> (String, String) {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::Globalization::{DATE_LONGDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    use windows::core::{HSTRING, PCWSTR};
    let local = |t: u64| {
        let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
        let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        unsafe {
            let _ = FileTimeToSystemTime(&ft, &mut utc);
            let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut t);
        }
        t
    };
    let day = |t: &SYSTEMTIME| (t.wYear, t.wMonth, t.wDay);
    let (t, now) = (local(time), shelf::now());
    let text = |buf: &[u16], n: i32| String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
    let mut buf = [0u16; 128];
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&t), None, Some(&mut buf)) };
    let hour = text(&buf, n);
    let day_text = if day(&t) == day(&local(now)) {
        tr("Today")
    } else if day(&t) == day(&local(now - 86_400 * 10_000_000)) {
        tr("Yesterday")
    } else {
        // In InputForge's language.
        let lang = HSTRING::from(if crate::i18n::is_arabic() { "ar-EG" } else { "en-US" });
        let n = unsafe { GetDateFormatEx(&lang, DATE_LONGDATE, Some(&t), None, Some(&mut buf), None) };
        text(&buf, n)
    };
    (day_text, hour)
}

/// "14:30 · 7.2 MB · MP4 + MP3".
fn sub(t: &Take, hour: &str) -> String {
    let mut kinds: Vec<String> = t.files.iter().map(|f| f.path.extension().unwrap_or_default().to_string_lossy().to_uppercase()).collect();
    kinds.dedup();
    let two = if t.sounds().count() > 1 { format!(" × {}", t.sounds().count()) } else { String::new() };
    format!("\u{200E}{hour}\u{200E}  ·  \u{200E}{}\u{200E}  ·  \u{200E}{}{two}\u{200E}", size_text(t.size()), kinds.join(" + "))
}

/// Is it of the kind picked above the list: 0 any, 1 sound, 2 screen?
fn of_kind(t: &Take, filter: i32) -> bool {
    filter == 0 || t.video().is_some() == (filter == 2)
}

/// Puts the recordings (of the kind picked) in the list.
fn show(u: &mut Ui) {
    let filter = u.st().get_rec_filter();
    let count = u.rec.takes.iter().filter(|t| of_kind(t, filter)).count();
    let mut last = String::new();
    let rows: Vec<RecRow> = u
        .rec
        .takes
        .iter()
        .filter(|t| of_kind(t, filter))
        .take(u.rec.shown)
        .map(|t| {
            let (day, hour) = when(t.time());
            let new = day != last;
            last = day.clone();
            let thumb = u.rec.thumbs.get(t.main());
            RecRow {
                path: t.main().path.to_string_lossy().as_ref().into(),
                name: t.name.as_str().into(),
                sub: sub(t, &hour).into(),
                time: u.rec.lengths.get(t.main()).map(|s| rec::clock(*s)).unwrap_or_default().into(),
                day: if new { day.into() } else { Default::default() },
                video: t.video().is_some(),
                has_thumb: thumb.is_some(),
                thumb: thumb.cloned().unwrap_or_default(),
            }
        })
        .collect();
    u.lists.recs.set(rows);
    u.st().set_rec_more(count > u.rec.shown);
    let all = &u.rec.takes;
    let old = |days: u64| {
        let v = shelf::older(all, days);
        if v.is_empty() { String::new() } else { format!("\u{200E}{} · {}\u{200E}", v.len(), size_text(v.iter().map(|t| t.size()).sum())) }
    };
    let s = u.st();
    s.set_rec_total(all.len() as i32);
    s.set_rec_size(crate::trf!("{} in all", format!("\u{200E}{}\u{200E}", size_text(all.iter().map(|t| t.size()).sum()))).into());
    s.set_rec_old_week(old(7).into());
    s.set_rec_old_month(old(30).into());
}

fn refresh(_: &mut Ui) {
    let folder = rec::cfg().save.folder;
    spawn(
        move || shelf::takes(&folder),
        |u, takes| {
            // The open one is gone (deleted or moved outside InputForge).
            let open = u.st().get_rec_open();
            if !open.is_empty() && !takes.iter().any(|t| t.main().path.as_os_str() == open.as_str()) {
                close(u);
            }
            u.rec.takes = takes;
            show(u);
            read_more(u);
        },
    );
}

/// Reads how long the ones in the list are, and the videos' small pictures.
fn read_more(u: &mut Ui) {
    let filter = u.st().get_rec_filter();
    let want: Vec<(shelf::File, bool, bool)> = u
        .rec
        .takes
        .iter()
        .filter(|t| of_kind(t, filter))
        .take(u.rec.shown)
        .map(|t| t.main())
        .map(|f| (f.clone(), !u.rec.lengths.contains_key(f), f.is_video() && !u.rec.thumbs.contains_key(f)))
        .filter(|w| w.1 || w.2)
        .collect();
    if want.is_empty() {
        return opened_for_shot(u);
    }
    spawn(
        move || {
            files::start();
            // Several at a time: a folder of long videos shows sooner.
            std::thread::scope(|s| {
                let jobs: Vec<_> = want
                    .chunks(want.len().div_ceil(4))
                    .map(|part| {
                        s.spawn(move || {
                            files::start();
                            part.iter().map(|(f, l, t)| (f.clone(), if *l { files::duration(&f.path) } else { None }, if *t { thumb(&f.path) } else { None })).collect::<Vec<_>>()
                        })
                    })
                    .collect();
                jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect::<Vec<_>>()
            })
        },
        |u, found: Vec<(shelf::File, Option<f64>, Option<Pixels>)>| {
            for (f, secs, px) in found {
                if let Some(p) = px {
                    u.rec.thumbs.insert(f.clone(), Image::from_rgba8(p));
                }
                if let Some(s) = secs {
                    u.rec.lengths.insert(f, s);
                }
            }
            show(u);
            opened_for_shot(u);
        },
    );
}

/// A small picture of a video, the one Explorer shows.
fn thumb(p: &Path) -> Option<Pixels> {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&windows::core::HSTRING::from(p.as_os_str()), None).ok()?;
        let bmp = item.GetImage(SIZE { cx: 160, cy: 96 }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let mut b = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as _));
        let (w, h) = (b.bmWidth.max(1), b.bmHeight.abs().max(1));
        let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let rows = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(bmp.into());
        if rows == 0 {
            return None;
        }
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        Some(Pixels::clone_from_slice(&px, w as u32, h as u32))
    }
}

fn opened_for_shot(u: &mut Ui) {
    if std::mem::take(&mut u.rec.shot)
        && let Some(p) = u.rec.takes.first().map(|t| t.main().path.to_string_lossy().to_string())
    {
        open_one(u, &p, false);
        u.st().set_rec_a(0.25);
        u.st().set_rec_b(0.7);
        seek(u, 0.45);
        part_text(u);
    }
}

/// A development picture of the list with a recording open.
pub fn shot(u: &mut Ui) {
    u.rec.shot = true;
    u.st().set_rec_tab(1);
    refresh(u);
}

fn take_of(u: &Ui, path: &str) -> Option<Take> {
    u.rec.takes.iter().find(|t| t.main().path.as_os_str() == path).cloned()
}

// ---------------------------------------------------------------- the open recording

/// Closes the open recording and stops its sound.
pub fn close(u: &mut Ui) {
    u.rec.drawing.store(true, Ordering::Relaxed);
    if let Some(p) = u.rec.player.take() {
        // Closing waits for the sound to stop; not on this thread.
        std::thread::spawn(move || p.close());
    }
    let s = u.st();
    s.set_rec_open("".into());
    s.set_rec_playing(false);
    s.set_rec_has_picture(false);
    s.set_rec_picture(Image::default());
    s.set_rec_renaming("".into());
    s.set_rec_cutting(false);
}

/// Before InputForge ends: Windows' player holds the program back for
/// minutes when it's still open then.
pub fn leave(u: &mut Ui) {
    if let Some(p) = u.rec.player.take() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            p.close();
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

fn open_one(u: &mut Ui, path: &str, play: bool) {
    close(u);
    let Some(take) = take_of(u, path) else { return };
    let secs = u.rec.lengths.get(take.main()).copied().unwrap_or(0.0);
    u.rec.secs = secs;
    let stop = Arc::new(AtomicBool::new(false));
    u.rec.drawing = stop.clone();
    let s = u.st();
    s.set_rec_wave_ready(false);
    s.set_rec_pos(0.0);
    s.set_rec_a(0.0);
    s.set_rec_b(1.0);
    s.set_rec_pos_text(rec::clock(0.0).into());
    s.set_rec_length(rec::clock(secs).into());
    s.set_rec_has_picture(take.video().is_some());
    s.set_rec_open(path.into());
    // What draws the sound: the first sound file, or the video.
    let sound = take.sounds().next().unwrap_or(take.main()).path.clone();
    let p = path.to_string();
    spawn(
        move || Preview::open(&take),
        move |u, r: windows::core::Result<Preview>| match r {
            // Another one was opened meanwhile.
            Ok(m) if u.st().get_rec_open() != p.as_str() => {
                std::thread::spawn(move || m.close());
            }
            Ok(m) => {
                u.rec.player = Some(m);
                let at = u.st().get_rec_pos() as f64;
                if at > 0.0 {
                    seek(u, at);
                }
                if play {
                    toggle_play(u);
                }
                live(u);
            }
            Err(e) => u.toast(&crate::trf!("Can't play it: {}", e.message()), 2),
        },
    );
    let p = path.to_string();
    spawn(
        // (A video without sound shows a flat line.)
        move || draw(&files::peaks(&sound, BARS, &|| stop.load(Ordering::Relaxed)).unwrap_or_else(|_| vec![0.0; BARS])),
        move |u, px| {
            if u.st().get_rec_open() == p.as_str() {
                u.st().set_rec_wave(Image::from_rgba8(px));
                u.st().set_rec_wave_ready(true);
            }
        },
    );
}

const BARS: usize = 240;

/// The sound as rounded bars, white (the page colors them).
fn draw(v: &[f32]) -> Pixels {
    const STEP: usize = 6;
    const H: usize = 112;
    let (w, top) = (v.len() * STEP, v.iter().cloned().fold(0.0f32, f32::max).max(0.01));
    let mut px = Pixels::new(w as u32, H as u32);
    let out = px.make_mut_slice();
    for (i, p) in v.iter().enumerate() {
        let h = (((p / top).sqrt() * (H as f32 - 8.0)) as usize).max(4) / 2 * 2;
        for y in (H - h) / 2..(H + h) / 2 {
            for x in 1..STEP - 1 {
                let corner = (x == 1 || x == STEP - 2) && (y == (H - h) / 2 || y == (H + h) / 2 - 1);
                out[y * w + i * STEP + x] = Rgba8Pixel { r: 255, g: 255, b: 255, a: if corner { 90 } else { 255 } };
            }
        }
    }
    px
}

fn toggle_play(u: &mut Ui) {
    if u.rec.player.is_none() {
        return;
    }
    if u.st().get_rec_playing() {
        if let Some(p) = &u.rec.player {
            p.pause();
        }
        u.st().set_rec_playing(false);
    } else {
        let (a, b, at) = (u.st().get_rec_a(), u.st().get_rec_b(), u.st().get_rec_pos());
        if at < a || at >= b - 0.001 {
            seek(u, a as f64);
        }
        if let Some(p) = &u.rec.player {
            p.play();
        }
        u.st().set_rec_playing(true);
    }
    live(u);
}

fn part_text(u: &Ui) {
    let s = u.st();
    s.set_rec_part(rec::clock((s.get_rec_b() - s.get_rec_a()) as f64 * u.rec.secs).into());
}

/// Saves the part between the handles as a new recording; the old one stays.
fn cut(u: &mut Ui, path: &str) {
    let (a, b) = (u.st().get_rec_a() as f64 * u.rec.secs, u.st().get_rec_b() as f64 * u.rec.secs);
    let Some(take) = take_of(u, path) else { return };
    if b - a < 0.05 || u.st().get_rec_cutting() {
        return;
    }
    u.st().set_rec_cutting(true);
    spawn(
        move || shelf::cut(&take, a, b),
        |u, r| {
            u.st().set_rec_cutting(false);
            match r {
                Ok(()) => u.toast(&tr("The part was saved as a new recording"), 1),
                Err(e) => u.toast(&crate::trf!("Couldn't save the part: {}", e), 2),
            }
            refresh(u);
        },
    );
}

// ---------------------------------------------------------------- copying and files

/// Copies the video, the sound or both, to paste in a chat or a folder.
fn copy(u: &mut Ui, path: &str, what: usize) {
    let Some(take) = take_of(u, path) else { return };
    let c = rec::cfg();
    // The sound is only inside the video: taken out first.
    let make = what != 0 && take.video().is_some() && take.sounds().next().is_none();
    if make {
        u.toast(&tr("Taking the sound out of the video…"), 0);
    }
    spawn(
        move || {
            let mut paths = take.paths();
            if make {
                paths.extend(shelf::sound_files(&take, &c.save)?);
            }
            Ok(crate::clips::copy_files(&rec::pick(&paths, what), c.history))
        },
        move |u, r: Result<bool, String>| {
            match r {
                Ok(true) => u.toast(&tr("Copied: paste it anywhere."), 1),
                Ok(false) => u.toast(&tr("Another program is using the clipboard. Try again."), 2),
                Err(e) => u.toast(&crate::trf!("Couldn't take the sound out: {}", e), 2),
            }
            if make {
                refresh(u);
            }
        },
    );
}

fn rename(u: &mut Ui, path: &str, name: &str) {
    let name: String = name.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).collect();
    let name = name.trim().trim_end_matches('.').to_string();
    let Some(take) = take_of(u, path) else { return };
    if name.is_empty() || take.name == name {
        u.st().set_rec_renaming("".into());
        return;
    }
    close(u);
    let to = name.clone();
    spawn(
        // The player lets go of the file a moment after it's closed.
        move || {
            let r = shelf::rename(&take, &to);
            if let Ok(moves) = &r {
                crate::clips::files_moved(moves);
            }
            r
        },
        move |u, r| {
            match r {
                Ok(_) => {}
                Err(None) => u.toast(&crate::trf!("There's already a recording named \"{}\"", name), 2),
                Err(Some(e)) => u.toast(&crate::trf!("Couldn't rename it: {}", e), 2),
            }
            refresh(u);
        },
    );
}

/// Moves recordings to the Recycle Bin.
fn delete(u: &mut Ui, takes: Vec<Take>) {
    if takes.is_empty() {
        return;
    }
    close(u);
    let n = takes.len();
    let paths: Vec<PathBuf> = takes.iter().flat_map(|t| t.paths()).collect();
    let owner = super::main_hwnd().0 as isize;
    spawn(
        move || {
            let r = shelf::recycle(&paths, owner);
            let gone: Vec<PathBuf> = paths.into_iter().filter(|p| !p.exists()).collect();
            crate::clips::files_gone(&gone);
            r
        },
        move |u, r| {
            match r {
                Ok(true) if n == 1 => u.toast(&tr("Moved to the Recycle Bin"), 1),
                Ok(true) => u.toast(&crate::trf!("Recordings moved to the Recycle Bin: {}", n), 1),
                Ok(false) => {}
                Err(e) => u.toast(&crate::trf!("Couldn't delete it: {}", e), 2),
            }
            refresh(u);
        },
    );
}

/// The shortcuts most would pick: Ctrl + Alt + R and Ctrl + Alt + S.
fn suggest(u: &mut Ui) {
    let had = |u: &Ui, n: &str| !super::tools::first_use(u, n).is_empty();
    let r = had(u, "Start or Stop Recording") || super::profiles::bind_if_free(u, "Start or Stop Recording", &[162, 164, 82]);
    let s = had(u, "Save Last Minutes") || super::profiles::bind_if_free(u, "Save Last Minutes", &[162, 164, 83]);
    if r && s {
        u.toast(&tr("Shortcuts added. They work in every app."), 1);
    } else {
        u.toast(&tr("Those keys already do something else. Pick your own with Add shortcut."), 2);
    }
    u.render();
}

pub fn wire(api: &Api) {
    api.on_rec_do(|what, path| {
        let (what, path) = (what.to_string(), path.to_string());
        with(move |u| match what.as_str() {
            "refresh" => {
                live(u);
                refresh(u);
            }
            "more" => {
                u.rec.shown += PAGE;
                show(u);
                read_more(u);
            }
            "filter" => {
                u.st().set_rec_filter(path.parse().unwrap_or(0));
                u.rec.shown = PAGE;
                show(u);
                read_more(u);
            }
            "open" if u.st().get_rec_open() == path.as_str() => close(u),
            "open" => open_one(u, &path, false),
            "play" if u.st().get_rec_open() == path.as_str() => toggle_play(u),
            "play" => open_one(u, &path, true),
            "copy-0" => copy(u, &path, 0),
            "copy-1" => copy(u, &path, 1),
            "copy-2" => copy(u, &path, 2),
            "cut" => cut(u, &path),
            "delete" => {
                let t = take_of(u, &path).into_iter().collect();
                delete(u, t);
            }
            "clean" => {
                let days = path.parse().unwrap_or(u64::MAX);
                let t = if days == 0 { u.rec.takes.clone() } else { shelf::older(&u.rec.takes, days) };
                u.st().set_rec_clearing(false);
                delete(u, t);
            }
            "show" => {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
            }
            "suggest" => suggest(u),
            "open-folder" => {
                let f = rec::cfg().save.folder;
                let _ = std::fs::create_dir_all(&f);
                crate::sysinfo::open_path(&f);
            }
            "pick-folder" => spawn(
                || crate::sysinfo::browse_folder(&tr("Where to save recordings")),
                |u, f| {
                    if let Some(f) = f {
                        close(u);
                        super::settings::set(u, "RecFolder".into(), json!(rec::own_folder(Path::new(&f)).to_string_lossy()));
                        // Once it's saved, the list is of the new folder.
                        slint::Timer::single_shot(Duration::from_millis(400), || with(refresh));
                    }
                },
            ),
            _ => {}
        })
    });
    api.on_rec_rename(|path, name| {
        let (path, name) = (path.to_string(), name.to_string());
        with(move |u| rename(u, &path, &name))
    });
    api.on_rec_seek(|at| with(move |u| seek(u, at as f64)));
    api.on_rec_trim(|| with(|u| part_text(u)));
}
