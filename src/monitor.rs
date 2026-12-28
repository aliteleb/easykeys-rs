//! What the PC is doing, for the system monitor bar (ui/statsbar.rs): the
//! processor, memory, graphics card, network, disk and battery, read every
//! second or so from Windows's performance counters (the ones Task Manager
//! uses), and freeing memory that idle programs hold.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::HSTRING;

/// Values over 100% (a busy processor with turbo) aren't cut to 100.
const DOUBLE_UNCAPPED: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);

/// How many readings the graphs keep.
pub const HISTORY: usize = 60;

#[derive(Clone, Copy, Default, Debug)]
pub struct Sample {
    /// Percent, 0–100.
    pub cpu: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    /// Percent of the busiest engine of the busiest card, 0–100 (-1: none).
    pub gpu: f32,
    /// Graphics memory in use, bytes.
    pub vram: u64,
    /// Bytes per second.
    pub down: f64,
    pub up: f64,
    /// Percent of the time the disks were busy, 0–100.
    pub disk: f32,
    pub disk_read: f64,
    pub disk_write: f64,
    /// Percent, or -1 without a battery.
    pub battery: i32,
    pub charging: bool,
}

impl Sample {
    pub fn ram(&self) -> f32 {
        if self.ram_total == 0 { 0.0 } else { self.ram_used as f32 * 100.0 / self.ram_total as f32 }
    }
}

struct Counters {
    query: PDH_HQUERY,
    cpu: Option<PDH_HCOUNTER>,
    gpu: Option<PDH_HCOUNTER>,
    vram: Option<PDH_HCOUNTER>,
    down: Option<PDH_HCOUNTER>,
    up: Option<PDH_HCOUNTER>,
    idle: Option<PDH_HCOUNTER>,
    read: Option<PDH_HCOUNTER>,
    write: Option<PDH_HCOUNTER>,
}

// PDH handles are used from the monitor thread only.
unsafe impl Send for Counters {}

impl Counters {
    fn open() -> Option<Counters> {
        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(None, 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: &str| {
            let mut c = PDH_HCOUNTER::default();
            (unsafe { PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut c) } == 0).then_some(c)
        };
        // "Utility" is what Task Manager shows (it counts turbo); older Windows has only "Time".
        let cpu = add(r"\Processor Information(_Total)\% Processor Utility").or_else(|| add(r"\Processor Information(_Total)\% Processor Time"));
        let c = Counters {
            query,
            cpu,
            gpu: add(r"\GPU Engine(*)\Utilization Percentage"),
            vram: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
            down: add(r"\Network Interface(*)\Bytes Received/sec"),
            up: add(r"\Network Interface(*)\Bytes Sent/sec"),
            idle: add(r"\PhysicalDisk(_Total)\% Idle Time"),
            read: add(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"),
            write: add(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"),
        };
        unsafe {
            PdhCollectQueryData(query);
        }
        Some(c)
    }

    fn one(&self, c: Option<PDH_HCOUNTER>) -> f64 {
        let Some(c) = c else { return 0.0 };
        let mut v = PDH_FMT_COUNTERVALUE::default();
        if unsafe { PdhGetFormattedCounterValue(c, DOUBLE_UNCAPPED, None, &mut v) } != 0 {
            return 0.0;
        }
        unsafe { v.Anonymous.doubleValue }
    }

    /// Every instance of a wildcard counter: (name, value).
    fn many(&self, c: Option<PDH_HCOUNTER>, large: bool) -> Vec<(String, f64)> {
        let Some(c) = c else { return Vec::new() };
        let fmt = if large { PDH_FMT_LARGE } else { DOUBLE_UNCAPPED };
        let (mut size, mut count) = (0u32, 0u32);
        unsafe {
            let _ = PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut count, None);
            if size == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u8; size as usize + 16];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut count, Some(items)) != 0 {
                return Vec::new();
            }
            (0..count as usize)
                .map(|i| {
                    let it = &*items.add(i);
                    let name = it.szName.to_string().unwrap_or_default();
                    let v = if large { it.FmtValue.Anonymous.largeValue as f64 } else { it.FmtValue.Anonymous.doubleValue };
                    (name, v)
                })
                .collect()
        }
    }

    fn read(&self) -> Sample {
        unsafe {
            PdhCollectQueryData(self.query);
        }
        let mut s = Sample { cpu: self.one(self.cpu).clamp(0.0, 100.0) as f32, gpu: -1.0, battery: -1, ..Default::default() };
        // Graphics: like Task Manager, the busiest kind of engine (3D, video…)
        // of each card, added up over the programs using it.
        let engines = self.many(self.gpu, false);
        if !engines.is_empty() {
            let mut by: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
            for (name, v) in engines {
                let luid = name.split("_luid_").nth(1).map(|r| r.split("_phys").next().unwrap_or(r)).unwrap_or("");
                let kind = name.rsplit("engtype_").next().unwrap_or("");
                *by.entry(format!("{luid}|{kind}")).or_default() += v;
            }
            s.gpu = by.values().fold(0.0f64, |a, b| a.max(*b)).clamp(0.0, 100.0) as f32;
        }
        s.vram = self.many(self.vram, true).iter().map(|(_, v)| *v).sum::<f64>() as u64;
        // Virtual adapters (Hyper-V, VPNs over a real one) would count the same bytes twice.
        let real = |n: &str| {
            let n = n.to_ascii_lowercase();
            !["vethernet", "virtual", "isatap", "teredo", "loopback", "pseudo"].iter().any(|w| n.contains(w))
        };
        s.down = self.many(self.down, false).iter().filter(|(n, _)| real(n)).map(|(_, v)| v).sum();
        s.up = self.many(self.up, false).iter().filter(|(n, _)| real(n)).map(|(_, v)| v).sum();
        if self.idle.is_some() {
            s.disk = (100.0 - self.one(self.idle)).clamp(0.0, 100.0) as f32;
        }
        s.disk_read = self.one(self.read);
        s.disk_write = self.one(self.write);
        let (used, total) = memory();
        s.ram_used = used;
        s.ram_total = total;
        let mut p = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
        if unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut p) }.is_ok() && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100 {
            s.battery = p.BatteryLifePercent as i32;
            s.charging = p.ACLineStatus == 1;
        }
        s
    }
}

/// Memory in use and in all, in bytes.
pub fn memory() -> (u64, u64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_err() {
        return (0, 0);
    }
    (m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys)
}

struct Shared {
    history: VecDeque<Sample>,
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Shared { history: VecDeque::with_capacity(HISTORY) }))
}

/// The readings so far, oldest first.
pub fn history() -> Vec<Sample> {
    shared().lock().unwrap().history.iter().copied().collect()
}

pub fn latest() -> Option<Sample> {
    shared().lock().unwrap().history.back().copied()
}

static RUN: AtomicBool = AtomicBool::new(false);
static EVERY_MS: AtomicU64 = AtomicU64::new(1000);

/// Reads (or stops reading) every `every` milliseconds; `tick` gets each reading.
pub fn run(on: bool, every: u64, tick: fn(Sample)) {
    EVERY_MS.store(every.clamp(250, 5000), Ordering::Relaxed);
    if RUN.swap(on, Ordering::SeqCst) == on || !on {
        return;
    }
    std::thread::Builder::new()
        .name("monitor".into())
        .spawn(move || {
            let Some(c) = Counters::open() else {
                crate::log::warn("system monitor: performance counters unavailable");
                RUN.store(false, Ordering::SeqCst);
                return;
            };
            std::thread::sleep(Duration::from_millis(400));
            while RUN.load(Ordering::SeqCst) {
                let started = Instant::now();
                let s = c.read();
                {
                    let mut sh = shared().lock().unwrap();
                    if sh.history.len() == HISTORY {
                        sh.history.pop_front();
                    }
                    sh.history.push_back(s);
                }
                tick(s);
                let every = Duration::from_millis(EVERY_MS.load(Ordering::Relaxed));
                std::thread::sleep(every.saturating_sub(started.elapsed()));
            }
        })
        .expect("monitor thread");
}

// ---------------------------------------------------------------- freeing memory

pub struct Freed {
    /// Bytes of memory that came free.
    pub bytes: u64,
    pub programs: usize,
}

/// What this app takes itself: reserved for it alone, and in RAM now (bytes).
pub fn own_memory() -> (usize, usize) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut m = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    let _ = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) };
    (m.PagefileUsage, m.WorkingSetSize)
}

/// Asks programs to give back the memory they aren't using now (Windows keeps
/// it as "standby", so they get it back quickly if they need it). Nothing is
/// closed or lost. Left alone: the program in front (a game would stutter)
/// and InputForge.
pub fn free_memory() -> Freed {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::{EmptyWorkingSet, EnumProcesses};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let (before, _) = memory();
    let mut front = 0u32;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut front));
    }
    let me = std::process::id();
    let mut pids = vec![0u32; 4096];
    let mut got = 0u32;
    if unsafe { EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut got) }.is_err() {
        return Freed { bytes: 0, programs: 0 };
    }
    pids.truncate(got as usize / 4);
    let mut programs = 0;
    for pid in pids {
        if pid == 0 || pid == 4 || pid == me || pid == front {
            continue;
        }
        let Ok(h) = (unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { continue };
        if unsafe { EmptyWorkingSet(h) }.is_ok() {
            programs += 1;
        }
        unsafe {
            let _ = CloseHandle(h);
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    let (after, _) = memory();
    Freed { bytes: before.saturating_sub(after), programs }
}

/// "1.4 GB", "820 MB".
pub fn size(bytes: f64) -> String {
    let gb = bytes / 1_073_741_824.0;
    if gb >= 10.0 {
        format!("{gb:.0} GB")
    } else if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", bytes / 1_048_576.0)
    }
}

/// A transfer rate: "12.4 MB/s", "350 KB/s".
pub fn rate(bps: f64) -> String {
    if bps >= 1_048_576.0 * 10.0 {
        format!("{:.0} MB/s", bps / 1_048_576.0)
    } else if bps >= 1_048_576.0 {
        format!("{:.1} MB/s", bps / 1_048_576.0)
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn read_some() {
        let c = super::Counters::open().unwrap();
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            println!("{:?}", c.read());
        }
    }

    /// Read every second, day and night.
    #[test]
    #[ignore]
    fn reading_leaves_nothing_behind() {
        let c = super::Counters::open().unwrap();
        let each = crate::ram::tests::stays("system readings", 150, || {
            c.read();
        });
        assert!(each < 200.0, "{each} bytes");
    }
}
