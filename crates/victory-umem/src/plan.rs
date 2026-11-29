//! The plan learned from runs: where each region of the title's memory is
//! to live, decided from what [`crate::place::place`] said of it second by
//! second while it was a copy, and kept on disk so that the next run puts
//! it there when it makes it (steps 2-4 of `docs/unified-memory.md`).
//!
//! The title makes the same regions at the same addresses run after run
//! (its heaps are reserved at start-up), so a region is known by its first
//! byte and its length. A second counts only if the GPU read the region in
//! it: an idle second says nothing (the model would put a region nobody
//! reads in place). A region is planned once it has been counted
//! [`Learner::decide`]'s number of seconds and one placement had at least
//! four in five of them; else, and for regions never seen, it stays a copy.
//! Shader writes and CPU reads back, once seen, stay seen.
//!
//! The file is text, one region a line:
//!
//! ```text
//! victory-umem plan 1 <adapter>
//! <start hex> <bytes hex> <in place> <bar> <copy> <converted> <flags>
//! ```
//!
//! (flags: `w` shaders write it, `r` the CPU reads it back, `-` neither).
//! A file for another adapter kind, or that does not read, is begun again.

use std::collections::BTreeMap;

use crate::place::{Placement, Use};

/// Seconds a region must have been counted before it is planned.
pub const SECONDS: u32 = 10;

/// What was counted of one region.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Seconds the plan put it in place, in the BAR, copied, converted.
    pub seconds: [u32; 4],
    pub gpu_writes: bool,
    pub cpu_reads: bool,
}

impl Tally {
    fn total(&self) -> u64 {
        self.seconds.iter().copied().map(u64::from).sum()
    }
}

fn slot(p: Placement) -> usize {
    match p {
        Placement::InPlace => 0,
        Placement::Bar => 1,
        Placement::Copy => 2,
        Placement::Converted => 3,
    }
}

const ORDER: [Placement; 4] = [Placement::InPlace, Placement::Bar, Placement::Copy, Placement::Converted];

/// The counts, by (first byte, bytes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Learner {
    pub regions: BTreeMap<(u64, u64), Tally>,
}

/// The most regions a file keeps (the title makes some thousands).
const MOST: usize = 1 << 18;

impl Learner {
    /// One second of one region: its use and where the plan put it.
    pub fn note(&mut self, start: u64, bytes: u64, used: &Use, placement: Placement) {
        if bytes == 0 || start.checked_add(bytes).is_none() {
            return;
        }
        if used.gpu_read == 0 && !used.gpu_writes && !used.cpu_reads {
            return;
        }
        if self.regions.len() >= MOST && !self.regions.contains_key(&(start, bytes)) {
            return;
        }
        let t = self.regions.entry((start, bytes)).or_default();
        if used.gpu_read != 0 {
            t.seconds[slot(placement)] = t.seconds[slot(placement)].saturating_add(1);
        }
        t.gpu_writes |= used.gpu_writes;
        t.cpu_reads |= used.cpu_reads;
    }

    /// The plan: each region counted at least `seconds` seconds whose most
    /// frequent placement had four in five of them. A region shaders write
    /// or the CPU reads back is never put in the BAR (the CPU's reads of it
    /// would cross the bus), nor one shaders write in place on a discrete
    /// card (`unified`: they may be, as on the console).
    pub fn decide(&self, seconds: u32, unified: bool) -> Plan {
        let mut regions = BTreeMap::new();
        for (&key, t) in &self.regions {
            let total = t.total();
            if total < u64::from(seconds.max(1)) {
                continue;
            }
            let best = (0..4).max_by_key(|&i| (t.seconds[i], std::cmp::Reverse(i))).unwrap_or(2);
            if u64::from(t.seconds[best]) * 5 < total * 4 {
                continue;
            }
            let p = ORDER[best];
            let allowed = match p {
                Placement::Bar => !t.gpu_writes && !t.cpu_reads,
                Placement::InPlace => unified || !t.gpu_writes,
                _ => true,
            };
            if allowed && p != Placement::Copy {
                regions.insert(key, p);
            }
        }
        Plan { regions }
    }

    /// Applies the current adapter's BAR budget to choices learned across runs.
    pub fn decide_for(&self, seconds: u32, adapter: &crate::place::Adapter) -> Plan {
        let mut plan = self.decide(seconds, adapter.is_unified());
        let mut bar: Vec<_> = plan.regions.iter().filter_map(|(&key, &p)| {
            (p == Placement::Bar).then_some(key)
        }).collect();
        bar.sort_by_key(|key| (std::cmp::Reverse(self.regions[key].seconds[slot(Placement::Bar)]), *key));
        let mut room = adapter.bar_bytes;
        for key in bar {
            let charge = crate::place::bar_charge(key.1);
            if charge <= room {
                room -= charge;
            } else {
                plan.regions.remove(&key);
            }
        }
        plan
    }

    pub fn to_text(&self, adapter: &str) -> String {
        let mut out = format!("victory-umem plan 1 {adapter}\n");
        for (&(start, bytes), t) in &self.regions {
            let flags = match (t.gpu_writes, t.cpu_reads) {
                (false, false) => "-",
                (true, false) => "w",
                (false, true) => "r",
                (true, true) => "wr",
            };
            let [a, b, c, d] = t.seconds;
            out.push_str(&format!("{start:x} {bytes:x} {a} {b} {c} {d} {flags}\n"));
        }
        out
    }

    /// A file's counts, if it is one for `adapter`; lines that do not read
    /// are passed over.
    pub fn from_text(text: &str, adapter: &str) -> Option<Learner> {
        let mut lines = text.lines();
        let head = lines.next()?;
        if head.trim() != format!("victory-umem plan 1 {adapter}") {
            return None;
        }
        let mut regions = BTreeMap::new();
        for line in lines {
            let f: Vec<&str> = line.split_whitespace().collect();
            let [start, bytes, a, b, c, d, flags] = f[..] else { continue };
            let (Ok(start), Ok(bytes)) = (u64::from_str_radix(start, 16), u64::from_str_radix(bytes, 16)) else { continue };
            let n: Vec<u32> = [a, b, c, d].iter().filter_map(|v| v.parse().ok()).collect();
            let Ok(seconds) = <[u32; 4]>::try_from(n) else { continue };
            if regions.len() < MOST && bytes != 0 && start.checked_add(bytes).is_some() {
                regions.insert((start, bytes), Tally { seconds, gpu_writes: flags.contains('w'), cpu_reads: flags.contains('r') });
            }
        }
        Some(Learner { regions })
    }
}

/// Where planned regions live; a region not in it is copied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub regions: BTreeMap<(u64, u64), Placement>,
}

impl Plan {
    pub fn get(&self, start: u64, bytes: u64) -> Option<Placement> {
        self.regions.get(&(start, bytes)).copied()
    }

    /// Regions and bytes planned in place and in the BAR.
    pub fn counts(&self) -> [(usize, u64); 2] {
        let mut out = [(0, 0); 2];
        for (&(_, bytes), &p) in &self.regions {
            let i = match p {
                Placement::InPlace => 0,
                Placement::Bar => 1,
                _ => continue,
            };
            out[i].0 += 1;
            out[i].1 += bytes;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Kind;

    fn used(gpu_read: u64, gpu_writes: bool) -> Use {
        Use { kind: Kind::Buffer, bytes: 4096, cpu_written: 4096, gpu_read, gpu_writes, cpu_reads: false }
    }

    #[test]
    fn idle_seconds_say_nothing() {
        let mut l = Learner::default();
        for _ in 0..100 {
            l.note(0x1000, 4096, &used(0, false), Placement::InPlace);
        }
        assert!(l.regions.is_empty());
        assert!(l.decide(SECONDS, false).regions.is_empty());
    }

    #[test]
    fn writes_seen_without_a_read_veto_a_persisted_placement() {
        let mut learner = Learner::default();
        for _ in 0..SECONDS {
            learner.note(0x10000, 4096, &used(4096, false), Placement::InPlace);
        }
        learner.note(0x10000, 4096, &used(0, true), Placement::Copy);
        let file = learner.to_text("discrete");
        let learner = Learner::from_text(&file, "discrete").unwrap();
        assert_eq!(learner.regions[&(0x10000, 4096)].total(), u64::from(SECONDS));
        assert_eq!(learner.decide_for(SECONDS, &crate::place::Adapter::discrete()).get(0x10000, 4096), None);
    }

    #[test]
    fn bar_choices_learned_at_different_times_share_the_current_budget() {
        let mut learner = Learner::default();
        for _ in 0..SECONDS {
            learner.note(0x10000, 4096, &used(4096, false), Placement::Bar);
            learner.note(0x20000, 4096, &used(4096, false), Placement::Bar);
        }
        learner.note(0x20000, 4096, &used(4096, false), Placement::Bar);
        let mut adapter = crate::place::Adapter::discrete();
        assert!(learner.decide_for(SECONDS, &adapter).regions.is_empty());
        adapter.bar_bytes = 1 << 16;
        let plan = learner.decide_for(SECONDS, &adapter);
        assert_eq!(plan.get(0x10000, 4096), None);
        assert_eq!(plan.get(0x20000, 4096), Some(Placement::Bar));
    }

    #[test]
    fn a_region_is_planned_once_seen_long_and_steadily_enough() {
        let mut l = Learner::default();
        for i in 0..SECONDS {
            l.note(0x1000, 4096, &used(4096, false), Placement::InPlace);
            // Half the time hot: never four in five.
            l.note(0x9000, 4096, &used(4096, false), if i % 2 == 0 { Placement::Bar } else { Placement::InPlace });
        }
        for _ in 0..SECONDS - 1 {
            l.note(0x20000, 4096, &used(4096, false), Placement::Bar);
        }
        let plan = l.decide(SECONDS, false);
        assert_eq!(plan.get(0x1000, 4096), Some(Placement::InPlace));
        assert_eq!(plan.get(0x9000, 4096), None);
        // Nine seconds: not yet.
        assert_eq!(plan.get(0x20000, 4096), None);
        // Another length is another region.
        assert_eq!(plan.get(0x1000, 8192), None);
        assert_eq!(plan.counts(), [(1, 4096), (0, 0)]);
    }

    #[test]
    fn shader_writes_once_seen_keep_a_region_out_of_place_and_the_bar() {
        let mut l = Learner::default();
        l.note(0x1000, 4096, &used(4096, true), Placement::Copy);
        for _ in 0..50 {
            l.note(0x1000, 4096, &used(4096, false), Placement::InPlace);
            l.note(0x8000, 4096, &used(4096, false), Placement::Bar);
        }
        l.note(0x8000, 4096, &Use { cpu_reads: true, ..used(4096, false) }, Placement::Bar);
        assert_eq!(l.decide(SECONDS, false).get(0x1000, 4096), None);
        assert_eq!(l.decide(SECONDS, false).get(0x8000, 4096), None);
        // One memory: in place even so, as on the console.
        assert_eq!(l.decide(SECONDS, true).get(0x1000, 4096), Some(Placement::InPlace));
    }

    #[test]
    fn counts_outlive_the_run_for_the_same_adapter_only() {
        let mut l = Learner::default();
        for _ in 0..12 {
            l.note(0x34e1_0000, 0xa60_0000, &used(1, false), Placement::InPlace);
        }
        l.note(0x5000, 0x100, &used(1, true), Placement::Copy);
        let text = l.to_text("discrete");
        let back = Learner::from_text(&text, "discrete").unwrap();
        assert_eq!(back, l);
        assert_eq!(Learner::from_text(&text, "unified"), None);
        assert_eq!(Learner::from_text("nonsense", "discrete"), None);
        // A damaged line is passed over.
        let damaged = format!("{text}zz 10 1 2 3\n");
        assert_eq!(Learner::from_text(&damaged, "discrete").unwrap(), l);
    }
}
