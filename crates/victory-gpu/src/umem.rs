//! Step 1 of `docs/unified-memory.md`: shadow mode (`VICTORY_UMEM=shadow`;
//! off without it). Every host copy of title memory ([`crate::shadow`]) is
//! a region of `victory_umem`'s, counted as it is used: the bytes a
//! submission reads of it (each refresh's range), the bytes its refreshes
//! copied because the title wrote them, and whether shaders write it. Once
//! a second the plan places every region on this PC's adapter and its cost
//! is set against today's (every copy a copy); every ten seconds a line
//! says what the plan would hold and move.
//!
//! Nothing is placed: the copies go on as before. What the line is for: a
//! run says whether the plan's savings are real before any of them is
//! made (steps 2-4), and the model is checked against the memory map.
//!
//! Cost: two relaxed atomic additions per refresh of a copy, a map insert
//! per copy made, and a pass over the copies once a second.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use victory_umem::place::{Adapter, Cost, Kind};
use victory_umem::regions::{Comparison, Region, RegionSet};

/// Whether shadow mode is on.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_UMEM").is_ok_and(|v| v.trim() == "shadow");
        if on {
            tracing::info!("unified memory shadow mode on: the plan is counted beside the copies, nothing is placed");
        }
        on
    })
}

static COPIES: RegionSet = RegionSet::new();
static ADAPTER: OnceLock<Adapter> = OnceLock::new();

/// What kind of PC this is, as the host found it at device creation.
pub(crate) fn set_adapter(adapter: Adapter) {
    let _ = ADAPTER.set(adapter);
}

fn adapter() -> Adapter {
    ADAPTER.get().copied().unwrap_or_else(Adapter::discrete)
}

/// A copy of `len` bytes of title memory at `start` was made (`id`: the
/// copy's number): its region, if shadow mode is on.
pub(crate) fn copy_made(id: u64, start: u64, len: u64) -> Option<Arc<Region>> {
    on().then(|| COPIES.insert(id, Region::new(start, len, Kind::Buffer, 16)))
}

/// The copy `id` was let go.
pub(crate) fn copy_gone(id: u64) {
    COPIES.remove(id);
}

/// What is summed between two lines of the log.
struct Period {
    started_ms: u64,
    frame: u64,
    seconds: u32,
    plan: Cost,
    today: Cost,
    last: Comparison,
}

static PERIOD: Mutex<Option<Period>> = Mutex::new(None);
/// Seconds between two lines.
const LINE_EVERY: u32 = 10;
static LINES: AtomicU64 = AtomicU64::new(0);

/// Once a second (the host's sweep): the plan against today, said every
/// [`LINE_EVERY`] seconds.
pub(crate) fn tick() {
    if !on() {
        return;
    }
    let adapter = adapter();
    let c = COPIES.compare(&adapter);
    let now = crate::host::coarse_ms();
    let frame = crate::frame::current();
    let mut period = PERIOD.lock().unwrap_or_else(|e| e.into_inner());
    let p = period.get_or_insert_with(|| Period {
        started_ms: now,
        frame,
        seconds: 0,
        plan: Cost::default(),
        today: Cost::default(),
        last: Comparison::default(),
    });
    p.seconds += 1;
    p.plan = p.plan + c.plan;
    p.today = p.today + c.today;
    p.last = c;
    if p.seconds < LINE_EVERY {
        return;
    }
    let frames = frame.saturating_sub(p.frame).max(1);
    let secs = now.saturating_sub(p.started_ms).max(1) as f64 / 1000.0;
    tracing::info!("{}", line(&adapter, &p.last, p.plan, p.today, frames, secs));
    LINES.fetch_add(1, Relaxed);
    *period = None;
}

const MB: f64 = (1u64 << 20) as f64;

/// The log's line: what the copies are, where the plan puts them, and what
/// a frame moves and what is held, today against the plan.
fn line(adapter: &Adapter, last: &Comparison, plan: Cost, today: Cost, frames: u64, secs: f64) -> String {
    let n = frames as f64;
    let per = |b: u64| b as f64 / n / MB;
    let held = |b: u64| b as f64 / MB;
    let [inplace, bar, copied, _] = last.placed;
    format!(
        "unified memory shadow ({kind}, {fps:.1} frames/s over {secs:.0} s): {count} copies of title memory, {total:.0} MB; \
         the plan reads {i} ({i_mb:.0} MB) in place, puts {b} ({b_mb:.0} MB) in the BAR, keeps {c} ({c_mb:.0} MB) copied. \
         A frame, today -> plan: CPU copying {tc:.1} -> {pc:.1} MB, over the bus {tb:.1} -> {pb:.1} MB ({tms:.2} -> {pms:.2} ms). \
         Held beside the title's memory: PC {tr:.0} -> {pr:.0} MB, card {tk:.0} -> {pk:.0} MB. Nothing was placed.",
        kind = if adapter.is_unified() { "one memory" } else if adapter.bar_bytes > 0 { "discrete, resizable BAR" } else { "discrete" },
        fps = n / secs,
        count = last.regions,
        total = held(last.bytes),
        i = inplace.0,
        i_mb = held(inplace.1),
        b = bar.0,
        b_mb = held(bar.1),
        c = copied.0,
        c_mb = held(copied.1),
        tc = per(today.cpu_copied),
        pc = per(plan.cpu_copied),
        tb = per(today.bus),
        pb = per(plan.bus),
        tms = Cost { bus: today.bus / frames, ..Cost::default() }.bus_ms(adapter),
        pms = Cost { bus: plan.bus / frames, ..Cost::default() }.bus_ms(adapter),
        tr = held(last.today.ram_extra),
        pr = held(last.plan.ram_extra),
        tk = held(last.today.card),
        pk = held(last.plan.card),
    )
}
