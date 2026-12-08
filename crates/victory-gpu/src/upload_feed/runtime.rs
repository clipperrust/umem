use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::*;

static BASE: AtomicUsize = AtomicUsize::new(0);
static TRACKER: Mutex<Option<Arena>> = Mutex::new(None);

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| live() || crate::switch::on("VICTORY_UPLOAD_FEED_CHECK"))
}

pub(crate) fn live() -> bool {
    static LIVE: OnceLock<bool> = OnceLock::new();
    *LIVE.get_or_init(|| crate::switch::on("VICTORY_UPLOAD_FEED"))
}

/// Called only after the existing ordinary shadow registration succeeds.
pub(crate) fn select(at: usize, bytes: usize) {
    if bytes != ARENA_BYTES || active() || !on() {
        return;
    }
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    if tracker.is_none() {
        *tracker = Some(Arena::new(at));
        BASE.store(at, Ordering::Release);
        tracing::info!(
            bytes,
            live = live(),
            "selected one ordinary upload arena for the upload feed"
        );
    }
}

pub(crate) fn active() -> bool {
    BASE.load(Ordering::Acquire) != 0
}

pub(crate) fn is_selected(at: usize, len: u64) -> bool {
    at != 0 && len == ARENA_BYTES as u64 && BASE.load(Ordering::Acquire) == at && live()
}

pub(crate) fn tracks(at: usize, len: usize) -> bool {
    let base = BASE.load(Ordering::Acquire);
    base != 0 && len != 0 && at < base + ARENA_BYTES && at.saturating_add(len) > base
}

fn range(at: usize, len: usize, observe: impl FnOnce(&mut Arena, Range<usize>)) {
    if !tracks(at, len) {
        return;
    }
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(arena) = tracker.as_mut()
        && let Some(span) = arena.offsets(at, len)
    {
        observe(arena, span);
    }
}

pub(crate) fn allocated(at: usize, bytes: usize) {
    range(at, bytes, |arena, span| {
        arena.allocate(span, crate::host::submissions().1)
    });
}

pub(crate) fn released(at: usize, bytes: usize) {
    range(at, bytes, |arena, span| {
        arena.release(span, crate::host::submissions().1)
    });
}

pub(crate) fn record(reads: &mut Option<Box<Reads>>, at: usize, len: usize) {
    range(at, len, |arena, span| {
        arena.record(reads.get_or_insert_with(Default::default), span)
    });
}

pub(crate) fn submitted(reads: &Reads, submission: u64) {
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(arena) = tracker.as_mut() {
        arena.submit(reads, submission);
    }
}

pub(crate) fn declared_write(at: usize, len: usize, submission: u64) {
    range(at, len, |arena, span| {
        arena.declared_write(span, submission)
    });
}

pub(crate) fn announced(at: usize, len: usize) {
    range(at, len, |arena, span| {
        arena.announced(span.clone());
        read_snapshot(arena, span);
    });
}

/// The title closed a command list that owns this CPU-written upload.
pub(crate) fn closed(at: usize, len: usize) {
    if !tracks(at, len) {
        return;
    }
    // Start the seal's observation before reading the snapshot. A write
    // concurrent with this read must receive a newer journal version.
    // Never hold the feed lock while asking the shared watch.
    let epoch = if live() {
        crate::watch::fresh_writes(at, at + len).map_or(0, |(epoch, _)| epoch)
    } else {
        0
    };
    range(at, len, |arena, span| {
        let len = span.len();
        arena.invalidate_seal(&span);
        if read_snapshot(arena, span.clone()) {
            arena.stats.close_snapshot_bytes += len as u64;
            arena.seal(&span, epoch);
        }
    });
}

/// A write through a runtime entry point can bypass the kernel watch.
pub(crate) fn invalidate(at: usize, len: usize) {
    if live() && active() {
        range(at, len, |arena, span| arena.invalidate_seal(&span));
    }
}

/// The host submission lock serializes this scope, including work it
/// distributes to refresh workers.
pub(crate) struct Submission;

pub(crate) fn begin_submission(reads: Reads) -> Submission {
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(arena) = tracker.as_mut() {
        debug_assert!(arena.submission.is_none());
        arena.submission = Some(reads);
    }
    Submission
}

impl Drop for Submission {
    fn drop(&mut self) {
        let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arena) = tracker.as_mut() {
            arena.submission = None;
        }
    }
}

/// Fill the ordinary staging buffer with a sealed producer snapshot, using
/// the same dirty ranges and GPU fence path as a normal refresh.
pub(crate) fn stage_live(
    at: usize,
    len: usize,
    epoch: u64,
    writes: &[(usize, u64)],
    copy: impl FnOnce(&[u8]),
) -> bool {
    let mut ok = false;
    range(at, len, |arena, span| {
        if span.len() == len
            && let Some(reads) = arena.submission.as_ref()
            && let Some(bytes) = arena.sealed_bytes(span, epoch, writes, reads)
        {
            copy(bytes);
            arena.stats.live_bytes += len as u64;
            arena.stats.live_ranges += 1;
            ok = true;
        } else {
            arena.stats.live_fallback_ranges += 1;
        }
    });
    ok
}

fn read_snapshot(arena: &mut Arena, span: Range<usize>) -> bool {
    let at = arena.at + span.start;
    arena.snapshot(span, |bytes| crate::host::read_into(at as *const u8, bytes))
}

pub(crate) fn staged(at: usize, bytes: &[u8]) {
    range(at, bytes.len(), |arena, span| {
        let offset = arena.at + span.start - at;
        let actual = &bytes[offset..offset + span.len()];
        arena.staged(span, actual);
    });
}

pub(crate) fn refresh_cost(at: usize, len: usize, us: u64) {
    range(at, len, |arena, span| {
        if span.len() == len {
            arena.refresh_cost(us);
        }
    });
}

pub(crate) fn report() {
    if !on() {
        return;
    }
    if !active() {
        static SAID: OnceLock<()> = OnceLock::new();
        SAID.get_or_init(|| {
            tracing::info!("upload feed check waiting for an ordinary upload arena")
        });
        return;
    }
    let tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(arena) = tracker.as_ref() else {
        return;
    };
    let stats = arena.stats;
    drop(tracker);
    tracing::info!(
        allocations = stats.allocations,
        releases = stats.releases,
        lists_with_reads = stats.lists_with_reads,
        read_blocks = stats.read_blocks,
        unowned_read_blocks = stats.unowned_read_blocks,
        changed_read_blocks = stats.changed_read_blocks,
        released_before_completion = stats.released_before_completion,
        reused_before_completion = stats.reused_before_completion,
        declared_gpu_write_ranges = stats.write_ranges,
        declared_gpu_write_bytes = stats.write_bytes,
        known_write_bytes = stats.notified_bytes,
        close_snapshot_bytes = stats.close_snapshot_bytes,
        unreadable_snapshot_bytes = stats.unreadable_snapshot_bytes,
        baseline_staged_bytes = stats.staged_bytes,
        staged_bytes_with_known_write = stats.staged_bytes_with_notice,
        snapshot_matching_bytes = stats.matching_bytes,
        snapshot_mismatched_bytes = stats.mismatched_bytes,
        snapshot_first_mismatch_offset = ?stats.first_mismatch_offset,
        snapshot_unknown_bytes = stats.unknown_bytes,
        dropped_snapshot_history = stats.dropped_snapshot_history,
        dropped_notice_history = stats.dropped_notice_history,
        live_staged_bytes = stats.live_bytes,
        live_staged_ranges = stats.live_ranges,
        live_fallback_ranges = stats.live_fallback_ranges,
        refreshes = stats.refreshes,
        refresh_us = stats.refresh_us,
        completed_submission = crate::host::submissions().1,
        "upload feed check"
    );
}
