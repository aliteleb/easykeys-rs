//! Keeps the app in RAM. Windows takes away the memory of programs that
//! weren't used for a while when others need it (a game), and what it writes to
//! the page file comes back slowly, most of all from a hard disk: the first
//! shortcut after hours waited seconds for its window.
//!
//! The app asks Windows for a floor its memory in RAM never goes below, and
//! keeps that floor at what it has while it only sits in the tray. While the
//! main window is open it needs much more for a moment (the games' pictures);
//! that part isn't held.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

const MB: usize = 1 << 20;
/// Below this the shortcuts' windows don't fit.
const LEAST: usize = 64 * MB;
/// Never more than this, nor than a sixteenth of the computer's RAM.
const MOST: usize = 400 * MB;
/// Room for a little more before the next look.
const ROOM: usize = 16 * MB;

/// The floor asked for now (0: none).
static HELD: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);

/// The floor for an app that has `own` memory, `now` of it in RAM, and had the
/// floor `held` until now, on a computer with `total`.
fn floor(own: usize, now: usize, held: usize, total: usize) -> usize {
    let most = MOST.min(total / 16).max(LEAST);
    // Pushed out of RAM all the same (a "memory cleaner"): it needs as much
    // as before. It only goes down when the app itself has less.
    let needs = now.max(held.saturating_sub(ROOM)).min(own.max(LEAST));
    (needs + ROOM).clamp(LEAST, most)
}

/// Turns it on or off (the setting), at the start and when it's switched.
pub fn set(on: bool) {
    if ON.swap(on, Relaxed) != on && !on {
        let_go();
    }
}

/// Looks after the app's memory from the start on.
pub fn start() {
    let _ = std::thread::Builder::new().name("keep in RAM".into()).spawn(|| {
        allow();
        // The windows that are made ahead come first.
        std::thread::sleep(Duration::from_secs(12));
        let mut n = 0u32;
        loop {
            if ON.load(Relaxed) {
                look();
            }
            // Now, and every hour: anything that piles up shows in the log.
            if n.is_multiple_of(180) {
                let ((own, ram), (used, held)) = (crate::monitor::own_memory(), heaps());
                crate::log::info(&format!("memory: {} MB, {} in RAM; small pieces {} of {} MB; the last minutes {:.0} MB; screen captures {}", own / MB, ram / MB, used / MB, held / MB, crate::recorder::state().held_mb, crate::recorder::captures()));
            }
            n += 1;
            std::thread::sleep(Duration::from_secs(20));
        }
    });
}

/// Moves the floor to what the app has in RAM now, unless its window is open.
fn look() {
    let held = HELD.load(Relaxed);
    if held > 0 && crate::ui::main_open() {
        return;
    }
    let (own, now) = crate::monitor::own_memory();
    let want = floor(own, now, held, crate::monitor::memory().1 as usize);
    // It moves by itself all the time: only a real change counts.
    if want.abs_diff(held) < ROOM / 2 {
        return;
    }
    match hold(want) {
        Ok(()) => {
            if held == 0 {
                crate::log::info(&format!("kept in RAM: {} MB", want / MB));
            }
            HELD.store(want, Relaxed);
        }
        Err(e) => {
            // Asked once more only after it's switched off and on.
            crate::log::warn(&format!("can't stay in RAM ({} MB): {e}", want / MB));
            ON.store(false, Relaxed);
        }
    }
}

fn hold(least: usize) -> windows::core::Result<()> {
    use windows::Win32::System::Memory::{QUOTA_LIMITS_HARDWS_MAX_DISABLE, QUOTA_LIMITS_HARDWS_MIN_ENABLE, SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let flags = SETPROCESSWORKINGSETSIZEEX_FLAGS(QUOTA_LIMITS_HARDWS_MIN_ENABLE.0 | QUOTA_LIMITS_HARDWS_MAX_DISABLE.0);
    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), least, least + 256 * MB, flags) }
}

fn let_go() {
    use windows::Win32::System::Memory::{QUOTA_LIMITS_HARDWS_MAX_DISABLE, QUOTA_LIMITS_HARDWS_MIN_DISABLE, SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx};
    use windows::Win32::System::Threading::GetCurrentProcess;
    if HELD.swap(0, Relaxed) > 0 {
        let flags = SETPROCESSWORKINGSETSIZEEX_FLAGS(QUOTA_LIMITS_HARDWS_MIN_DISABLE.0 | QUOTA_LIMITS_HARDWS_MAX_DISABLE.0);
        let _ = unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), MB, 256 * MB, flags) };
    }
}

/// Windows lets every user's programs ask for this, once they say so.
fn allow() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, SE_INC_WORKING_SET_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return;
        }
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if LookupPrivilegeValueW(None, SE_INC_WORKING_SET_NAME, &mut p.Privileges[0].Luid).is_ok() {
            let _ = AdjustTokenPrivileges(token, false, Some(&p), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

/// Text Windows made for us: a copy of it, and its memory given back (the
/// caller has to, or it stays until the app is closed).
///
/// # Safety
/// `p` comes from a call that hands its text over (`CoTaskMemFree`).
pub unsafe fn take_text(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let s = p.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// What the app's small pieces of memory take: in use, and held for them (bytes).
pub fn heaps() -> (usize, usize) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Memory::{GetProcessHeaps, HEAP_SUMMARY, HeapSummary};
    let mut all = vec![HANDLE::default(); 256];
    let n = unsafe { GetProcessHeaps(&mut all) } as usize;
    let (mut used, mut held) = (0, 0);
    for h in &all[..n.min(all.len())] {
        let mut s = HEAP_SUMMARY { cb: size_of::<HEAP_SUMMARY>() as u32, ..Default::default() };
        if unsafe { HeapSummary(*h, 0, &mut s) }.as_bool() {
            used += s.cbAllocated;
            held += s.cbCommitted;
        }
    }
    (used, held)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Does something many times, and says how many bytes stay each time.
    pub fn stays(name: &str, times: usize, mut f: impl FnMut()) -> f64 {
        // The first ones make what's kept for good.
        for _ in 0..(times / 5).max(5) {
            f();
        }
        let (before, t) = (heaps().0, std::time::Instant::now());
        for _ in 0..times {
            f();
        }
        let each = (heaps().0 as f64 - before as f64) / times as f64;
        println!("{name}: {each:.0} bytes stay each time ({times} times in {:.1} s)", t.elapsed().as_secs_f32());
        each
    }

    #[test]
    fn the_floor_fits_the_computer() {
        let gb = 1024 * MB;
        // What it has and a little more; never less than the windows need.
        assert_eq!(floor(300 * MB, 150 * MB, 0, 24 * gb), 166 * MB);
        assert_eq!(floor(30 * MB, 10 * MB, 0, 24 * gb), LEAST);
        // Never a large part of a small computer.
        assert_eq!(floor(900 * MB, 900 * MB, 0, 24 * gb), MOST);
        assert_eq!(floor(900 * MB, 900 * MB, 0, 4 * gb), 256 * MB);
        // Pushed out: the floor stays. Less memory of its own: it follows.
        assert_eq!(floor(300 * MB, 4 * MB, 166 * MB, 24 * gb), 166 * MB);
        assert_eq!(floor(120 * MB, 110 * MB, 300 * MB, 24 * gb), 136 * MB);
    }

    #[test]
    fn windows_agrees_to_hold_it() {
        use windows::Win32::System::Memory::GetProcessWorkingSetSizeEx;
        use windows::Win32::System::Threading::GetCurrentProcess;
        allow();
        hold(LEAST).expect("the floor");
        let (mut least, mut most, mut flags) = (0, 0, 0);
        unsafe { GetProcessWorkingSetSizeEx(GetCurrentProcess(), &mut least, &mut most, &mut flags) };
        assert_eq!((least, flags & 1), (LEAST, 1), "a floor Windows keeps");
        HELD.store(LEAST, Relaxed);
        let_go();
        unsafe { GetProcessWorkingSetSizeEx(GetCurrentProcess(), &mut least, &mut most, &mut flags) };
        assert_eq!(flags & 1, 0, "given back");
    }
}
