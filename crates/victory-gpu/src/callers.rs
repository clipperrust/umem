//! Which of the title's functions make its list calls (`VICTORY_CALLERS=<n>`:
//! one call in `n` per thread is looked at; off without it). For mapping the
//! title's own graphics layer from the outside: the executable keeps no
//! names, so its renderer is found by what calls us.
//!
//! A call looked at has its stack walked (the title's image is a module of
//! the process with its unwind tables) and is counted under its operation
//! and the first two return addresses in the title's image, as offsets in
//! it: the function that made the call and the one that called that. At
//! most [`KEYS`] different ones are kept. Once a minute the most counted
//! are logged ("caller census"). Title list closes and queue submissions
//! have separate counters so ordinary recording calls cannot crowd them out.
//!
//! Cost: a walk is about a microsecond; at the title's 45,000-60,000 list
//! calls a frame, `VICTORY_CALLERS=256` is some 200 walks a frame. Only list
//! calls written down (`VICTORY_THIN=1`, which `scripts/play.ps1` turns on)
//! are seen.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use victory_core::census::{Census, sampled};

/// Different (operation, caller, its caller) kept.
const KEYS: usize = 8192;
/// Lines of the census in the log.
const SHOWN: usize = 80;
const BOUNDARY_SHOWN: usize = 32;
/// Between two reports (milliseconds).
const EVERY_MS: u64 = 60_000;

/// The title's image: first byte, bytes.
static TITLE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static CENSUS: Census<(u16, u32, u32)> = Census::new(KEYS);
static BOUNDARIES: [Census<(u32, u32)>; 2] = [const { Census::new(512) }; 2];
static REPORTED_MS: AtomicU64 = AtomicU64::new(0);
/// Walks that found no return address in the title's image.
static OUTSIDE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub(crate) enum Boundary {
    ListClose,
    QueueSubmit,
}

impl Boundary {
    fn name(self) -> &'static str {
        match self {
            Self::ListClose => "list_close",
            Self::QueueSubmit => "queue_submit",
        }
    }
}

/// Told by the launcher where the title's image is.
pub fn set_title(base: usize, size: usize) {
    TITLE[0].store(base, Relaxed);
    TITLE[1].store(size, Relaxed);
}

/// One call in how many is looked at (0: none).
fn every() -> u32 {
    static EVERY: OnceLock<u32> = OnceLock::new();
    *EVERY.get_or_init(|| {
        let n = std::env::var("VICTORY_CALLERS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        if n > 0 {
            tracing::info!(
                every = n,
                "caller census on: one list call in {n} per thread is traced to the title's code"
            );
        }
        n
    })
}

/// A list call of operation `op` is being written down.
#[inline]
pub(crate) fn note(op: u64) {
    let n = every();
    if n != 0 && sampled(n) {
        if let Some((first, second)) = title_pair() {
            CENSUS.note((op as u16, first, second));
        }
        report_if_due();
    }
}

#[inline]
pub(crate) fn boundary(kind: Boundary) {
    let interval = every().min(16);
    if interval == 0 {
        return;
    }
    thread_local! {
        static CALLS: [Cell<u32>; 2] = const { [Cell::new(0), Cell::new(0)] };
    }
    let sampled = CALLS.with(|calls| {
        let call = &calls[kind as usize];
        let next = (call.get() + 1) % interval;
        call.set(next);
        next == 0
    });
    if sampled {
        if let Some(pair) = title_pair() {
            BOUNDARIES[kind as usize].note(pair);
        }
        report_if_due();
    }
}

#[inline(never)]
fn title_pair() -> Option<(u32, u32)> {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let (base, size) = (TITLE[0].load(Relaxed), TITLE[1].load(Relaxed));
    if size == 0 {
        return None;
    }
    let mut frames = [std::ptr::null_mut(); 32];
    // SAFETY: room for 32 return addresses; skips this function.
    let got = usize::from(unsafe {
        RtlCaptureStackBackTrace(1, 32, frames.as_mut_ptr(), std::ptr::null_mut())
    });
    let mut title = frames[..got.min(frames.len())]
        .iter()
        .map(|f| *f as usize)
        .filter(|&a| a >= base && a - base < size)
        .map(|a| (a - base) as u32);
    if let Some(first) = title.next() {
        Some((first, title.next().unwrap_or(0)))
    } else {
        OUTSIDE.fetch_add(1, Relaxed);
        None
    }
}

fn report_if_due() {
    let now = victory_core::reserve::clock_ms();
    let last = REPORTED_MS.load(Relaxed);
    if now.saturating_sub(last) < EVERY_MS
        || REPORTED_MS
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let calls = CENSUS.top(SHOWN);
    let boundaries = [Boundary::ListClose, Boundary::QueueSubmit];
    let boundary_rows = boundaries.map(|kind| BOUNDARIES[kind as usize].top(BOUNDARY_SHOWN));
    let rows = calls.len() + boundary_rows.iter().map(Vec::len).sum::<usize>();
    tracing::info!(
        rows,
        samples = CENSUS.samples(),
        kept = CENSUS.keys(),
        dropped = CENSUS.dropped(),
        boundary_samples = BOUNDARIES.iter().map(Census::samples).sum::<u64>(),
        boundary_dropped = BOUNDARIES.iter().map(Census::dropped).sum::<u64>(),
        outside_title = OUTSIDE.load(Relaxed),
        every = every(),
        boundary_every = every().min(16),
        "caller census (list calls by the title's code: +offsets in its image, caller <- its caller)"
    );
    for (kind, sites) in boundaries.into_iter().zip(boundary_rows) {
        for ((first, second), n) in sites {
            report_site(kind.name(), first, second, n);
        }
    }
    for ((op, first, second), n) in calls {
        report_site(crate::list::thin::op_name(u64::from(op)), first, second, n);
    }
}

fn report_site(operation: &str, first: u32, second: u32, n: u64) {
    tracing::info!("caller census {n:>7}  {operation:<20} +{first:#09x} <- +{second:#09x}");
}
