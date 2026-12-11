//! Aggregation for the in-play GPU sampler, independent of the graphics API.

use std::collections::BTreeMap;

const DEFAULT_SAMPLE_EVERY: u64 = 240;

pub(crate) fn sample_every(value: Option<&str>) -> u64 {
    value.and_then(|value| value.parse().ok())
        .filter(|n| (60..=1_200).contains(n))
        .unwrap_or(DEFAULT_SAMPLE_EVERY)
}

pub(crate) fn sample_after(present: u64, every: u64) -> Option<u64> {
    (present != 0 && present.is_multiple_of(every)).then_some(present)
}

pub(crate) fn cost_class(kind: &str) -> &'static str {
    if kind.starts_with("bridge ") { "bridge" } else { "title" }
}

#[derive(Default)]
pub(crate) struct Costs(BTreeMap<Command, Cost>);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Command {
    pub(crate) kind: &'static str,
    pub(crate) shaders: String,
    pub(crate) native: Option<NativeCommand>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct NativeCommand {
    pub(crate) pass: &'static str,
    /// Groups for direct dispatch, count and instances for direct draw,
    /// and the command limit for indirect work.
    pub(crate) size: [u32; 3],
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Cost {
    pub(crate) ticks: u64,
    pub(crate) longest: u64,
    pub(crate) commands: u64,
}

impl Costs {
    /// A zero start or reversed pair is an unavailable sample. Equal valid
    /// stamps still count as a command that took less than a tick.
    pub(crate) fn add(&mut self, command: Command, start: u64, end: u64) -> bool {
        let Some(ticks) = end.checked_sub(start).filter(|_| start != 0) else {
            return false;
        };
        let cost = self.0.entry(command).or_default();
        cost.ticks = cost.ticks.saturating_add(ticks);
        cost.longest = cost.longest.max(ticks);
        cost.commands += 1;
        true
    }

    pub(crate) fn ranked(self) -> Vec<(Command, Cost)> {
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
        let every = sample_every(None);
        assert_eq!(sample_after(0, every), None);
        assert_eq!(sample_after(239, every), None);
        assert_eq!(sample_after(240, every), Some(240));
        assert_eq!(sample_after(241, every), None);
        assert_eq!(sample_after(480, every), Some(480));

        let every = sample_every(Some("60"));
        assert_eq!(sample_after(59, every), None);
        assert_eq!(sample_after(60, every), Some(60));
        assert_eq!(sample_after(61, every), None);
        assert_eq!(sample_every(Some("0")), DEFAULT_SAMPLE_EVERY);
        assert_eq!(sample_every(Some("invalid")), DEFAULT_SAMPLE_EVERY);
    }

    #[test]
    fn ranks_repeated_shader_groups_by_total_time_and_ignores_incomplete_pairs() {
        assert_eq!(cost_class("dispatch"), "title");
        assert_eq!(cost_class("bridge memory compare"), "bridge");
        let mut costs = Costs::default();
        let command = |kind, shaders: &str| Command { kind, shaders: shaders.into(), native: None };
        assert!(costs.add(command("draw", "A"), 2, 9));
        assert!(costs.add(command("draw", "A"), 11, 16));
        assert!(costs.add(command("dispatch", "A"), 12, 22));
        assert!(costs.add(command("draw", "B"), 8, 8));
        assert!(!costs.add(command("draw", "B"), 0, 500));
        assert!(!costs.add(command("draw", "B"), 20, 15));
        let rows = costs.ranked();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].0, command("draw", "A"));
        assert_eq!(
            (rows[0].1.ticks, rows[0].1.longest, rows[0].1.commands),
            (12, 7, 2)
        );
        assert_eq!(rows[1].0, command("dispatch", "A"));
        assert_eq!(rows[2].1.commands, 1);
    }

    #[test]
    fn one_shader_used_by_different_passes_or_dispatch_sizes_stays_distinct() {
        let mut costs = Costs::default();
        let command = |pass, groups_x| Command {
            kind: "dispatch",
            shaders: "CS A".into(),
            native: Some(NativeCommand { pass, size: [groups_x, 1, 1] }),
        };
        assert!(costs.add(command("sky", 1), 1, 20));
        assert!(costs.add(command("sky-constants", 1), 20, 30));
        assert!(costs.add(command("sky", 2), 30, 35));
        assert!(costs.add(command("sky", 1), 35, 39));
        let rows = costs.ranked();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].0, command("sky", 1));
        assert_eq!(rows[0].1.commands, 2);
        assert_eq!(rows[0].1.ticks, 23);
        assert_eq!(rows[1].0, command("sky-constants", 1));
        assert_eq!(rows[2].0, command("sky", 2));
    }
}
