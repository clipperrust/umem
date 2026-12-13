//! Recorded refresh bounds and the parts eligible to be copied.

use std::collections::HashMap;

pub(crate) fn whole_piece(start: usize, bytes: usize, size: usize) -> bool {
    bytes == size && start.is_multiple_of(size)
}

/// Merge a completed readback and report which side actually needs
/// updating. A title change survives only where the GPU left the previous
/// value intact. A GPU write takes precedence where both sides changed.
pub(crate) fn merge_waited(gpu: &[u8], held: &mut [u8], title: &mut [u8]) -> (bool, bool) {
    let mut changed = 0u8;
    let mut upload = 0u8;
    for ((&gpu, held), title) in gpu.iter().zip(held).zip(title) {
        let wrote = u8::from(gpu != *held).wrapping_neg();
        let merged = (*title & !wrote) | (gpu & wrote);
        changed |= merged ^ *title;
        upload |= merged ^ gpu;
        *title = merged;
        *held = merged;
    }
    (changed != 0, upload != 0)
}

/// Subtract write ranges in address order. Adapted from VODKA v0.7.0's
/// shadow range sweep (GPL-3.0-or-later).
pub(crate) fn outside_sorted(
    from: usize,
    to: usize,
    skip: &[(usize, usize)],
) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = from;
    skip.iter()
        .copied()
        .take_while(move |&(a, _)| a < to)
        .chain(std::iter::once((to, to)))
        .filter_map(move |(a, b)| {
            let gap = (at < a).then_some((at, a));
            at = at.max(b);
            gap
        })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) step: usize,
    pub(crate) from: usize,
    pub(crate) to: usize,
}

pub(crate) struct RefreshSpans {
    pub(crate) steps: usize,
    pub(crate) refreshes: usize,
    pub(crate) spans: Vec<Span>,
    pub(crate) writes: Vec<usize>,
}

pub(crate) enum Access {
    Refresh(usize, Span),
    Write(usize),
}

impl RefreshSpans {
    pub(crate) fn collect(steps: usize, ranges: impl IntoIterator<Item = Access>) -> Self {
        let mut places = HashMap::<usize, usize>::new();
        let mut spans: Vec<Span> = Vec::new();
        let mut refreshes = 0;
        let mut writes = Vec::new();
        for access in ranges {
            let (copy, span) = match access {
                Access::Refresh(copy, span) => (copy, span),
                Access::Write(step) => {
                    writes.push(step);
                    continue;
                }
            };
            let at = *places.entry(copy).or_insert(spans.len());
            if let Some(prior) = spans.get_mut(at) {
                prior.from = prior.from.min(span.from);
                prior.to = prior.to.max(span.to);
            } else {
                spans.push(span);
            }
            refreshes += 1;
        }
        Self { steps, refreshes, spans, writes }
    }

    /// Extra steps added after close require the original list walk.
    pub(crate) fn for_recording(&self, steps: usize) -> Option<&Self> {
        (self.steps == steps).then_some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waited_readback_resends_only_if_the_cpu_has_a_new_value() {
        for (gpu, mut held, mut title, expected, needs_work) in [
            ([7, 2], [1, 2], [1, 2], [7, 2], (true, false)),
            ([7, 2], [1, 2], [1, 9], [7, 9], (true, true)),
            ([7, 2], [1, 2], [6, 2], [7, 2], (true, false)),
            ([7, 2], [1, 2], [7, 2], [7, 2], (false, false)),
        ] {
            assert_eq!(merge_waited(&gpu, &mut held, &mut title), needs_work);
            assert_eq!(title, expected);
            assert_eq!(held, expected);
        }
    }

    #[test]
    fn a_clipped_compare_cannot_acknowledge_its_whole_piece() {
        let size = 64 << 10;
        assert!(whole_piece(size, size, size));
        for (start, bytes) in [(size + 4, size - 4), (size, size - 4), (size + 4, size), (0, 0)] {
            assert!(!whole_piece(start, bytes, size));
        }
    }

    #[test]
    fn one_ordered_write_set_can_be_reused_for_many_landing_pieces() {
        let skip = [(1, 6), (3, 14), (14, 15), (19, 25), (29, 32)];
        for (from, to) in [(11, 21), (0, 3), (6, 8), (15, 19), (21, 34)] {
            let free: Vec<_> = outside_sorted(from, to, &skip)
                .flat_map(|(a, b)| a..b)
                .collect();
            let expected: Vec<_> = (from..to)
                .filter(|&at| !skip.iter().any(|&(a, b)| a <= at && at < b))
                .collect();
            assert_eq!(free, expected);
        }
    }

    #[test]
    fn keeps_distinct_copies_and_their_first_step_order() {
        let span = |step, from, to| Span { step, from, to };
        let summary = RefreshSpans::collect(8, [
            Access::Refresh(4, span(1, 100, 120)),
            Access::Refresh(2, span(2, 100, 120)),
            Access::Refresh(4, span(3, 150, 160)),
            Access::Write(4),
            Access::Refresh(3, span(5, 163, 169)),
            Access::Refresh(4, span(6, 90, 110)),
            Access::Write(7),
        ]);
        assert_eq!(summary.refreshes, 5);
        let recorded = summary.for_recording(8).unwrap();
        assert_eq!(recorded.spans, [span(1, 90, 160), span(2, 100, 120), span(5, 163, 169)]);
        assert_eq!(recorded.writes, [4, 7]);
        assert!(summary.for_recording(9).is_none());
    }
}
