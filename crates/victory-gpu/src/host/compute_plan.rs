use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::HostList;
use crate::queue_plan::{CardCosts, COMPUTE, Dependency, Plan, Submission, Tag, Verdict, compute_texture_state};

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("VICTORY_ASYNC_QUEUE").is_some_and(|mode| mode == "plan"))
}

static TILE_UPDATES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn tile_mapped() {
    if enabled() {
        TILE_UPDATES.fetch_add(1, Relaxed);
    }
}

pub(super) struct Probe {
    requested_compute: bool,
    eligible: bool,
    transition: bool,
    shared: bool,
    textures: Vec<usize>,
}

impl Probe {
    // Take the states before the direct-queue preludes change them.
    pub(super) fn new(kind: Option<u32>, lists: &[&HostList]) -> Self {
        let requested_compute = kind == Some(COMPUTE);
        let mut probe = Self {
            requested_compute,
            eligible: requested_compute,
            transition: false,
            shared: kind.is_none(),
            textures: Vec::new(),
        };
        for list in lists {
            let states = list.states.lock().unwrap_or_else(|e| e.into_inner());
            for (&key, (first, last, texture)) in states.iter() {
                probe.textures.push(key);
                probe.eligible &= compute_texture_state(*first) && compute_texture_state(*last);
                probe.transition |= !compute_texture_state(texture.state.load(Relaxed));
            }
            drop(states);
            probe.eligible &= list
                .twins
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty();
            let deferred = list.deferred();
            probe.shared |= !deferred.writes.is_empty()
                || !deferred.texture_backs.is_empty()
                || !deferred.backs.is_empty();
        }
        probe.textures.sort_unstable();
        probe.textures.dedup();
        probe
    }

    /// Plans the submission and says what was made of it, for its card
    /// time ([`card_time`]).
    pub(super) fn record(self, number: u64, finished: u64, shared: bool, had_uploads: bool) -> Tag {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = state.get_or_insert_with(State::default);
        let tiles = TILE_UPDATES.load(Relaxed);
        let work = Submission {
            number,
            compute: self.eligible,
            transition: self.eligible && self.transition,
            shared: self.shared || shared || had_uploads || tiles != state.tiles,
            textures: &self.textures,
        };
        state.tiles = tiles;
        let dependency = state.plan.place(work, finished);
        let frame = crate::frame::current();
        if frame != state.frame {
            (state.frame, state.ordinal) = (frame, 0);
        }
        let ordinal = state.ordinal;
        let verdict = match (self.requested_compute, self.eligible, dependency) {
            (false, _, _) => Verdict::NotCompute,
            (true, false, _) => Verdict::Ineligible,
            (true, true, None) => Verdict::Free,
            (true, true, Some(wait)) => Verdict::Waits(wait),
        };
        if self.requested_compute {
            state.ordinal = state.ordinal.saturating_add(1);
        }
        let stats = &mut state.stats;
        stats.total += 1;
        if self.requested_compute {
            stats.compute += 1;
            if self.eligible {
                stats.eligible += 1;
                match dependency {
                    None => stats.without_wait += 1,
                    Some(Dependency::Texture) => stats.texture_wait += 1,
                    Some(Dependency::Transition) => stats.transition_wait += 1,
                    Some(Dependency::SharedWork) => stats.shared_wait += 1,
                }
            }
        }
        Tag { verdict, ordinal }
    }
}

/// Card time of stamped submissions by verdict (`VICTORY_CARD_SPANS=1`
/// beside `VICTORY_ASYNC_QUEUE=plan`, diagnostics builds).
static COSTS: Mutex<Option<CardCosts>> = Mutex::new(None);

/// A submission planned as `tag` took `ms` on the card.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(super) fn card_time(tag: Tag, ms: f64) {
    COSTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(CardCosts::default).add(tag, ms);
}

#[derive(Default)]
struct Stats {
    total: u64,
    compute: u64,
    eligible: u64,
    without_wait: u64,
    texture_wait: u64,
    transition_wait: u64,
    shared_wait: u64,
}

#[derive(Default)]
struct State {
    plan: Plan,
    stats: Stats,
    tiles: u64,
    /// The frame being counted, and its compute submissions so far.
    frame: u64,
    ordinal: u16,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub(super) fn report(frames: f64) {
    if !enabled() {
        return;
    }
    let stats = STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .map(|state| std::mem::take(&mut state.stats));
    if let Some(stats) = stats.filter(|stats| stats.total > 0) {
        tracing::info!(
            frames,
            submissions = stats.total,
            game_compute = stats.compute,
            candidates = stats.eligible,
            without_new_wait = stats.without_wait,
            texture_wait = stats.texture_wait,
            transition_wait = stats.transition_wait,
            shared_work_wait = stats.shared_wait,
            "async compute plan (VICTORY_ASYNC_QUEUE=plan)"
        );
    }
    let lines = COSTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|costs| costs.lines(frames, 5));
    for line in lines.into_iter().flatten() {
        tracing::info!("{line}");
    }
}
