//! The recorder: what the computer plays, with or without the microphone and
//! the screen. It records from one press to the next, and can keep the last
//! minutes in memory to save when asked. What it saves goes in a folder of
//! its own and, if wanted, straight to the clipboard. Settings are "Rec…";
//! the page is src/ui/recorder.rs.

mod capture;
mod engine;
pub mod files;
mod mix;
mod movie;
pub mod preview;
mod screen;
pub mod shelf;

pub use engine::{is_writing, levels, state};
pub use screen::running as captures;
use engine::{Cmd, Kept, Note};
use mix::{Save, What};
use screen::Quality;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::i18n::tr;

/// How many minutes can be kept in memory.
pub const MINUTES: [usize; 6] = [1, 3, 5, 10, 15, 30];

/// After how many days recordings are cleared by themselves (0: never).
pub const CLEAN_DAYS: [u64; 4] = [0, 7, 30, 90];

pub struct Cfg {
    /// How to save (`Save::screen` is empty here: `Cfg::with` fills it).
    pub save: Save,
    /// How the screen is recorded, when it is.
    pub quality: Quality,
    /// Record the screen too; keep the screen of the last minutes too.
    pub screen: bool,
    pub keep_screen: bool,
    /// Fewer pictures of it while no game or full screen is in front.
    pub calm: bool,
    pub keep: bool,
    /// Index in `MINUTES`.
    pub minutes: usize,
    /// Copy what's saved, and which file of a screen recording: the video,
    /// the sound, or both.
    pub copy: bool,
    pub copy_what: usize,
    /// Keep it in InputForge's own clipboard history too.
    pub history: bool,
    /// Index in `CLEAN_DAYS`.
    pub clean: usize,
}

impl Cfg {
    fn with(&self, screen: bool) -> Save {
        Save { screen: screen.then_some(self.quality), ..self.save.clone() }
    }
}

/// Its own folder inside the one picked, so clearing it never touches
/// anything else.
pub const FOLDER: &str = "InputForge";

/// Videos\InputForge, until another folder is picked.
fn default_folder() -> PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok();
        let s = p.and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as _));
            s
        });
        PathBuf::from(s.unwrap_or_default()).join(FOLDER)
    }
}

pub fn cfg() -> Cfg {
    let s = crate::app::app().store.lock().unwrap();
    let int = |k: &str, d: usize, n: usize| s.settings().get(k).and_then(|v| v.as_u64()).map_or(d, |v| (v as usize).min(n - 1));
    let folder = s.setting_str("RecFolder");
    let sound = int("RecVidSound", 0, 3);
    let copy = s.setting_bool("RecCopy", true);
    // There's only the one video when the sound is in it.
    let copy_what = if sound == 0 { 0 } else { int("RecCopyWhat", 0, 3) };
    Cfg {
        save: Save {
            what: [What::Computer, What::Both, What::Mic][int("RecWhat", 0, 3)],
            split: s.setting_bool("RecSplit", false),
            format: int("RecFormat", 0, mix::FORMATS.len()),
            quality: int("RecQuality", 1, mix::KBPS.len()),
            folder: if folder.trim().is_empty() { default_folder() } else { PathBuf::from(folder) },
            screen: None,
            inside: sound != 1,
            own: sound != 0,
        },
        quality: Quality {
            lines: screen::LINES[int("RecVidSize", 1, screen::LINES.len())],
            fps: screen::FPS[int("RecVidFps", 2, screen::FPS.len())],
            level: int("RecVidQuality", 1, 3),
            pointer: s.setting_bool("RecVidPointer", true),
        },
        screen: s.setting_bool("RecScreen", false),
        keep_screen: s.setting_bool("RecKeepScreen", false),
        calm: s.setting_bool("RecKeepCalm", true),
        copy,
        copy_what,
        history: s.setting_bool("RecHistory", true),
        clean: int("RecClean", 0, CLEAN_DAYS.len()),
        keep: s.setting_bool("RecKeep", false),
        minutes: int("RecMinutes", 2, MINUTES.len()),
    }
}

/// The most memory the last minutes can take, in MB: two channels for the
/// computer, one for the microphone.
pub fn memory_mb(c: &Cfg) -> usize {
    let ch = [(c.save.what.computer(), 2), (c.save.what.mic(), 1)].iter().filter(|x| x.0).map(|x| x.1).sum::<usize>();
    let screen = if c.keep_screen { video_kbps(c) as usize * 125 } else { 0 };
    (MINUTES[c.minutes] * 60 * (capture::RATE as usize * 2 * ch + screen)).div_ceil(1 << 20)
}

/// The most the video takes, in thousand bits a second, on this screen.
fn video_kbps(c: &Cfg) -> u32 {
    let (w, h) = screen::size_of_screen(screen::main_screen());
    let (w, h) = c.quality.size(w, h);
    c.quality.kbps(w, h)
}

/// The most an hour of video takes, in MB.
pub fn video_mb_hour(c: &Cfg) -> usize {
    let sound = if c.save.inside { c.with(true).sound_kbps() } else { 0 };
    (video_kbps(c) + sound) as usize * 125 * 3600 / (1 << 20)
}

/// Whether the screen is being captured now: InputForge's own notices stay
/// out of the picture then.
pub fn sees_screen() -> bool {
    let c = state();
    c.screen || (c.keeping && c.keeps_screen)
}

fn send(c: Cmd) {
    static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        watch_shutdown();
        Mutex::new(engine::start(report))
    });
    let _ = tx.lock().unwrap().send(c);
}

/// "Recording 2026-12-22 14-30-05": in English letters whatever the language,
/// so any program or site takes the file.
fn name() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("Recording {:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Starts recording, or ends the one being made.
pub fn toggle() {
    if state().recording { send(Cmd::Stop(None)) } else { send(Cmd::Start({ let c = cfg(); c.with(c.screen) }, name())) }
}

/// Saves the last minutes.
pub fn save_last() {
    let c = cfg();
    if !c.keep {
        notice(tr("The last minutes aren't being kept"), tr("Turn it on in Tools › Recorder, then use this shortcut any time."), true);
        return;
    }
    send(Cmd::SaveLast(c.with(c.keep_screen), name()));
}

/// Makes the last minutes match the settings (at start and when they change).
pub fn sync() {
    let c = cfg();
    if c.keep || state().keeping {
        send(Cmd::Keep(c.keep.then_some((MINUTES[c.minutes] * 60, c.save.what, c.keep_screen.then_some(Kept { quality: c.quality, calm: c.calm })))));
    }
}

/// Closes the file being recorded and lets go of the devices.
pub fn shutdown() {
    if state().recording {
        let (tx, rx) = std::sync::mpsc::channel();
        send(Cmd::Stop(Some(tx)));
        let _ = rx.recv_timeout(Duration::from_secs(4));
    }
}

fn notice(title: String, text: String, warn: bool) {
    crate::overlay::notice(crate::overlay::Notice { title, text, color: None, warn });
}

/// "1:05" or "1:02:05".
pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// The files of a recording that go to the clipboard: `what` is the video,
/// the sound or both.
pub fn pick(paths: &[PathBuf], what: usize) -> Vec<PathBuf> {
    let video = |p: &&PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
    let v: Vec<PathBuf> = match what {
        0 => paths.iter().filter(video).cloned().collect(),
        1 => paths.iter().filter(|p| !video(p)).cloned().collect(),
        _ => paths.to_vec(),
    };
    // Only sound was recorded, or nothing was heard.
    if v.is_empty() { paths.to_vec() } else { v }
}

/// Clears recordings older than what's set, to the Recycle Bin. Ones the
/// user named are left alone.
pub fn clean_old() {
    let c = cfg();
    let days = CLEAN_DAYS[c.clean];
    if days == 0 {
        return;
    }
    let old: Vec<PathBuf> = shelf::older(&shelf::takes(&c.save.folder), days).into_iter().filter(|t| shelf::own_name(&t.name)).flat_map(|t| t.paths()).collect();
    if old.is_empty() {
        return;
    }
    match shelf::recycle(&old, 0) {
        Ok(_) => {
            crate::clips::files_gone(&old);
            crate::log::info(&format!("cleared {} old recording files", old.len()));
        }
        Err(e) => crate::log::warn(&format!("clearing old recordings: {e}")),
    }
}

/// Clears the old ones a little after start, then twice a day.
pub fn keep_clean() {
    let _ = std::thread::Builder::new().name("old recordings".into()).spawn(|| {
        crate::priority::last();
        std::thread::sleep(Duration::from_secs(60));
        loop {
            clean_old();
            std::thread::sleep(Duration::from_secs(12 * 3600));
        }
    });
}

/// Inside `folder`, the one InputForge keeps recordings in.
pub fn own_folder(folder: &Path) -> PathBuf {
    if folder.file_name().is_some_and(|n| n.eq_ignore_ascii_case(FOLDER)) { folder.to_path_buf() } else { folder.join(FOLDER) }
}

fn report(n: Note) {
    match n {
        Note::Started { mic_missing, screen } => {
            crate::log::info(&format!("recording started{}{}", if screen { " with the screen" } else { "" }, if mic_missing { ", no microphone" } else { "" }));
            if mic_missing {
                notice(tr("Recording, without a microphone"), tr("Windows has no microphone InputForge can use. If you plug one in, it joins the recording."), true);
            } else {
                notice(if screen { tr("Recording the screen") } else { tr("Recording") }, tr("The icon next to the clock is red until you stop it."), false);
            }
        }
        Note::Saved { paths, secs, last } => {
            let file = paths.first().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
            crate::log::info(&format!("recording saved: {file}, {secs:.1} s"));
            let title = if last { crate::trf!("Saved the last {}", clock(secs)) } else { crate::trf!("Recording saved, {}", clock(secs)) };
            let c = cfg();
            let copied = c.copy && crate::clips::copy_files(&pick(&paths, c.copy_what), c.history);
            // The file's name is in English letters in Arabic too.
            let file = format!("\u{200E}{file}\u{200E}");
            notice(title, if copied { format!("{}\n{file}", tr("Copied: paste it anywhere.")) } else { file }, false);
        }
        Note::NoScreen(e) => {
            crate::log::warn(&format!("recording the screen: {e}"));
            notice(tr("The screen can't be recorded"), tr("Only the sound is being recorded."), true);
        }
        Note::Silent => notice(tr("Nothing to save"), tr("There was no sound in the last minutes."), true),
        Note::Failed(e) => {
            crate::log::warn(&format!("recording: {e}"));
            notice(tr("Couldn't save the recording"), e, true);
        }
    }
    crate::events::emit(crate::events::Event::Recorder);
}

/// Windows is shutting down or signing out: the recording's file is closed
/// first. Only a window hears about it, so this keeps a hidden one.
fn watch_shutdown() {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_ENDSESSION && w.0 != 0 {
            shutdown();
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    let _ = std::thread::Builder::new().name("recorder shutdown".into()).spawn(|| unsafe {
        let class = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: w!("InputForgeRecorder"), ..Default::default() };
        RegisterClassW(&class);
        if CreateWindowExW(WS_EX_TOOLWINDOW, w!("InputForgeRecorder"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None).is_err() {
            return;
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
}
