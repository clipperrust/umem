use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::HostList;
use crate::queue_plan::{COMPUTE, Dependency, Plan, Submission, compute_texture_state};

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

    pub(super) fn record(self, number: u64, finished: u64, shared: bool, had_uploads: bool) {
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
    }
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
}
