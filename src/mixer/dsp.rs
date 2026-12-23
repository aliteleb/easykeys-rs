//! The sound work itself, with nothing of Windows in it: how loud something
//! sounds, the automatic level, going above 100% without crackling, and
//! keeping two sound clocks together. Stereo, 48 kHz.

use super::tap::RATE;
use std::collections::VecDeque;

pub type Frame = [f32; 2];

pub fn amp(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// ---------------------------------------------------------------- how loud it sounds

/// One step of a filter with two samples of memory.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [[f64; 2]; 2],
}

impl Biquad {
    fn run(&mut self, ch: usize, x: f64) -> f64 {
        let z = &mut self.z[ch];
        let y = self.b[0] * x + z[0];
        z[0] = self.b[1] * x - self.a[0] * y + z[1];
        z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Frames in one step of the loudness (a twentieth of a second).
const STEP: usize = RATE as usize / 20;
/// Steps in the long window (3 s).
const LONG: usize = 60;

/// Loudness as the ear hears it (ITU-R BS.1770, in LUFS), step by step.
struct Loudness {
    shelf: Biquad,
    pass: Biquad,
    sum: f64,
    n: usize,
    steps: VecDeque<f64>,
}

fn lufs(power: f64) -> f32 {
    (-0.691 + 10.0 * power.max(1e-12).log10()) as f32
}

impl Loudness {
    fn new() -> Loudness {
        Loudness {
            shelf: Biquad { b: [1.53512485958697, -2.69169618940638, 1.19839281085285], a: [-1.69065929318241, 0.73248077421585], z: Default::default() },
            pass: Biquad { b: [1.0, -2.0, 1.0], a: [-1.99004745483398, 0.99007225036621], z: Default::default() },
            sum: 0.0,
            n: 0,
            steps: VecDeque::with_capacity(LONG + 1),
        }
    }

    /// True when a step was completed.
    fn push(&mut self, f: Frame) -> bool {
        for (ch, x) in f.iter().enumerate() {
            let y = self.shelf.run(ch, *x as f64);
            let y = self.pass.run(ch, y);
            self.sum += y * y;
        }
        self.n += 1;
        if self.n < STEP {
            return false;
        }
        self.steps.push_back(self.sum / STEP as f64);
        if self.steps.len() > LONG {
            self.steps.pop_front();
        }
        (self.sum, self.n) = (0.0, 0);
        true
    }

    /// Over the last `n` steps.
    fn last(&self, n: usize) -> f32 {
        let n = n.min(self.steps.len()).max(1);
        lufs(self.steps.iter().rev().take(n).sum::<f64>() / n as f64)
    }

    /// Over the window, without its pauses.
    fn long(&self) -> f32 {
        let mean = |floor: f64| {
            let v: Vec<f64> = self.steps.iter().copied().filter(|p| *p > floor).collect();
            (v.iter().sum::<f64>() / v.len().max(1) as f64, v.len())
        };
        let (all, _) = mean(10f64.powf((SILENCE as f64 + 0.691) / 10.0));
        let (p, n) = mean(all / 10.0);
        if n == 0 { -100.0 } else { lufs(p) }
    }
}

// ---------------------------------------------------------------- the automatic level

/// Quieter than this is a pause or hiss: never raised.
const SILENCE: f32 = -56.0;
const MOST_UP: f32 = 18.0;
const MOST_DOWN: f32 = -30.0;
/// This close to the wanted level is close enough: music keeps its life.
const NEAR: f32 = 1.5;

/// Brings what an app plays to one comfortable loudness.
pub struct Level {
    loud: Loudness,
    /// What it aims for, in LUFS.
    pub target: f32,
    /// The change it makes now, in dB.
    gain: f32,
    quiet_steps: usize,
}

impl Level {
    pub fn new(target: f32) -> Level {
        Level { loud: Loudness::new(), target, gain: 0.0, quiet_steps: 0 }
    }

    pub fn gain_db(&self) -> f32 {
        self.gain
    }

    /// Hears one frame; the gain moves once every twentieth of a second.
    pub fn hear(&mut self, f: Frame) {
        if !self.loud.push(f) {
            return;
        }
        let now = self.loud.last(3);
        if now < SILENCE {
            self.quiet_steps += 1;
            // After a pause it's something else: measured afresh.
            if self.quiet_steps == 24 {
                self.loud.steps.clear();
            }
            return;
        }
        self.quiet_steps = 0;
        let have = self.loud.steps.len();
        let long = self.loud.long();
        let want = (self.target - long).clamp(MOST_DOWN, MOST_UP);
        let per_step = 1.0 / 20.0;
        // Suddenly much louder than wanted: down at once, whatever the average says.
        let over = now + self.gain - self.target;
        if over > 5.0 {
            self.gain = (self.gain - (over - 4.0) * 0.45).max(MOST_DOWN);
        } else if have >= 4 {
            let off = want - self.gain;
            // Quick while it is still finding the level, calm afterwards.
            let settled = have >= LONG / 2;
            let rate = match (off > 0.0, settled) {
                // A bit faster the further off it is.
                (true, true) => 2.5 + (off - 6.0).max(0.0) * 0.7,
                (true, false) => 14.0,
                (false, true) => 8.0,
                (false, false) => 30.0,
            };
            if off.abs() > if settled { NEAR } else { 0.3 } {
                self.gain += off.clamp(-rate * per_step, rate * per_step);
            }
        }
    }
}

// ---------------------------------------------------------------- above 100% without crackling

/// The loudest sample that leaves (-0.5 dB).
const CEILING: f32 = 0.944;
/// Sees peaks this many frames before they play (1.5 ms), to turn down in time.
const AHEAD: usize = 72;

/// Turns the sound down for as long as a peak lasts, so nothing is cut off.
pub struct Limiter {
    line: VecDeque<Frame>,
    /// (frame number, the gain it needs): rising gains only, so the first is the smallest.
    need: VecDeque<(u64, f32)>,
    at: u64,
    held: f32,
    smooth: VecDeque<f32>,
    sum: f64,
}

impl Limiter {
    pub fn new() -> Limiter {
        Limiter { line: VecDeque::from(vec![[0.0; 2]; AHEAD]), need: VecDeque::new(), at: 0, held: 1.0, smooth: VecDeque::from(vec![1.0; AHEAD]), sum: AHEAD as f64 }
    }

    pub fn run(&mut self, f: Frame) -> Frame {
        let peak = f[0].abs().max(f[1].abs());
        let g = if peak > CEILING { CEILING / peak } else { 1.0 };
        while self.need.back().is_some_and(|(_, x)| *x >= g) {
            self.need.pop_back();
        }
        self.need.push_back((self.at, g));
        while self.need.front().is_some_and(|(n, _)| *n + AHEAD as u64 <= self.at) {
            self.need.pop_front();
        }
        self.at += 1;
        let low = self.need.front().map_or(1.0, |x| x.1);
        // Down at once, back up over about a tenth of a second.
        const BACK: f32 = 1.0 / (RATE as f32 * 0.09);
        self.held = if low < self.held { low } else { self.held + (low - self.held) * BACK };
        // Averaged over the frames ahead: reaches the gain just as the peak plays.
        self.smooth.push_back(self.held);
        self.sum += self.held as f64 - self.smooth.pop_front().unwrap_or(1.0) as f64;
        let g = (self.sum / AHEAD as f64) as f32;
        self.line.push_back(f);
        let out = self.line.pop_front().unwrap_or_default();
        [(out[0] * g).clamp(-1.0, 1.0), (out[1] * g).clamp(-1.0, 1.0)]
    }
}

// ---------------------------------------------------------------- two clocks

/// Frames looked at around each point between two frames.
const TAPS: usize = 32;
const PHASES: usize = 256;

/// Plays a hair faster or slower, by far too little to hear, for a source and
/// a device whose clocks don't agree. At the same speed it changes nothing.
pub struct Stretch {
    table: Vec<[f32; TAPS]>,
    line: VecDeque<Frame>,
    /// Where between two frames the next one is read.
    pos: f64,
}

impl Stretch {
    pub fn new() -> Stretch {
        let table = (0..=PHASES)
            .map(|p| {
                let mut t = [0f32; TAPS];
                for (i, t) in t.iter_mut().enumerate() {
                    let x = i as f64 - (TAPS / 2 - 1) as f64 - p as f64 / PHASES as f64;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { (x * std::f64::consts::PI).sin() / (x * std::f64::consts::PI) };
                    let edge = (x / (TAPS / 2) as f64).clamp(-1.0, 1.0);
                    *t = (sinc * (edge * std::f64::consts::FRAC_PI_2).cos().powi(2)) as f32;
                }
                let sum: f32 = t.iter().sum();
                t.map(|x| x / sum)
            })
            .collect();
        Stretch { table, line: VecDeque::from(vec![[0.0; 2]; TAPS - 1]), pos: 0.0 }
    }

    /// Adds `f`, and what can be played of it to `out` (1, now and then 0 or 2 frames).
    pub fn push(&mut self, f: Frame, speed: f64, out: &mut Vec<Frame>) {
        self.line.push_back(f);
        while self.pos < 1.0 {
            let at = self.pos * PHASES as f64;
            let (i, part) = (at as usize, at.fract() as f32);
            let (a, b) = (&self.table[i], &self.table[i + 1]);
            let mut y = [0f32; 2];
            for (n, x) in self.line.iter().enumerate() {
                let w = a[n] + (b[n] - a[n]) * part;
                y[0] += x[0] * w;
                y[1] += x[1] * w;
            }
            out.push(y);
            self.pos += speed;
        }
        self.pos -= 1.0;
        self.line.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like noise (syllables, and a short pause each 2 s) or a steady hum.
    struct Src(u32, usize);
    impl Src {
        fn noise(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
        }
        fn speech(&mut self, amp: f32) -> Frame {
            let t = self.1 as f32 / RATE as f32;
            self.1 += 1;
            let env = if t % 2.0 > 1.7 { 0.0 } else { (t * 4.0 * std::f32::consts::PI).sin().abs() };
            let x = self.noise() * amp * env;
            [x, x]
        }
    }

    /// Plays `parts` (level, seconds) through the level; the loudness that
    /// comes out in the last second of each, and the gain's swing there.
    fn run(target: f32, parts: &[(f32, f32)]) -> Vec<(f32, f32)> {
        let (mut lv, mut src) = (Level::new(target), Src(7, 0));
        let mut out = vec![];
        for (level, secs) in parts {
            let n = (secs * RATE as f32) as usize;
            let mut l = Loudness::new();
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for i in 0..n {
                let x = src.speech(amp(*level));
                lv.hear(x);
                if i + 2 * RATE as usize >= n {
                    let g = amp(lv.gain_db());
                    l.push([x[0] * g, x[1] * g]);
                    (lo, hi) = (lo.min(lv.gain_db()), hi.max(lv.gain_db()));
                }
            }
            out.push((l.long(), hi - lo));
        }
        out
    }

    #[test]
    fn quiet_goes_up_and_loud_goes_down() {
        // About -35, -11 and -23 LUFS going in.
        for (level, name) in [(-26.0, "quiet"), (-2.0, "loud"), (-14.0, "usual")] {
            let (l, swing) = run(-20.0, &[(level, 7.0)])[0];
            println!("{name}: {l:.1} LUFS, gain moves {swing:.1} dB");
            assert!((l + 20.0).abs() < 2.6, "{name} came out at {l}");
            assert!(swing < 2.0, "{name}: the gain moves by {swing}");
        }
    }

    #[test]
    fn a_sudden_loud_part_is_caught_quickly() {
        let (mut lv, mut src) = (Level::new(-20.0), Src(3, 0));
        for _ in 0..RATE * 6 {
            lv.hear(src.speech(amp(-28.0)));
        }
        let before = lv.gain_db();
        for _ in 0..RATE * 4 / 10 {
            lv.hear(src.speech(amp(-2.0)));
        }
        println!("{before:.1} dB, 0.4 s into the loud part {:.1} dB", lv.gain_db());
        assert!(before > 9.0 && lv.gain_db() < 0.0);
    }

    #[test]
    fn silence_and_hiss_are_left_alone() {
        let (mut lv, mut src) = (Level::new(-20.0), Src(3, 0));
        for _ in 0..RATE * 5 {
            lv.hear(src.speech(amp(-10.0)));
        }
        let g = lv.gain_db();
        for _ in 0..RATE * 5 {
            let x = src.noise() * amp(-62.0);
            lv.hear([x, x]);
        }
        assert_eq!(g, lv.gain_db());
    }

    #[test]
    fn peaks_are_turned_down_not_cut() {
        let mut l = Limiter::new();
        let mut last = 0.0f32;
        for i in 0..RATE {
            // 300% of a full tone, with soft sound around it.
            let a = if (RATE / 4..RATE / 2).contains(&i) { 3.0 } else { 0.3 };
            let x = (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * a;
            let y = l.run([x, x])[0];
            assert!(y.abs() <= CEILING + 0.002, "{y} at {i}");
            // No jump a 440 Hz tone couldn't make.
            assert!((y - last).abs() < 0.075, "a click at {i}: {last} to {y}");
            last = y;
        }
        // Under the ceiling: the very same samples, a bit later.
        let mut l = Limiter::new();
        let v: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.1).sin() * 0.9).collect();
        let o: Vec<f32> = v.iter().map(|x| l.run([*x, *x])[0]).collect();
        assert!(o[AHEAD..].iter().zip(&v).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn a_hair_faster_changes_only_the_length() {
        for (speed, hz) in [(1.0, 1000.0f64), (1.002, 1000.0), (0.998, 15000.0)] {
            let (mut s, mut out) = (Stretch::new(), vec![]);
            let n = RATE as usize;
            for i in 0..n {
                let x = (i as f64 * hz * std::f64::consts::TAU / RATE as f64).sin() as f32 * 0.5;
                s.push([x, x], speed, &mut out);
            }
            assert!((out.len() as f64 - n as f64 / speed).abs() < 3.0);
            let rms = (out[2000..].iter().map(|x| (x[0] as f64).powi(2)).sum::<f64>() / (out.len() - 2000) as f64).sqrt();
            assert!((rms - 0.5 / 2f64.sqrt()).abs() < 0.004, "{hz} Hz at {speed}: {rms}");
        }
    }
}
