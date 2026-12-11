//! Sample GPU commands during play. Query storage travels with the recorded
//! host list and is read only at the existing submission completion point.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::Win32::Graphics::Direct3D12::{D3D12_QUERY_TYPE_TIMESTAMP, ID3D12GraphicsCommandList};

use super::{HostList, TimestampStorage};
use crate::gpu_passes::{Command, Costs, NativeCommand, cost_class, sample_after, sample_every};

const MAX_LISTS: usize = 64;
const MAX_COMMANDS: usize = 128;
const MAX_ROWS: usize = 12;
const MAX_ROWS_PER_NATIVE_PASS: usize = 4;

static PRESENTS: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static IN_USE: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicBool = AtomicBool::new(false);
static ADMITTED: Mutex<(u64, usize)> = Mutex::new((0, 0));
static RESULTS: Mutex<BTreeMap<u64, Sample>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
struct Sample {
    costs: Costs,
    lists: usize,
    omitted_lists: usize,
    omitted_commands: usize,
    timed_commands: usize,
    missing_results: usize,
}

fn native_only() -> bool {
    static NATIVE_ONLY: OnceLock<bool> = OnceLock::new();
    *NATIVE_ONLY.get_or_init(|| crate::switch::on("VICTORY_NATIVE_GPU_SAMPLE"))
}

pub(super) fn presented() {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| {
        crate::switch::on("VICTORY_GPU_PASS_TIMING")
            && !super::timing()
            && !crate::replay::record::on()
            && (!native_only() || *crate::native::mode() != crate::native::Mode::Off)
    }) {
        return;
    }
    static EVERY: OnceLock<u64> = OnceLock::new();
    let every = *EVERY.get_or_init(|| {
        sample_every(std::env::var("VICTORY_GPU_PASS_SAMPLE_EVERY").ok().as_deref())
    });
    let present = PRESENTS.fetch_add(1, Relaxed) + 1;
    let sample = sample_after(present, every);
    ACTIVE.store(sample.unwrap_or(0), Relaxed);
    if sample.is_some() {
        tracing::info!(after_present = present, "GPU pass sample started");
    }
}

struct Slot;

impl Slot {
    fn admit(present: u64) -> Option<Self> {
        if FAILED.load(Relaxed) {
            return None;
        }
        let mut admitted = ADMITTED.lock().unwrap_or_else(|e| e.into_inner());
        if ACTIVE.load(Relaxed) != present {
            return None;
        }
        if admitted.0 != present {
            *admitted = (present, 0);
        }
        if admitted.1 >= MAX_LISTS {
            return None;
        }
        IN_USE
            .fetch_update(Relaxed, Relaxed, |n| (n < MAX_LISTS).then_some(n + 1))
            .ok()?;
        admitted.1 += 1;
        Some(Self)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        IN_USE.fetch_sub(1, Relaxed);
    }
}

/// One bridge list that already has a completion fence. Its queries and
/// readback stay in the submission plan until that fence has completed.
pub(super) struct BridgePass {
    present: u64,
    kind: &'static str,
    storage: TimestampStorage,
    _slot: Slot,
}

impl BridgePass {
    pub(super) fn begin(list: &ID3D12GraphicsCommandList, kind: &'static str) -> Option<Self> {
        let present = ACTIVE.load(Relaxed);
        if present == 0 || native_only() {
            return None;
        }
        let Some(pass) = Slot::admit(present).and_then(|slot| {
            let storage = super::make_timestamp_storage(2)?;
            Some(Self { present, kind, storage, _slot: slot })
        }) else {
            RESULTS.lock().unwrap_or_else(|e| e.into_inner())
                .entry(present).or_default().omitted_lists += 1;
            return None;
        };
        // SAFETY: the caller's open list and our timestamp heap.
        unsafe { list.EndQuery(&pass.storage.0, D3D12_QUERY_TYPE_TIMESTAMP, 0) };
        Some(pass)
    }

    pub(super) fn end(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: the same open list that recorded the first timestamp.
        unsafe {
            list.EndQuery(&self.storage.0, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&self.storage.0, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.storage.1, 0);
        }
    }

    pub(super) fn complete(self) {
        let stamps = super::read_timestamps(&self.storage.1, 2);
        let mut results = RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        let sample = results.entry(self.present).or_default();
        sample.lists += 1;
        if let Some(stamps) = stamps
            && sample.costs.add(Command {
                kind: self.kind,
                shaders: "memory bridge".into(),
                native: None,
            }, stamps[0], stamps[1])
        {
            sample.timed_commands += 1;
        } else {
            sample.missing_results += 1;
        }
    }
}

struct Recording {
    present: u64,
    storage: TimestampStorage,
    commands: Vec<Command>,
    skipped: usize,
    collected: bool,
    _slot: Slot,
}

impl Recording {
    fn new(present: u64) -> Option<Self> {
        let slot = Slot::admit(present)?;
        let storage = super::make_timestamp_storage((2 * MAX_COMMANDS) as u32).or_else(|| {
            if !FAILED.swap(true, Relaxed) {
                tracing::warn!("GPU pass sampling could not allocate timestamp storage");
            }
            None
        })?;
        Some(Self {
            present,
            storage,
            commands: Vec::new(),
            skipped: 0,
            collected: false,
            _slot: slot,
        })
    }
}

#[derive(Default)]
pub(super) struct ListPasses {
    attempted: u64,
    recording: Option<Recording>,
}

pub(crate) struct Pass<'a> {
    list: &'a HostList,
    state: MutexGuard<'a, ListPasses>,
    end: u32,
}

impl Pass<'_> {
    /// The small sky dispatch is the first native recording candidate. Log
    /// the binding layout once per shader group, without dumping resources.
    pub(crate) fn describe_bindings(&self, describe: impl FnOnce() -> String) {
        let Some(command) = self.state.recording.as_ref().and_then(|r| r.commands.last()) else {
            return;
        };
        if !command.native.is_some_and(|native| native.pass == "sky-constants") {
            return;
        }
        static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let fresh = {
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            seen.len() < 8 && !seen.contains(&command.shaders) && seen.insert(command.shaders.clone())
        };
        if fresh {
            tracing::info!(shaders = command.shaders, roots = %describe(), "native renderer sky bindings");
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        if let Some(recording) = self.state.recording.as_ref() {
            self.list.write_timestamp(&recording.storage.0, self.end);
        }
    }
}

impl HostList {
    pub(crate) fn gpu_pass<'list, 'label>(
        &'list self,
        kind: &'static str,
        size: [u32; 3],
        shader_group: impl FnOnce() -> Option<&'label str>,
    ) -> Option<Pass<'list>> {
        let present = ACTIVE.load(Relaxed);
        if present == 0 {
            return None;
        }
        let native = if native_only() {
            if cost_class(kind) != "title" {
                return None;
            }
            Some(NativeCommand { pass: crate::native::recorded_name()?, size })
        } else {
            None
        };
        let mut state = self
            .pass_spans
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.recording.is_none() && state.attempted != present {
            state.attempted = present;
            state.recording = Recording::new(present);
            if state.recording.is_none() {
                RESULTS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(present)
                    .or_default()
                    .omitted_lists += 1;
            }
        }
        let recording = state
            .recording
            .as_mut()
            .filter(|rec| rec.present == present)?;
        if recording.commands.len() == MAX_COMMANDS {
            recording.skipped += 1;
            return None;
        }
        let start = (recording.commands.len() * 2) as u32;
        recording.commands.push(Command {
            kind,
            shaders: shader_group().unwrap_or("unknown shaders").to_owned(),
            native,
        });
        self.write_timestamp(&recording.storage.0, start);
        Some(Pass {
            list: self,
            state,
            end: start + 1,
        })
    }

    pub(super) fn resolve_gpu_passes(&self) {
        let Some(state) = self.pass_spans.get() else {
            return;
        };
        let state = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(recording) = &state.recording
            && !recording.commands.is_empty()
        {
            self.resolve_timestamps(&recording.storage, (2 * recording.commands.len()) as u32);
        }
    }

    pub(super) fn collect_gpu_passes(&self) {
        let Some(state) = self.pass_spans.get() else {
            return;
        };
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(recording) = state.recording.as_mut().filter(|rec| !rec.collected) else {
            return;
        };
        // Repeated executions write to the same timestamp slots. Count the
        // first completed readout once, even when a list is named twice.
        recording.collected = true;
        let count = recording.commands.len();
        let stamps = super::read_timestamps(&recording.storage.1, 2 * count);
        let mut results = RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        let sample = results.entry(recording.present).or_default();
        sample.lists += 1;
        sample.omitted_commands += recording.skipped;
        let Some(stamps) = stamps else {
            sample.missing_results += count;
            return;
        };
        for (command, pair) in recording.commands.drain(..).zip(stamps.chunks_exact(2)) {
            if sample.costs.add(command, pair[0], pair[1]) {
                sample.timed_commands += 1;
            } else {
                sample.missing_results += 1;
            }
        }
    }

    pub(super) fn reset_gpu_passes(&self) {
        if let Some(state) = self.pass_spans.get() {
            *state.lock().unwrap_or_else(|e| e.into_inner()) = ListPasses::default();
        }
    }
}

pub(super) fn report() {
    if PRESENTS.load(Relaxed) == 0 {
        return;
    }
    let samples = std::mem::take(&mut *RESULTS.lock().unwrap_or_else(|e| e.into_inner()));
    if samples.is_empty() {
        return;
    }
    let frequency = super::host().and_then(super::Host::timestamp_frequency);
    for (present, sample) in samples {
        tracing::info!(
            after_present = present,
            lists = sample.lists,
            timed_commands = sample.timed_commands,
            omitted_lists = sample.omitted_lists,
            omitted_commands = sample.omitted_commands,
            missing_results = sample.missing_results,
            native_only = native_only(),
            "GPU pass sample coverage"
        );
        let Some(frequency) = frequency else {
            tracing::warn!("GPU pass sample has no timestamp frequency");
            return;
        };
        let ms = |ticks: u64| ticks as f64 * 1000.0 / frequency as f64;
        let ranked = sample.costs.ranked();
        if native_only() {
            let mut rows = BTreeMap::<&str, usize>::new();
            for (command, cost) in ranked {
                let Some(native) = command.native else { continue };
                let rank = rows.entry(native.pass).or_default();
                *rank += 1;
                if *rank <= MAX_ROWS_PER_NATIVE_PASS {
                    tracing::info!(
                        after_present = present,
                        pass = native.pass,
                        rank = *rank,
                        kind = command.kind,
                        shaders = command.shaders,
                        size = ?native.size,
                        commands = cost.commands,
                        total_gpu_ms = ms(cost.ticks),
                        longest_gpu_ms = ms(cost.longest),
                        "native renderer GPU command"
                    );
                }
            }
            continue;
        }
        for class in ["bridge", "title"] {
            let mut total = 0u64;
            let mut commands = 0u64;
            for (_, cost) in ranked.iter().filter(|(command, _)| cost_class(command.kind) == class) {
                total = total.saturating_add(cost.ticks);
                commands += cost.commands;
            }
            if commands != 0 {
                tracing::info!(after_present = present, class, commands, total_gpu_ms = ms(total), "GPU pass class cost");
            }
        }
        for (rank, (Command { kind, shaders, .. }, cost)) in ranked.into_iter().take(MAX_ROWS).enumerate() {
            tracing::info!(
                after_present = present,
                rank = rank + 1,
                kind,
                class = cost_class(kind),
                shaders,
                commands = cost.commands,
                total_gpu_ms = ms(cost.ticks),
                longest_gpu_ms = ms(cost.longest),
                "GPU pass cost"
            );
        }
    }
}
