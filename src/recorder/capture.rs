//! Sound from Windows: what the computer plays (loopback) or the microphone,
//! as 48 kHz samples on one shared timeline, so the two stay together and a
//! device that sends nothing (nothing is playing) leaves silence, not a hole.

use std::collections::VecDeque;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub const RATE: u32 = 48_000;

/// Where a frame falls on the timeline: frames since the clock was made.
#[derive(Clone, Copy)]
pub struct Clock {
    /// In 100 ns, as WASAPI stamps its packets.
    zero: u64,
}

fn now_100ns() -> u64 {
    let (mut c, mut f) = (0i64, 1i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as u128 * 10_000_000 / f.max(1) as u128) as u64
}

impl Clock {
    pub fn new() -> Clock {
        Clock { zero: now_100ns() }
    }
    pub fn now(&self) -> u64 {
        self.at(now_100ns())
    }
    fn at(&self, t: u64) -> u64 {
        (t.saturating_sub(self.zero) as u128 * RATE as u128 / 10_000_000) as u64
    }
}

/// Samples waiting to be read, placed on the timeline.
pub struct Track {
    ch: usize,
    buf: VecDeque<i16>,
    /// The timeline frame of the first sample in `buf`.
    head: u64,
}

/// Off by more than this from the timeline: a real gap (or a device that
/// started again), filled or skipped at once.
const JUMP: i64 = RATE as i64 / 20;
/// Off by more than this: the device's clock runs a bit fast or slow, put
/// right one frame at a time, too little to hear.
const DRIFT: i64 = RATE as i64 / 200;

impl Track {
    pub fn new(ch: usize) -> Track {
        Track { ch, buf: VecDeque::new(), head: 0 }
    }

    fn end(&self) -> u64 {
        self.head + (self.buf.len() / self.ch) as u64
    }

    /// Adds samples that were heard at frame `at` (`None`: right after the last).
    pub fn push(&mut self, at: Option<u64>, data: &[i16]) {
        let ch = self.ch;
        let mut data = data;
        if let Some(at) = at {
            if self.buf.is_empty() && at > self.head {
                self.head = at;
            }
            let diff = at as i64 - self.end() as i64;
            if diff > JUMP {
                self.buf.extend(std::iter::repeat_n(0i16, diff as usize * ch));
            } else if diff < -JUMP {
                let skip = ((-diff) as usize * ch).min(data.len());
                data = &data[skip..];
            } else if diff > DRIFT && data.len() >= ch {
                // One frame twice.
                self.buf.extend(&data[..ch]);
            } else if diff < -DRIFT && data.len() >= ch {
                data = &data[ch..];
            }
        }
        self.buf.extend(data);
        // Never more than 10 s waiting (the reader is far behind or stopped).
        let max = RATE as usize * 10 * ch;
        if self.buf.len() > max {
            let extra = (self.buf.len() - max) / ch;
            self.buf.drain(..extra * ch);
            self.head += extra as u64;
        }
    }

    /// `n` frames from frame `at` on, silence where there was nothing.
    pub fn take(&mut self, at: u64, n: usize) -> Vec<i16> {
        let ch = self.ch;
        if self.head < at {
            let old = ((at - self.head) as usize).min(self.buf.len() / ch);
            self.buf.drain(..old * ch);
            self.head += old as u64;
            if self.buf.is_empty() {
                self.head = at;
            }
        }
        let mut out = Vec::with_capacity(n * ch);
        let lead = (self.head.saturating_sub(at) as usize).min(n);
        out.resize(lead * ch, 0);
        let have = (n - lead).min(self.buf.len() / ch);
        out.extend(self.buf.drain(..have * ch));
        self.head += have as u64;
        out.resize(n * ch, 0);
        out
    }
}

/// An open device.
struct Open {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    id: String,
}

/// The computer's sound or the microphone, following Windows' default device.
pub struct Source {
    mic: bool,
    open: Option<Open>,
    pub track: Track,
    checked: std::time::Instant,
    /// Why it isn't open, the last time it was tried.
    pub problem: Option<String>,
    /// Loudest sample since it was last asked for, 0..1.
    peak: f32,
}

fn default_device(mic: bool) -> windows::core::Result<(IMMDevice, String)> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = all.GetDefaultAudioEndpoint(if mic { eCapture } else { eRender }, eConsole)?;
        let p = d.GetId()?;
        let id = p.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        Ok((d, id))
    }
}

/// How loud the computer's sound is right now, 0..1, without recording it.
pub fn playing_level() -> f32 {
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    default_device(false).and_then(|(d, _)| unsafe { d.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)?.GetPeakValue() }).unwrap_or(0.0)
}

fn open(mic: bool) -> windows::core::Result<Open> {
    let (dev, id) = default_device(mic)?;
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let ch: u16 = if mic { 1 } else { 2 };
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: ch,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * ch as u32 * 2,
            nBlockAlign: ch * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // Windows converts whatever the device uses to the format above.
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if !mic {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // Room for a second, so a busy PC doesn't lose any.
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, &fmt, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok(Open { client, capture, id })
    }
}

impl Source {
    pub fn new(mic: bool) -> Source {
        let mut s = Source { mic, open: None, track: Track::new(if mic { 1 } else { 2 }), checked: std::time::Instant::now(), problem: None, peak: 0.0 };
        s.reopen();
        s
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    fn reopen(&mut self) {
        self.close();
        self.checked = std::time::Instant::now();
        match open(self.mic) {
            Ok(o) => {
                self.open = Some(o);
                self.problem = None;
            }
            Err(e) => self.problem = Some(e.message()),
        }
    }

    fn close(&mut self) {
        if let Some(o) = self.open.take() {
            unsafe {
                let _ = o.client.Stop();
            }
        }
    }

    pub fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// Takes in what was heard since last time. Follows a new default device
    /// (headphones plugged in) and one that went away and came back.
    pub fn poll(&mut self, clock: &Clock) {
        if self.checked.elapsed().as_millis() > 1500 {
            self.checked = std::time::Instant::now();
            let now = default_device(self.mic).map(|(_, id)| id).unwrap_or_default();
            if self.open.as_ref().map(|o| o.id.as_str()).unwrap_or("") != now || self.open.is_none() {
                self.reopen();
            }
        }
        let Some(o) = &self.open else { return };
        if let Err(e) = Self::drain(o, &mut self.track, &mut self.peak, clock) {
            self.problem = Some(e.message());
            self.close();
        }
    }

    fn drain(o: &Open, track: &mut Track, peak: &mut f32, clock: &Clock) -> windows::core::Result<()> {
        loop {
            unsafe {
                if o.capture.GetNextPacketSize()? == 0 {
                    return Ok(());
                }
                let (mut p, mut n, mut flags, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                o.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut qpc))?;
                let len = n as usize * track.ch;
                let at = (flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 && qpc != 0).then(|| clock.at(qpc));
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || p.is_null() {
                    track.push(at, &vec![0i16; len]);
                } else {
                    let data = std::slice::from_raw_parts(p as *const i16, len);
                    let top = data.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
                    *peak = peak.max(top as f32 / 32768.0);
                    track.push(at, data);
                }
                o.capture.ReleaseBuffer(n)?;
            }
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_are_silence() {
        let mut t = Track::new(1);
        t.push(Some(100), &[5; 10]);
        t.push(Some(20_000), &[7; 10]);
        let v = t.take(90, 20_000);
        assert!(v[..10].iter().all(|x| *x == 0));
        assert!(v[10..20].iter().all(|x| *x == 5));
        assert!(v[20..19_910].iter().all(|x| *x == 0));
        assert!(v[19_910..19_920].iter().all(|x| *x == 7));
        assert_eq!(v.len(), 20_000);
        // Nothing left: all silence.
        assert!(t.take(20_090, 50).iter().all(|x| *x == 0));
    }

    #[test]
    fn small_steps_dont_cut_the_sound() {
        // Packets stamped a little early or late join up.
        let mut t = Track::new(2);
        for i in 0..100u64 {
            let jitter = [0i64, 40, -60, 100][i as usize % 4];
            t.push(Some((i * 480) as i64 as u64 + jitter.max(0) as u64), &[9i16; 960]);
        }
        assert_eq!(t.end(), 48_000);
        assert!(t.take(0, 48_000).iter().all(|x| *x == 9));
    }

    #[test]
    fn a_slow_clock_is_followed() {
        // A device 200 ppm slow: after 10 minutes it would be 120 ms off.
        let mut t = Track::new(1);
        let mut read = 0;
        for i in 0..60_000u64 {
            let at = (i as f64 * 480.0 * 1.0002) as u64;
            t.push(Some(at), &[1; 480]);
            assert!((t.end() as i64 - (at + 480) as i64).abs() <= DRIFT + 2, "at packet {i}");
            t.take(read, 480);
            read += 480;
        }
    }
}
