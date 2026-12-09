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
}

impl RefreshSpans {
    pub(crate) fn collect(steps: usize, ranges: impl IntoIterator<Item = (usize, Span)>) -> Self {
        let mut places = HashMap::<usize, usize>::new();
        let mut spans: Vec<Span> = Vec::new();
        let mut refreshes = 0;
        for (copy, span) in ranges {
            let at = *places.entry(copy).or_insert(spans.len());
            if let Some(prior) = spans.get_mut(at) {
                prior.from = prior.from.min(span.from);
                prior.to = prior.to.max(span.to);
            } else {
                spans.push(span);
            }
            refreshes += 1;
        }
        Self { steps, refreshes, spans }
    }

    /// Extra steps added after close require the original list walk.
    pub(crate) fn for_recording(&self, steps: usize) -> Option<&[Span]> {
        (self.steps == steps).then_some(&self.spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_distinct_copies_and_their_first_step_order() {
        let span = |step, from, to| Span { step, from, to };
        let summary = RefreshSpans::collect(8, [
            (4, span(1, 100, 120)),
            (2, span(2, 100, 120)),
            (4, span(3, 150, 160)),
            (3, span(5, 163, 169)),
            (4, span(6, 90, 110)),
        ]);
        assert_eq!(summary.refreshes, 5);
        assert_eq!(summary.for_recording(8).unwrap(), &[span(1, 90, 160), span(2, 100, 120), span(5, 163, 169)]);
        assert!(summary.for_recording(9).is_none());
    }
}
