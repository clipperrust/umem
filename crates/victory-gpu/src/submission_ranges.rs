//! Recorded refresh bounds, in the order their backing copies first appear.

use std::collections::HashMap;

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
