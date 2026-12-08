use std::sync::{Mutex, OnceLock};

use super::*;

struct Slot {
    base: usize,
    arena: Mutex<Arena>,
}

static SLOTS: [OnceLock<Slot>; MAX_ARENAS] = [const { OnceLock::new() }; MAX_ARENAS];

fn slots() -> impl Iterator<Item = (usize, &'static Slot)> {
    // The allocator fills the slots in order and never removes a reservation.
    SLOTS.iter().map_while(OnceLock::get).enumerate()
}

impl Slot {
    fn touches(&self, at: usize, len: usize) -> bool {
        len != 0 && at < self.base + ARENA_BYTES && at.saturating_add(len) > self.base
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Arena> {
        self.arena.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| live() || crate::switch::on("VICTORY_UPLOAD_FEED_CHECK"))
}

pub(crate) fn live() -> bool {
    static LIVE: OnceLock<bool> = OnceLock::new();
    *LIVE.get_or_init(|| crate::switch::on("VICTORY_UPLOAD_FEED"))
}

/// Called under the upload allocator lock after ordinary shadow registration.
pub(crate) fn select(at: usize, bytes: usize) {
    if bytes != ARENA_BYTES
        || at == 0
        || !at.is_multiple_of(BLOCK_BYTES)
        || at.checked_add(bytes).is_none()
        || !on()
    {
        return;
    }
    static LIMIT: OnceLock<usize> = OnceLock::new();
    let limit = *LIMIT.get_or_init(|| {
        if live() {
            arena_limit(std::env::var("VICTORY_UPLOAD_FEED_ARENAS").ok().as_deref())
        } else {
            1
        }
    });
    let Some((index, slot)) = SLOTS
        .iter()
        .take(limit)
        .enumerate()
        .find(|(_, slot)| slot.get().is_none())
    else {
        return;
    };
    let _ = slot.get_or_init(|| Slot {
        base: at,
        arena: Mutex::new(Arena::new(at)),
    });
    tracing::info!(
        arena = index + 1,
        limit,
        bytes,
        live = live(),
        "selected ordinary upload arena for the upload feed"
    );
}

pub(crate) fn active() -> bool {
    SLOTS[0].get().is_some()
}

pub(crate) fn is_selected(at: usize, len: u64) -> bool {
    at != 0 && len == ARENA_BYTES as u64 && live() && slots().any(|(_, slot)| slot.base == at)
}

pub(crate) fn tracks(at: usize, len: usize) -> bool {
    slots().any(|(_, slot)| slot.touches(at, len))
}

fn range(at: usize, len: usize, mut observe: impl FnMut(usize, &mut Arena, Range<usize>)) {
    for (index, slot) in slots().filter(|(_, slot)| slot.touches(at, len)) {
        let mut arena = slot.lock();
        if let Some(span) = arena.offsets(at, len) {
            observe(index, &mut arena, span);
        }
    }
}

pub(crate) fn allocated(at: usize, bytes: usize) {
    range(at, bytes, |_, arena, span| {
        arena.allocate(span, crate::host::submissions().1)
    });
}

pub(crate) fn released(at: usize, bytes: usize) {
    range(at, bytes, |_, arena, span| {
        arena.release(span, crate::host::submissions().1)
    });
}

pub(crate) fn record(reads: &mut Option<Box<ReadSet>>, at: usize, len: usize) {
    range(at, len, |index, arena, span| {
        let list = reads.get_or_insert_with(Default::default);
        arena.record(list.0[index].get_or_insert_with(Default::default), span);
    });
}

pub(crate) fn submitted(reads: &ReadSet, submission: u64) {
    for (index, slot) in slots() {
        if let Some(reads) = &reads.0[index] {
            slot.lock().submit(reads, submission);
        }
    }
}

pub(crate) fn declared_write(at: usize, len: usize, submission: u64) {
    range(at, len, |_, arena, span| {
        arena.declared_write(span, submission)
    });
}

pub(crate) fn announced(at: usize, len: usize) {
    range(at, len, |_, arena, span| {
        arena.announced(span.clone());
        read_snapshot(arena, span);
    });
}

/// The title closed a command list that owns this CPU-written upload.
pub(crate) fn closed(at: usize, len: usize) {
    if !tracks(at, len) {
        return;
    }
    let started = std::time::Instant::now();
    // Start the seal's observation before reading the snapshot. A write
    // concurrent with this read must receive a newer journal version.
    // Never hold the feed lock while asking the shared watch.
    let epoch = if live() {
        crate::watch::fresh_writes(at, at + len).map_or(0, |(epoch, _)| epoch)
    } else {
        0
    };
    range(at, len, |_, arena, span| {
        let len = span.len();
        arena.invalidate_seal(&span);
        if read_snapshot(arena, span.clone()) {
            arena.stats.close_snapshot_bytes += len as u64;
            arena.seal(&span, epoch);
        }
        arena.stats.close_snapshots += 1;
        arena.stats.close_us += started.elapsed().as_micros() as u64;
    });
}

/// A write through a runtime entry point can bypass the kernel watch.
pub(crate) fn invalidate(at: usize, len: usize) {
    if live() && active() {
        range(at, len, |_, arena, span| arena.invalidate_seal(&span));
    }
}

/// The host submission lock serializes this scope, including work it
/// distributes to refresh workers.
pub(crate) struct Submission(u8);

pub(crate) fn begin_submission(mut reads: ReadSet) -> Submission {
    let mut busy = 0;
    for (index, slot) in slots() {
        if let Some(reads) = reads.0[index].take() {
            let mut arena = slot.lock();
            debug_assert!(arena.submission.is_none());
            arena.submission = Some(reads);
            busy |= 1 << index;
        }
    }
    Submission(busy)
}

impl Drop for Submission {
    fn drop(&mut self) {
        for (index, slot) in slots() {
            if self.0 & (1 << index) != 0 {
                slot.lock().submission = None;
            }
        }
    }
}

fn covering_slot(at: usize, len: usize) -> Option<&'static Slot> {
    let end = at.checked_add(len)?;
    slots().find_map(|(_, slot)| {
        (len != 0 && at >= slot.base && end <= slot.base + ARENA_BYTES).then_some(slot)
    })
}

/// Avoid an extra kernel query on a refresh that can only fall back.
pub(crate) fn may_stage(at: usize, len: usize) -> bool {
    let Some(slot) = covering_slot(at, len) else {
        return false;
    };
    let arena = slot.lock();
    let Some(reads) = arena.submission.as_ref() else {
        return false;
    };
    let span = at - slot.base..at - slot.base + len;
    Arena::blocks(&span).any(|i| {
        let block = arena.blocks[i];
        block.available_for(reads, i)
            && block.sealed_start < span.end
            && block.sealed_end > span.start
    })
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
    let Some(slot) = covering_slot(at, len) else {
        return false;
    };
    let mut arena = slot.lock();
    let span = at - slot.base..at - slot.base + len;
    if let Some(reads) = arena.submission.as_ref()
        && let Some(bytes) = arena.sealed_bytes(span, epoch, writes, reads)
    {
        copy(bytes);
        arena.stats.live_bytes += len as u64;
        arena.stats.live_ranges += 1;
        true
    } else {
        arena.stats.live_fallback_ranges += 1;
        false
    }
}

fn read_snapshot(arena: &mut Arena, span: Range<usize>) -> bool {
    let at = arena.at + span.start;
    arena.snapshot(span, |bytes| crate::host::read_into(at as *const u8, bytes))
}

pub(crate) fn staged(at: usize, bytes: &[u8]) {
    range(at, bytes.len(), |_, arena, span| {
        let offset = arena.at + span.start - at;
        let actual = &bytes[offset..offset + span.len()];
        arena.staged(span, actual);
    });
}

pub(crate) fn refresh_cost(at: usize, len: usize, us: u64) {
    range(at, len, |_, arena, span| {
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
    let stats: Vec<_> = slots().map(|(_, slot)| slot.lock().stats).collect();
    let first_mismatch = stats
        .iter()
        .enumerate()
        .find_map(|(i, stats)| stats.first_mismatch_offset.map(|offset| (i + 1, offset)));
    macro_rules! total {
        ($name:ident) => {
            stats.iter().map(|s| s.$name).sum::<u64>()
        };
    }
    tracing::info!(
        arenas = stats.len(),
        snapshot_capacity_bytes = stats.len() * ARENA_BYTES,
        allocations = total!(allocations),
        releases = total!(releases),
        lists_with_reads = total!(lists_with_reads),
        read_blocks = total!(read_blocks),
        unowned_read_blocks = total!(unowned_read_blocks),
        changed_read_blocks = total!(changed_read_blocks),
        released_before_completion = total!(released_before_completion),
        reused_before_completion = total!(reused_before_completion),
        declared_gpu_write_ranges = total!(write_ranges),
        declared_gpu_write_bytes = total!(write_bytes),
        known_write_bytes = total!(notified_bytes),
        close_snapshot_bytes = total!(close_snapshot_bytes),
        close_snapshots = total!(close_snapshots),
        close_us = total!(close_us),
        unreadable_snapshot_bytes = total!(unreadable_snapshot_bytes),
        baseline_staged_bytes = total!(staged_bytes),
        staged_bytes_with_known_write = total!(staged_bytes_with_notice),
        snapshot_matching_bytes = total!(matching_bytes),
        snapshot_mismatched_bytes = total!(mismatched_bytes),
        snapshot_first_mismatch_arena = ?first_mismatch.map(|(index, _)| index),
        snapshot_first_mismatch_offset = ?first_mismatch.map(|(_, offset)| offset),
        snapshot_unknown_bytes = total!(unknown_bytes),
        dropped_snapshot_history = total!(dropped_snapshot_history),
        dropped_notice_history = total!(dropped_notice_history),
        live_staged_bytes = total!(live_bytes),
        live_staged_ranges = total!(live_ranges),
        live_fallback_ranges = total!(live_fallback_ranges),
        refreshes = total!(refreshes),
        refresh_us = total!(refresh_us),
        completed_submission = crate::host::submissions().1,
        "upload feed check"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
    };
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};

    #[test]
    fn warp_live_upload_feed_preserves_submission_bytes() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else {
            assert!(
                !crate::switch::on("VICTORY_REQUIRE_WARP"),
                "Windows CI requires a D3D12 WARP adapter"
            );
            return;
        };
        let mut rig = crate::inplace::Rig::new(&device).unwrap();
        let gpu = rig
            .committed(D3D12_HEAP_TYPE_DEFAULT, 64, D3D12_RESOURCE_STATE_COMMON)
            .unwrap();
        let base = crate::upload::reserve(ARENA_BYTES).unwrap();
        let span = 0..64;
        let mut arena = Arena::new(base);
        arena.allocate(0..BLOCK_BYTES, 0);
        let mut reads = Reads::default();
        arena.record(&mut reads, span.clone());

        // SAFETY: 64 bytes in this test's private committed reservation.
        unsafe { (base as *mut u8).write_bytes(0x21, span.len()) };
        let (seal, _) = crate::watch::fresh_writes(base, base + span.len()).unwrap();
        assert!(read_snapshot(&mut arena, span.clone()));
        arena.seal(&span, seal);
        let (epoch, writes) = crate::watch::fresh_writes(base, base + span.len()).unwrap();
        let snapshot = arena
            .sealed_bytes(span.clone(), epoch, &writes, &reads)
            .expect("sealed source");
        rig.store(&gpu, 0, snapshot).unwrap();
        assert_eq!(
            rig.fetch(&gpu, 0, span.len()).unwrap(),
            vec![0x21; span.len()]
        );

        // A late CPU update takes the ordinary input. The queue must read the
        // new data, while neighboring bytes retain their earlier contents.
        // SAFETY: bytes 0 through 7 in the same reservation are still live.
        unsafe { (base as *mut u8).write_bytes(0x40, 8) };
        let (epoch, writes) = crate::watch::fresh_writes(base, base + span.len()).unwrap();
        assert!(arena.sealed_bytes(0..8, epoch, &writes, &reads).is_none());
        let mut fallback = [0; 8];
        assert!(crate::host::read_into(base as *const u8, &mut fallback));
        rig.store(&gpu, 0, &fallback).unwrap();
        let mut expected = vec![0x21; span.len()];
        expected[..8].fill(0x40);
        assert_eq!(rig.fetch(&gpu, 0, span.len()).unwrap(), expected);

        // SAFETY: the queue completed both copies and the reservation is ours.
        assert_ne!(unsafe { VirtualFree(base as _, 0, MEM_RELEASE) }, 0);
    }
}
