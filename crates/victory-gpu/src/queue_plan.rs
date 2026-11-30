//! Diagnostic two-queue planner adapted from VIctory-TUFF's `host/two_queues.rs`.
//! The plan models dependencies without changing host command lists or fences.

use std::collections::HashMap;

pub(crate) const COMPUTE: u32 = 2;
const COMPUTE_STATES: u32 = 0x1 | 0x8 | 0x40 | 0x200 | 0x400 | 0x800 | 0x40_0000;
const PIXEL_READ: u32 = 0x80;
const NON_PIXEL_READ: u32 = 0x40;

pub(crate) fn compute_texture_state(state: u32) -> bool {
    let state = if state & NON_PIXEL_READ != 0 {
        state & !PIXEL_READ
    } else {
        state
    };
    state & !COMPUTE_STATES == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Queue {
    Direct,
    Compute,
}

impl Queue {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dependency {
    Texture,
    Transition,
    SharedWork,
}

/// What the planner made of one submission, kept with its GPU stamps so its
/// card time can be added up by kind ([`CardCosts`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Not sent to the title's compute queue.
    NotCompute,
    /// Compute work that may not run on a compute queue (its states).
    Ineligible,
    /// Could move with no new wait: the best async-compute candidates.
    Free,
    /// Could move, but behind a wait of this kind.
    Waits(Dependency),
}

impl Verdict {
    const KINDS: usize = 6;

    fn index(self) -> usize {
        match self {
            Verdict::NotCompute => 0,
            Verdict::Ineligible => 1,
            Verdict::Free => 2,
            Verdict::Waits(Dependency::Texture) => 3,
            Verdict::Waits(Dependency::Transition) => 4,
            Verdict::Waits(Dependency::SharedWork) => 5,
        }
    }

    fn name(i: usize) -> &'static str {
        ["not compute", "ineligible", "no new wait", "texture wait", "transition wait", "shared-work wait"][i]
    }

    // Only diagnostics builds stamp submissions to read card time from.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    fn candidate(self) -> bool {
        matches!(self, Verdict::Free | Verdict::Waits(_))
    }
}

/// One compute submission's place: the title's compute submissions are
/// counted from 0 in each frame, which names the same pass frame after
/// frame while the scene's work stays the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tag {
    pub(crate) verdict: Verdict,
    pub(crate) ordinal: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cost {
    count: u64,
    ms: f64,
    longest: f64,
}

impl Cost {
    fn add(&mut self, ms: f64) {
        self.count += 1;
        self.ms += ms;
        self.longest = self.longest.max(ms);
    }
}

/// Card time by verdict, and by candidate pass (its frame ordinal and last
/// verdict), since the last report.
#[derive(Default)]
pub(crate) struct CardCosts {
    by_kind: [Cost; Verdict::KINDS],
    by_pass: HashMap<u16, (Verdict, Cost)>,
}

impl CardCosts {
    /// A stamped submission took `ms` on the card. A bad stamp (negative or
    /// absurd) counts nowhere.
    // Only diagnostics builds stamp submissions to read card time from.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) fn add(&mut self, tag: Tag, ms: f64) {
        if !ms.is_finite() || !(0.0..1000.0).contains(&ms) {
            return;
        }
        self.by_kind[tag.verdict.index()].add(ms);
        if tag.verdict.candidate() {
            let pass = self.by_pass.entry(tag.ordinal).or_insert((tag.verdict, Cost::default()));
            pass.0 = tag.verdict;
            pass.1.add(ms);
        }
    }

    /// The report over `frames`, then cleared: card ms per frame by verdict,
    /// then the `top` candidate passes by card ms per frame.
    pub(crate) fn lines(&mut self, frames: f64, top: usize) -> Vec<String> {
        let frames = frames.max(1.0);
        let mut out = Vec::new();
        let kinds: Vec<String> = self
            .by_kind
            .iter()
            .enumerate()
            .filter(|(_, c)| c.count > 0)
            .map(|(i, c)| format!("{} {:.2} ms ({} subs)", Verdict::name(i), c.ms / frames, c.count))
            .collect();
        if kinds.is_empty() {
            return out;
        }
        out.push(format!("async compute card time per frame: {}", kinds.join(", ")));
        let mut passes: Vec<_> = self.by_pass.iter().collect();
        passes.sort_by(|a, b| b.1.1.ms.total_cmp(&a.1.1.ms).then(a.0.cmp(b.0)));
        for (ordinal, (verdict, cost)) in passes.into_iter().take(top) {
            out.push(format!(
                "async compute candidate: compute submission #{ordinal} of the frame, {:.2} ms per frame, {:.2} ms each on average, longest {:.2} ms, {}",
                cost.ms / frames,
                cost.ms / cost.count as f64,
                cost.longest,
                Verdict::name(verdict.index())
            ));
        }
        *self = CardCosts::default();
        out
    }
}

pub(crate) struct Submission<'a> {
    pub(crate) number: u64,
    pub(crate) compute: bool,
    /// A transition must first run on the direct queue.
    pub(crate) transition: bool,
    /// Work whose accesses the plan cannot order by texture identity alone.
    pub(crate) shared: bool,
    pub(crate) textures: &'a [usize],
}

#[derive(Clone, Copy)]
struct Signal {
    number: u64,
    queue: Queue,
}

#[derive(Default)]
pub(crate) struct Plan {
    last: [Option<Signal>; 2],
    shared: [Option<Signal>; 2],
    waited: [u64; 2],
    textures: HashMap<usize, Signal>,
}

impl Plan {
    pub(crate) fn place(&mut self, work: Submission<'_>, finished: u64) -> Option<Dependency> {
        let queue = if work.compute {
            Queue::Compute
        } else {
            Queue::Direct
        };
        let here = queue.index();
        let other = 1 - here;
        let mut latest = finished.max(self.waited[here]);
        let mut dependency = None;
        let mut behind = |signal: Option<Signal>, reason| {
            if let Some(signal) = signal
                && signal.queue != queue
                && signal.number > latest
            {
                latest = signal.number;
                dependency = Some(reason);
            }
        };
        for texture in work.textures {
            behind(self.textures.get(texture).copied(), Dependency::Texture);
        }
        behind(self.shared[other], Dependency::SharedWork);
        if work.shared {
            behind(self.last[other], Dependency::SharedWork);
        }
        self.waited[here] = latest;

        let signal = Signal {
            number: work.number,
            queue,
        };
        self.last[here] = Some(signal);
        if work.shared || work.transition {
            self.shared[here] = Some(signal);
        }
        // Resource identities may be reused after retirement. Prune retired
        // entries occasionally instead of walking the map on every submit.
        if self.textures.len() >= 16_384 && work.number.is_multiple_of(256) {
            self.textures.retain(|_, signal| signal.number > finished);
        }
        for &texture in work.textures {
            self.textures.insert(texture, signal);
        }
        if work.transition {
            Some(Dependency::Transition)
        } else {
            dependency
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submit(number: u64, compute: bool, textures: &[usize]) -> Submission<'_> {
        Submission {
            number,
            compute,
            transition: false,
            shared: false,
            textures,
        }
    }

    #[test]
    fn independent_work_can_overlap_and_a_wait_is_reused() {
        let mut plan = Plan::default();
        assert_eq!(plan.place(submit(1, false, &[1, 2]), 0), None);
        assert_eq!(plan.place(submit(2, true, &[3]), 0), None);
        assert_eq!(
            plan.place(submit(3, true, &[1]), 0),
            Some(Dependency::Texture)
        );
        assert_eq!(plan.place(submit(4, true, &[2]), 0), None);
    }

    #[test]
    fn shared_work_orders_both_directions_until_it_finishes() {
        let mut plan = Plan::default();
        plan.place(submit(1, true, &[]), 0);
        let barrier = Submission {
            shared: true,
            ..submit(2, false, &[])
        };
        assert_eq!(plan.place(barrier, 0), Some(Dependency::SharedWork));
        assert_eq!(
            plan.place(submit(3, true, &[]), 0),
            Some(Dependency::SharedWork)
        );
        let barrier = Submission {
            shared: true,
            ..submit(4, false, &[])
        };
        assert_eq!(plan.place(barrier, 3), None);
        assert_eq!(plan.place(submit(5, true, &[]), 4), None);
    }

    #[test]
    fn compute_requires_compatible_texture_states_and_counts_handoffs() {
        assert!(compute_texture_state(NON_PIXEL_READ | PIXEL_READ));
        assert!(!compute_texture_state(PIXEL_READ));
        assert!(!compute_texture_state(0x4)); // Render target.
        let work = Submission {
            transition: true,
            ..submit(1, true, &[1])
        };
        assert_eq!(Plan::default().place(work, 0), Some(Dependency::Transition));
    }

    #[test]
    fn card_time_is_added_by_verdict_and_candidates_ranked_by_cost() {
        let mut costs = CardCosts::default();
        let tag = |verdict, ordinal| Tag { verdict, ordinal };
        for _ in 0..2 {
            costs.add(tag(Verdict::NotCompute, 0), 10.0);
            costs.add(tag(Verdict::Ineligible, 0), 1.0);
            costs.add(tag(Verdict::Free, 3), 4.0);
            costs.add(tag(Verdict::Waits(Dependency::Texture), 1), 0.5);
        }
        // Bad stamps count nowhere.
        costs.add(tag(Verdict::Free, 3), -1.0);
        costs.add(tag(Verdict::Free, 3), f64::NAN);
        costs.add(tag(Verdict::Free, 3), 5000.0);
        let lines = costs.lines(2.0, 1);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("not compute 10.00 ms (2 subs)"), "{lines:?}");
        assert!(lines[0].contains("no new wait 4.00 ms (2 subs)"), "{lines:?}");
        assert!(lines[0].contains("texture wait 0.50 ms"), "{lines:?}");
        // Only the most expensive candidate, with its own verdict.
        assert!(lines[1].contains("#3 of the frame, 4.00 ms per frame, 4.00 ms each"), "{lines:?}");
        assert!(lines[1].ends_with("no new wait"), "{lines:?}");
        // The report clears what it reported.
        assert!(costs.lines(1.0, 5).is_empty());
    }

    #[test]
    fn a_pass_keeps_its_latest_verdict() {
        let mut costs = CardCosts::default();
        costs.add(Tag { verdict: Verdict::Free, ordinal: 0 }, 1.0);
        costs.add(Tag { verdict: Verdict::Waits(Dependency::SharedWork), ordinal: 0 }, 1.0);
        let lines = costs.lines(1.0, 5);
        assert!(lines[1].contains("2.00 ms per frame, 1.00 ms each"), "{lines:?}");
        assert!(lines[1].ends_with("shared-work wait"), "{lines:?}");
    }
}
