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
//! are logged ("caller census").
//!
//! Cost: a walk is about a microsecond; at the title's 45,000-60,000 list
//! calls a frame, `VICTORY_CALLERS=256` is some 200 walks a frame. Only list
//! calls written down (`VICTORY_THIN=1`, which `scripts/play.ps1` turns on)
//! are seen.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use victory_core::census::{Census, sampled};

/// Different (operation, caller, its caller) kept.
const KEYS: usize = 8192;
/// Lines of the census in the log.
const SHOWN: usize = 80;
/// Between two reports (milliseconds).
const EVERY_MS: u64 = 60_000;

/// The title's image: first byte, bytes.
static TITLE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static CENSUS: Census<(u16, u32, u32)> = Census::new(KEYS);
static REPORTED_MS: AtomicU64 = AtomicU64::new(0);
/// Walks that found no return address in the title's image.
static OUTSIDE: AtomicU64 = AtomicU64::new(0);

/// Told by the launcher where the title's image is.
pub fn set_title(base: usize, size: usize) {
    TITLE[0].store(base, Relaxed);
    TITLE[1].store(size, Relaxed);
}

/// One call in how many is looked at (0: none).
fn every() -> u32 {
    static EVERY: OnceLock<u32> = OnceLock::new();
    *EVERY.get_or_init(|| {
        let n = std::env::var("VICTORY_CALLERS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        if n > 0 {
            tracing::info!(every = n, "caller census on: one list call in {n} per thread is traced to the title's code");
        }
        n
    })
}

/// A list call of operation `op` is being written down.
#[inline]
pub(crate) fn note(op: u64, name: fn(u64) -> &'static str) {
    let n = every();
    if n != 0 && sampled(n) {
        look(op, name);
    }
}

#[inline(never)]
fn look(op: u64, name: fn(u64) -> &'static str) {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let (base, size) = (TITLE[0].load(Relaxed), TITLE[1].load(Relaxed));
    if size == 0 {
        return;
    }
    let mut frames = [std::ptr::null_mut(); 32];
    // SAFETY: room for 32 return addresses; skips this function.
    let got = usize::from(unsafe { RtlCaptureStackBackTrace(1, 32, frames.as_mut_ptr(), std::ptr::null_mut()) });
    let mut title = frames[..got.min(frames.len())]
        .iter()
        .map(|f| *f as usize)
        .filter(|&a| a >= base && a - base < size)
        .map(|a| (a - base) as u32);
    match title.next() {
        Some(first) => CENSUS.note((op as u16, first, title.next().unwrap_or(0))),
        None => {
            OUTSIDE.fetch_add(1, Relaxed);
        }
    }
    report_if_due(name);
}

fn report_if_due(name: fn(u64) -> &'static str) {
    let now = victory_core::reserve::clock_ms();
    let last = REPORTED_MS.load(Relaxed);
    if now.saturating_sub(last) < EVERY_MS || REPORTED_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    tracing::info!(
        samples = CENSUS.samples(),
        kept = CENSUS.keys(),
        dropped = CENSUS.dropped(),
        outside_title = OUTSIDE.load(Relaxed),
        every = every(),
        "caller census (list calls by the title's code: +offsets in its image, caller <- its caller)"
    );
    for ((op, first, second), n) in CENSUS.top(SHOWN) {
        tracing::info!("caller census {n:>7}  {:<20} +{first:#09x} <- +{second:#09x}", name(u64::from(op)));
    }
}
