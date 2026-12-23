//! A small log file next to data.db (inputforge.log), trimmed when it grows.
//! Crashes are written there too, and leave a note (crash.txt) so the next
//! start can say what happened. A thread of its own writes the lines: a disk
//! that's busy for a moment never holds the window up.

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};

static LOCK: Mutex<()> = Mutex::new(());
static LINES: OnceLock<Sender<Line>> = OnceLock::new();

enum Line {
    Text(String),
    /// Everything before it is on the disk: say so.
    Done(Sender<()>),
}

pub fn path() -> PathBuf {
    crate::data::data_path().with_file_name("inputforge.log")
}

fn crash_note() -> PathBuf {
    crate::data::data_path().with_file_name("crash.txt")
}

/// Local date and time, like 2026-12-05 14:03:07.
fn now() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

fn write(level: &str, msg: &str) {
    let lines = LINES.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("log".into()).spawn(move || {
            for l in rx {
                match l {
                    Line::Text(l) => append(&l),
                    Line::Done(tx) => drop(tx.send(())),
                }
            }
        });
        tx
    });
    let line = format!("{} {level} {msg}", now());
    if let Err(e) = lines.send(Line::Text(line))
        && let Line::Text(l) = e.0
    {
        append(&l);
    }
}

/// Waits for the lines so far to be written (InputForge is closing).
pub fn flush() {
    if let Some(lines) = LINES.get() {
        let (tx, rx) = channel();
        if lines.send(Line::Done(tx)).is_ok() {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(800));
        }
    }
}

fn append(line: &str) {
    let _g = LOCK.lock();
    let path = path();
    if std::fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
    if cfg!(debug_assertions) {
        eprintln!("{line}");
    }
}

pub fn info(msg: &str) {
    write("INFO", msg);
}

pub fn warn(msg: &str) {
    write("WARN", msg);
}

fn crashed(what: &str) {
    // At once: the process may not live long enough for the thread.
    append(&format!("{} CRASH {what}", now()));
    let _ = std::fs::write(crash_note(), format!("{} {what}", now()));
}

/// Writes panics and hard crashes to the log (call once, at start).
pub fn catch_crashes() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        crashed(&format!("InputForge {} panicked on thread '{thread}': {info}\n{}", env!("CARGO_PKG_VERSION"), std::backtrace::Backtrace::force_capture()));
    }));
    unsafe extern "system" fn on_fault(e: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
        let (code, at) = unsafe { e.as_ref().and_then(|e| e.ExceptionRecord.as_ref()).map(|r| (r.ExceptionCode.0 as u32, r.ExceptionAddress as usize)).unwrap_or((0, 0)) };
        crashed(&format!("InputForge {} stopped: exception {code:#010X} at {at:#X}", env!("CARGO_PKG_VERSION")));
        0 // EXCEPTION_CONTINUE_SEARCH: Windows ends the process as usual.
    }
    unsafe {
        windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(Some(on_fault));
    }
}

/// What went wrong last time, if InputForge crashed (asked once: the note is removed).
pub fn take_crash() -> Option<String> {
    let note = crash_note();
    let text = std::fs::read_to_string(&note).ok()?;
    let _ = std::fs::remove_file(&note);
    Some(text.lines().next().unwrap_or("").to_string())
}
