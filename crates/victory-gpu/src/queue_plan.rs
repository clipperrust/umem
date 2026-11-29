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
        if self.textures.len() >= 16_384 && work.number % 256 == 0 {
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
}
