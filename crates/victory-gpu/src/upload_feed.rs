//! Tracks a bounded set of command-list upload arenas and their close-time snapshots.

use std::ops::Range;

pub(crate) const BLOCK_BYTES: usize = 64 << 10;
pub(crate) const ARENA_BYTES: usize = 4 << 20;
const BLOCKS: usize = ARENA_BYTES / BLOCK_BYTES;
const MAX_ARENAS: usize = 4;
const MAX_NOTICES: usize = 256;

/// One generation per block that a list asked its host copy to refresh.
pub(crate) struct Reads {
    seen: u64,
    changed: u64,
    generations: [u64; BLOCKS],
}

impl Default for Reads {
    fn default() -> Self {
        Self {
            seen: 0,
            changed: 0,
            generations: [0; BLOCKS],
        }
    }
}

impl Reads {
    #[cfg(any(windows, test))]
    pub(crate) fn include(&mut self, other: &Self) {
        self.changed |= other.changed;
        let mut seen = other.seen;
        while seen != 0 {
            let i = seen.trailing_zeros() as usize;
            let bit = 1 << i;
            seen &= !bit;
            if self.seen & bit == 0 {
                self.seen |= bit;
                self.generations[i] = other.generations[i];
            } else if self.generations[i] != other.generations[i] {
                self.changed |= bit;
            }
        }
    }

    #[cfg(any(windows, test))]
    fn names(&self, i: usize, generation: u64) -> bool {
        let bit = 1 << i;
        self.seen & bit != 0 && self.changed & bit == 0 && self.generations[i] == generation
    }
}

/// A slot identifies an arena for the process lifetime. Independent arenas
/// can have equal generation counters and must never share a read stamp.
#[derive(Default)]
pub(crate) struct ReadSet([Option<Box<Reads>>; MAX_ARENAS]);

impl ReadSet {
    pub(crate) fn include(&mut self, other: &Self) {
        for (destination, source) in self.0.iter_mut().zip(&other.0) {
            if let Some(source) = source {
                destination
                    .get_or_insert_with(Default::default)
                    .include(source);
            }
        }
    }
}

fn arena_limit(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, MAX_ARENAS)
}

#[derive(Clone, Copy, Default)]
struct Block {
    generation: u64,
    last_use: u64,
    sealed_at: u64,
    sealed_start: usize,
    sealed_end: usize,
    reusable: bool,
}

impl Block {
    #[cfg(any(windows, test))]
    fn available_for(self, reads: &Reads, index: usize) -> bool {
        self.reusable
            && self.generation != 0
            && self.sealed_at != 0
            && reads.names(index, self.generation)
    }
}

#[derive(Clone, Copy, Default)]
struct Stats {
    allocations: u64,
    releases: u64,
    lists_with_reads: u64,
    read_blocks: u64,
    unowned_read_blocks: u64,
    changed_read_blocks: u64,
    released_before_completion: u64,
    reused_before_completion: u64,
    write_ranges: u64,
    write_bytes: u64,
    notified_bytes: u64,
    #[cfg(windows)]
    close_snapshot_bytes: u64,
    #[cfg(windows)]
    close_snapshots: u64,
    #[cfg(windows)]
    close_us: u64,
    unreadable_snapshot_bytes: u64,
    staged_bytes: u64,
    staged_bytes_with_notice: u64,
    matching_bytes: u64,
    mismatched_bytes: u64,
    first_mismatch_offset: Option<usize>,
    unknown_bytes: u64,
    dropped_snapshot_history: u64,
    dropped_notice_history: u64,
    refreshes: u64,
    refresh_us: u64,
    #[cfg(windows)]
    live_bytes: u64,
    #[cfg(windows)]
    live_ranges: u64,
    #[cfg(windows)]
    live_fallback_ranges: u64,
}

#[derive(Default)]
struct Notices(Vec<Range<usize>>);

impl Notices {
    fn overlaps(&self, span: &Range<usize>) -> &[Range<usize>] {
        let first = self.0.partition_point(|old| old.end <= span.start);
        let end = first + self.0[first..].partition_point(|old| old.start < span.end);
        &self.0[first..end]
    }

    fn insert(&mut self, mut span: Range<usize>) -> bool {
        let first = self.0.partition_point(|old| old.end < span.start);
        let end = first + self.0[first..].partition_point(|old| old.start <= span.end);
        if first != end {
            span.start = span.start.min(self.0[first].start);
            span.end = span.end.max(self.0[end - 1].end);
        }
        self.0.splice(first..end, [span]);
        self.bound()
    }

    /// Attribute overlap to one staging copy, retaining any still-unused
    /// part of the notice. Never count it again on a later copy of the bytes.
    fn take(&mut self, span: Range<usize>) -> (usize, bool) {
        let first = self.0.partition_point(|old| old.end <= span.start);
        let end = first + self.0[first..].partition_point(|old| old.start < span.end);
        if first == end {
            return (0, false);
        }
        let overlap = self.0[first..end]
            .iter()
            .map(|old| old.end.min(span.end) - old.start.max(span.start))
            .sum();
        let left = self.0[first].start..span.start;
        let right = span.end..self.0[end - 1].end;
        self.0.splice(
            first..end,
            [left, right].into_iter().filter(|part| !part.is_empty()),
        );
        (overlap, self.bound())
    }

    fn bound(&mut self) -> bool {
        if self.0.len() <= MAX_NOTICES {
            return false;
        }
        // Lost history can only lower the amount credited to notices.
        self.0.clear();
        true
    }
}

struct Arena {
    at: usize,
    generation: u64,
    blocks: [Block; BLOCKS],
    stats: Stats,
    notices: Notices,
    snapshot: Box<[u8]>,
    known: Notices,
    #[cfg(windows)]
    submission: Option<Box<Reads>>,
}

impl Arena {
    fn new(at: usize) -> Self {
        Self {
            at,
            generation: 0,
            blocks: [Block::default(); BLOCKS],
            stats: Stats::default(),
            notices: Notices::default(),
            snapshot: vec![0; ARENA_BYTES].into_boxed_slice(),
            known: Notices::default(),
            #[cfg(windows)]
            submission: None,
        }
    }

    fn offsets(&self, at: usize, len: usize) -> Option<Range<usize>> {
        let from = at.max(self.at);
        let to = at.saturating_add(len).min(self.at + ARENA_BYTES);
        (from < to).then(|| from - self.at..to - self.at)
    }

    fn blocks(span: &Range<usize>) -> Range<usize> {
        span.start / BLOCK_BYTES..span.end.div_ceil(BLOCK_BYTES)
    }

    fn allocate(&mut self, span: Range<usize>, completed: u64) {
        self.stats.allocations += 1;
        self.generation += 1;
        for block in &mut self.blocks[Self::blocks(&span)] {
            block.reusable = block.last_use <= completed;
            self.stats.reused_before_completion += u64::from(!block.reusable);
            block.generation = self.generation;
            block.sealed_at = 0;
        }
        self.forget_notices(span);
    }

    fn release(&mut self, span: Range<usize>, completed: u64) {
        self.stats.releases += 1;
        for block in &mut self.blocks[Self::blocks(&span)] {
            self.stats.released_before_completion += u64::from(block.last_use > completed);
            block.generation = 0;
            block.sealed_at = 0;
        }
        self.forget_notices(span);
    }

    fn forget_notices(&mut self, span: Range<usize>) {
        let (_, dropped) = self.notices.take(span.clone());
        self.stats.dropped_notice_history += u64::from(dropped);
        let (_, dropped) = self.known.take(span);
        self.stats.dropped_snapshot_history += u64::from(dropped);
    }

    fn record(&self, reads: &mut Reads, span: Range<usize>) {
        for i in Self::blocks(&span) {
            let bit = 1 << i;
            let generation = self.blocks[i].generation;
            if reads.seen & bit == 0 {
                reads.seen |= bit;
                reads.generations[i] = generation;
            } else if generation != reads.generations[i] {
                reads.changed |= bit;
            }
        }
    }

    fn submit(&mut self, reads: &Reads, submission: u64) {
        self.stats.lists_with_reads += 1;
        let mut seen = reads.seen;
        while seen != 0 {
            let i = seen.trailing_zeros() as usize;
            let bit = 1 << i;
            seen &= !bit;
            let block = &mut self.blocks[i];
            self.stats.read_blocks += 1;
            self.stats.unowned_read_blocks +=
                u64::from(reads.generations[i] == 0 || block.generation == 0);
            self.stats.changed_read_blocks +=
                u64::from(reads.changed & bit != 0 || reads.generations[i] != block.generation);
            block.last_use = block.last_use.max(submission);
        }
    }

    fn declared_write(&mut self, span: Range<usize>, submission: u64) {
        self.stats.write_ranges += 1;
        self.stats.write_bytes += span.len() as u64;
        for block in &mut self.blocks[Self::blocks(&span)] {
            block.last_use = block.last_use.max(submission);
            block.sealed_at = 0;
        }
        let (_, dropped) = self.known.take(span);
        self.stats.dropped_snapshot_history += u64::from(dropped);
    }

    fn refresh_cost(&mut self, us: u64) {
        self.stats.refreshes += 1;
        self.stats.refresh_us += us;
    }

    fn announced(&mut self, span: Range<usize>) {
        self.invalidate_seal(&span);
        self.stats.notified_bytes += span.len() as u64;
        self.stats.dropped_notice_history += u64::from(self.notices.insert(span));
    }

    fn snapshot(&mut self, span: Range<usize>, read: impl FnOnce(&mut [u8]) -> bool) -> bool {
        if read(&mut self.snapshot[span.clone()]) {
            self.stats.dropped_snapshot_history += u64::from(self.known.insert(span));
            true
        } else {
            // A failed read may have written only part of the destination.
            self.stats.unreadable_snapshot_bytes += span.len() as u64;
            let (_, dropped) = self.known.take(span);
            self.stats.dropped_snapshot_history += u64::from(dropped);
            false
        }
    }

    fn invalidate_seal(&mut self, span: &Range<usize>) {
        for block in &mut self.blocks[Self::blocks(span)] {
            block.sealed_at = 0;
        }
    }

    #[cfg(any(windows, test))]
    fn seal(&mut self, span: &Range<usize>, epoch: u64) {
        for i in Self::blocks(span) {
            let block = &mut self.blocks[i];
            block.sealed_at = epoch;
            block.sealed_start = span.start.max(i * BLOCK_BYTES);
            block.sealed_end = span.end.min((i + 1) * BLOCK_BYTES);
        }
    }

    #[cfg(any(windows, test))]
    fn sealed_bytes(
        &self,
        span: Range<usize>,
        epoch: u64,
        writes: &[(usize, u64)],
        reads: &Reads,
    ) -> Option<&[u8]> {
        let base_page = self.at / BLOCK_BYTES;
        if !self
            .known
            .overlaps(&span)
            .iter()
            .any(|part| part.start <= span.start && part.end >= span.end)
        {
            return None;
        }
        for i in Self::blocks(&span) {
            let block = &self.blocks[i];
            let page = base_page + i;
            let newest = writes
                .get(writes.partition_point(|&(p, _)| p < page))
                .filter(|&&(p, _)| p == page)
                .map_or(0, |&(_, version)| version);
            if !block.available_for(reads, i)
                || block.sealed_at > epoch
                || newest > block.sealed_at
                || block.sealed_start > span.start.max(i * BLOCK_BYTES)
                || block.sealed_end < span.end.min((i + 1) * BLOCK_BYTES)
            {
                return None;
            }
        }
        self.snapshot.get(span)
    }

    fn staged(&mut self, span: Range<usize>, actual: &[u8]) {
        self.stats.staged_bytes += span.len() as u64;
        let (covered, dropped) = self.notices.take(span.clone());
        self.stats.staged_bytes_with_notice += covered as u64;
        self.stats.dropped_notice_history += u64::from(dropped);

        let (mut compared, mut mismatched) = (0, 0);
        for range in self.known.overlaps(&span) {
            let start = range.start.max(span.start);
            let end = range.end.min(span.end);
            let expected = &self.snapshot[start..end];
            let actual = &actual[start - span.start..end - span.start];
            compared += expected.len();
            if expected != actual {
                for (offset, (expected, actual)) in expected.iter().zip(actual).enumerate() {
                    if expected != actual {
                        mismatched += 1;
                        self.stats
                            .first_mismatch_offset
                            .get_or_insert(start + offset);
                    }
                }
            }
        }
        self.stats.matching_bytes += (compared - mismatched) as u64;
        self.stats.mismatched_bytes += mismatched as u64;
        self.stats.unknown_bytes += (span.len() - compared) as u64;
    }
}

#[cfg(windows)]
mod runtime;
#[cfg(windows)]
pub(crate) use runtime::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_arena_limit_is_bounded_and_defaults_to_one() {
        assert_eq!(arena_limit(None), 1);
        assert_eq!(arena_limit(Some("bad")), 1);
        assert_eq!(arena_limit(Some("0")), 1);
        assert_eq!(arena_limit(Some(" 2 ")), 2);
        assert_eq!(arena_limit(Some("999")), MAX_ARENAS);
    }

    #[test]
    fn two_arena_replay_preserves_bytes_across_held_lists_and_allocation_reuse() {
        let mut a = Arena::new(ARENA_BYTES);
        let mut b = Arena::new(2 * ARENA_BYTES);
        let bytes = 8..16;
        let full = 0..BLOCK_BYTES;
        a.allocate(full.clone(), 0);
        b.allocate(full.clone(), 0);

        let mut first_list = ReadSet::default();
        a.record(
            first_list.0[0].get_or_insert_with(Default::default),
            bytes.clone(),
        );
        let mut second_list = ReadSet::default();
        b.record(
            second_list.0[1].get_or_insert_with(Default::default),
            bytes.clone(),
        );
        assert!(first_list.0[1].is_none());
        first_list.include(&second_list);

        a.snapshot(bytes.clone(), |out| {
            out.fill(17);
            true
        });
        a.seal(&bytes, 10);
        b.snapshot(bytes.clone(), |out| {
            out.fill(29);
            true
        });
        b.seal(&bytes, 11);
        let stage = |arena: &Arena, reads: &Reads, writes: &[(usize, u64)], baseline: &[u8]| {
            let sealed = arena.sealed_bytes(bytes.clone(), 20, writes, reads);
            if let Some(sealed) = sealed {
                assert_eq!(sealed, baseline);
            }
            sealed.is_some()
        };
        assert!(stage(
            &a,
            first_list.0[0].as_deref().unwrap(),
            &[],
            &[17; 8]
        ));
        assert!(stage(
            &b,
            first_list.0[1].as_deref().unwrap(),
            &[],
            &[29; 8]
        ));
        assert!(!stage(
            &b,
            first_list.0[1].as_deref().unwrap(),
            &[(b.at / BLOCK_BYTES, 12)],
            &[30; 8]
        ));

        a.submit(first_list.0[0].as_deref().unwrap(), 4);
        a.release(full.clone(), 3);
        a.allocate(full, 3);
        a.snapshot(bytes.clone(), |out| {
            out.fill(40);
            true
        });
        a.seal(&bytes, 15);
        let mut new_list = ReadSet::default();
        a.record(
            new_list.0[0].get_or_insert_with(Default::default),
            bytes.clone(),
        );
        new_list.include(&second_list);
        assert!(!stage(&a, new_list.0[0].as_deref().unwrap(), &[], &[40; 8]));
        assert!(stage(&b, new_list.0[1].as_deref().unwrap(), &[], &[29; 8]));
    }

    #[test]
    fn recorded_uses_keep_their_block_generations_and_latest_completion() {
        let mut arena = Arena::new(ARENA_BYTES);
        let block = BLOCK_BYTES..2 * BLOCK_BYTES;
        arena.allocate(block.clone(), 0);
        let mut old = Reads::default();
        arena.record(&mut old, block.start + 12..block.start + 30);
        arena.submit(&old, 8);
        arena.release(block.clone(), 7);
        arena.allocate(block.clone(), 7);
        arena.submit(&old, 9);
        let mut new = Reads::default();
        arena.record(&mut new, block.clone());
        arena.submit(&new, 10);
        arena.release(block, 10);
        assert_eq!(arena.stats.read_blocks, 3);
        assert_eq!(arena.stats.unowned_read_blocks, 0);
        assert_eq!(arena.stats.changed_read_blocks, 1);
        assert_eq!(arena.stats.released_before_completion, 1);
        assert_eq!(arena.stats.reused_before_completion, 1);
    }

    #[test]
    fn live_feed_requires_full_coverage_and_a_current_seal() {
        let mut arena = Arena::new(ARENA_BYTES);
        let block = 0..BLOCK_BYTES;
        arena.allocate(block, 0);
        let mut reads = Reads::default();
        arena.record(&mut reads, 8..24);
        assert!(arena.snapshot(8..24, |data| {
            data.fill(0x42);
            true
        }));
        let page = ARENA_BYTES / BLOCK_BYTES;
        assert!(arena.sealed_bytes(8..24, 11, &[], &reads).is_none());
        arena.seal(&(8..24), 10);
        assert_eq!(
            arena.sealed_bytes(9..20, 11, &[(page, 9)], &reads),
            Some(&[0x42; 11][..])
        );
        assert!(arena.sealed_bytes(0..24, 11, &[], &reads).is_none());
        assert!(arena.sealed_bytes(8..24, 9, &[], &reads).is_none());
        assert!(
            arena
                .sealed_bytes(8..24, 12, &[(page, 11)], &reads)
                .is_none()
        );
        arena.announced(9..10);
        assert!(arena.sealed_bytes(8..24, 12, &[], &reads).is_none());
    }

    #[test]
    fn an_older_snapshot_outside_the_latest_close_is_never_staged() {
        let mut arena = Arena::new(ARENA_BYTES);
        arena.allocate(0..2 * BLOCK_BYTES, 0);
        let old = BLOCK_BYTES - 16..BLOCK_BYTES + 16;
        let closed = BLOCK_BYTES - 8..BLOCK_BYTES + 8;
        let mut reads = Reads::default();
        arena.record(&mut reads, old.clone());
        assert!(arena.snapshot(old.clone(), |data| {
            data.fill(0x11);
            true
        }));
        assert!(arena.snapshot(closed.clone(), |data| {
            data.fill(0x42);
            true
        }));
        arena.seal(&closed, 10);
        assert_eq!(
            arena.sealed_bytes(closed, 11, &[], &reads),
            Some(&[0x42; 16][..])
        );
        assert!(arena.sealed_bytes(old, 11, &[], &reads).is_none());
    }

    #[test]
    fn live_feed_falls_back_on_gpu_writes_and_reuse_before_retirement() {
        let mut arena = Arena::new(ARENA_BYTES);
        let block = 0..BLOCK_BYTES;
        let data = 0..16;
        let mut reads = Reads::default();
        arena.allocate(block.clone(), 0);
        arena.record(&mut reads, data.clone());
        arena.snapshot(data.clone(), |_| true);
        arena.seal(&data, 1);
        assert!(arena.sealed_bytes(data.clone(), 2, &[], &reads).is_some());
        arena.declared_write(0..4, 8);
        assert!(arena.sealed_bytes(data.clone(), 2, &[], &reads).is_none());
        arena.release(block.clone(), 7);
        arena.allocate(block.clone(), 7);
        arena.snapshot(data.clone(), |_| true);
        arena.seal(&data, 3);
        assert!(arena.sealed_bytes(data.clone(), 4, &[], &reads).is_none());
        reads = Reads::default();
        arena.record(&mut reads, data.clone());
        assert!(arena.sealed_bytes(data.clone(), 4, &[], &reads).is_none());
        arena.release(block.clone(), 8);
        arena.allocate(block, 8);
        reads = Reads::default();
        arena.record(&mut reads, data.clone());
        arena.snapshot(data.clone(), |_| true);
        arena.seal(&data, 5);
        assert!(arena.sealed_bytes(data, 6, &[], &reads).is_some());
    }

    #[test]
    fn joined_submissions_reject_an_arena_block_with_two_recorded_generations() {
        let mut arena = Arena::new(ARENA_BYTES);
        let first = 0..BLOCK_BYTES;
        let second = BLOCK_BYTES..2 * BLOCK_BYTES;
        arena.allocate(first.clone(), 0);
        arena.allocate(second.clone(), 0);
        let mut early = Reads::default();
        arena.record(&mut early, 0..16);
        arena.record(&mut early, BLOCK_BYTES..BLOCK_BYTES + 16);
        arena.release(first.clone(), 0);
        arena.allocate(first, 0);
        let mut late = Reads::default();
        arena.record(&mut late, 0..16);
        arena.record(&mut late, BLOCK_BYTES..BLOCK_BYTES + 16);

        arena.snapshot(0..16, |_| true);
        arena.seal(&(0..16), 1);
        arena.snapshot(BLOCK_BYTES..BLOCK_BYTES + 16, |_| true);
        arena.seal(&(BLOCK_BYTES..BLOCK_BYTES + 16), 1);
        assert!(arena.sealed_bytes(0..16, 2, &[], &late).is_some());
        early.include(&late);
        assert!(arena.sealed_bytes(0..16, 2, &[], &early).is_none());
        assert!(
            arena
                .sealed_bytes(BLOCK_BYTES..BLOCK_BYTES + 16, 2, &[], &early)
                .is_some()
        );
    }

    #[test]
    fn notices_credit_exact_bytes_once_and_are_forgotten_on_reuse() {
        let mut arena = Arena::new(ARENA_BYTES);
        let block = 0..BLOCK_BYTES;
        arena.allocate(block.clone(), 0);
        arena.announced(5..20);
        arena.announced(18..24);
        arena.staged(10..22, &[0; 12]);
        arena.staged(8..30, &[0; 22]);
        arena.release(block.clone(), 0);
        arena.allocate(block, 0);
        arena.staged(0..30, &[0; 30]);
        assert_eq!(arena.stats.notified_bytes, 21);
        assert_eq!(arena.stats.staged_bytes, 64);
        assert_eq!(arena.stats.staged_bytes_with_notice, 16);
        assert_eq!(arena.offsets(ARENA_BYTES - 2, 10), Some(0..8));
        assert_eq!(arena.offsets(0, ARENA_BYTES), None);
    }

    #[test]
    fn gpu_write_intent_holds_blocks_and_notice_overflow_drops_coverage() {
        let mut arena = Arena::new(ARENA_BYTES);
        let blocks = 0..2 * BLOCK_BYTES;
        arena.allocate(blocks.clone(), 0);
        arena.declared_write(BLOCK_BYTES - 4..BLOCK_BYTES + 4, 12);
        arena.release(blocks, 11);
        assert_eq!(arena.stats.write_bytes, 8);
        assert_eq!(arena.stats.write_ranges, 1);
        assert_eq!(arena.stats.released_before_completion, 2);

        arena.refresh_cost(8);
        assert_eq!((arena.stats.refreshes, arena.stats.refresh_us), (1, 8));
        for i in 0..=MAX_NOTICES {
            arena.announced(2 * i..2 * i + 1);
        }
        arena.staged(0..2 * MAX_NOTICES + 1, &[0; 2 * MAX_NOTICES + 1]);
        assert_eq!(arena.stats.dropped_notice_history, 1);
        assert_eq!(arena.stats.staged_bytes_with_notice, 0);
    }

    #[test]
    fn snapshots_follow_the_latest_bytes_and_are_invalidated_on_reuse() {
        let mut arena = Arena::new(ARENA_BYTES);
        let block = 0..BLOCK_BYTES;
        arena.allocate(block.clone(), 0);
        arena.snapshot(2..5, |bytes| {
            bytes.copy_from_slice(&[1, 2, 3]);
            true
        });
        arena.snapshot(4..6, |bytes| {
            bytes.copy_from_slice(&[7, 8]);
            true
        });
        arena.staged(1..7, &[0, 1, 2, 7, 9, 0]);
        assert_eq!(arena.stats.first_mismatch_offset, Some(5));
        assert_eq!(
            (
                arena.stats.matching_bytes,
                arena.stats.mismatched_bytes,
                arena.stats.unknown_bytes
            ),
            (3, 1, 2)
        );
        arena.release(block.clone(), 0);
        arena.allocate(block, 0);
        arena.staged(2..6, &[1, 2, 7, 8]);
        assert_eq!(
            (
                arena.stats.matching_bytes,
                arena.stats.mismatched_bytes,
                arena.stats.unknown_bytes
            ),
            (3, 1, 6)
        );
    }

    #[test]
    fn gpu_writes_and_incomplete_snapshots_remove_only_affected_bytes() {
        let mut arena = Arena::new(ARENA_BYTES);
        arena.snapshot(0..6, |bytes| {
            bytes.fill(7);
            true
        });
        arena.declared_write(1..3, 1);
        assert!(!arena.snapshot(3..5, |bytes| {
            bytes[0] = 7;
            false
        }));
        arena.staged(0..6, &[7; 6]);
        assert_eq!(
            (
                arena.stats.matching_bytes,
                arena.stats.mismatched_bytes,
                arena.stats.unknown_bytes
            ),
            (2, 0, 4)
        );
        assert_eq!(arena.stats.unreadable_snapshot_bytes, 2);
    }
}
