//! Aggregation for the in-play GPU sampler, independent of the graphics API.

use std::collections::BTreeMap;

const SAMPLE_EVERY: u64 = 240;

pub(crate) fn sample_after(present: u64) -> Option<u64> {
    (present != 0 && present.is_multiple_of(SAMPLE_EVERY)).then_some(present)
}

#[derive(Default)]
pub(crate) struct Costs(BTreeMap<(&'static str, String), Cost>);

#[derive(Clone, Copy, Default)]
pub(crate) struct Cost {
    pub(crate) ticks: u64,
    pub(crate) longest: u64,
    pub(crate) commands: u64,
}

impl Costs {
    /// A zero start or reversed pair is an unavailable sample. Equal valid
    /// stamps still count as a command that took less than a tick.
    pub(crate) fn add(&mut self, kind: &'static str, shaders: &str, start: u64, end: u64) -> bool {
        let Some(ticks) = end.checked_sub(start).filter(|_| start != 0) else {
            return false;
        };
        let cost = self.0.entry((kind, shaders.to_owned())).or_default();
        cost.ticks = cost.ticks.saturating_add(ticks);
        cost.longest = cost.longest.max(ticks);
        cost.commands += 1;
        true
    }

    pub(crate) fn ranked(self) -> Vec<((&'static str, String), Cost)> {
        let mut rows: Vec<_> = self.0.into_iter().collect();
        rows.sort_by(|a, b| b.1.ticks.cmp(&a.1.ticks).then_with(|| a.0.cmp(&b.0)));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_present_interval_at_a_time_after_warmup() {
        assert_eq!(sample_after(0), None);
        assert_eq!(sample_after(239), None);
        assert_eq!(sample_after(240), Some(240));
        assert_eq!(sample_after(241), None);
        assert_eq!(sample_after(480), Some(480));
    }

    #[test]
    fn ranks_repeated_shader_groups_by_total_time_and_ignores_incomplete_pairs() {
        let mut costs = Costs::default();
        assert!(costs.add("draw", "A", 2, 9));
        assert!(costs.add("draw", "A", 11, 16));
        assert!(costs.add("dispatch", "A", 12, 22));
        assert!(costs.add("draw", "B", 8, 8));
        assert!(!costs.add("draw", "B", 0, 500));
        assert!(!costs.add("draw", "B", 20, 15));
        let rows = costs.ranked();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].0, ("draw", "A".into()));
        assert_eq!(
            (rows[0].1.ticks, rows[0].1.longest, rows[0].1.commands),
            (12, 7, 2)
        );
        assert_eq!(rows[1].0, ("dispatch", "A".into()));
        assert_eq!(rows[2].1.commands, 1);
    }
}
