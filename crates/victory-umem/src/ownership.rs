//! Identity and observed submission lifetime of XMem physical backing.
//!
//! A section handle and a title address can both be reused. A backing ID
//! names one lifetime of a section. Views of the same bytes resolve to the
//! same ID and offset, even when their title addresses differ.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BackingId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub backing: BackingId,
    pub offset: u64,
}

#[derive(Clone, Copy)]
struct View {
    end: u64,
    span: Span,
}

struct Backing {
    bytes: u64,
    views: BTreeSet<u64>,
    last_use: u64,
}

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub live_sections: usize,
    pub live_views: usize,
    pub pending_sections: usize,
    pub pending_bytes: u64,
    pub peak_pending_bytes: u64,
    pub opened_sections: u64,
    pub closed_sections: u64,
    pub invalidated_views: u64,
    pub replaced_handles: u64,
    pub completed_through: u64,
}

/// Shadow bookkeeping. The completion watermark is the last *contiguous*
/// submission the host completed. No title memory is owned by this ledger.
#[derive(Default)]
pub struct Ownership {
    next: u64,
    handles: BTreeMap<u64, BackingId>,
    live: BTreeMap<BackingId, Backing>,
    views: BTreeMap<u64, View>,
    pending: BTreeMap<(u64, BackingId), u64>,
    stats: Stats,
}

impl Ownership {
    pub fn open(&mut self, handle: u64, bytes: u64) -> Option<BackingId> {
        if bytes == 0 {
            return None;
        }
        let next = self.next.checked_add(1)?;
        if self.close(handle) {
            self.stats.replaced_handles += 1;
        }
        self.next = next;
        let id = BackingId(next);
        self.handles.insert(handle, id);
        self.live.insert(
            id,
            Backing {
                bytes,
                views: BTreeSet::new(),
                last_use: 0,
            },
        );
        self.stats.opened_sections += 1;
        Some(id)
    }

    pub fn close(&mut self, handle: u64) -> bool {
        let Some(id) = self.handles.remove(&handle) else {
            return false;
        };
        let backing = self.live.remove(&id).expect("registered backing");
        self.stats.closed_sections += 1;
        for base in backing.views {
            self.views.remove(&base);
        }
        if backing.last_use > self.stats.completed_through {
            self.pending.insert((backing.last_use, id), backing.bytes);
            self.stats.pending_bytes = self.stats.pending_bytes.saturating_add(backing.bytes);
            self.stats.peak_pending_bytes =
                self.stats.peak_pending_bytes.max(self.stats.pending_bytes);
        }
        true
    }

    /// Publish an entire view after the host mapped it. Refuse invalid
    /// ranges and overlaps without changing the existing view index.
    pub fn map(&mut self, base: u64, bytes: u64, handle: u64, offset: u64) -> Option<()> {
        let end = base.checked_add(bytes).filter(|&end| end > base)?;
        let backing_end = offset.checked_add(bytes)?;
        let id = *self.handles.get(&handle)?;
        let backing = self.live.get_mut(&id)?;
        if backing_end > backing.bytes
            || self
                .views
                .range(..end)
                .next_back()
                .is_some_and(|(_, view)| view.end > base)
        {
            return None;
        }
        self.views.insert(
            base,
            View {
                end,
                span: Span {
                    backing: id,
                    offset,
                },
            },
        );
        backing.views.insert(base);
        Some(())
    }

    /// Discard every whole view this remap touches. A surviving fragment
    /// is published again by the mapper after it is present.
    pub fn invalidate(&mut self, base: u64, bytes: u64) {
        let Some(end) = base.checked_add(bytes).filter(|&end| end > base) else {
            return;
        };
        let first = self
            .views
            .range(..=base)
            .next_back()
            .filter(|(_, view)| view.end > base)
            .map_or(base, |(&start, _)| start);
        while let Some((&at, _)) = self.views.range(first..end).next() {
            let view = self.views.remove(&at).expect("indexed view");
            self.live
                .get_mut(&view.span.backing)
                .expect("view's backing")
                .views
                .remove(&at);
            self.stats.invalidated_views += 1;
        }
    }

    /// Resolve a range only if it is contiguous in one backing. The view
    /// limit bounds work on highly fragmented ranges in a live submission.
    pub fn resolve(&self, base: u64, bytes: u64) -> Option<Span> {
        let end = base.checked_add(bytes).filter(|&end| end > base)?;
        let (&first, view) = self.views.range(..=base).next_back()?;
        if view.end <= base {
            return None;
        }
        let span = Span {
            offset: view.span.offset + (base - first),
            ..view.span
        };
        let mut reached = view.end;
        if reached >= end {
            return Some(span);
        }
        for (&next, view) in self.views.range(reached..end).take(127) {
            if next != reached
                || view.span.backing != span.backing
                || Some(view.span.offset) != span.offset.checked_add(next - base)
            {
                return None;
            }
            reached = view.end;
            if reached >= end {
                return Some(span);
            }
        }
        None
    }

    pub fn observe(&mut self, base: u64, bytes: u64, submission: u64) -> Option<Span> {
        let span = self.resolve(base, bytes)?;
        let backing = self.live.get_mut(&span.backing)?;
        backing.last_use = backing.last_use.max(submission);
        Some(span)
    }

    pub fn complete_through(&mut self, submission: u64) {
        self.stats.completed_through = self.stats.completed_through.max(submission);
        while self
            .pending
            .first_key_value()
            .is_some_and(|(&(until, _), _)| until <= submission)
        {
            let (_, bytes) = self.pending.pop_first().expect("pending release");
            self.stats.pending_bytes = self.stats.pending_bytes.saturating_sub(bytes);
        }
    }

    pub fn stats(&self) -> Stats {
        Stats {
            live_sections: self.live.len(),
            live_views: self.views.len(),
            pending_sections: self.pending.len(),
            ..self.stats
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_have_the_same_identity_and_byte_offset() {
        let mut memory = Ownership::default();
        let backing = memory.open(10, 0x10_0000).unwrap();
        memory.map(0x1000, 0x1000, 10, 0x2000).unwrap();
        memory.map(0x2000, 0x1000, 10, 0x3000).unwrap();
        memory.map(0x8000, 0x2000, 10, 0x2000).unwrap();
        let range = memory.resolve(0x1800, 0x1000);
        assert_eq!(
            range,
            Some(Span {
                backing,
                offset: 0x2800
            })
        );
        assert_eq!(range, memory.resolve(0x8800, 0x1000));
    }

    #[test]
    fn split_and_remap_detect_holes_and_a_new_backing_at_the_same_address() {
        let mut memory = Ownership::default();
        let first = memory.open(10, 0x4000).unwrap();
        let second = memory.open(11, 0x4000).unwrap();
        memory.map(0x1000, 0x3000, 10, 0).unwrap();
        memory.invalidate(0x2000, 0x1000);
        assert!(memory.resolve(0x1800, 1).is_none());
        memory.map(0x1000, 0x1000, 10, 0).unwrap();
        memory.map(0x3000, 0x1000, 10, 0x2000).unwrap();
        assert!(memory.resolve(0x1000, 0x3000).is_none());
        memory.map(0x2000, 0x1000, 11, 0).unwrap();
        assert_eq!(memory.resolve(0x1000, 1).unwrap().backing, first);
        assert_eq!(memory.resolve(0x2000, 1).unwrap().backing, second);
        assert!(memory.resolve(0x1000, 0x3000).is_none());
        assert!(memory.close(10));
        assert!(memory.resolve(0x1000, 1).is_none());
        assert_eq!(memory.resolve(0x2000, 1).unwrap().backing, second);
    }

    #[test]
    fn reusing_both_handle_and_address_preserves_the_old_ticket() {
        let mut memory = Ownership::default();
        let old = memory.open(10, 0x2000).unwrap();
        memory.map(0x1000, 0x1000, 10, 0).unwrap();
        memory.map(0x8000, 0x1000, 10, 0).unwrap();
        assert_eq!(memory.observe(0x1000, 1, 6).unwrap().backing, old);
        assert_eq!(memory.observe(0x8000, 1, 9).unwrap().backing, old);
        memory.complete_through(5);
        assert!(memory.close(10));
        let new = memory.open(10, 0x4000).unwrap();
        assert_ne!(old, new);
        assert!(memory.resolve(0x1000, 1).is_none());
        memory.map(0x1000, 0x1000, 10, 0x2000).unwrap();
        assert_eq!(memory.observe(0x1000, 1, 12).unwrap().backing, new);
        assert_eq!(memory.stats().pending_bytes, 0x2000);
        memory.complete_through(8);
        assert_eq!(memory.stats().pending_sections, 1);
        memory.complete_through(9);
        assert_eq!(memory.stats().pending_sections, 0);
        assert!(memory.close(10));
        assert_eq!(memory.stats().pending_bytes, 0x4000);
        memory.complete_through(12);
        memory.complete_through(10);
        assert_eq!(memory.stats().completed_through, 12);
        assert_eq!(memory.stats().pending_bytes, 0);
        assert_eq!(memory.stats().peak_pending_bytes, 0x4000);
        assert_eq!(memory.stats().closed_sections, 2);
    }

    #[test]
    fn replacing_a_live_handle_invalidates_all_of_its_aliases() {
        let mut memory = Ownership::default();
        let first = memory.open(10, 0x2000).unwrap();
        memory.map(0x1000, 0x1000, 10, 0).unwrap();
        memory.map(0x8000, 0x1000, 10, 0).unwrap();
        let second = memory.open(10, 0x2000).unwrap();
        assert_ne!(first, second);
        assert!(memory.resolve(0x1000, 1).is_none());
        assert!(memory.resolve(0x8000, 1).is_none());
        assert_eq!(memory.stats().replaced_handles, 1);
    }

    #[test]
    fn invalid_and_overlapping_views_leave_the_previous_mapping_intact() {
        let mut memory = Ownership::default();
        memory.open(10, 0x2000).unwrap();
        memory.map(0x1000, 0x1000, 10, 0).unwrap();
        assert!(memory.map(0x800, 0x1000, 10, 0).is_none());
        assert!(memory.map(u64::MAX, 2, 10, 0).is_none());
        assert!(memory.map(0x2000, 0x1000, 10, 0x1800).is_none());
        assert!(memory.map(0x2000, 0x1000, 99, 0).is_none());
        assert!(memory.map(0x2000, 0, 10, 0).is_none());
        assert!(memory.resolve(0x1000, 0x1000).is_some());
        assert_eq!(memory.stats().live_views, 1);
    }
}
