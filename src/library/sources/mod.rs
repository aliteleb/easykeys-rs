//! Finding installed games, one launcher per file. Each returns what it finds;
//! a launcher that isn't installed returns nothing (not an error).

mod battlenet;
mod ea;
pub mod epic;
mod gog;
pub mod manual;
mod riot;
mod rockstar;
mod steam;
mod ubisoft;
mod xbox;
mod amazon;
mod emulated;

use super::reg::{self, Program};
use super::{Found, Source};
use std::time::{Duration, Instant};

/// Steam's picture cache on this PC (covers, backgrounds, logos by app id).
pub fn steam_cache() -> Option<std::path::PathBuf> {
    steam::steam_dir().map(|d| d.join("appcache").join("librarycache")).filter(|d| d.is_dir())
}

pub type Scan = Result<Vec<Found>, String>;

/// Steam's game folders (steamapps\common in each library), where some emulators live.
pub fn steam_common() -> Option<Vec<std::path::PathBuf>> {
    steam::steam_dir().map(|d| steam::common_dirs(&d))
}

/// Every launcher at once, each on its own thread. Those that read Windows'
/// list of installed programs share one reading of it.
pub fn scan_all() -> Vec<(Source, Scan, Duration)> {
    fn timed(source: Source, f: impl FnOnce() -> Scan) -> (Source, Scan, Duration) {
        let t = Instant::now();
        // A launcher's odd files must never take the app down.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err("crashed while reading".into()));
        (source, r, t.elapsed())
    }
    // Outlives the threads that borrow it; filled while the others already run.
    let programs_cell = std::sync::OnceLock::new();
    std::thread::scope(|s| {
        let own: Vec<_> = [
            (Source::Steam, steam::scan as fn() -> Scan),
            (Source::Epic, epic::scan),
            (Source::Ubisoft, ubisoft::scan),
            (Source::Amazon, amazon::scan),
            (Source::Xbox, xbox::scan),
            (Source::Emulated, emulated::scan),
        ]
        .into_iter()
        .map(|(src, f)| s.spawn(move || timed(src, f)))
        .collect();

        let t = Instant::now();
        let programs: &[Program] = programs_cell.get_or_init(reg::programs);
        let read = t.elapsed();
        let shared: Vec<_> = [
            (Source::Gog, gog::scan as fn(&[Program]) -> Scan),
            (Source::BattleNet, battlenet::scan),
            (Source::Ea, ea::scan),
            (Source::Riot, riot::scan),
            (Source::Rockstar, rockstar::scan),
        ]
        .into_iter()
        .map(|(src, f)| s.spawn(move || {
            let (src, r, took) = timed(src, || f(programs));
            (src, r, took + read)
        }))
        .collect();

        own.into_iter().chain(shared).filter_map(|h| h.join().ok()).collect()
    })
}

/// Whether a folder is there (a launcher's record can outlive the game).
pub fn dir_exists(p: &str) -> bool {
    !p.is_empty() && std::path::Path::new(p).is_dir()
}

pub fn file_exists(p: &str) -> bool {
    !p.is_empty() && std::path::Path::new(p).is_file()
}
