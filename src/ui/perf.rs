//! Development: how fast a page opens and scrolls, without clicking
//! (`--shot <page> <out.txt> [ar]`: a `.txt` out writes timings, not a picture).
//! The window sits off screen; wheel notches are sent to it directly.

use super::with;
use slint::ComponentHandle;
use slint::platform::WindowEvent;
use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Frames {
    start: Option<Instant>,
    /// When each frame started, and how long drawing it took.
    done: Vec<(Instant, Duration)>,
}

pub fn stats(f: &[(Instant, Duration)]) -> String {
    if f.is_empty() {
        return "no frames".into();
    }
    let mut d: Vec<f64> = f.iter().map(|x| x.1.as_secs_f64() * 1000.0).collect();
    d.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = d.iter().sum::<f64>() / d.len() as f64;
    let gaps: Vec<f64> = f.windows(2).map(|w| (w[1].0 - w[0].0).as_secs_f64() * 1000.0).collect();
    let span = (f.last().unwrap().0 - f[0].0).as_secs_f64();
    let mut gs = gaps.clone();
    gs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pc = |p: usize| gs.get((gs.len() * p / 100).min(gs.len().saturating_sub(1))).copied().unwrap_or(0.0);
    let spread = format!(" | gaps p10 {:.1} p50 {:.1} p90 {:.1} ms", pc(10), pc(50), pc(90));
    format!(
        "{} frames, draw avg {:.1} ms, p50 {:.1}, p95 {:.1}, max {:.1}; {:.0} fps; longest gap {:.1} ms (after frame {}, drawn in {:.1} ms); missed frames (gaps of 20-200 ms) {}; at 144 Hz: {:.0}% of frames on the next refresh (gap under 8.5 ms), {:.0}% one late (8.5-15.5 ms)",
        d.len(),
        avg,
        d[d.len() / 2],
        d[(d.len() * 95 / 100).min(d.len() - 1)],
        d[d.len() - 1],
        if span > 0.0 { (f.len() - 1) as f64 / span } else { 0.0 },
        gaps.iter().cloned().fold(0.0, f64::max),
        gaps.iter().enumerate().fold((0, 0.0), |b, (i, g)| if *g > b.1 { (i, *g) } else { b }).0,
        gaps.iter().enumerate().fold((0, 0.0), |b, (i, g)| if *g > b.1 { (i, *g) } else { b }).0.checked_add(1).and_then(|i| f.get(i)).map_or(0.0, |x| x.1.as_secs_f64() * 1000.0),
        gaps.iter().filter(|g| **g > 20.0 && **g < 200.0).count(),
        gaps.iter().filter(|g| **g < 8.5).count() as f64 * 100.0 / gaps.len().max(1) as f64,
        gaps.iter().filter(|g| **g >= 8.5 && **g < 15.5).count() as f64 * 100.0 / gaps.len().max(1) as f64,
    ) + &spread
}

/// Frame starts from the tick in the window itself (any renderer).
fn probe_stats(t: &[Instant]) -> String {
    if t.len() < 2 {
        return "no frames".into();
    }
    let mut g: Vec<f64> = t.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect();
    let n = g.len();
    let fps = n as f64 / (*t.last().unwrap() - t[0]).as_secs_f64();
    let on = g.iter().filter(|x| **x < 8.5).count() as f64 * 100.0 / n as f64;
    let late = g.iter().filter(|x| **x >= 8.5 && **x < 15.5).count() as f64 * 100.0 / n as f64;
    g.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pc = |p: usize| g[(n * p / 100).min(n - 1)];
    format!("{} frames, {:.0} fps; at 144 Hz {:.0}% on time, {:.0}% one late; gaps p10 {:.1} p50 {:.1} p90 {:.1} p99 {:.1} max {:.1} ms", n + 1, fps, on, late, pc(10), pc(50), pc(90), pc(99), g[n - 1])
}

pub fn run(page: String, out: String) {
    let frames = Rc::new(RefCell::new(Frames::default()));
    let report = Rc::new(RefCell::new(String::new()));
    let probe: Rc<RefCell<Vec<Instant>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let pr = probe.clone();
        with(move |u| {
            u.win.global::<super::State>().set_dbg_probe(true);
            u.win.global::<super::Api>().on_dbg_frame(move || pr.borrow_mut().push(Instant::now()));
        });
    }
    let f = frames.clone();
    with(move |u| {
        let _ = u.win.window().set_rendering_notifier(move |state, _| match state {
            slint::RenderingState::BeforeRendering => f.borrow_mut().start = Some(Instant::now()),
            slint::RenderingState::AfterRendering => {
                super::main_frame_drawn();
                let mut f = f.borrow_mut();
                if let Some(s) = f.start.take() {
                    f.done.push((s, s.elapsed()));
                }
            }
            _ => {}
        });
    });
    let step = |ms: u64, f: Box<dyn FnOnce()>| slint::Timer::single_shot(Duration::from_millis(ms), f);
    // 1. Open the page.
    let (fr, rp) = (frames.clone(), report.clone());
    step(
        800,
        Box::new(move || {
            fr.borrow_mut().done.clear();
            let t = Instant::now();
            // Ticks every 5 ms: a gap means the thread was busy.
            let ticks: Rc<RefCell<Vec<u128>>> = Rc::new(RefCell::new(Vec::new()));
            let tk = ticks.clone();
            let ticker = Rc::new(slint::Timer::default());
            ticker.start(slint::TimerMode::Repeated, Duration::from_millis(5), move || tk.borrow_mut().push(t.elapsed().as_millis()));
            let pg = page.clone();
            with(move |u| u.go(&pg, ""));
            let go = t.elapsed();
            let (fr2, rp2) = (fr.clone(), rp.clone());
            step(
                700,
                Box::new(move || {
                    {
                        let f = fr2.borrow();
                        let first = f.done.iter().find(|x| x.0 >= t);
                        let mut r = rp2.borrow_mut();
                        let _ = writeln!(r, "open: go() {:.1} ms", go.as_secs_f64() * 1000.0);
                        if let Some(x) = first {
                            let _ = writeln!(r, "open: first frame drawn {:.1} ms after go(), drawing it {:.1} ms", ((x.0 + x.1) - t).as_secs_f64() * 1000.0, x.1.as_secs_f64() * 1000.0);
                        }
                        let _ = writeln!(r, "open, first 700 ms: {}", stats(&f.done));
                        // When each frame started (ms after go()) and how long it took.
                        let line: Vec<String> = f.done.iter().filter(|x| x.0 >= t).map(|x| format!("{:.0}+{:.0}", (x.0 - t).as_secs_f64() * 1000.0, x.1.as_secs_f64() * 1000.0)).collect();
                        let _ = writeln!(r, "open frames: {}", line.join(" "));
                        let tv = ticks.borrow();
                        let gaps: Vec<String> = tv.windows(2).filter(|w| w[1] - w[0] > 25).map(|w| format!("{}..{}", w[0], w[1])).collect();
                        let _ = writeln!(r, "open thread gaps: {} (ticks {})", gaps.join(" "), tv.len());
                        ticker.stop();
                    }
                    // 2. Render again (an icon arriving, a search letter).
                    fr2.borrow_mut().done.clear();
                    let t = Instant::now();
                    with(move |u| u.render());
                    let extra = Rc::new(RefCell::new(String::new()));
                    {
                        let ex = extra.clone();
                        with(move |u| {
                            let time = |f: &mut dyn FnMut(&mut super::Ui), u: &mut super::Ui| {
                                let t = Instant::now();
                                for _ in 0..10 {
                                    f(u);
                                }
                                t.elapsed().as_secs_f64() * 100.0
                            };
                            let g = time(&mut |u| super::tools::render_guide(u), u);
                            let st = time(&mut |u| u.push_status(), u);
                            let th = time(&mut |u| super::settings::push_theme(u), u);
                            let pr = time(&mut |u| { let _ = u.profiles(); }, u);
                            let fm = time(&mut |u| { let _ = u.find_macro("x"); }, u);
                            let _ = write!(ex.borrow_mut(), "each: render_guide {g:.2} ms, push_status {st:.2}, push_theme {th:.2}, profiles() {pr:.2}, find_macro {fm:.3}");
                        });
                    }
                    let re = t.elapsed();
                    let (fr3, rp3, extra) = (fr2.clone(), rp2.clone(), extra.clone());
                    step(
                        400,
                        Box::new(move || {
                            {
                                let f = fr3.borrow();
                                let mut r = rp3.borrow_mut();
                                let _ = writeln!(r, "{}", extra.borrow());
                                let _ = writeln!(r, "render() again: {:.1} ms; then {}", re.as_secs_f64() * 1000.0, stats(&f.done));
                            }
                            // INPUTFORGE_MANUAL=<s>: no made-up scrolling; the frames of
                            // whatever a real hand does in that time.
                            if let Some(secs) = std::env::var("INPUTFORGE_MANUAL").ok().and_then(|v| v.parse::<u64>().ok()) {
                                fr3.borrow_mut().done.clear();
                                let (fr4, rp4) = (fr3.clone(), rp3.clone());
                                let out = out.clone();
                                slint::Timer::single_shot(Duration::from_secs(secs), move || {
                                    let f = fr4.borrow();
                                    let mut r = rp4.borrow_mut();
                                    let _ = writeln!(r, "manual: {}", stats(&f.done));
                                    let mut gaps: Vec<f64> = f.done.windows(2).map(|w| (w[1].0 - w[0].0).as_secs_f64() * 1000.0).filter(|g| *g < 200.0).collect();
                                    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap());
                                    if !gaps.is_empty() {
                                        let _ = writeln!(r, "manual gaps: p50 {:.1} ms, p90 {:.1}, p99 {:.1}; over 10 ms {}, over 20 ms {}, of {}", gaps[gaps.len() / 2], gaps[gaps.len() * 9 / 10], gaps[gaps.len() * 99 / 100], gaps.iter().filter(|g| **g > 10.0).count(), gaps.iter().filter(|g| **g > 20.0).count(), gaps.len());
                                    }
                                    let _ = std::fs::write(&out, r.as_bytes());
                                    crate::end();
                                });
                                return;
                            }
                            // 3. Scroll: a wheel notch every 16 ms, down then up.
                            fr3.borrow_mut().done.clear();
                            probe.borrow_mut().clear();
                            let probe = probe.clone();
                            let n = Rc::new(std::cell::Cell::new(0));
                            let spent = Rc::new(std::cell::Cell::new(Duration::ZERO));
                            let began = Instant::now();
                            let timer = Rc::new(slint::Timer::default());
                            let (fr4, rp4, tm) = (fr3.clone(), rp3.clone(), timer.clone());
                            timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
                                let i = n.get();
                                n.set(i + 1);
                                // INPUTFORGE_HUMAN: as a hand turning a mouse wheel slowly:
                                // one notch (60 px) about every 128 ms, down then back up.
                                let human = std::env::var_os("INPUTFORGE_HUMAN").is_some();
                                let (last, stop) = if human { (272, 300) } else { (120, 140) };
                                let notch = if human {
                                    (i % 8 == 0).then(|| if i < 136 { -60.0 } else { 60.0 })
                                } else if i < 120 {
                                    Some(if i < 60 { -40.0 } else { 40.0 })
                                } else {
                                    None
                                };
                                // A picture halfway down, to see what was scrolled.
                                if i == last / 4 {
                                    let png = out.replace(".txt", ".png");
                                    with(move |u| {
                                        if let Ok(img) = u.win.window().take_snapshot() {
                                            let _ = std::fs::write(&png, crate::sysinfo::encode_png(img.width(), img.height(), img.as_bytes()));
                                        }
                                    });
                                }
                                if i < last {
                                    let Some(dy) = notch else { return };
                                    let sp = spent.clone();
                                    with(move |u| {
                                        let t = Instant::now();
                                        let p = slint::LogicalPosition::new(600.0, 500.0);
                                        u.win.window().dispatch_event(WindowEvent::PointerMoved { position: p });
                                        u.win.window().dispatch_event(WindowEvent::PointerScrolled { position: p, delta_x: 0.0, delta_y: dy });
                                        sp.set(sp.get() + t.elapsed());
                                    });
                                } else if i == stop {
                                    tm.stop();
                                    let mut r = rp4.borrow_mut();
                                    let _ = writeln!(r, "scroll: {}", stats(&fr4.borrow().done));
                                    let _ = writeln!(r, "probe: {}", probe_stats(&probe.borrow()));
                                    let _ = writeln!(r, "scroll: 140 ticks took {:.0} ms (16 ms each asked), handling the wheel events {:.0} ms", began.elapsed().as_secs_f64() * 1000.0, spent.get().as_secs_f64() * 1000.0);
                                    let _ = std::fs::write(&out, r.as_bytes());
                                    crate::end();
                                }
                            });
                            std::mem::forget(timer);
                        }),
                    );
                }),
            );
        }),
    );
}

/// Notes when the main window draws (see `main_busy`). Development builds
/// also log, every couple of seconds while it's busy drawing (scrolling, a
/// page opening), how long its frames took.
pub fn watch() {
    let frames = Rc::new(RefCell::new(Frames::default()));
    let f = frames.clone();
    with(move |u| {
        let _ = u.win.window().set_rendering_notifier(move |state, _| match state {
            slint::RenderingState::BeforeRendering => f.borrow_mut().start = Some(Instant::now()),
            slint::RenderingState::AfterRendering => {
                let mut f = f.borrow_mut();
                if let Some(s) = f.start.take() {
                    f.done.push((s, s.elapsed()));
                }
            }
            _ => {}
        });
    });
    if !cfg!(debug_assertions) {
        return;
    }
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || {
        let done = std::mem::take(&mut frames.borrow_mut().done);
        // INPUTFORGE_FRAMES: those of a page standing still too.
        if done.len() >= 20 || (!done.is_empty() && std::env::var_os("INPUTFORGE_FRAMES").is_some()) {
            with(move |u| crate::log::info(&format!("frames on {}: {}", u.page, stats(&done))));
        }
    });
    std::mem::forget(timer);
}

/// The same for another window: development builds log how long its frames
/// take while it's drawing. The timer stops when let go.
pub fn note(w: &slint::Window, name: &'static str) -> Option<slint::Timer> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let frames = Rc::new(RefCell::new(Frames::default()));
    let f = frames.clone();
    w.set_rendering_notifier(move |state, _| match state {
        slint::RenderingState::BeforeRendering => f.borrow_mut().start = Some(Instant::now()),
        slint::RenderingState::AfterRendering => {
            let mut f = f.borrow_mut();
            if let Some(s) = f.start.take() {
                f.done.push((s, s.elapsed()));
            }
        }
        _ => {}
    })
    .ok()?;
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || {
        let done = std::mem::take(&mut frames.borrow_mut().done);
        if done.len() >= 20 {
            crate::log::info(&format!("frames on {name}: {}", stats(&done)));
        }
    });
    Some(timer)
}
