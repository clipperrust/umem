//! The performance panel, in the output's top left corner, see-through over
//! the game ([`super::show_painted_in_corner`]). F9 (`victory_hle`'s
//! gameinput) goes from hidden to compact to full and back;
//! `VICTORY_PERF_OVERLAY=1` starts compact, `=2` or `full` full.
//!
//! Made to be read from a photo of the screen as much as live:
//! - Compact: the frame rate, large and coloured by the targets (20 ms
//!   green, 33 ms amber, slower red), the frame time and the lows; the
//!   verdict, what holds the frame back now ([`verdict`]); a chart of the
//!   last frames with lines at 60 and 30 fps and the hitches marked; tiles
//!   of the card's load, the layer's preparing, video memory and the card's
//!   temperature (or the game's RAM), each with its last minute and a half.
//! - Full, a second column and more of the first: the graphics card (name,
//!   driver, memory, shader model, ray tracing, mesh shaders, resizable
//!   BAR, the PCIe link; on NVIDIA live load, temperature, power, clocks,
//!   fan, performance state, what holds the clock down, PCIe traffic and a
//!   chart of clock and heat); where a frame goes (the card's busy time and
//!   the layer's preparing as bars of the frame against the 20 ms goal, and
//!   a chart of both); smoothness (lows, longest frame, hitches); memory;
//!   pipelines; and the set-up a report needs (console, output, cap,
//!   Performance mode, unified memory, ray tracing, native renderer, the
//!   NVIDIA shader heap, translator, the session's clock and frame number).
//!
//! Hidden, a present reads one atomic here. Shown, each of the title's
//! frames notes its time ([`frame`]); three times a second the present hands
//! the frame times to the panel's own thread, which reads the rest (the
//! frame line's last second, [`second`]; the system's memory; the card's
//! sensors, `crate::gpusensors`) and paints the picture. The present only
//! copies the finished picture up.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::canvas::{Align, Canvas, ink};
use super::font::Face;

/// Presses of F9 so far (hidden, compact, full, ...); [`UNREAD`] until the
/// environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// How the panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Hidden,
    Compact,
    Full,
}

fn view_of(toggles: u32) -> View {
    match toggles % 3 {
        0 => View::Hidden,
        1 => View::Compact,
        _ => View::Full,
    }
}

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = match std::env::var("VICTORY_PERF_OVERLAY").as_deref().map(str::trim) {
        Ok("2") | Ok("full") => 2,
        Ok("") | Ok("0") | Err(_) => 0,
        Ok(_) => 1,
    };
    let _ = TOGGLES.compare_exchange(UNREAD, start, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// F9: hidden, then compact, then full, then hidden again.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a picture being finished as it is
    // hidden is not shown after.
    let _sampler = sampler::lock();
    if view_of(TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1)) == View::Hidden {
        super::hide_corner();
    }
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// Counts successful swap-chain presents, including those Streamline reports.
pub(crate) fn presented(count: u32) {
    PRESENTS.fetch_add(u64::from(count), Ordering::Relaxed);
}

/// The frame line's figures of its last second, per frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Second {
    /// The card busy, percent of the time.
    pub busy_percent: f64,
    pub frame_ms: f64,
    /// The layer preparing submissions (copies, refreshes, steps), and
    /// waiting for the card inside them.
    pub prep_ms: f64,
    pub wait_ms: f64,
    /// The card idle while the submitting thread was working.
    pub behind_ms: f64,
    /// The submitting thread standing, waiting for the card.
    pub stood_ms: f64,
    /// Title memory copied up for the card, and what shaders wrote put back.
    pub copied_mb: f64,
    pub landed_mb: f64,
    pub draws: f64,
}

static SECOND: Mutex<Option<Second>> = Mutex::new(None);

/// The frame line's figures of the second just counted (`host`'s meter).
pub(crate) fn second(s: Second) {
    *SECOND.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
}

fn last_second() -> Option<Second> {
    *SECOND.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) use sampler::frame;

/// Colours of the panel.
const GOOD: [u8; 3] = [74, 222, 128];
const WARN: [u8; 3] = [251, 191, 36];
const BAD: [u8; 3] = [248, 113, 113];
const GPU: [u8; 3] = [96, 165, 250];
const CPU: [u8; 3] = [167, 139, 250];
const MEM: [u8; 3] = [45, 212, 191];
const HEAT: [u8; 3] = [251, 146, 60];
const WAIT: [u8; 3] = [100, 110, 132];
const TEXT: [u8; 3] = [238, 242, 248];
const DIM: [u8; 3] = [150, 160, 178];
const FAINT: [u8; 3] = [104, 114, 134];
const WHITE: [u8; 3] = [255, 255, 255];

/// The colour of a frame time against the targets: 20 ms (the goal), 33 ms
/// (the console's rate).
fn frame_colour(ms: f64) -> [u8; 3] {
    if ms <= 20.5 {
        GOOD
    } else if ms <= 34.0 {
        WARN
    } else {
        BAD
    }
}

/// What holds the frame back, as the panel says it: a few words, a detail,
/// and a colour.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Verdict {
    pub what: &'static str,
    pub detail: String,
    pub colour: [u8; 3],
}

/// What the figures say holds the frame back, first that applies:
/// - graphics being built while hitching: the pipelines' compiles;
/// - the PC's free RAM under 1 GiB: memory, the paging file;
/// - frames at the frame cap with time to spare: the cap;
/// - the card busy 90% of the time or more: the card;
/// - the layer preparing submissions for most of the frame: the layer's CPU;
/// - else the CPU elsewhere (the game's own threads, the title's recording).
pub(crate) fn verdict(s: &Second, compiling: u64, hitches_a_minute: f64, free_ram: u64, cap_ms: Option<f64>) -> Verdict {
    const GIB: u64 = 1 << 30;
    let frame = s.frame_ms.max(0.001);
    let gpu_ms = s.busy_percent / 100.0 * frame;
    if compiling > 0 && hitches_a_minute >= 3.0 {
        return Verdict { what: "STUTTER: building graphics", detail: format!("{compiling} pipelines left"), colour: WARN };
    }
    if free_ram > 0 && free_ram < GIB {
        return Verdict {
            what: "MEMORY: RAM is full",
            detail: format!("{:.1} GB free, paging likely", free_ram as f64 / GIB as f64),
            colour: BAD,
        };
    }
    if let Some(cap) = cap_ms
        && (frame - cap).abs() <= cap * 0.04
        && s.busy_percent < 90.0
        && s.prep_ms < frame * 0.8
    {
        return Verdict { what: "CAPPED by the frame limit", detail: format!("{:.0} fps cap, room to spare", 1000.0 / cap), colour: GOOD };
    }
    if s.busy_percent >= 90.0 {
        return Verdict { what: "GPU-bound", detail: format!("card busy {:.0}% ({gpu_ms:.1} ms)", s.busy_percent), colour: GPU };
    }
    if s.prep_ms >= frame * 0.7 {
        return Verdict { what: "CPU-bound: layer preparing", detail: format!("{:.1} of {frame:.1} ms", s.prep_ms), colour: CPU };
    }
    Verdict { what: "CPU-bound: game threads", detail: format!("card idle {:.0}%", 100.0 - s.busy_percent), colour: CPU }
}

/// Frames of `times` (ms) longer than twice their median and 8 ms more: hitches.
fn hitches(times: &[f32]) -> usize {
    let mut sorted: Vec<f32> = times.to_vec();
    sorted.sort_by(f32::total_cmp);
    let Some(&median) = sorted.get(sorted.len() / 2) else { return 0 };
    times.iter().filter(|&&ms| is_hitch(ms, median)).count()
}

fn is_hitch(ms: f32, median: f32) -> bool {
    ms > (2.0 * median).max(median + 8.0)
}

/// The top of the frame chart, ms: the longest frame rounded up to 50, 100,
/// 200, 400 or more.
fn graph_top(longest: f32) -> f32 {
    [50.0, 100.0, 200.0, 400.0, 800.0].into_iter().find(|&t| longest <= t).unwrap_or(longest.ceil())
}

/// The PC's memory: total and available physical bytes.
fn system_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the call fills a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some((status.ullTotalPhys, status.ullAvailPhys))
}

/// A driver's version as its vendor writes it: NVIDIA's "572.16" from the
/// system's last two parts, else the four parts.
fn driver_text(vendor: u32, version: i64) -> String {
    let parts = [(version >> 48) & 0xffff, (version >> 32) & 0xffff, (version >> 16) & 0xffff, version & 0xffff];
    if version <= 0 {
        return "driver ?".into();
    }
    if vendor == 0x10de {
        let n = (parts[2] % 10) * 10000 + parts[3];
        format!("{}.{:02}", n / 100, n % 100)
    } else {
        format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3])
    }
}

/// The set-up, as the switches say it (read once).
struct Setup {
    performance: &'static str,
    umem: String,
    ray_tracing: &'static str,
    native: String,
}

fn setup() -> &'static Setup {
    static SETUP: std::sync::OnceLock<Setup> = std::sync::OnceLock::new();
    SETUP.get_or_init(|| {
        let set = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty() && v != "0");
        let performance = if set("VICTORY_MESH_EXACT").is_some() {
            "Everything"
        } else if set("VICTORY_COMPILE_RAM_GUARD").is_some() {
            "Safe"
        } else {
            "Off"
        };
        Setup {
            performance,
            umem: set("VICTORY_UMEM").unwrap_or_else(|| "off".into()),
            ray_tracing: if set("VICTORY_HOST_RT").is_some() {
                "HW RT"
            } else if set("VICTORY_BVH_BUILDER").is_some() {
                "SW RT"
            } else {
                "RT off"
            },
            native: set("VICTORY_NATIVE").unwrap_or_else(|| "off".into()),
        }
    })
}

/// Frames the frame chart shows.
const GRAPH: usize = 160;

/// What the present hands the panel's thread.
pub(super) struct Snapshot {
    view: View,
    /// The press that showed the panel from hidden (a new showing starts
    /// its charts anew).
    shown_at: u32,
    up: Duration,
    frame: u64,
    /// The last [`GRAPH`] frames' times, ms, oldest first; the last
    /// minute's, and their sum.
    times: Vec<f32>,
    minute: Vec<f32>,
    minute_ms: f32,
}

mod sampler {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    /// How often the picture is made anew.
    const REFRESH: Duration = Duration::from_millis(333);
    /// The frames the lows and the hitches are of: the last minute's.
    const LOWS_OVER_MS: f32 = 60_000.0;

    /// The frame times, kept while the panel shows.
    pub(in super::super) struct Sampler {
        shown_at: u32,
        began: Instant,
        last: Instant,
        times: VecDeque<f32>,
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(in super::super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One of the title's frames reached the host's present (on either
    /// path).
    pub(crate) fn frame() {
        if view_of(toggles()) == View::Hidden {
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        let view = view_of(t);
        if view == View::Hidden {
            return;
        }
        // The press that showed it from hidden.
        let shown_at = t - (t % 3) + 1;
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.shown_at != shown_at) {
            *held = Some(Sampler {
                shown_at,
                began: now,
                last: now,
                times: VecDeque::with_capacity(GRAPH + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
            });
        }
        let s = held.as_mut().expect("made above");
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.times.push_back(ms);
            if s.times.len() > GRAPH {
                s.times.pop_front();
            }
            s.minute.push_back(ms);
            s.minute_ms += ms;
            while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
                s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
            }
        }
        s.last = now;
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        super::painter::ask(Snapshot {
            view,
            shown_at,
            up: now.duration_since(s.began),
            frame: crate::frame::current(),
            times: s.times.iter().copied().collect(),
            minute: s.minute.iter().copied().collect(),
            minute_ms: s.minute_ms,
        });
    }
}

/// The figures a snapshot's frame times give.
#[derive(Debug, Default, Clone, PartialEq)]
struct Stats {
    /// The last second's mean frame time, ms.
    mean_ms: Option<f32>,
    /// The mean of the slowest hundredth and thousandth of the minute's
    /// frames, and the slowest, ms (with enough frames).
    one_low: Option<f32>,
    point_one_low: Option<f32>,
    longest: Option<f32>,
    hitches_a_minute: f64,
    median: f32,
}

/// The lows have a figure from this many frames on.
const LOWS_LEAST: usize = 100;

fn stats(s: &Snapshot) -> Stats {
    let (mut n, mut sum) = (0u32, 0.0f32);
    for &ms in s.times.iter().rev() {
        if sum >= 1000.0 {
            break;
        }
        (n, sum) = (n + 1, sum + ms);
    }
    let mut slowest = s.minute.clone();
    slowest.sort_by(|a, b| b.total_cmp(a));
    let low = |share: f32| {
        let k = ((slowest.len() as f32 * share).ceil() as usize).max(1);
        slowest[..k].iter().sum::<f32>() / k as f32
    };
    let enough = slowest.len() >= LOWS_LEAST;
    let minutes = (s.minute_ms / 60_000.0).max(1.0 / 60.0);
    let mut sorted = s.times.clone();
    sorted.sort_by(f32::total_cmp);
    Stats {
        mean_ms: (n > 0).then(|| sum / n as f32),
        one_low: enough.then(|| low(0.01)),
        point_one_low: enough.then(|| low(0.001)),
        longest: enough.then(|| slowest[0]),
        hitches_a_minute: hitches(&s.minute) as f64 / f64::from(minutes),
        median: sorted.get(sorted.len() / 2).copied().unwrap_or(0.0),
    }
}

/// Samples the charts keep: one a second, a minute and a half.
const HISTORY: usize = 90;

/// The last minute and a half of the figures that come once a second.
#[derive(Default)]
struct History {
    shown_at: u32,
    last: Option<Second>,
    busy: VecDeque<f32>,
    gpu_ms: VecDeque<f32>,
    cpu_ms: VecDeque<f32>,
    vram_gb: VecDeque<f32>,
    ram_gb: VecDeque<f32>,
    temperature: VecDeque<f32>,
    clock: VecDeque<f32>,
    power: VecDeque<f32>,
}

fn push(q: &mut VecDeque<f32>, v: f32) {
    q.push_back(v);
    if q.len() > HISTORY {
        q.pop_front();
    }
}

fn gb(bytes: u64) -> f32 {
    (bytes as f64 / f64::from(1u32 << 30)) as f32
}

impl History {
    /// A new second of the frame line, if it is new.
    fn second(&mut self, s: Option<Second>, vram: Option<u64>, ram: u64) {
        let Some(s) = s else { return };
        if self.last == Some(s) {
            return;
        }
        self.last = Some(s);
        push(&mut self.busy, s.busy_percent as f32);
        push(&mut self.gpu_ms, (s.busy_percent / 100.0 * s.frame_ms) as f32);
        push(&mut self.cpu_ms, (s.prep_ms - s.wait_ms).max(0.0) as f32);
        if let Some(v) = vram {
            push(&mut self.vram_gb, gb(v));
        }
        push(&mut self.ram_gb, gb(ram));
    }

    fn sense(&mut self, r: Option<&crate::gpusensors::Reading>) {
        let Some(r) = r else { return };
        if let Some(t) = r.temperature_c {
            push(&mut self.temperature, t as f32);
        }
        if let Some(c) = r.clock_mhz {
            push(&mut self.clock, c as f32);
        }
        if let Some(p) = r.power_w {
            push(&mut self.power, p);
        }
    }
}

/// Everything a picture shows, read on the panel's thread.
struct Figures<'a> {
    snap: &'a Snapshot,
    stats: Stats,
    second: Option<Second>,
    history: &'a History,
    sensors: Option<&'a crate::gpusensors::Reading>,
    card: Option<crate::host::CardDetails>,
    /// Built, loaded, waiting to be built.
    pipelines: [u64; 3],
    /// The PC's RAM (total, free) and the game's.
    memory: Option<(u64, u64)>,
    game_ram: u64,
    /// The card's own memory and the PC's shared with it: [budget, used, ..].
    vram: Option<[[u64; 4]; 2]>,
    cap_ms: Option<f64>,
    output: Option<(u32, u32)>,
    heap_mb: Option<u32>,
}

mod painter {
    use std::sync::{Arc, Condvar, Mutex, Once};

    use super::*;

    static ASKED: Mutex<Option<Snapshot>> = Mutex::new(None);
    static WAKE: Condvar = Condvar::new();

    /// The present's ask for a new picture.
    pub(super) fn ask(snap: Snapshot) {
        static START: Once = Once::new();
        START.call_once(|| {
            if let Err(e) = std::thread::Builder::new().name("victory-perf-panel".into()).spawn(run) {
                tracing::warn!(error = %e, "performance panel: no thread to draw it");
            }
        });
        *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap);
        WAKE.notify_one();
    }

    /// The scale a picture is painted at: an eighth-rounded 1080th of the
    /// output's height (as the panel's lengths are given at 1080 rows).
    fn scale() -> f32 {
        let h = super::super::output_size().map_or(1080, |s| s.1);
        ((h as f32 / 1080.0 * 8.0).round() / 8.0).clamp(0.75, 4.0)
    }

    fn run() {
        let mut history = History::default();
        let mut sensed: Option<Instant> = None;
        let mut reading = None;
        loop {
            let snap = {
                let asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
                let (mut asked, _) =
                    WAKE.wait_timeout_while(asked, Duration::from_secs(1), |a| a.is_none()).unwrap_or_else(|e| e.into_inner());
                asked.take()
            };
            if view_of(TOGGLES.load(Ordering::Acquire)) == View::Hidden {
                continue;
            }
            if sensed.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                sensed = Some(Instant::now());
                reading = crate::gpusensors::read();
                history.sense(reading.as_ref());
            }
            let Some(snap) = snap else { continue };
            if history.shown_at != snap.shown_at {
                history = History { shown_at: snap.shown_at, ..History::default() };
                history.sense(reading.as_ref());
            }
            let host = crate::host::host();
            let vram = host.and_then(|h| h.video_memory_groups());
            let game_ram = private_resident();
            let second = last_second();
            history.second(second, vram.map(|g| g[0][1]), game_ram);
            let figures = Figures {
                snap: &snap,
                stats: stats(&snap),
                second,
                history: &history,
                sensors: reading.as_ref(),
                card: card(),
                pipelines: crate::pipeline::host_counts(),
                memory: system_memory(),
                game_ram,
                vram,
                cap_ms: crate::frame::interval_ms().map(f64::from),
                output: super::super::output_size(),
                heap_mb: crate::nvprofile::heap_at_start(),
            };
            let canvas = paint(&figures, scale());
            let (w, h, pixels) = (canvas.width, canvas.height, Arc::new(canvas.rgba()));
            let painter: super::super::Painter = Arc::new(move |_, _| Some((w, h, (*pixels).clone())));
            let _sampler = sampler::lock();
            if view_of(TOGGLES.load(Ordering::Acquire)) != View::Hidden {
                super::super::show_painted_in_corner(painter);
            }
        }
    }

    /// The card's details, read once.
    fn card() -> Option<crate::host::CardDetails> {
        static CARD: std::sync::OnceLock<Option<crate::host::CardDetails>> = std::sync::OnceLock::new();
        CARD.get_or_init(|| crate::host::host().and_then(|h| h.card_details())).clone()
    }
}

/// A column's width, the space around and between columns.
const COLUMN: f32 = 404.0;
const PAD: f32 = 14.0;
const GAP: f32 = 14.0;

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "<rate> fps" of a frame time.
fn fps(ms: f32) -> String {
    format!("{:.0} fps", 1000.0 / ms.max(0.001))
}

fn ms_text(ms: f32) -> String {
    if ms < 99.95 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
}

/// The picture of `f` at `scale`.
fn paint(f: &Figures, scale: f32) -> Canvas {
    let full = f.snap.view == View::Full;
    let width = if full { 2.0 * PAD + 2.0 * COLUMN + GAP } else { 2.0 * PAD + COLUMN };
    let mut c = Canvas::new(width, 1100.0, scale);
    let (l, r) = (PAD, PAD + COLUMN);
    let mut y = header(&mut c, f, l, r, if full { width - PAD } else { r });
    y = frame_chart(&mut c, f, l, r, y);
    y = tiles(&mut c, f, l, r, y);
    let mut bottom = y;
    if full {
        let y = where_it_goes(&mut c, f, l, r, y + 4.0);
        let (l2, r2) = (r + GAP, r + GAP + COLUMN);
        let mut y2 = graphics_card(&mut c, f, l2, r2, 46.0);
        y2 = memory(&mut c, f, l2, r2, y2);
        y2 = smoothness(&mut c, f, l2, r2, y2);
        y2 = set_up(&mut c, f, l2, r2, y2);
        bottom = y.max(y2);
    }
    let height = bottom + PAD - 4.0;
    // The glass under it all, and its edge.
    c.round_box_under(0.0, 0.0, width, height, 16.0, |t| ink([20, 24, 34]).mix(ink([10, 12, 18]), t).alpha(0.84));
    c.outline(0.0, 0.0, width, height, 16.0, 1.0, ink(WHITE).alpha(0.09));
    c.crop(height);
    c
}

/// The panel's top: who, the rate and time, the lows, the verdict. Returns
/// where the next part starts.
fn header(c: &mut Canvas, f: &Figures, l: f32, r: f32, far_right: f32) -> f32 {
    // A live dot, the name, and at the far right the clock and frame.
    c.dot(l + 4.0, 21.0, 6.5, ink(GOOD).alpha(0.22));
    c.dot(l + 4.0, 21.0, 3.2, ink(GOOD));
    let w = c.text(l + 14.0, 25.0, 11.0, true, Face::Ui, "VICTORY", ink(TEXT), Align::Left);
    c.text(l + 18.0 + w, 25.0, 11.0, false, Face::Ui, "PERFORMANCE", ink(FAINT), Align::Left);
    let up = f.snap.up.as_secs();
    c.text(far_right, 25.0, 11.0, false, Face::Figures, &format!("{:02}:{:02}  ·  frame {}", up / 60, up % 60, thousands(f.snap.frame)), ink(FAINT), Align::Right);
    // The rate, large.
    let base = 82.0;
    match f.stats.mean_ms {
        Some(ms) => {
            let colour = ink(frame_colour(f64::from(ms)));
            let w = c.text(l - 2.0, base, 50.0, true, Face::Figures, &format!("{:.0}", 1000.0 / ms), colour, Align::Left);
            c.text(l + w + 4.0, base, 14.0, true, Face::Ui, "FPS", ink(DIM), Align::Left);
            c.text(r, base - 30.0, 24.0, true, Face::Figures, &ms_text(ms), colour, Align::Right);
        }
        None => {
            c.text(l, base, 50.0, true, Face::Figures, "--", ink(FAINT), Align::Left);
        }
    }
    let lows = match (f.stats.one_low, f.stats.point_one_low) {
        (Some(a), Some(b)) => format!("1% low {}   ·   0.1% {}", fps(a), fps(b)),
        _ => "lows after 100 frames".into(),
    };
    c.text(r, base - 4.0, 12.0, false, Face::Figures, &lows, ink(DIM), Align::Right);
    // The verdict, as a pill.
    let (y0, y1) = (base + 12.0, base + 42.0);
    let (what, detail, colour) = match f.second {
        Some(s) => {
            let v = verdict(&s, f.pipelines[2], f.stats.hitches_a_minute, f.memory.map_or(0, |m| m.1), f.cap_ms);
            (v.what, v.detail, v.colour)
        }
        None => ("Measuring...", String::new(), DIM),
    };
    c.fill(l, y0, r, y1, 15.0, ink(colour).alpha(0.14));
    c.outline(l, y0, r, y1, 15.0, 1.0, ink(colour).alpha(0.38));
    let mid = (y0 + y1) / 2.0;
    c.dot(l + 16.0, mid, 4.0, ink(colour));
    let w = c.text(l + 28.0, mid + 5.0, 13.5, true, Face::Ui, what, ink(colour), Align::Left);
    c.text(l + 38.0 + w, mid + 5.0, 12.0, false, Face::Ui, &detail, ink(DIM), Align::Left);
    y1 + 10.0
}

/// A part's small heading, and text at its right.
fn heading(c: &mut Canvas, l: f32, r: f32, y: f32, name: &str, right: &str) {
    c.text(l, y, 10.5, true, Face::Ui, name, ink(FAINT), Align::Left);
    if !right.is_empty() {
        c.text(r, y, 10.5, false, Face::Ui, right, ink(FAINT), Align::Right);
    }
}

/// A part's ground, laid under what it holds.
fn ground(c: &mut Canvas, l: f32, r: f32, y0: f32, y1: f32) {
    c.round_box_under(l, y0, r, y1, 12.0, |_| ink(WHITE).alpha(0.04));
}

/// The last frames, as a chart.
fn frame_chart(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let (y0, y1) = (y, y + 112.0);
    let times = &f.snap.times;
    let longest = times.iter().copied().fold(0.0f32, f32::max);
    let top = graph_top(longest);
    heading(c, l + 12.0, r - 12.0, y0 + 19.0, "FRAME TIME", &format!("last {} frames  ·  top {top:.0} ms", times.len()));
    let (px0, px1, py0, py1) = (l + 12.0, r - 30.0, y0 + 30.0, y1 - 12.0);
    let at = |ms: f32| py1 - (ms / top).clamp(0.0, 1.0) * (py1 - py0);
    // The rates' lines.
    for (ms, label, colour) in [(1000.0 / 60.0, "60", GOOD), (1000.0 / 30.0, "30", WARN)] {
        if ms < top {
            c.dashes(px0, px1, at(ms), ink(colour).alpha(0.55));
            c.text(r - 12.0, at(ms) + 4.0, 10.0, true, Face::Figures, label, ink(colour).alpha(0.9), Align::Right);
        }
    }
    c.line(px0, py1, px1, py1, 1.0, ink(WHITE).alpha(0.12));
    let colour = ink(f.stats.mean_ms.map_or(DIM, |ms| frame_colour(f64::from(ms))));
    let step = (px1 - px0) / (GRAPH - 1) as f32;
    c.chart(px0, py0, px1, py1, times, (0.0, top), Some(step), colour.alpha(0.30), colour, 1.5);
    // Hitches, marked.
    let n = times.len();
    for (i, &ms) in times.iter().enumerate() {
        if is_hitch(ms, f.stats.median) {
            let x = px1 - (n - 1 - i) as f32 * step;
            if x >= px0 {
                c.dot(x, at(ms), 5.0, ink(BAD).alpha(0.25));
                c.dot(x, at(ms), 2.6, ink(BAD));
            }
        }
    }
    ground(c, l, r, y0, y1);
    y1 + 10.0
}

/// A tile: a name, a figure in its colour, and its last minute and a half.
#[allow(clippy::too_many_arguments)]
fn tile(c: &mut Canvas, x0: f32, x1: f32, y: f32, name: &str, value: &str, unit: &str, colour: [u8; 3], history: &VecDeque<f32>, least_span: f32) {
    let y1 = y + 70.0;
    c.text(x0 + 10.0, y + 17.0, 9.5, true, Face::Ui, name, ink(FAINT), Align::Left);
    let w = c.text(x0 + 10.0, y + 41.0, 19.0, true, Face::Figures, value, ink(colour), Align::Left);
    c.text(x0 + 13.0 + w, y + 41.0, 10.5, false, Face::Ui, unit, ink(DIM), Align::Left);
    let values: Vec<f32> = history.iter().copied().collect();
    c.chart(x0 + 8.0, y + 48.0, x1 - 8.0, y1 - 7.0, &values, range(&values, least_span), Some((x1 - x0 - 16.0) / (HISTORY - 1) as f32), ink(colour).alpha(0.28), ink(colour), 1.2);
    ground(c, x0, x1, y, y1);
}

fn tiles(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let w = (r - l - 3.0 * 8.0) / 4.0;
    let x = |k: f32| l + k * (w + 8.0);
    let h = f.history;
    let (busy, cpu) = match f.second {
        Some(s) => (format!("{:.0}", s.busy_percent), format!("{:.1}", (s.prep_ms - s.wait_ms).max(0.0))),
        None => ("-".into(), "-".into()),
    };
    tile(c, x(0.0), x(0.0) + w, y, "GPU BUSY", &busy, "%", GPU, &h.busy, 10.0);
    tile(c, x(1.0), x(1.0) + w, y, "CPU PREP", &cpu, "ms", CPU, &h.cpu_ms, 4.0);
    let (vram, vram_colour) = match f.vram {
        Some(g) => {
            let [budget, used, ..] = g[0];
            let colour = if used > budget { BAD } else if used * 10 > budget * 9 { WARN } else { MEM };
            (format!("{:.1}", gb(used)), colour)
        }
        None => ("-".into(), MEM),
    };
    tile(c, x(2.0), x(2.0) + w, y, "VRAM", &vram, "GB", vram_colour, &h.vram_gb, 0.5);
    match f.sensors.and_then(|s| s.temperature_c) {
        Some(t) => tile(c, x(3.0), x(3.0) + w, y, "GPU TEMP", &t.to_string(), "°C", temperature_colour(t), &h.temperature, 8.0),
        None => {
            tile(c, x(3.0), x(3.0) + w, y, "GAME RAM", &format!("{:.1}", gb(f.game_ram)), "GB", MEM, &h.ram_gb, 0.5)
        }
    }
    y + 80.0
}

/// A chart's range for `values`: around them, at least `least` apart.
fn range(values: &[f32], least: f32) -> (f32, f32) {
    let lo = values.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if !lo.is_finite() {
        return (0.0, 1.0);
    }
    let mid = (lo + hi) / 2.0;
    let half = ((hi - lo) * 0.6).max(least / 2.0);
    ((mid - half).max(0.0), mid + half)
}

fn temperature_colour(c: u32) -> [u8; 3] {
    if c < 72 {
        GOOD
    } else if c < 84 {
        WARN
    } else {
        BAD
    }
}

/// A label at the left and its figure at the right, on baseline `y`.
fn row(c: &mut Canvas, l: f32, r: f32, y: f32, label: &str, value: &str, colour: [u8; 3]) {
    c.text(l, y, 12.0, false, Face::Ui, label, ink(DIM), Align::Left);
    c.text(r, y, 12.5, true, Face::Figures, value, ink(colour), Align::Right);
}

/// A bar of parts of a whole (each a share 0..1 and colour) on a track, with
/// a mark at a share.
fn bar(c: &mut Canvas, l: f32, r: f32, y: f32, parts: &[(f64, [u8; 3])], mark: Option<f64>) {
    let h = 7.0;
    c.fill(l, y, r, y + h, h / 2.0, ink(WHITE).alpha(0.07));
    let mut at = 0.0f64;
    for &(share, colour) in parts {
        let next = (at + share.max(0.0)).min(1.0);
        if next > at {
            let (a, b) = (l + (r - l) * at as f32, l + (r - l) * next as f32);
            c.round_box(a, y, b.max(a + h), y + h, h / 2.0, |t| ink(colour).mix(ink(colour).alpha(0.75), t));
        }
        at = next;
    }
    if let Some(m) = mark.filter(|m| *m > 0.0 && *m < 1.0) {
        let x = l + (r - l) * m as f32;
        c.fill(x - 1.0, y - 3.0, x + 1.0, y + h + 3.0, 1.0, ink(TEXT));
    }
}

fn where_it_goes(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let (il, ir) = (l + 12.0, r - 12.0);
    let y0 = y;
    heading(c, il, ir, y + 19.0, "WHERE THE FRAME GOES", "|  = 20 ms goal");
    let mut y = y + 40.0;
    match f.second {
        Some(s) => {
            let frame = s.frame_ms.max(0.001);
            let gpu = s.busy_percent / 100.0 * frame;
            let working = (s.prep_ms - s.wait_ms).max(0.0);
            row(c, il, ir, y, "GPU busy", &format!("{gpu:.1} ms  ·  {:.0}%", s.busy_percent), GPU);
            bar(c, il, ir, y + 7.0, &[(gpu / frame, GPU)], Some(20.0 / frame));
            y += 34.0;
            row(c, il, ir, y, "CPU preparing", &format!("{working:.1} ms  + {:.1} waiting", s.wait_ms), CPU);
            bar(c, il, ir, y + 7.0, &[(working / frame, CPU), (s.wait_ms / frame, WAIT)], Some(20.0 / frame));
            y += 36.0;
            row(c, il, ir, y, "Card idle, waiting on us", &format!("{:.1} ms", s.behind_ms), TEXT);
            y += 19.0;
            row(c, il, ir, y, "We wait for the card", &format!("{:.1} ms", s.stood_ms), TEXT);
            y += 19.0;
            row(c, il, ir, y, "Draws a frame", &thousands(s.draws.round() as u64), TEXT);
            y += 19.0;
            row(c, il, ir, y, "Copied up / landed back", &format!("{:.0} / {:.0} MB", s.copied_mb, s.landed_mb), TEXT);
            y += 12.0;
        }
        None => {
            c.text(il, y, 12.0, false, Face::Ui, "measuring...", ink(FAINT), Align::Left);
            y += 8.0;
        }
    }
    // The card's and the layer's time, the last minute and a half.
    let h = f.history;
    let top = h.gpu_ms.iter().chain(h.cpu_ms.iter()).copied().fold(25.0, f32::max) * 1.1;
    let (cy0, cy1) = (y + 10.0, y + 64.0);
    let goal = cy1 - (20.0 / top) * (cy1 - cy0);
    c.dashes(il, ir, goal, ink(GOOD).alpha(0.45));
    c.line(il, cy1, ir, cy1, 1.0, ink(WHITE).alpha(0.12));
    let step = Some((ir - il) / (HISTORY - 1) as f32);
    let gpu: Vec<f32> = h.gpu_ms.iter().copied().collect();
    let cpu: Vec<f32> = h.cpu_ms.iter().copied().collect();
    c.chart(il, cy0, ir, cy1, &gpu, (0.0, top), step, ink(GPU).alpha(0.22), ink(GPU), 1.4);
    c.chart(il, cy0, ir, cy1, &cpu, (0.0, top), step, ink(CPU).alpha(0.16), ink(CPU), 1.4);
    let y = cy1 + 16.0;
    let w = c.text(il, y, 10.5, true, Face::Ui, "— GPU ms", ink(GPU), Align::Left);
    c.text(il + w + 12.0, y, 10.5, true, Face::Ui, "— CPU ms", ink(CPU), Align::Left);
    c.text(ir, y, 10.5, false, Face::Ui, &format!("last {} s", gpu.len()), ink(FAINT), Align::Right);
    ground(c, l, r, y0, y + 10.0);
    y + 20.0
}

/// Little tiles of a figure each.
fn chips_of_figures(c: &mut Canvas, l: f32, r: f32, y: f32, items: &[(&str, String, [u8; 3])]) {
    let n = items.len() as f32;
    let w = (r - l - (n - 1.0) * 6.0) / n;
    for (k, (name, value, colour)) in items.iter().enumerate() {
        let x0 = l + k as f32 * (w + 6.0);
        c.fill(x0, y, x0 + w, y + 46.0, 9.0, ink(WHITE).alpha(0.045));
        c.text(x0 + w / 2.0, y + 17.0, 9.5, true, Face::Ui, name, ink(FAINT), Align::Centre);
        c.text(x0 + w / 2.0, y + 37.0, 15.0, true, Face::Figures, value, ink(*colour), Align::Centre);
    }
}

fn smoothness(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let (il, ir) = (l + 12.0, r - 12.0);
    heading(c, il, ir, y + 19.0, "SMOOTHNESS", "last minute");
    let s = &f.stats;
    let opt = |v: Option<f32>, as_fps: bool| v.map_or_else(|| "-".into(), |ms| if as_fps { fps(ms) } else { ms_text(ms) });
    let low_colour = |v: Option<f32>| v.map_or(DIM, |ms| frame_colour(f64::from(ms)));
    let hitch_colour = if s.hitches_a_minute >= 10.0 { BAD } else if s.hitches_a_minute >= 2.0 { WARN } else { GOOD };
    chips_of_figures(
        c,
        il,
        ir,
        y + 28.0,
        &[
            ("1% LOW", opt(s.one_low, true), low_colour(s.one_low)),
            ("0.1% LOW", opt(s.point_one_low, true), low_colour(s.point_one_low)),
            ("LONGEST", opt(s.longest, false), low_colour(s.longest)),
            ("HITCHES/MIN", format!("{:.0}", s.hitches_a_minute), hitch_colour),
        ],
    );
    ground(c, l, r, y, y + 86.0);
    y + 96.0
}

/// A ring gauge: `share` of it lit, the figure in the middle, a name below.
#[allow(clippy::too_many_arguments)]
fn ring(c: &mut Canvas, cx: f32, cy: f32, share: f32, colour: [u8; 3], value: &str, unit: &str, name: &str) {
    use std::f32::consts::PI;
    let (start, sweep) = (0.75 * PI, 1.5 * PI);
    c.arc(cx, cy, 27.0, 6.0, start, sweep, ink(WHITE).alpha(0.08));
    c.arc(cx, cy, 27.0, 6.0, start, sweep * share.clamp(0.0, 1.0), ink(colour));
    c.text(cx, cy + 5.0, 16.0, true, Face::Figures, value, ink(TEXT), Align::Centre);
    c.text(cx, cy + 19.0, 9.5, false, Face::Ui, unit, ink(DIM), Align::Centre);
    c.text(cx, cy + 42.0, 9.5, true, Face::Ui, name, ink(FAINT), Align::Centre);
}

fn graphics_card(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let (il, ir) = (l + 12.0, r - 12.0);
    let y0 = y;
    let driver = f.card.as_ref().map_or_else(String::new, |d| format!("driver {}", driver_text(d.vendor, d.driver)));
    heading(c, il, ir, y + 19.0, "GRAPHICS CARD", &driver);
    let mut y = y + 44.0;
    match &f.card {
        Some(d) => {
            let name = d.name.trim_start_matches("NVIDIA ").trim_start_matches("AMD ");
            c.text(il, y, 17.0, true, Face::Ui, name, ink(TEXT), Align::Left);
            c.text(ir, y, 15.0, true, Face::Figures, &format!("{:.0} GB", gb(d.dedicated)), ink(MEM), Align::Right);
            y += 20.0;
            let mut specs = Vec::new();
            if d.shader_model > 0 {
                specs.push(format!("SM {}.{}", d.shader_model >> 4, d.shader_model & 0xF));
            }
            if d.rt_tier > 0 {
                specs.push(format!("DXR {}.{}", d.rt_tier / 10, d.rt_tier % 10));
            }
            if d.mesh {
                specs.push("mesh shaders".into());
            }
            specs.push(format!("ReBAR {}", if d.mapped_card_memory { "on" } else { "off" }));
            if let Some((g, w)) = f.sensors.and_then(|s| s.pcie) {
                let max = f.sensors.and_then(|s| s.pcie_max);
                let short = max.is_some_and(|(mg, mw)| mg > g || mw > w);
                specs.push(format!("PCIe {g}.0 x{w}{}", if short { " (slowed)" } else { "" }));
            }
            c.text(il, y, 11.5, false, Face::Ui, &specs.join("  ·  "), ink(DIM), Align::Left);
            y += 14.0;
        }
        None => {
            c.text(il, y, 13.0, false, Face::Ui, "card not known yet", ink(FAINT), Align::Left);
            y += 10.0;
        }
    }
    match f.sensors {
        Some(s) => {
            let ry = y + 40.0;
            let load = s.load_percent.unwrap_or(0);
            ring(c, il + 32.0, ry, load as f32 / 100.0, GPU, &load.to_string(), "%", "LOAD");
            let t = s.temperature_c.unwrap_or(0);
            ring(c, il + 102.0, ry, t as f32 / 95.0, temperature_colour(t), &t.to_string(), "°C", "TEMP");
            let (p, limit) = (s.power_w.unwrap_or(0.0), s.power_limit_w.unwrap_or(0.0));
            let power_share = if limit > 0.0 { p / limit } else { 0.0 };
            let power_colour = if power_share >= 0.97 { WARN } else { HEAT };
            ring(c, il + 172.0, ry, power_share, power_colour, &format!("{p:.0}"), "W", &format!("POWER / {limit:.0}"));
            // Figures beside the rings.
            let (kl, kr) = (il + 222.0, ir);
            let mut ky = y + 10.0;
            let mhz = |v: Option<u32>| v.map_or_else(|| "-".into(), |v| format!("{v}"));
            let small = |c: &mut Canvas, ky: f32, label: &str, value: &str, colour: [u8; 3]| {
                c.text(kl, ky, 11.0, false, Face::Ui, label, ink(DIM), Align::Left);
                c.text(kr, ky, 11.5, true, Face::Figures, value, ink(colour), Align::Right);
            };
            small(c, ky, "Core", &format!("{} / {} MHz", mhz(s.clock_mhz), mhz(s.clock_max_mhz)), GPU);
            ky += 16.0;
            small(c, ky, "Memory", &format!("{} MHz", mhz(s.memory_clock_mhz)), TEXT);
            ky += 16.0;
            small(c, ky, "Fan", &s.fan_percent.map_or_else(|| "-".into(), |v| format!("{v}%")), TEXT);
            ky += 16.0;
            small(c, ky, "State", &s.pstate.map_or_else(|| "-".into(), |v| format!("P{v}")), TEXT);
            ky += 16.0;
            let held = s.limits.map_or("-", crate::gpusensors::limit_text);
            let held_colour = match held {
                "HEAT" | "HW SLOWDOWN" => BAD,
                "POWER LIMIT" => WARN,
                "none" => GOOD,
                _ => DIM,
            };
            small(c, ky, "Clock held by", held, held_colour);
            ky += 16.0;
            let traffic = match (s.pcie_rx_mb, s.pcie_tx_mb) {
                (Some(rx), Some(tx)) => format!("{:.1} / {:.1} GB/s", rx / 1024.0, tx / 1024.0),
                _ => "-".into(),
            };
            small(c, ky, "PCIe in/out", &traffic, TEXT);
            y = ry + 56.0;
            // Clock and heat, the last minute and a half.
            let h = f.history;
            let (cy0, cy1) = (y, y + 48.0);
            c.line(il, cy1, ir, cy1, 1.0, ink(WHITE).alpha(0.12));
            let step = Some((ir - il) / (HISTORY - 1) as f32);
            let clock: Vec<f32> = h.clock.iter().copied().collect();
            let heat: Vec<f32> = h.temperature.iter().copied().collect();
            c.chart(il, cy0, ir, cy1, &clock, range(&clock, 150.0), step, ink(GPU).alpha(0.18), ink(GPU), 1.4);
            c.chart(il, cy0, ir, cy1, &heat, range(&heat, 8.0), step, ink(HEAT).alpha(0.0), ink(HEAT), 1.4);
            y = cy1 + 16.0;
            let w = c.text(il, y, 10.5, true, Face::Ui, "— core clock", ink(GPU), Align::Left);
            c.text(il + w + 12.0, y, 10.5, true, Face::Ui, "— temperature", ink(HEAT), Align::Left);
            c.text(ir, y, 10.5, false, Face::Ui, &format!("last {} s", clock.len()), ink(FAINT), Align::Right);
            y += 10.0;
        }
        None => {
            y += 14.0;
            c.text(il, y, 11.5, false, Face::Ui, "Live load, heat, power and clocks: NVIDIA cards only", ink(FAINT), Align::Left);
            y += 10.0;
        }
    }
    ground(c, l, r, y0, y + 4.0);
    y + 14.0
}

fn memory(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let (il, ir) = (l + 12.0, r - 12.0);
    let y0 = y;
    heading(c, il, ir, y + 19.0, "MEMORY", "");
    let mut y = y + 40.0;
    let game = f.game_ram;
    if let Some((total, free)) = f.memory {
        let others = total.saturating_sub(free).saturating_sub(game);
        let colour = if free < 1 << 30 { BAD } else if free < 3 << 30 { WARN } else { GOOD };
        row(c, il, ir, y, "System RAM", &format!("game {:.1}  ·  free {:.1} of {:.0} GB", gb(game), gb(free), gb(total)), colour);
        let t = total.max(1) as f64;
        bar(c, il, ir, y + 7.0, &[(game as f64 / t, MEM), (others as f64 / t, WAIT)], None);
        y += 34.0;
    }
    if let Some(g) = f.vram {
        let [budget, used, ..] = g[0];
        let colour = if used > budget { BAD } else if used * 10 > budget * 9 { WARN } else { GOOD };
        row(c, il, ir, y, "Video memory", &format!("{:.1} of {:.1} GB budget", gb(used), gb(budget)), colour);
        let share = used as f64 / budget.max(1) as f64;
        bar(c, il, ir, y + 7.0, &[(share.min(1.0), if share > 1.0 { BAD } else { GPU })], None);
        y += 34.0;
        if g[1][1] >= 1 << 29 {
            row(c, il, ir, y, "Spilled to PC memory", &format!("{:.1} GB", gb(g[1][1])), WARN);
            y += 19.0;
        }
    }
    let [made, loaded, waiting] = f.pipelines;
    let building = if waiting > 0 { format!("{waiting} building  ·  ") } else { String::new() };
    row(c, il, ir, y, "Pipelines", &format!("{building}{} ready", thousands(made + loaded)), if waiting > 0 { WARN } else { TEXT });
    y += 10.0;
    ground(c, l, r, y0, y + 4.0);
    y + 14.0
}

/// Chips of the set-up, flowing onto as many lines as they need.
fn set_up(c: &mut Canvas, f: &Figures, l: f32, r: f32, y: f32) -> f32 {
    let (il, ir) = (l + 12.0, r - 12.0);
    let y0 = y;
    heading(c, il, ir, y + 19.0, "SETUP", "");
    let set = setup();
    let console = match crate::console::current() {
        crate::console::Console::SeriesS => "Series S",
        crate::console::Console::SeriesX => "Series X",
    };
    let mut chips: Vec<(String, [u8; 3])> = vec![
        (console.into(), TEXT),
        (f.output.map_or_else(|| "output ?".into(), |(w, h)| format!("{w}×{h}")), TEXT),
        (f.cap_ms.map_or_else(|| "no cap".into(), |c| format!("cap {:.0} fps", 1000.0 / c)), TEXT),
        (format!("Performance {}", set.performance), if set.performance == "Off" { DIM } else { GOOD }),
        (format!("UMEM {}", set.umem), DIM),
        (set.ray_tracing.into(), DIM),
        (format!("native {}", set.native), DIM),
    ];
    if let Some(mb) = f.heap_mb {
        let ok = mb >= 2048;
        chips.push((format!("shader heap {mb} MB {}", if ok { "OK" } else { "LOW" }), if ok { GOOD } else { BAD }));
    }
    chips.push((format!("translator v{}", victory_shader::TRANSLATOR_VERSION), DIM));
    let (mut x, mut y) = (il, y + 30.0);
    for (text, colour) in &chips {
        let w = c.measure(11.0, false, Face::Ui, text) + 18.0;
        if x + w > ir && x > il {
            x = il;
            y += 28.0;
        }
        let tint = if *colour == GOOD || *colour == BAD { ink(*colour).alpha(0.14) } else { ink(WHITE).alpha(0.06) };
        c.fill(x, y, x + w, y + 22.0, 11.0, tint);
        c.text(x + 9.0, y + 15.5, 11.0, false, Face::Ui, text, ink(*colour), Align::Left);
        x += w + 6.0;
    }
    let y = y + 22.0;
    ground(c, l, r, y0, y + 12.0);
    y + 22.0
}

/// The process's private memory in the PC's physical memory.
fn private_resident() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    /// `PROCESS_MEMORY_COUNTERS_EX2`: `cb`, the page faults, six sizes,
    /// `PagefileUsage`, its peak and `PrivateUsage`, `PrivateWorkingSetSize`,
    /// `SharedCommitUsage`.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        _page_faults: u32,
        _before: [usize; 6],
        pagefile: usize,
        _between: [usize; 2],
        private_working_set: usize,
        _shared_commit: u64,
    }
    let mut c = Counters { cb: size_of::<Counters>() as u32, ..Default::default() };
    // SAFETY: our own process; the structure begins as the short form does
    // and `cb` says which form it is.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb) };
    if ok == 0 { 0 } else if c.private_working_set > 0 { c.private_working_set as u64 } else { c.pagefile as u64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn second(busy: f64, frame: f64, prep: f64) -> Second {
        Second { busy_percent: busy, frame_ms: frame, prep_ms: prep, ..Second::default() }
    }

    #[test]
    fn f9_goes_hidden_compact_full_and_back() {
        assert_eq!([0, 1, 2, 3, 4].map(view_of), [View::Hidden, View::Compact, View::Full, View::Hidden, View::Compact]);
    }

    #[test]
    fn the_verdict_names_what_holds_the_frame() {
        const GIB: u64 = 1 << 30;
        let plenty = 8 * GIB;
        assert_eq!(verdict(&second(97.0, 40.0, 20.0), 0, 0.0, plenty, None).what, "GPU-bound");
        assert_eq!(verdict(&second(60.0, 40.0, 35.0), 0, 0.0, plenty, None).what, "CPU-bound: layer preparing");
        assert_eq!(verdict(&second(60.0, 40.0, 10.0), 0, 0.0, plenty, None).what, "CPU-bound: game threads");
        assert_eq!(verdict(&second(70.0, 33.4, 10.0), 0, 0.0, plenty, Some(33.3)).what, "CAPPED by the frame limit");
        assert_eq!(verdict(&second(97.0, 40.0, 10.0), 0, 0.0, GIB / 2, None).what, "MEMORY: RAM is full");
        assert_eq!(verdict(&second(97.0, 40.0, 10.0), 120, 6.0, plenty, None).what, "STUTTER: building graphics");
        // A few pipelines without hitches are no stutter.
        assert_eq!(verdict(&second(97.0, 40.0, 10.0), 3, 0.0, plenty, None).what, "GPU-bound");
    }

    #[test]
    fn hitches_are_frames_well_over_the_median() {
        let mut times = vec![33.0f32; 100];
        times[10] = 80.0;
        times[50] = 45.0;
        assert_eq!(hitches(&times), 1);
        assert_eq!(hitches(&[]), 0);
    }

    #[test]
    fn the_graph_top_rounds_up_and_the_colours_follow_the_targets() {
        assert_eq!(graph_top(12.0), 50.0);
        assert_eq!(graph_top(61.0), 100.0);
        assert_eq!(frame_colour(18.0), GOOD);
        assert_eq!(frame_colour(30.0), WARN);
        assert_eq!(frame_colour(45.0), BAD);
    }

    #[test]
    fn nvidia_drivers_read_as_nvidia_writes_them() {
        // 32.0.15.7216 is NVIDIA 572.16.
        let v = (32i64 << 48) | (15 << 16) | 7216;
        assert_eq!(driver_text(0x10de, v), "572.16");
        assert_eq!(driver_text(0x1002, v), "32.0.15.7216");
        assert_eq!(thousands(8650), "8,650");
        assert_eq!(thousands(123), "123");
    }

    #[test]
    fn the_stats_need_enough_frames_for_the_lows() {
        let snap = |n: usize| Snapshot {
            view: View::Compact,
            shown_at: 1,
            up: Duration::ZERO,
            frame: 0,
            times: vec![25.0; n.min(GRAPH)],
            minute: vec![25.0; n],
            minute_ms: 25.0 * n as f32,
        };
        let few = stats(&snap(10));
        assert_eq!(few.mean_ms, Some(25.0));
        assert_eq!(few.one_low, None);
        assert_eq!(stats(&snap(500)).one_low, Some(25.0));
    }

    /// Paints the panel from made-up figures, full and compact, over a
    /// made-up game picture, into PPM files when `VICTORY_OVERLAY_PICTURE=
    /// <path stem>` is set (to look at the design).
    #[test]
    fn draws_a_panel_to_look_at() {
        let Ok(stem) = std::env::var("VICTORY_OVERLAY_PICTURE") else { return };
        let mut times: Vec<f32> = (0..GRAPH).map(|i| 27.0 + ((i * 7919) % 13) as f32 * 0.9 + if i % 37 == 0 { 40.0 } else { 0.0 }).collect();
        times[GRAPH - 3] = 96.0;
        let minute: Vec<f32> = (0..1800).map(|i| times[i % GRAPH]).collect();
        let minute_ms = minute.iter().sum();
        let mut history = History { shown_at: 1, ..History::default() };
        for i in 0..HISTORY {
            let w = (i as f32 * 0.21).sin();
            push(&mut history.busy, 88.0 + 6.0 * w);
            push(&mut history.gpu_ms, 28.0 + 3.0 * w);
            push(&mut history.cpu_ms, 17.0 + 2.5 * (i as f32 * 0.37).cos());
            push(&mut history.vram_gb, 6.2 + 0.4 * (i as f32 / HISTORY as f32));
            push(&mut history.ram_gb, 9.1);
            push(&mut history.temperature, 64.0 + 6.0 * (i as f32 / HISTORY as f32));
            push(&mut history.clock, 2650.0 - 60.0 * w.abs());
            push(&mut history.power, 108.0 + 6.0 * w);
        }
        let sensors = crate::gpusensors::Reading {
            name: "NVIDIA GeForce RTX 4060".into(),
            temperature_c: Some(70),
            clock_mhz: Some(2610),
            clock_max_mhz: Some(2760),
            memory_clock_mhz: Some(8501),
            power_w: Some(112.0),
            power_limit_w: Some(115.0),
            fan_percent: Some(46),
            load_percent: Some(98),
            memory_load_percent: Some(61),
            memory_used: Some(6 << 30),
            memory_total: Some(8 << 30),
            pstate: Some(0),
            limits: Some(0x4),
            pcie: Some((4, 8)),
            pcie_max: Some((4, 8)),
            pcie_rx_mb: Some(1250.0),
            pcie_tx_mb: Some(310.0),
        };
        let card = crate::host::CardDetails {
            name: "NVIDIA GeForce RTX 4060".into(),
            vendor: 0x10de,
            driver: (32i64 << 48) | (15 << 16) | 7216,
            dedicated: 8 << 30,
            shader_model: 0x67,
            rt_tier: 11,
            mesh: true,
            mapped_card_memory: true,
        };
        let busy = Second {
            busy_percent: 93.0, frame_ms: 31.2, prep_ms: 21.4, wait_ms: 3.1, behind_ms: 1.4, stood_ms: 2.2,
            copied_mb: 41.0, landed_mb: 16.0, draws: 8650.0,
        };
        for (view, name) in [(View::Full, "full"), (View::Compact, "compact")] {
            let snap = Snapshot { view, shown_at: 1, up: Duration::from_secs(754), frame: 22_617, times: times.clone(), minute: minute.clone(), minute_ms };
            let figures = Figures {
                stats: stats(&snap),
                snap: &snap,
                second: Some(busy),
                history: &history,
                sensors: Some(&sensors),
                card: Some(card.clone()),
                pipelines: [5120, 7311, 0],
                memory: Some((16 << 30, 4 << 30)),
                game_ram: 9 << 30,
                vram: Some([[7 << 30, 6 << 30, 0, 0], [8 << 30, 1 << 28, 0, 0]]),
                cap_ms: None,
                output: Some((1920, 1080)),
                heap_mb: Some(2048),
            };
            let canvas = paint(&figures, 1.5);
            // Over a made-up game frame: a dusk gradient with some shapes.
            let (w, h) = (canvas.width as usize + 48, canvas.height as usize + 48);
            let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
            let px = canvas.rgba();
            for y in 0..h {
                for x in 0..w {
                    let t = y as f32 / h as f32;
                    let mut under = [40.0 + 120.0 * t, 70.0 + 60.0 * t, 120.0 - 40.0 * t];
                    if ((x / 90 + y / 70) % 3) == 0 {
                        under = [under[0] * 0.6 + 60.0, under[1] * 0.7 + 40.0, under[2] * 0.5];
                    }
                    let (cx, cy) = (x as isize - 24, y as isize - 24);
                    let over = if cx >= 0 && cy >= 0 && (cx as u32) < canvas.width && (cy as u32) < canvas.height {
                        px[cy as usize * canvas.width as usize + cx as usize]
                    } else {
                        [0; 4]
                    };
                    let a = f32::from(over[3]) / 255.0;
                    for n in 0..3 {
                        ppm.push((f32::from(over[n]) * a + under[n] * (1.0 - a)).round().clamp(0.0, 255.0) as u8);
                    }
                }
            }
            std::fs::write(format!("{stem}-{name}.ppm"), ppm).unwrap();
        }
    }
}
