//! Title frame heap ranges published by the VODKA v0.7.0 producer hooks
//! (GPL-3.0-or-later). Unknown ranges keep the ordinary CGBJ coherency path.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeapSpan {
    pub start: usize,
    pub end: usize,
    pub card_owned: bool,
}

fn checked(mut spans: Vec<FrameHeapSpan>) -> Vec<FrameHeapSpan> {
    spans.sort_unstable_by_key(|span| span.start);
    if spans
        .iter()
        .any(|span| span.start == 0 || span.end <= span.start)
        || spans.windows(2).any(|pair| pair[0].end > pair[1].start)
    {
        spans.clear();
    }
    spans
}

fn cpu_contains(spans: &[FrameHeapSpan], start: usize, end: usize) -> bool {
    let slot = spans.partition_point(|span| span.end <= start);
    spans.get(slot).is_some_and(|span| {
        !span.card_owned && span.start <= start && start < end && end <= span.end
    })
}

#[cfg(windows)]
pub use runtime::*;

#[cfg(windows)]
mod runtime {
    use super::*;
    use std::sync::atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    };
    use std::sync::{Mutex, RwLock};

    static SPANS: RwLock<Vec<FrameHeapSpan>> = RwLock::new(Vec::new());
    static NOTICES: AtomicU64 = AtomicU64::new(0);
    static NOTICE_BYTES: AtomicU64 = AtomicU64::new(0);
    static RETAINED_BYTES: AtomicU64 = AtomicU64::new(0);
    static PENDING: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
    static DIRTY: AtomicBool = AtomicBool::new(false);
    static DROPPED: AtomicU64 = AtomicU64::new(0);

    pub fn frame_heap_layout(spans: Vec<FrameHeapSpan>) {
        let spans = checked(spans);
        let mut layout = SPANS.write().unwrap_or_else(|e| e.into_inner());
        if *layout == spans {
            return;
        }
        let owned = spans
            .iter()
            .filter(|s| s.card_owned)
            .map(|s| s.end - s.start)
            .sum::<usize>();
        tracing::info!(
            ranges = spans.len(),
            gpu_region_bytes = owned,
            "frame heap feed: title rings published"
        );
        *layout = spans;
    }

    pub fn frame_heap_write(start: usize, bytes: usize) -> bool {
        let Some(end) = start.checked_add(bytes) else {
            return false;
        };
        if !cpu_contains(&SPANS.read().unwrap_or_else(|e| e.into_inner()), start, end) {
            return false;
        }
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(span) = pending
            .last_mut()
            .filter(|span| start <= span.1 && span.0 <= end)
        {
            *span = (span.0.min(start), span.1.max(end));
        } else if pending.len() < 4096 {
            pending.push((start, end));
        } else {
            DROPPED.fetch_add(1, Relaxed);
            return false;
        }
        DIRTY.store(true, Release);
        NOTICES.fetch_add(1, Relaxed);
        NOTICE_BYTES.fetch_add(bytes as u64, Relaxed);
        true
    }

    pub(crate) fn flush() {
        if !DIRTY.load(Acquire) {
            return;
        }
        let mut spans = {
            let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            DIRTY.store(false, Release);
            std::mem::take(&mut *pending)
        };
        spans.sort_unstable();
        crate::shadow::merge_sorted_ranges(&mut spans);
        crate::watch::frame_heap_written(&spans);
    }

    /// Limit differential refresh to large buffers that actually hold a
    /// published frame ring. A title address alone is insufficient.
    pub(crate) fn heap_copy(start: u64, bytes: u64) -> bool {
        if !victory_umem::place::large_buffer_candidate(start, bytes) {
            return false;
        }
        let end = start + bytes;
        SPANS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|span| !span.card_owned && start <= span.start as u64 && span.end as u64 <= end)
    }

    pub(crate) fn retained(bytes: usize) {
        RETAINED_BYTES.fetch_add(bytes as u64, Relaxed);
    }

    pub(crate) fn report() {
        let notices = NOTICES.swap(0, Relaxed);
        let notice_bytes = NOTICE_BYTES.swap(0, Relaxed);
        let retained = RETAINED_BYTES.swap(0, Relaxed);
        let overflow = DROPPED.swap(0, Relaxed);
        if notices != 0 || retained != 0 || overflow != 0 {
            tracing::info!(
                notices,
                notice_bytes,
                overflow,
                saved_upload_bytes = retained,
                "frame heap feed: transfer window"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_only_rings_and_cross_ring_writes_cannot_publish_cpu_bytes() {
        let cpu = FrameHeapSpan {
            start: 100,
            end: 200,
            card_owned: false,
        };
        let card = FrameHeapSpan {
            start: 200,
            end: 300,
            card_owned: true,
        };
        let spans = checked(vec![card, cpu]);
        assert!(cpu_contains(&spans, 100, 200));
        assert!(cpu_contains(&spans, 150, 199));
        assert!(!cpu_contains(&spans, 100, 210));
        assert!(!cpu_contains(&spans, 200, 300));
        assert!(checked(vec![cpu, FrameHeapSpan { start: 101, ..card }]).is_empty());
    }
}
