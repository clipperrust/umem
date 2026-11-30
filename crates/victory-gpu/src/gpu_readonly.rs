//! GPU access flags from the title's virtual-memory calls. Based on the
//! read-only UAV optimization in trustno1-coder/VIctory-NVIDIA (GPL-3.0).

use std::ops::Range;

#[derive(Clone, Default)]
pub(crate) struct Ranges(Vec<Range<usize>>);

impl Ranges {
    fn overlapping(&self, range: Range<usize>) -> impl Iterator<Item = &Range<usize>> {
        let first = self.0.partition_point(|known| known.end <= range.start);
        self.0[first..]
            .iter()
            .take_while(move |known| known.start < range.end)
    }

    fn insert(&mut self, mut range: Range<usize>) {
        let first = self.0.partition_point(|known| known.end < range.start);
        let count = self.0[first..].partition_point(|known| known.start <= range.end);
        if count > 0 {
            range.start = range.start.min(self.0[first].start);
            range.end = range.end.max(self.0[first + count - 1].end);
        }
        self.0.splice(first..first + count, [range]);
    }

    fn remove(&mut self, range: Range<usize>) {
        let first = self.0.partition_point(|known| known.end <= range.start);
        let count = self.0[first..].partition_point(|known| known.start < range.end);
        if count == 0 {
            return;
        }
        let left = self.0[first].start..range.start;
        let right = range.end..self.0[first + count - 1].end;
        self.0.splice(
            first..first + count,
            [left, right].into_iter().filter(|r| !r.is_empty()),
        );
    }

    /// Keeps the parts of a declared shader write that may be GPU-writable.
    /// Returns the number of eligible bytes, even in verification mode.
    pub(crate) fn writable(
        &self,
        range: Range<usize>,
        mut visit: impl FnMut(Range<usize>),
    ) -> usize {
        let mut cursor = range.start;
        let mut skipped = 0;
        for known in self.overlapping(range.clone()) {
            let from = known.start.max(cursor);
            let to = known.end.min(range.end);
            if cursor < from {
                visit(cursor..from);
            }
            skipped += to - from;
            cursor = to;
        }
        if cursor < range.end {
            visit(cursor..range.end);
        }
        skipped
    }

    fn differs(&self, at: usize, gpu: &[u8], reference: &[u8]) -> bool {
        self.overlapping(at..at + gpu.len()).any(|known| {
            let from = known.start.saturating_sub(at);
            let to = (known.end - at).min(gpu.len());
            gpu[from..to] != reference[from..to]
        })
    }
}

const GRAPHICS_NOACCESS: u32 = 0x0800;
const GRAPHICS_READONLY: u32 = 0x1000 | 0x4000 | 0x8000;
const GRAPHICS_READWRITE: u32 = 0x2000 | 0x1_0000;
const PAGE: usize = 4096;

fn read_only(protect: u32) -> bool {
    protect & GRAPHICS_READONLY != 0 && protect & (GRAPHICS_NOACCESS | GRAPHICS_READWRITE) == 0
}

fn pages(at: usize, len: usize) -> Option<Range<usize>> {
    if len == 0 {
        return None;
    }
    let end = at.checked_add(len)?.checked_next_multiple_of(PAGE)?;
    Some(at / PAGE * PAGE..end)
}

#[cfg(windows)]
pub(crate) use runtime::{Mode, snapshot};
#[cfg(windows)]
pub use runtime::{title_gpu_protection, title_gpu_protection_lost, title_gpu_protection_tracked};

#[cfg(windows)]
pub(crate) use runtime::{active, check, forget_from, report, submitted, tracks_from};

#[cfg(windows)]
mod runtime {
    use super::{Ranges, pages, read_only};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Arc, LazyLock, OnceLock, RwLock};

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Mode {
        Off,
        Check,
        Skip,
    }

    fn mode() -> Mode {
        static MODE: OnceLock<Mode> = OnceLock::new();
        *MODE.get_or_init(|| {
            let enabled = |name| std::env::var_os(name).is_some_and(|value| value == "1");
            let mode = if enabled("VICTORY_GPU_RO_CHECK") {
                Mode::Check
            } else if enabled("VICTORY_GPU_RO_SKIP") {
                Mode::Skip
            } else {
                Mode::Off
            };
            match mode {
                Mode::Off => {}
                Mode::Check => tracing::info!(
                    "GPU read-only verification enabled; full write-back checks remain active"
                ),
                Mode::Skip => tracing::info!("GPU read-only optimization enabled for shader UAVs"),
            }
            mode
        })
    }

    static KNOWN: LazyLock<RwLock<Arc<Ranges>>> = LazyLock::new(Default::default);
    static ELIGIBLE: AtomicU64 = AtomicU64::new(0);
    static VIOLATIONS: AtomicU64 = AtomicU64::new(0);

    /// Records GPU access after a successful title allocation.
    pub fn title_gpu_protection(at: usize, len: usize, protect: u32) {
        if mode() != Mode::Off
            && let Some(range) = pages(at, len)
        {
            let mut known = KNOWN.write().unwrap_or_else(|e| e.into_inner());
            if read_only(protect) {
                Arc::make_mut(&mut known).insert(range);
            } else if known.overlapping(range.clone()).next().is_some() {
                Arc::make_mut(&mut known).remove(range);
            }
        }
    }

    /// Invalidates GPU access before an address is freed or its mapping changes.
    pub fn title_gpu_protection_lost(at: usize, len: usize) {
        title_gpu_protection(at, len, 0);
    }

    pub(crate) fn tracks_from(at: usize) -> bool {
        mode() != Mode::Off
            && KNOWN
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .0
                .last()
                .is_some_and(|range| range.end > at)
    }

    pub(crate) fn active() -> bool {
        mode() != Mode::Off
    }

    /// Whether `VICTORY_GPU_RO_CHECK` or `VICTORY_GPU_RO_SKIP` is on: only
    /// then does the layer need to see the title's protection changes.
    pub fn title_gpu_protection_tracked() -> bool {
        active()
    }

    pub(crate) fn forget_from(at: usize) {
        let mut known = KNOWN.write().unwrap_or_else(|e| e.into_inner());
        Arc::make_mut(&mut known).remove(at / super::PAGE * super::PAGE..usize::MAX);
    }

    pub(crate) fn snapshot() -> Option<(Mode, Arc<Ranges>)> {
        let mode = mode();
        (mode != Mode::Off).then(|| {
            (
                mode,
                KNOWN.read().unwrap_or_else(|e| e.into_inner()).clone(),
            )
        })
    }

    pub(crate) fn submitted(eligible: usize) {
        ELIGIBLE.fetch_add(eligible as u64, Relaxed);
    }

    pub(crate) fn check(at: usize, gpu: &[u8], reference: &[u8]) {
        if mode() != Mode::Check {
            return;
        }
        let known = KNOWN.read().unwrap_or_else(|e| e.into_inner());
        if known.differs(at, gpu, reference) {
            let hit = VIOLATIONS.fetch_add(1, Relaxed) + 1;
            if hit <= 8 || hit.is_power_of_two() {
                tracing::warn!(
                    hit,
                    address = format_args!("{at:#x}"),
                    bytes = gpu.len(),
                    "GPU read-only verification saw changed bytes in a protected range"
                );
            }
        }
    }

    pub(crate) fn report() {
        let mode = mode();
        if mode != Mode::Off {
            tracing::info!(
                mode = if mode == Mode::Check {
                    "verify"
                } else {
                    "skip"
                },
                eligible_mb = ELIGIBLE.load(Relaxed) as f64 / 1e6,
                mismatches = VIOLATIONS.load(Relaxed),
                "GPU read-only totals (eligible shader UAV declarations)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_adjacent_and_splits_on_remap_or_reprotect() {
        let mut ranges = Ranges::default();
        for start in [12, 0, 4, 8] {
            ranges.insert(start..start + 4);
        }
        assert_eq!(ranges.0, vec![0..16]);
        ranges.remove(4..12);
        assert_eq!(ranges.0, vec![0..4, 12..16]);
        ranges.remove(2..20);
        assert_eq!(ranges.0, vec![0..2]);
    }

    #[test]
    fn clips_only_protected_bytes_and_retains_writable_suffix() {
        let mut ranges = Ranges::default();
        ranges.insert(16..32);
        ranges.insert(48..56);
        let writable = |query| {
            let mut kept = Vec::new();
            let n = ranges.writable(query, |part| kept.push(part));
            (n, kept)
        };
        assert_eq!(writable(24..64), (16, vec![32..48, 56..64]));
        assert_eq!(writable(18..22), (4, vec![]));
        assert_eq!(writable(56..64), (0, std::iter::once(56..64).collect::<Vec<_>>()));
        assert_eq!(writable(20..20), (0, vec![]));
    }

    #[test]
    fn reports_actual_changed_bytes_inside_the_protected_part() {
        let mut ranges = Ranges::default();
        ranges.insert(12..14);
        assert!(!ranges.differs(10, &[1, 1, 0, 0, 1], &[0; 5]));
        assert!(ranges.differs(10, &[0, 0, 1, 0, 0], &[0; 5]));
    }

    #[test]
    fn accepts_only_explicit_read_only_flags_and_rounds_host_pages() {
        for protection in [0x1000, 0x4000, 0x8000] {
            assert!(read_only(4 | protection));
            assert!(!read_only(4 | protection | GRAPHICS_READWRITE));
        }
        assert!(!read_only(GRAPHICS_NOACCESS | 0x1000));
        assert!(!read_only(4));
        assert_eq!(pages(PAGE - 2, 4), Some(0..PAGE * 2));
        assert_eq!(pages(0, 0), None);
        assert_eq!(pages(usize::MAX, 1), None);
    }
}
