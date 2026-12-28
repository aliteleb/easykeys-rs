//! InputForge's place in the queue for the processor: ahead of other programs,
//! so that a game or a build that keeps every core busy doesn't hold up a
//! shortcut, a macro or a window. "High" is as far as it goes: "Realtime" is
//! ahead of Windows' own mouse, keyboard, disk and sound work, and one busy
//! loop in it freezes the PC.

use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetPriorityClass, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_LOWEST,
};

/// Turns it on or off (the setting), at the start and when it's switched.
/// Programs and games started from here aren't raised with it: Windows gives
/// them the normal place.
pub fn set(on: bool) {
    unsafe {
        let me = GetCurrentProcess();
        let done = SetPriorityClass(me, if on { HIGH_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS });
        // Nor slowed down to save power while no window of it is seen.
        let power = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
            StateMask: 0,
        };
        let _ = SetProcessInformation(me, ProcessPowerThrottling, &power as *const _ as _, size_of_val(&power) as u32);
        match done {
            Ok(()) => crate::log::info(&format!("priority: {}", if GetPriorityClass(me) == HIGH_PRIORITY_CLASS.0 { "high" } else { "normal" })),
            Err(e) => crate::log::warn(&format!("the priority couldn't be changed: {e}")),
        }
    }
}

fn this_thread(p: THREAD_PRIORITY) {
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), p) };
}

/// This thread carries out what's pressed: before all others of InputForge.
pub fn first() {
    this_thread(THREAD_PRIORITY_HIGHEST);
}

/// This thread draws the windows: right after those.
pub fn windows() {
    this_thread(THREAD_PRIORITY_ABOVE_NORMAL);
}

/// This thread does long work nobody waits for: after all others of InputForge.
pub fn last() {
    this_thread(THREAD_PRIORITY_LOWEST);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::{GetThreadPriority, SetProcessAffinityMask};

    #[test]
    fn goes_ahead_and_back() {
        let class = || unsafe { GetPriorityClass(GetCurrentProcess()) };
        set(true);
        assert_eq!(class(), HIGH_PRIORITY_CLASS.0);
        set(false);
        assert_eq!(class(), NORMAL_PRIORITY_CLASS.0);
        std::thread::spawn(|| {
            let now = || unsafe { GetThreadPriority(GetCurrentThread()) };
            for (f, p) in [(first as fn(), THREAD_PRIORITY_HIGHEST), (windows, THREAD_PRIORITY_ABOVE_NORMAL), (last, THREAD_PRIORITY_LOWEST)] {
                f();
                assert_eq!(now(), p.0);
            }
        })
        .join()
        .unwrap();
    }

    /// Keeps to one of the processor's cores, so the test doesn't slow the PC.
    fn one_core() {
        unsafe { SetProcessAffinityMask(GetCurrentProcess(), 1 << (std::thread::available_parallelism().map_or(1, |n| n.get()).min(64) - 1)) }.unwrap();
    }

    /// The other programs of the test below, for ten seconds.
    #[test]
    #[ignore]
    fn a_busy_program() {
        one_core();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            std::hint::spin_loop();
        }
    }

    /// How long a press waits for its 2 ms of work on a core that three other
    /// programs keep busy.
    #[test]
    #[ignore]
    fn quick_on_a_busy_core() {
        one_core();
        let mut others: Vec<_> = (0..3)
            .map(|_| std::process::Command::new(std::env::current_exe().unwrap()).args(["a_busy_program", "--ignored"]).stdout(std::process::Stdio::null()).spawn().unwrap())
            .collect();
        std::thread::sleep(Duration::from_millis(700));
        let mut slow = Vec::new();
        for on in [false, true] {
            set(on);
            let (tx, rx) = channel::<Instant>();
            let (done, times) = channel();
            let worker = std::thread::spawn(move || {
                if on {
                    first();
                }
                for pressed in rx {
                    let t = Instant::now();
                    while t.elapsed() < Duration::from_millis(2) {
                        std::hint::spin_loop();
                    }
                    let _ = done.send(pressed.elapsed().as_secs_f64() * 1000.0);
                }
            });
            let mut all: Vec<f64> = (0..60)
                .map(|_| {
                    std::thread::sleep(Duration::from_millis(12));
                    tx.send(Instant::now()).unwrap();
                    times.recv().unwrap()
                })
                .collect();
            drop(tx);
            worker.join().unwrap();
            all.sort_by(f64::total_cmp);
            println!("{}: half of them within {:.1} ms, 95% within {:.1}, the slowest {:.1}", if on { "high" } else { "normal" }, all[30], all[57], all[59]);
            slow.push(all[57]);
        }
        set(false);
        for o in &mut others {
            let _ = o.kill();
            let _ = o.wait();
        }
        assert!(slow[1] < slow[0] && slow[1] < 10.0);
    }
}
