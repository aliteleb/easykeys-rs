//! Case RGB follows the microphone (setting MicRgbSync): solid red while muted,
//! green that glows with the voice while on. MSI Mystic Light 185-byte
//! protocol; the board's own lighting comes back when this is turned off.

use super::hid::{self, Device};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const REPORT: u8 = 0x52;
const LEN: usize = 185;
const ZONES: [usize; 17] = [1, 11, 21, 31, 42, 64, 74, 84, 94, 104, 114, 124, 134, 144, 154, 164, 174];

struct Board {
    dev: Device,
    original: Vec<u8>,
}

fn find_board() -> Option<Board> {
    for info in hid::list().into_iter().filter(|i| i.vid == 0x1462) {
        let Some(dev) = Device::open_any(&info) else { continue };
        let mut buf = vec![0u8; LEN];
        buf[0] = REPORT;
        if dev.get_feature(&mut buf) && buf[0] == REPORT {
            return Some(Board { dev, original: buf });
        }
    }
    None
}

fn packet(base: &[u8], r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut p = base.to_vec();
    for &o in &ZONES {
        p[o] = 0x01; // static
        p[o + 1] = r;
        p[o + 2] = g;
        p[o + 3] = b;
        p[o + 4] = (p[o + 4] & 0x80) | (10 << 2);
        p[o + 5] = r;
        p[o + 6] = g;
        p[o + 7] = b;
        p[o + 8] |= 0x80;
    }
    p[LEN - 1] = 0; // don't save to the board
    p
}

struct Running {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// Starts or stops the sync. Starting fails (false) when no board is found.
pub fn set_enabled(on: bool) -> bool {
    let mut running = RUNNING.lock().unwrap();
    if !on {
        if let Some(r) = running.take() {
            r.stop.store(true, Ordering::Relaxed);
            let _ = r.thread.join();
        }
        return true;
    }
    if running.is_some() {
        return true;
    }
    let Some(board) = find_board() else { return false };
    let stop = Arc::new(AtomicBool::new(false));
    let level = Arc::new(Mutex::new(crate::mic::Live { muted: true, peak: 0.0 }));
    {
        let level = level.clone();
        crate::mic::listen("rgb", move |live| *level.lock().unwrap() = live);
    }
    let s = stop.clone();
    let thread = std::thread::Builder::new()
        .name("mic rgb".into())
        .spawn(move || {
            let mut smooth = 0f32;
            let mut last: Option<(u8, u8)> = None;
            let mut sent = Instant::now();
            while !s.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(25));
                let live = *level.lock().unwrap();
                let (r, g) = if live.muted {
                    smooth = 0.0;
                    (255u8, 0u8)
                } else {
                    let target = (live.peak * 1.6).clamp(0.0, 1.0).sqrt();
                    smooth += (target - smooth) * if target > smooth { 0.75 } else { 0.12 };
                    (0, ((25.0 + smooth * 230.0) as u32 & !3).min(255) as u8)
                };
                if last != Some((r, g)) || sent.elapsed() >= Duration::from_secs(2) {
                    if board.dev.set_feature(&packet(&board.original, r, g, 0)) {
                        last = Some((r, g));
                        sent = Instant::now();
                    }
                }
            }
            crate::mic::unlisten("rgb");
            let _ = board.dev.set_feature(&board.original);
        })
        .expect("rgb thread");
    *running = Some(Running { stop, thread });
    true
}
