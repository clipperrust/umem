//! Final ranges of title memory (ported from Larp): bytes the title said,
//! through one of its own calls, it will not write until a later call of its
//! own says otherwise. Host copies take them once per generation and then
//! neither ask the write watch or the guards about them nor copy them again.
//!
//! - [`Class::Streamed`] (`crate::streamed`): a streamed resource's physical
//!   chunks, from their placement to their release.
//!
//! A final range has a generation no other range has had. A new event over a
//! final range replaces it; the class's own ends end it. A host copy
//! (`crate::shadow::Shadow`) takes a final range's bytes from title memory
//! once per generation ([`refresh`]). Outside final ranges, and for a range
//! that stopped being final, everything is as before.
//!
//! **The layer's own writes.** The title's statements are about its CPU. The
//! layer writes title memory too (a storage read, a title copy carried out
//! in title memory, what shaders wrote put back after a submission): a final
//! range such a write touches stops being final before the write
//! ([`written`], from `crate::watch`), and the watch covers it as before.
//!
//! `VICTORY_FINALS=0` turns it off: nothing is made final.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};

/// The classes of final ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Class {
    /// A streamed resource's physical chunk (`crate::streamed`).
    Streamed = 0,
}

/// A final range: title addresses `[start, end)` (for a streamed chunk the
/// address the GPU is given).
pub(crate) struct Final {
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// No other range has had it.
    pub(crate) generation: u64,
    pub(crate) class: Class,
    #[cfg(any(windows, test))]
    staged: Mutex<Option<Staged>>,
}

#[cfg(any(windows, test))]
const STAGE_LIMIT: usize = 16 << 20;
#[cfg(any(windows, test))]
static STAGED_BYTES: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(windows, test))]
struct Staged(Vec<u8>);

#[cfg(any(windows, test))]
impl Drop for Staged {
    fn drop(&mut self) {
        STAGED_BYTES.fetch_sub(self.0.len(), Relaxed);
    }
}

/// Final ranges by start; they never overlap.
static FINALS: RwLock<BTreeMap<usize, Arc<Final>>> = RwLock::new(BTreeMap::new());
/// The lowest start and highest end any final range had (never narrowed):
/// most ranges asked about lie outside, and are answered without a lock.
static SPAN: [AtomicUsize; 2] = [AtomicUsize::new(usize::MAX), AtomicUsize::new(0)];
static GENERATION: AtomicU64 = AtomicU64::new(1);
/// Bytes made final, bytes taken once, bytes passed over (not asked about
/// nor copied), ranges ended by a write of ours; for the frame line.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Whether final ranges are made (`VICTORY_FINALS`, on unless `0`).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_FINALS").map_or(true, |v| v.trim() != "0");
        tracing::info!(on, "final ranges: streamed chunks copied once per placement (VICTORY_FINALS)");
        on
    })
}

fn finals() -> std::sync::RwLockReadGuard<'static, BTreeMap<usize, Arc<Final>>> {
    FINALS.read().unwrap_or_else(|e| e.into_inner())
}

fn finals_mut() -> std::sync::RwLockWriteGuard<'static, BTreeMap<usize, Arc<Final>>> {
    FINALS.write().unwrap_or_else(|e| e.into_inner())
}

/// Whether `[from, to)` may share a byte with a final range. No lock.
#[inline]
pub(crate) fn touches(from: usize, to: usize) -> bool {
    from < to && from < SPAN[1].load(Relaxed) && to > SPAN[0].load(Relaxed)
}

/// The final ranges sharing a byte with `[from, to)`, in address order.
fn overlapping(map: &BTreeMap<usize, Arc<Final>>, from: usize, to: usize) -> Vec<Arc<Final>> {
    // Ranges do not overlap, so their ends rise with their starts.
    let mut v: Vec<Arc<Final>> =
        map.range(..to).rev().take_while(|(_, f)| f.end > from).map(|(_, f)| f.clone()).collect();
    v.reverse();
    v
}

/// True when the pager has published the entire requested span. Gaps,
/// including padding beyond the allocation, cannot be presumed immutable.
#[cfg(any(windows, test))]
pub(crate) fn covers(from: usize, to: usize) -> bool {
    with_coverage(from, to, |_| ()).is_some()
}

/// The newest generation in a fully covered span. Generations are assigned
/// in publication order, so replacing any part changes the stamp.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Coverage(u64);

/// Run a short source read while release and replacement are excluded.
#[cfg(any(windows, test))]
pub(crate) fn with_coverage<T>(from: usize, to: usize, read: impl FnOnce(Coverage) -> T) -> Option<T> {
    if !touches(from, to) {
        return None;
    }
    let ranges = finals();
    let (&first, _) = ranges.range(..=from).next_back()?;
    let mut next = from;
    let mut newest = 0;
    for (_, range) in ranges.range(first..to) {
        if range.start > next || range.end <= next {
            return None;
        }
        newest = newest.max(range.generation);
        next = range.end;
        if next >= to {
            return Some(read(Coverage(newest)));
        }
    }
    None
}

fn end_in(map: &mut BTreeMap<usize, Arc<Final>>, from: usize, to: usize) -> usize {
    let gone = overlapping(map, from, to);
    for f in &gone {
        map.remove(&f.start);
    }
    gone.len()
}

/// Ends the final ranges sharing a byte with `[from, to)`; the write lock
/// only if there are any.
pub(crate) fn end(from: usize, to: usize) -> usize {
    if !touches(from, to) || overlapping(&finals(), from, to).is_empty() {
        return 0;
    }
    end_in(&mut finals_mut(), from, to)
}

/// `[start, end)` is final from now on, of `class`, with a new generation,
/// in place of any final range it overlaps.
pub(crate) fn make(class: Class, start: usize, end: usize) {
    if start >= end || !on() {
        return;
    }
    let mut map = finals_mut();
    let generation = GENERATION.fetch_add(1, Relaxed);
    end_in(&mut map, start, end);
    map.insert(start, Arc::new(Final {
        start, end, generation, class,
        #[cfg(any(windows, test))]
        staged: Mutex::new(None),
    }));
    SPAN[0].fetch_min(start, Relaxed);
    SPAN[1].fetch_max(end, Relaxed);
    COUNTS[0].fetch_add((end - start) as u64, Relaxed);
}

/// Take a small snapshot on the placement thread. A release or overlapping
/// placement during capture prevents the snapshot from being published.
#[cfg(any(windows, test))]
pub(crate) fn stage_geometry(from: usize, to: usize, read: impl FnOnce(&mut [u8]) -> bool) {
    let Some(range) = finals().get(&from).filter(|f| f.end == to).cloned() else { return; };
    let len = to - from;
    if STAGED_BYTES.fetch_update(Relaxed, Relaxed, |used| {
        used.checked_add(len).filter(|&total| total <= STAGE_LIMIT)
    }).is_err() {
        return;
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len).is_err() {
        STAGED_BYTES.fetch_sub(len, Relaxed);
        return;
    }
    bytes.resize(len, 0);
    let mut staged = Staged(bytes);
    if !read(&mut staged.0) {
        return;
    }
    let current = finals();
    if current.get(&from).is_some_and(|live| Arc::ptr_eq(live, &range)) {
        *range.staged.lock().unwrap_or_else(|e| e.into_inner()) = Some(staged);
    }
}

#[cfg(any(windows, test))]
fn use_staged(range: &Arc<Final>, from: usize, to: usize, mut copy: impl FnMut(usize, usize, Option<&[u8]>)) -> bool {
    let Some(staged) = range.staged.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return false;
    };
    let current = finals();
    if !current.get(&range.start).is_some_and(|live| Arc::ptr_eq(live, range)) {
        return false;
    }
    copy(from, to, Some(&staged.0[from - range.start..to - range.start]));
    true
}

/// A write of ours into title memory `[at, at + len)` is about to be made
/// (`crate::watch`): what is final there stops being so, and the watch sees
/// the write as everywhere else. Addresses in the streaming pager's window A
/// are found at their window-B address too.
pub(crate) fn written(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let to = at.saturating_add(len);
    let mut gone = end(at, to);
    if let Some(bound) = crate::streamed::alias(at) {
        gone += end(bound, bound.saturating_add(len));
    }
    if gone > 0 {
        COUNTS[3].fetch_add(gone as u64, Relaxed);
    }
}

/// What a host copy holds of final ranges: per range (by start), its
/// generation and the parts of it copied at that generation, in order and
/// apart.
#[derive(Default)]
pub(crate) struct Held(Mutex<BTreeMap<usize, (u64, Vec<(usize, usize)>)>>);

impl Held {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<usize, (u64, Vec<(usize, usize)>)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `[a, b)` of `f` is in the copy now, at `f`'s generation.
    fn mark(&self, f: &Final, a: usize, b: usize) {
        let mut held = self.lock();
        let entry = held.entry(f.start).or_insert_with(|| (f.generation, Vec::new()));
        if entry.0 != f.generation {
            // Another generation took the entry meanwhile: what was copied
            // here is not its bytes.
            return;
        }
        let parts = &mut entry.1;
        parts.push((a, b));
        parts.sort_unstable();
        let mut joined: Vec<(usize, usize)> = Vec::with_capacity(parts.len());
        for &(x, y) in parts.iter() {
            match joined.last_mut() {
                Some(last) if x <= last.1 => last.1 = last.1.max(y),
                _ => joined.push((x, y)),
            }
        }
        *parts = joined;
    }
}

/// A single published range already resident at its current generation.
#[cfg(any(windows, test))]
pub(crate) fn already_held(held: &Held, from: usize, to: usize) -> bool {
    if !touches(from, to) {
        return false;
    }
    let ranges = finals();
    let Some((_, range)) = ranges.range(..=from).next_back().filter(|(_, r)| to <= r.end) else {
        return false;
    };
    held.lock().get(&range.start).is_some_and(|(generation, parts)| {
        *generation == range.generation && parts.iter().any(|&(a, b)| a <= from && to <= b)
    })
}

/// `[a, b)` without `parts` (in order, apart).
fn missing(parts: &[(usize, usize)], a: usize, b: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = a;
    for &(x, y) in parts {
        if y <= at {
            continue;
        }
        if x >= b {
            break;
        }
        if x > at {
            out.push((at, x));
        }
        at = at.max(y);
        if at >= b {
            break;
        }
    }
    if at < b {
        out.push((at, b));
    }
    out
}

/// Brings `[from, to)` of a host copy up to date as far as final ranges go:
/// the parts of final ranges the copy does not hold at their current
/// generation are copied with `copy` (title memory into the copy) and noted
/// in `held`; the parts it holds are left alone, nothing asked. Returns the
/// parts outside final ranges, in order, for the caller to bring up to date
/// as before, and the bytes copied. `None` if no final range meets
/// `[from, to)`: nothing was done.
pub(crate) fn refresh(
    held: &Held,
    from: usize,
    to: usize,
    try_staged: bool,
    mut copy: impl FnMut(usize, usize, Option<&[u8]>),
) -> Option<(Vec<(usize, usize)>, usize)> {
    #[cfg(not(any(windows, test)))]
    let _ = try_staged;
    if !touches(from, to) {
        return None;
    }
    let finals = overlapping(&finals(), from, to);
    if finals.is_empty() {
        return None;
    }
    let mut plain = Vec::new();
    let mut upload: Vec<(usize, usize, &Arc<Final>)> = Vec::new();
    let mut passed = 0usize;
    {
        let mut h = held.lock();
        // Entries of ranges no longer final, inside what is asked: gone.
        h.retain(|&start, (generation, _)| {
            !(from <= start && start < to) || finals.iter().any(|f| f.start == start && f.generation == *generation)
        });
        let mut at = from;
        for f in &finals {
            let (a, b) = (f.start.max(from), f.end.min(to));
            if at < a {
                plain.push((at, a));
            }
            let entry = h.entry(f.start).or_insert_with(|| (f.generation, Vec::new()));
            if entry.0 != f.generation {
                *entry = (f.generation, Vec::new());
            }
            let wanted = missing(&entry.1, a, b);
            passed += (b - a) - wanted.iter().map(|r| r.1 - r.0).sum::<usize>();
            upload.extend(wanted.into_iter().map(|(x, y)| (x, y, f)));
            at = b;
        }
        if at < to {
            plain.push((at, to));
        }
    }
    let mut copied = 0;
    for &(a, b, f) in &upload {
        #[cfg(any(windows, test))]
        let staged = try_staged && use_staged(f, a, b, &mut copy);
        #[cfg(not(any(windows, test)))]
        let staged = false;
        if !staged {
            copy(a, b, None);
        }
        copied += b - a;
        held.mark(f, a, b);
    }
    COUNTS[1].fetch_add(copied as u64, Relaxed);
    COUNTS[2].fetch_add(passed as u64, Relaxed);
    Some((plain, copied))
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let per = |i: usize| COUNTS[i].swap(0, Relaxed) as f64 / frames.max(1e-9) / (1 << 20) as f64;
    let (made, taken, passed) = (per(0), per(1), per(2));
    let ended = COUNTS[3].swap(0, Relaxed) as f64 / frames.max(1e-9);
    let live = finals().values().filter(|f| f.class == Class::Streamed).count();
    tracing::info!(
        "final ranges per frame: {made:.2} MB made final, {taken:.2} MB taken once, {passed:.2} MB passed over \
         without asking or copying, {ended:.1} ended by writes of ours; {live} streamed chunks live"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_follows_publication_and_release() {
        let start = 0x7010_0000_0000;
        make(Class::Streamed, start, start + 64);
        make(Class::Streamed, start + 64, start + 128);
        assert!(covers(start + 3, start + 128));
        assert!(!covers(start - 1, start + 128));
        assert!(!covers(start, start + 129));
        let first = with_coverage(start, start + 128, |stamp| stamp).unwrap();
        assert_eq!(with_coverage(start, start + 128, |stamp| stamp == first), Some(true));
        make(Class::Streamed, start, start + 64);
        assert_eq!(with_coverage(start, start + 128, |stamp| stamp == first), Some(false));
        end(start + 64, start + 65);
        assert!(!covers(start, start + 128));
        assert!(covers(start, start + 64));
        end(start, start + 128);
    }

    #[test]
    fn missing_parts_are_the_gaps() {
        assert_eq!(missing(&[], 0, 10), vec![(0, 10)]);
        assert_eq!(missing(&[(2, 4), (6, 8)], 0, 10), vec![(0, 2), (4, 6), (8, 10)]);
        assert_eq!(missing(&[(0, 10)], 2, 8), Vec::<(usize, usize)>::new());
        assert_eq!(missing(&[(5, 20)], 0, 10), vec![(0, 5)]);
    }

    #[test]
    fn a_final_range_is_taken_once_per_generation() {
        // Far from anything else the tests make final.
        let (a, b) = (0x7000_0000_0000usize, 0x7000_0000_1000usize);
        make(Class::Streamed, a, b);
        let held = Held::default();
        let mut copies = Vec::new();
        let (plain, copied) = refresh(&held, a - 16, b + 16, false, |x, y, _| copies.push((x, y))).unwrap();
        assert_eq!(copied, b - a);
        assert_eq!(plain, vec![(a - 16, a), (b, b + 16)]);
        assert!(already_held(&held, a, b));
        // Held: nothing copied again.
        let (_, copied) = refresh(&held, a, b, false, |x, y, _| copies.push((x, y))).unwrap();
        assert_eq!(copied, 0);
        // A new generation over it: copied again.
        make(Class::Streamed, a, b);
        assert!(!already_held(&held, a, b));
        let (_, copied) = refresh(&held, a, b, false, |_, _, _| {}).unwrap();
        assert_eq!(copied, b - a);
        // A write of ours ends it: nothing final there any more.
        end(a, a + 1);
        assert!(refresh(&held, a, b, false, |_, _, _| {}).is_none());
    }

    #[test]
    fn staged_geometry_is_consumed_only_in_its_placement_generation() {
        let (a, b) = (0x7030_0000_0000, 0x7030_0000_0040);
        let held = Held::default();
        make(Class::Streamed, a, b);
        stage_geometry(a, b, |bytes| { bytes.fill(41); true });
        refresh(&held, a + 1, a + 2, false, |_, _, bytes| assert!(bytes.is_none())).unwrap();
        refresh(&held, a, a + 1, true, |_, _, bytes| assert_eq!(bytes, Some(&[41][..]))).unwrap();
        refresh(&held, a + 2, a + 3, true, |_, _, bytes| assert!(bytes.is_none())).unwrap();
        stage_geometry(a, b, |bytes| {
            // The publisher was overtaken by the pager using the address again.
            make(Class::Streamed, a, b);
            bytes.fill(99);
            true
        });
        refresh(&held, a, b, true, |_, _, bytes| assert!(bytes.is_none())).unwrap();
        end(a, b);
    }
}
