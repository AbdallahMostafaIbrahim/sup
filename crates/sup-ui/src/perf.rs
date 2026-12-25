//! Frame timing, CPU use and power, for Settings → Diagnostics and for
//! `SUP_PERF`, the scripted run that measures a release build.
//!
//! Frames come from Slint's rendering notifier. It reports when the
//! renderer starts and finishes a frame, before the frame is presented, so
//! times exclude the wait for the display. The software renderer reports
//! no frames. Recording runs only while Diagnostics is open or a scripted
//! run asks for it. Once installed, the notifier stays, but it returns at
//! once when recording is off.

use crate::{App, inbox::Inbox};
use slint::{
    ComponentHandle, GraphicsAPI, RenderingState, Timer, TimerMode, platform::WindowEvent,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    fmt::Write,
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

/// Frames kept for statistics.
const KEEP: usize = 2048;
/// A longer pause between frames ends a run of continuous drawing. Idle
/// pauses are not missed frames.
const GAP_MS: f64 = 100.0;

struct Frame {
    seq: u64,
    began: Instant,
    done: Instant,
}

#[derive(Default)]
struct Recorder {
    on: bool,
    seq: u64,
    began: Option<Instant>,
    frames: VecDeque<Frame>,
    /// Runs after each frame while a scripted run drives the window.
    after: Option<Box<dyn FnMut()>>,
}

thread_local! {
    static REC: RefCell<Recorder> = RefCell::default();
    /// Whether the notifier is installed: unknown, yes or refused.
    static INSTALLED: Cell<Option<bool>> = const { Cell::new(None) };
    static PANEL: RefCell<Panel> = RefCell::default();
    static POWER: RefCell<PowerWatch> = RefCell::default();
}

/// Startup steps and when each finished, for a scripted run. Any thread
/// may add one.
static MARKS: std::sync::Mutex<Vec<(&'static str, Instant)>> = std::sync::Mutex::new(vec![]);

/// Note that a startup step finished. A scripted run reports each one as
/// `startup_<step>_ms`, counted from process creation.
pub fn mark(step: &'static str) {
    if std::env::var_os("SUP_PERF").is_some() {
        MARKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((step, Instant::now()));
    }
}

/// Like [`mark`], once per session.
pub fn mark_once(step: &'static str) {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(vec![]);
    if std::env::var_os("SUP_PERF").is_none() {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&step) {
        seen.push(step);
        mark(step);
    }
}

fn notify(state: RenderingState, _: &GraphicsAPI) {
    let hook = REC.with(|r| {
        let mut r = r.borrow_mut();
        if !r.on {
            return None;
        }
        let now = Instant::now();
        match state {
            RenderingState::BeforeRendering => r.began = Some(now),
            RenderingState::AfterRendering => {
                r.seq += 1;
                let frame = Frame {
                    seq: r.seq,
                    began: r.began.take().unwrap_or(now),
                    done: now,
                };
                if r.frames.len() == KEEP {
                    r.frames.pop_front();
                }
                r.frames.push_back(frame);
                return r.after.take();
            }
            _ => {}
        }
        None
    });
    if let Some(mut hook) = hook {
        hook();
        REC.with(|r| {
            let mut r = r.borrow_mut();
            if r.on && r.after.is_none() {
                r.after = Some(hook);
            }
        });
    }
}

/// Start or stop recording frames. Stopping drops what was recorded.
/// Returns false when the renderer cannot report frames.
pub fn record(app: &App, on: bool) -> bool {
    REC.with(|r| {
        let mut r = r.borrow_mut();
        r.on = on;
        if !on {
            r.frames.clear();
            r.began = None;
            r.after = None;
        }
    });
    if let Some(ok) = INSTALLED.get() {
        return ok;
    }
    if !on {
        return false;
    }
    let ok = app.window().set_rendering_notifier(notify).is_ok();
    INSTALLED.set(Some(ok));
    ok
}

/// The number of the last recorded frame.
fn last_seq() -> u64 {
    REC.with(|r| r.borrow().seq)
}

/// When the first frame after `seq` finished.
fn done_after(seq: u64) -> Option<Instant> {
    REC.with(|r| {
        r.borrow()
            .frames
            .iter()
            .find(|f| f.seq > seq)
            .map(|f| f.done)
    })
}

/// Frames after `seq`, as start and finish in milliseconds from the first.
fn frames_after(seq: u64) -> Vec<(f64, f64)> {
    REC.with(|r| {
        let r = r.borrow();
        let mut it = r.frames.iter().filter(|f| f.seq > seq).peekable();
        let Some(base) = it.peek().map(|f| f.began) else {
            return vec![];
        };
        it.map(|f| (ms(f.began - base), ms(f.done - base)))
            .collect()
    })
}

fn set_after(hook: Option<Box<dyn FnMut()>>) {
    REC.with(|r| r.borrow_mut().after = hook);
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The value at quantile `q` of sorted `v`.
fn pick(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v[((v.len() as f64 - 1.0) * q).round() as usize]
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    v
}

/// Frame statistics. Intervals count only within continuous drawing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameStats {
    pub frames: usize,
    /// Median time between frames, in milliseconds.
    pub typical: f64,
    /// 95th percentile time between frames.
    pub slow: f64,
    /// Display refreshes that passed without a new frame.
    pub missed: usize,
    /// Median and 95th percentile time to draw one frame.
    pub draw_typical: f64,
    pub draw_slow: f64,
    /// Frames per second over continuous drawing.
    pub fps: f64,
}

/// Summarize frames given as (start, finish) in milliseconds. `period` is
/// the display's refresh period. A gap longer than 1.5 periods misses
/// the refreshes it spans.
pub fn summarize(frames: &[(f64, f64)], period: f64) -> FrameStats {
    let draws = sorted(frames.iter().map(|(a, b)| b - a).collect());
    let gaps: Vec<f64> = frames
        .windows(2)
        .map(|w| w[1].1 - w[0].1)
        .filter(|g| *g < GAP_MS)
        .collect();
    let missed = gaps
        .iter()
        .filter(|g| **g > period * 1.5)
        .map(|g| (g / period).round() as usize - 1)
        .sum();
    let busy: f64 = gaps.iter().sum();
    let fps = if busy > 0.0 {
        gaps.len() as f64 * 1000.0 / busy
    } else {
        0.0
    };
    let gaps = sorted(gaps);
    FrameStats {
        frames: frames.len(),
        typical: pick(&gaps, 0.5),
        slow: pick(&gaps, 0.95),
        missed,
        draw_typical: pick(&draws, 0.5),
        draw_slow: pick(&draws, 0.95),
        fps,
    }
}

/// The refresh rate of the window's display, in hertz.
pub fn refresh_hz(app: &App) -> Option<f64> {
    use slint::winit_030::WinitWindowAccessor;
    app.window()
        .with_winit_window(|w| w.current_monitor()?.refresh_rate_millihertz())
        .flatten()
        .map(|mhz| mhz as f64 / 1000.0)
        .filter(|hz| *hz > 0.0)
}

/// Process CPU time since the last sample, as a share of all cores and
/// of one core.
struct Cpu {
    at: Instant,
    used: Duration,
}

impl Cpu {
    fn start() -> Self {
        Self {
            at: Instant::now(),
            used: crate::measure::process::cpu(),
        }
    }

    fn take(&mut self) -> (f64, f64) {
        let (now, used) = (Instant::now(), crate::measure::process::cpu());
        let wall = (now - self.at).as_secs_f64().max(1e-6);
        let one = (used.saturating_sub(self.used)).as_secs_f64() / wall * 100.0;
        self.at = now;
        self.used = used;
        (one / crate::measure::process::cores() as f64, one)
    }
}

/// Settings → Diagnostics while it is open.
#[derive(Default)]
struct Panel {
    timer: Option<Timer>,
    open: bool,
    cpu: Option<Cpu>,
    last: Option<(f64, f64)>,
    hz: Option<f64>,
    frames_ok: bool,
    since: u64,
    /// Seconds sampled since the page opened.
    ticks: u32,
}

fn panel_visible(app: &App) -> bool {
    app.get_modal() == "settings" && app.get_settings_section() == 5
}

/// Diagnostics opened: sample CPU every second and record frames until it
/// closes. Opening it twice keeps one sampler.
pub fn panel_open(app: &App, state: Weak<RefCell<Inbox>>) {
    let frames_ok = record(app, true);
    let hz = refresh_hz(app);
    let start = PANEL.with(|p| {
        let mut p = p.borrow_mut();
        p.frames_ok = frames_ok;
        p.hz = hz;
        if p.open {
            return false;
        }
        p.open = true;
        p.cpu = Some(Cpu::start());
        p.last = None;
        p.since = last_seq();
        p.ticks = 0;
        true
    });
    if !start {
        return;
    }
    let weak = app.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(app) = weak.upgrade() {
            panel_tick(&app, &state);
        }
    });
    PANEL.with(|p| {
        // Replacing a stopped timer from an earlier visit drops it here,
        // outside its own callback.
        p.borrow_mut().timer = Some(timer);
    });
}

/// Each second while Diagnostics is open: sample CPU and show it, or stop
/// once the page closed.
pub(crate) fn panel_tick(app: &App, state: &Weak<RefCell<Inbox>>) {
    if !panel_visible(app) {
        return panel_close(app);
    }
    PANEL.with(|p| {
        let mut p = p.borrow_mut();
        p.last = p.cpu.as_mut().map(Cpu::take);
        p.ticks += 1;
    });
    if let Some(state) = state.upgrade()
        && let Ok(s) = state.try_borrow()
    {
        let lines = s.diagnostics(app);
        app.global::<crate::Storage>()
            .set_diag(slint::ModelRc::new(slint::VecModel::from(lines)));
    }
}

/// Diagnostics closed: stop sampling and recording.
fn panel_close(app: &App) {
    record(app, false);
    PANEL.with(|p| {
        let mut p = p.borrow_mut();
        p.open = false;
        p.cpu = None;
        p.last = None;
        if let Some(t) = &p.timer {
            t.stop();
        }
    });
}

/// Whether Diagnostics is sampling now.
#[cfg(test)]
pub fn panel_sampling() -> bool {
    PANEL.with(|p| p.borrow().open)
}

/// Diagnostics lines for CPU and frames while the page is open, and for
/// power always.
pub fn lines() -> Vec<(&'static str, String)> {
    let mut out = vec![];
    PANEL.with(|p| {
        let p = p.borrow();
        if !p.open {
            return;
        }
        out.push((
            "CPU",
            match p.last {
                Some((all, one)) => format!(
                    "{all:.1}% of all {} threads · {one:.1}% of one thread",
                    crate::measure::process::cores()
                ),
                None => "Measuring…".into(),
            },
        ));
        let period = 1000.0 / p.hz.unwrap_or(60.0);
        let s = summarize(&frames_after(p.since), period);
        // Each sample redraws this page, so a renderer that reports frames
        // has drawn some by the second sample. The software one never does.
        if !p.frames_ok || (p.ticks >= 2 && s.frames == 0) {
            out.push(("Frames", "Not reported while Sup draws in software".into()));
            return;
        }
        let hz = p.hz.map(|h| format!(" at {h:.0} Hz")).unwrap_or_default();
        if s.frames < 2 {
            out.push((
                "Frames",
                match p.hz {
                    Some(hz) => format!("Nothing has moved yet. Screen: {hz:.0} Hz"),
                    None => "Nothing has moved yet".into(),
                },
            ));
        } else {
            out.push((
                "Frames",
                format!(
                    "{:.1} ms typical · {:.1} ms slow · {} missed of {}{hz}",
                    s.typical, s.slow, s.missed, s.frames
                ),
            ));
            out.push((
                "Drawing a frame",
                format!(
                    "{:.1} ms typical · {:.1} ms slow",
                    s.draw_typical, s.draw_slow
                ),
            ));
        }
    });
    out.push(("Power", power_text(sup_platform::power(), saving())));
    out
}

pub fn power_text(p: sup_platform::Power, saving: bool) -> String {
    let source = match (p.on_battery, p.percent) {
        (false, _) => "Plugged in".to_string(),
        (true, Some(n)) => format!("On battery, {n}%"),
        (true, None) => "On battery".to_string(),
    };
    let mode = POWER.with(|w| w.borrow().mode);
    match (saving, mode) {
        (true, PowerMode::Save) => format!("{source} · saving power, animations reduced"),
        (true, _) => format!("{source} · battery saver on, animations reduced"),
        (false, _) => source,
    }
}

/// When Sup saves power: with Windows battery saver, always, or never.
/// Saving power turns animations off, as reduced motion does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub enum PowerMode {
    #[default]
    Auto = 0,
    Save = 1,
    Full = 2,
}

impl PowerMode {
    pub fn encode(self) -> &'static str {
        match self {
            PowerMode::Auto => "auto",
            PowerMode::Save => "save",
            PowerMode::Full => "full",
        }
    }

    /// Reads a saved value or the settings page's choice, 0 to 2.
    pub fn decode(value: &str) -> Self {
        match value {
            "save" | "1" => PowerMode::Save,
            "full" | "2" => PowerMode::Full,
            _ => PowerMode::Auto,
        }
    }
}

/// The power mode and whether Sup saves power now. Checked at start and
/// every 30 seconds, which costs a few microseconds.
#[derive(Default)]
struct PowerWatch {
    timer: Option<Timer>,
    saving: bool,
    mode: PowerMode,
}

pub fn saving() -> bool {
    POWER.with(|p| p.borrow().saving)
}

/// Whether Sup should save power in this state and mode.
pub fn should_save(p: sup_platform::Power, mode: PowerMode) -> bool {
    match mode {
        PowerMode::Auto => p.saver,
        PowerMode::Save => true,
        PowerMode::Full => false,
    }
}

/// Use a new power mode now.
pub fn set_power_mode(app: &App, mode: PowerMode) {
    POWER.with(|p| p.borrow_mut().mode = mode);
    apply_power(app);
}

/// Whether the system asks for less motion. Tests always animate, so they
/// do not depend on the settings of the computer that runs them.
pub fn reduced_motion() -> bool {
    !cfg!(test) && sup_platform::reduced_motion()
}

fn apply_power(app: &App) {
    let mode = POWER.with(|p| p.borrow().mode);
    let saving = should_save(sup_platform::power(), mode);
    POWER.with(|p| p.borrow_mut().saving = saving);
    app.global::<crate::Motion>()
        .set_reduce(reduced_motion() || saving);
}

pub fn watch_power(app: &App) {
    apply_power(app);
    let weak = app.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(30), move || {
        if let Some(app) = weak.upgrade() {
            apply_power(&app);
        }
    });
    POWER.with(|p| p.borrow_mut().timer = Some(timer));
}

/// How long ago this process was created, from Windows. Includes loading
/// the executable and its libraries before `main`.
#[cfg(windows)]
fn process_age() -> Option<Duration> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            SystemInformation::GetSystemTimePreciseAsFileTime,
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut b, mut c, mut d, mut now) = (zero, zero, zero, zero, zero);
    // SAFETY: every pointer refers to a local.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut b, &mut c, &mut d) };
    // SAFETY: the pointer refers to a local.
    unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
    let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    (ok != 0).then(|| Duration::from_nanos(ticks(now).saturating_sub(ticks(created)) * 100))
}

#[cfg(target_os = "macos")]
use crate::mac::process_age;

#[cfg(not(any(windows, target_os = "macos")))]
fn process_age() -> Option<Duration> {
    None
}

/// A scripted run. See [`schedule`].
struct Run {
    app: slint::Weak<App>,
    state: Rc<RefCell<Inbox>>,
    file: PathBuf,
    /// When `run` started, and how long the process existed by then.
    start: Instant,
    age_at_start: Duration,
    out: RefCell<String>,
    hz: Cell<Option<f64>>,
    samples: RefCell<(Vec<f64>, Vec<f64>)>,
    /// When each page waited for arrived, in milliseconds after the switch.
    ready: RefCell<Vec<f64>>,
    /// Whether the renderer reports frames. Without them, interactions
    /// are timed with a full software snapshot instead.
    frames: Cell<bool>,
}

impl Run {
    fn app(&self) -> App {
        self.app.unwrap()
    }

    /// Add a line. The file is rewritten each time, so a stalled run
    /// still shows how far it got.
    fn put(&self, key: &str, value: impl std::fmt::Display) {
        let _ = writeln!(self.out.borrow_mut(), "{key}={value}");
        let _ = std::fs::write(&self.file, self.out.borrow().as_bytes());
    }

    /// Startup steps noted since the last call.
    fn put_marks(&self) {
        let marks = std::mem::take(&mut *MARKS.lock().unwrap_or_else(|e| e.into_inner()));
        for (step, at) in marks {
            let age = self.age_at_start + at.saturating_duration_since(self.start);
            self.put(&format!("startup_{step}_ms"), format!("{:.1}", ms(age)));
        }
    }

    fn put_ms(&self, key: &str, v: Vec<f64>) {
        if v.len() <= 20 {
            let all: Vec<String> = v.iter().map(|x| format!("{x:.0}")).collect();
            self.put(&format!("{key}_all"), all.join(" "));
        }
        let v = sorted(v);
        self.put(&format!("{key}_n"), v.len());
        self.put(&format!("{key}_p50"), format!("{:.2}", pick(&v, 0.5)));
        self.put(&format!("{key}_p95"), format!("{:.2}", pick(&v, 0.95)));
        self.put(
            &format!("{key}_max"),
            format!("{:.2}", v.last().copied().unwrap_or(0.0)),
        );
    }

    fn put_frames(&self, key: &str, s: FrameStats) {
        self.put(&format!("{key}_frames"), s.frames);
        self.put(&format!("{key}_fps"), format!("{:.1}", s.fps));
        self.put(&format!("{key}_typical_ms"), format!("{:.2}", s.typical));
        self.put(&format!("{key}_slow_ms"), format!("{:.2}", s.slow));
        self.put(&format!("{key}_missed"), s.missed);
        self.put(&format!("{key}_draw_p50"), format!("{:.2}", s.draw_typical));
        self.put(&format!("{key}_draw_p95"), format!("{:.2}", s.draw_slow));
    }

    fn put_memory(&self, key: &str) {
        let (ws, private) = crate::measure::process::memory();
        self.put(
            &format!("{key}_ws_mb"),
            format!("{:.1}", ws as f64 / 1048576.0),
        );
        self.put(
            &format!("{key}_private_mb"),
            format!("{:.1}", private as f64 / 1048576.0),
        );
    }

    fn period(&self) -> f64 {
        1000.0 / self.hz.get().unwrap_or(60.0)
    }
}

fn later(ms: u64, f: impl FnOnce() + 'static) {
    Timer::single_shot(Duration::from_millis(ms), f);
}

/// Call `then` with when the first frame after `seq` finished, or None
/// after two seconds without one.
fn wait_frame(seq: u64, then: impl FnOnce(Option<Instant>) + 'static) {
    fn poll(seq: u64, deadline: Instant, then: Box<dyn FnOnce(Option<Instant>)>) {
        if let Some(done) = done_after(seq) {
            return then(Some(done));
        }
        if Instant::now() > deadline {
            return then(None);
        }
        later(1, move || poll(seq, deadline, then));
    }
    poll(seq, Instant::now() + Duration::from_secs(2), Box::new(then));
}

/// Time `action` to the frame that shows it: the next reported frame, or
/// a full software snapshot when the renderer reports none. Calls `then`
/// with the handler time and the time to the frame.
fn timed(run: &Rc<Run>, action: impl FnOnce(), then: impl FnOnce(f64, Option<f64>) + 'static) {
    timed_until(run, action, || true, then);
}

/// Like [`timed`], but the frame counts only once `ready` holds, as when
/// a chat's page loads after the switch.
fn timed_until(
    run: &Rc<Run>,
    action: impl FnOnce(),
    ready: impl Fn() -> bool + 'static,
    then: impl FnOnce(f64, Option<f64>) + 'static,
) {
    let seq = last_seq();
    let t = Instant::now();
    action();
    let handled = ms(t.elapsed());
    if !ready() {
        fn wait(
            run: Rc<Run>,
            t: Instant,
            handled: f64,
            ready: Box<dyn Fn() -> bool>,
            then: Box<dyn FnOnce(f64, Option<f64>)>,
        ) {
            if !ready() && t.elapsed() < Duration::from_secs(2) {
                return later(1, move || wait(run, t, handled, ready, then));
            }
            run.ready.borrow_mut().push(ms(t.elapsed()));
            let seq = last_seq();
            run.app().window().request_redraw();
            if !run.frames.get() {
                let _ = run.app().window().take_snapshot();
                let shown = ms(t.elapsed());
                return then(handled, Some(shown));
            }
            wait_frame(seq, move |done| then(handled, done.map(|d| ms(d - t))));
        }
        let run = run.clone();
        return later(0, move || {
            wait(run, t, handled, Box::new(ready), Box::new(then))
        });
    }
    if !run.frames.get() {
        let _ = run.app().window().take_snapshot();
        let shown = ms(t.elapsed());
        return later(1, move || then(handled, Some(shown)));
    }
    wait_frame(seq, move |done| then(handled, done.map(|d| ms(d - t))));
}

fn env_num(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Start recording before the first frame, for a scripted run.
pub fn prepare(app: &App) {
    if std::env::var_os("SUP_PERF").is_some() {
        record(app, true);
    }
}

/// `SUP_PERF=<file>` measures this session and writes `key=value` lines,
/// then quits. `SUP_PERF_CHATS` is how many chats the cached inbox holds,
/// so the run knows when it is ready. `SUP_PERF_IDLE` and `SUP_PERF_TRAY`
/// set the idle and tray samples in seconds, `SUP_PERF_BURST` the number
/// of mock messages in the burst. See scripts/perf.ps1.
pub fn schedule(app: &App, state: Rc<RefCell<Inbox>>, start: Instant) {
    let Some(file) = std::env::var_os("SUP_PERF") else {
        return;
    };
    let age_at_start = process_age()
        .map(|age| age.saturating_sub(start.elapsed()))
        .unwrap_or_default();
    let run = Rc::new(Run {
        app: app.as_weak(),
        state,
        file: file.into(),
        start,
        age_at_start,
        out: RefCell::default(),
        hz: Cell::new(None),
        samples: RefCell::default(),
        ready: RefCell::default(),
        frames: Cell::new(true),
    });
    run.put("frames_reported", INSTALLED.get() == Some(true));
    run.put_marks();
    let wanted = env_num("SUP_PERF_CHATS", 1) as usize;
    let first = run.clone();
    later(0, move || {
        let at = first.age_at_start + first.start.elapsed();
        first.put("event_loop_ms", format!("{:.1}", ms(at)));
    });
    wait_ready(run, wanted);
}

fn wait_ready(run: Rc<Run>, wanted: usize) {
    let ready = run
        .state
        .try_borrow()
        .is_ok_and(|s| s.listed && s.chats.len() >= wanted);
    if !ready {
        if run.start.elapsed() > Duration::from_secs(60) {
            run.put("error", "the cached inbox did not load in 60 s");
            return finish(run);
        }
        return later(2, move || wait_ready(run, wanted));
    }
    let app = run.app();
    let seq = last_seq();
    let loaded = Instant::now();
    app.window().request_redraw();
    wait_frame(seq, move |done| {
        // Without frames, the inbox counts as usable once its state is.
        run.frames.set(done.is_some());
        run.put("timing", if done.is_some() { "frames" } else { "snapshot" });
        let done = done.unwrap_or(loaded);
        let launch = run.age_at_start + (done - run.start);
        run.put("launch_ms", format!("{:.1}", ms(launch)));
        run.put_marks();
        run.put("process_to_main_ms", format!("{:.1}", ms(run.age_at_start)));
        if let Some(first) = REC.with(|r| r.borrow().frames.front().map(|f| f.done)) {
            run.put(
                "first_frame_ms",
                format!("{:.1}", ms(run.age_at_start + (first - run.start))),
            );
        }
        let app = run.app();
        run.hz.set(refresh_hz(&app));
        run.put(
            "refresh_hz",
            run.hz.get().map_or("unknown".into(), |h| format!("{h:.0}")),
        );
        {
            let s = run.state.borrow();
            let loaded: usize = s.chats.iter().map(|c| c.borrow().len()).sum();
            run.put("chats", s.chats.len());
            run.put("messages_in_memory", loaded);
        }
        let settled = run.clone();
        later(2000, move || {
            let s = settled.state.borrow();
            let loaded: usize = s.chats.iter().map(|c| c.borrow().len()).sum();
            settled.put("messages_in_memory_settled", loaded);
        });
        run.put("power", power_text(sup_platform::power(), saving()));
        // Let startup work settle, then sample idle use.
        later(3000, move || idle(run));
    });
}

fn idle(run: Rc<Run>) {
    let seconds = env_num("SUP_PERF_IDLE", 10);
    let mut cpu = Cpu::start();
    let seq = last_seq();
    later(seconds * 1000, move || {
        let (all, one) = cpu.take();
        run.put("idle_seconds", seconds);
        run.put("idle_cpu_pct", format!("{all:.3}"));
        run.put("idle_cpu_one_core_pct", format!("{one:.2}"));
        run.put("idle_frames", last_seq() - seq);
        run.put_memory("idle");
        switch(run, 0);
    });
}

/// Switch between chats near the top of the list, then to chats far
/// down it whose pages load on the switch, and wait for each frame.
fn switch(run: Rc<Run>, i: usize) {
    const SWITCHES: usize = 60;
    const COLD: usize = 20;
    if i == SWITCHES {
        let (a, b) = std::mem::take(&mut *run.samples.borrow_mut());
        run.put_ms("switch_handler", a);
        run.put_ms("switch_frame", b);
        run.ready.borrow_mut().clear();
    }
    if i == SWITCHES + COLD {
        let (a, b) = std::mem::take(&mut *run.samples.borrow_mut());
        run.put_ms("switch_cold_handler", a);
        run.put_ms("switch_cold_frame", b);
        let ready = std::mem::take(&mut *run.ready.borrow_mut());
        run.put_ms("switch_cold_loaded", ready);
        return type_keys(run, 0);
    }
    let app = run.app();
    let count = run.state.borrow().chats.len();
    let n = count.clamp(2, 20);
    let target = if i < SWITCHES {
        (i * 7 + 1) % n
    } else {
        count.saturating_sub(1 + (i - SWITCHES) * 3) % count.max(1)
    };
    let state = run.state.clone();
    let loaded = run.state.clone();
    let next = run.clone();
    timed_until(
        &run,
        move || state.borrow_mut().open(&app, target),
        move || loaded.try_borrow().is_ok_and(|s| !s.page_pending(target)),
        move |handled, shown| {
            if let Some(shown) = shown {
                let mut s = next.samples.borrow_mut();
                s.0.push(handled);
                s.1.push(shown);
            }
            later(20, move || switch(next, i + 1));
        },
    );
}

fn key(app: &App, text: slint::SharedString) {
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

/// Type into the composer, Arabic and English, and wait for each frame.
fn type_keys(run: Rc<Run>, i: usize) {
    const TEXT: &str = "Cairo موعدنا ٥ 👍 see you there ";
    const KEYS: usize = 100;
    let app = run.app();
    if i == 0 {
        run.state.borrow_mut().open(&app, 0);
        app.invoke_type_here();
    }
    if i == KEYS {
        app.set_draft("".into());
        let (a, b) = std::mem::take(&mut *run.samples.borrow_mut());
        run.put_ms("key_handler", a);
        run.put_ms("key_frame", b);
        return later(200, move || scroll(run));
    }
    let ch = TEXT.chars().cycle().nth(i).unwrap_or(' ');
    let text: slint::SharedString = if i % 25 == 24 {
        slint::platform::Key::Backspace.into()
    } else {
        ch.to_string().into()
    };
    let next = run.clone();
    timed(
        &run,
        move || key(&app, text),
        move |handled, shown| {
            if let Some(shown) = shown {
                let mut s = next.samples.borrow_mut();
                s.0.push(handled);
                s.1.push(shown);
            }
            later(20, move || type_keys(next, i + 1));
        },
    );
}

/// Scroll the open chat one step per frame for four seconds, as fast as
/// the display takes frames.
fn scroll(run: Rc<Run>) {
    let app = run.app();
    let longest = {
        let s = run.state.borrow();
        (0..s.chats.len())
            .max_by_key(|&i| s.chats[i].borrow().len())
            .unwrap_or(0)
    };
    run.state.borrow_mut().open(&app, longest);
    app.invoke_bottom();
    if !run.frames.get() {
        // No frames: time a full software render per 24 px step.
        let mut steps = vec![];
        for _ in 0..240 {
            let range = (app.get_history_height() - app.get_history_visible()).max(0.0);
            let y = app.get_history_y() + 24.0;
            app.set_history_y(if y > 0.0 { -range } else { y });
            let t = Instant::now();
            let _ = app.window().take_snapshot();
            steps.push(ms(t.elapsed()));
        }
        run.put_ms("scroll_snapshot", steps);
        return later(500, move || burst(run));
    }
    let weak = app.as_weak();
    let up = Rc::new(Cell::new(true));
    set_after(Some(Box::new(move || {
        let (weak, up) = (weak.clone(), up.clone());
        // Change the window after the notifier returns.
        Timer::single_shot(Duration::ZERO, move || {
            let Some(app) = weak.upgrade() else { return };
            let range = (app.get_history_height() - app.get_history_visible()).max(0.0);
            let y = app.get_history_y() + if up.get() { 24.0 } else { -24.0 };
            if y >= 0.0 || y <= -range {
                up.set(!up.get());
            }
            app.set_history_y(y.clamp(-range, 0.0));
        });
    })));
    let seq = last_seq();
    let mut cpu = Cpu::start();
    app.set_history_y(app.get_history_y() + 1.0);
    later(4000, move || {
        set_after(None);
        let (all, one) = cpu.take();
        let s = summarize(&frames_after(seq), run.period());
        run.put_frames("scroll", s);
        run.put("scroll_rows", open_len(&run.state.borrow()));
        run.put("scroll_cpu_pct", format!("{all:.2}"));
        run.put("scroll_cpu_one_core_pct", format!("{one:.1}"));
        later(500, move || burst(run));
    });
}

/// Messages in memory for the open chat.
fn open_len(s: &Inbox) -> usize {
    s.chats.get(s.current).map_or(0, |c| c.borrow().len())
}

/// Mock messages arrive in a burst into the open chat.
fn burst(run: Rc<Run>) {
    let count = env_num("SUP_PERF_BURST", 2000) as usize;
    let app = run.app();
    let mira = {
        let s = run.state.borrow();
        s.chats
            .iter()
            .position(|c| c.borrow().jid == crate::backend::MIRA)
    };
    let Some(mira) = mira.filter(|_| count > 0 && crate::backend::mock_running()) else {
        run.put("burst", "skipped");
        return later(500, move || tray(run));
    };
    run.state.borrow_mut().open(&app, mira);
    app.invoke_bottom();
    let before = open_len(&run.state.borrow());
    run.put_memory("burst_before");
    let seq = last_seq();
    let cpu = Cpu::start();
    let t = Instant::now();
    crate::backend::mock_burst(count);
    fn wait(run: Rc<Run>, before: usize, count: usize, seq: u64, t: Instant, mut cpu: Cpu) {
        let now = run.state.try_borrow().map(|s| open_len(&s)).ok();
        let arrived = now.unwrap_or(before).saturating_sub(before);
        if arrived < count && t.elapsed() < Duration::from_secs(60) {
            return later(5, move || wait(run, before, count, seq, t, cpu));
        }
        let took = ms(t.elapsed());
        let (all, one) = cpu.take();
        run.put("burst_messages", count);
        run.put("burst_arrived", arrived);
        run.put("burst_ms", format!("{took:.0}"));
        run.put("burst_cpu_pct", format!("{all:.2}"));
        run.put("burst_cpu_one_core_pct", format!("{one:.1}"));
        let s = summarize(&frames_after(seq), run.period());
        run.put_frames("burst", s);
        {
            let st = run.state.borrow();
            let chat = st.chats[st.current].borrow();
            let mut texts: Vec<&str> = chat
                .messages()
                .iter()
                .map(|m| m.text.as_str())
                .filter(|t| t.starts_with("Burst "))
                .collect();
            let total = texts.len();
            texts.sort_unstable();
            texts.dedup();
            run.put("burst_duplicates", total - texts.len());
        }
        later(3000, move || {
            run.put_memory("burst_after");
            tray(run);
        });
    }
    wait(run, before, count, seq, t, cpu);
}

/// Close to the tray, idle there, then restore the window.
fn tray(run: Rc<Run>) {
    let app = run.app();
    app.window().dispatch_event(WindowEvent::CloseRequested);
    let hidden = !app.window().is_visible();
    run.put("tray_hidden", hidden);
    let seconds = env_num("SUP_PERF_TRAY", 10);
    later(2000, move || {
        let mut cpu = Cpu::start();
        let seq = last_seq();
        later(seconds * 1000, move || {
            let (all, one) = cpu.take();
            run.put("tray_seconds", seconds);
            run.put("tray_cpu_pct", format!("{all:.3}"));
            run.put("tray_cpu_one_core_pct", format!("{one:.2}"));
            run.put("tray_frames", last_seq() - seq);
            run.put_memory("tray");
            {
                let s = run.state.borrow();
                let loaded: usize = s.chats.iter().map(|c| c.borrow().len()).sum();
                run.put("messages_in_memory_tray", loaded);
            }
            restore(run);
        });
    });
}

fn restore(run: Rc<Run>) {
    let app = run.app();
    let seq = last_seq();
    let t = Instant::now();
    let _ = app.show();
    crate::frame::install(&app);
    app.window().request_redraw();
    wait_frame(seq, move |done| {
        match done {
            Some(done) => run.put("restore_ms", format!("{:.1}", ms(done - t))),
            None => run.put("restore_ms", "no frame"),
        }
        later(1000, move || {
            run.put_memory("restored");
            finish(run);
        });
    });
}

fn finish(run: Rc<Run>) {
    run.put(
        "total_s",
        format!("{:.1}", run.start.elapsed().as_secs_f64()),
    );
    let _ = std::fs::write(&run.file, run.out.borrow().as_bytes());
    let _ = slint::quit_event_loop();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames every `step` ms, drawn in `draw` ms.
    fn even(n: usize, step: f64, draw: f64) -> Vec<(f64, f64)> {
        (0..n)
            .map(|i| (i as f64 * step, i as f64 * step + draw))
            .collect()
    }

    #[test]
    fn steady_frames_miss_nothing() {
        let s = summarize(&even(121, 1000.0 / 120.0, 2.0), 1000.0 / 120.0);
        assert_eq!(s.frames, 121);
        assert_eq!(s.missed, 0);
        assert!((s.fps - 120.0).abs() < 0.5, "{}", s.fps);
        assert!((s.typical - 8.33).abs() < 0.01);
        assert!((s.draw_typical - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_long_frame_misses_the_refreshes_it_spans() {
        let p = 1000.0 / 60.0;
        let mut f = even(10, p, 3.0);
        // The next frame lands three refreshes late: two are missed.
        let last = f.last().unwrap().1;
        f.push((last + 2.0 * p, last + 3.0 * p));
        let s = summarize(&f, p);
        assert_eq!(s.missed, 2);
        assert!(s.slow > 2.5 * p);
    }

    #[test]
    fn idle_pauses_are_not_missed_frames() {
        let p = 1000.0 / 165.0;
        let mut f = even(5, p, 1.0);
        f.extend(
            even(5, p, 1.0)
                .into_iter()
                .map(|(a, b)| (a + 900.0, b + 900.0)),
        );
        let s = summarize(&f, p);
        assert_eq!(s.missed, 0);
        assert_eq!(s.frames, 10);
    }

    #[test]
    fn no_frames_summarize_to_zero() {
        assert_eq!(summarize(&[], 16.7), FrameStats::default());
    }

    #[test]
    fn battery_saver_saves_power_and_says_so() {
        use sup_platform::Power;
        let saver = Power::parse("saver").unwrap();
        assert!(should_save(saver, PowerMode::Auto));
        assert!(!should_save(
            Power::parse("battery").unwrap(),
            PowerMode::Auto
        ));
        assert!(!should_save(Power::parse("ac").unwrap(), PowerMode::Auto));
        // A picked mode wins over the battery state.
        assert!(should_save(Power::parse("ac").unwrap(), PowerMode::Save));
        assert!(!should_save(saver, PowerMode::Full));
        for mode in [PowerMode::Auto, PowerMode::Save, PowerMode::Full] {
            assert_eq!(PowerMode::decode(mode.encode()), mode);
            assert_eq!(PowerMode::decode(&(mode as i32).to_string()), mode);
        }
        assert_eq!(power_text(Power::parse("ac").unwrap(), false), "Plugged in");
        let half = Power {
            percent: Some(50),
            ..saver
        };
        assert_eq!(
            power_text(half, true),
            "On battery, 50% · battery saver on, animations reduced"
        );
    }
}
