//! Steps 1-4 of `docs/unified-memory.md` (`VICTORY_UMEM`; off without it).
//!
//! `shadow`: every host copy of title memory ([`crate::shadow`]) is a
//! region of `victory_umem`'s, counted as it is used: the bytes a
//! submission reads of it (each refresh's range), the bytes its refreshes
//! copied because the title wrote them, and whether shaders write it. Once
//! a second the plan places every region on this PC's adapter and its cost
//! is set against today's (every copy a copy); every ten seconds a line
//! says what the plan would hold and move. Nothing is placed. The plan's
//! verdicts are learned ([`victory_umem::plan::Learner`]) and kept in the
//! cache folder's `umem` directory, written once a minute and accumulated
//! separately for synchronous and asynchronous submissions.
//!
//! `place`: the same, and a copy the learned plan names is made where it
//! says when the title's buffer or window is first used: in place (the
//! card reads the title's bytes where they lie, nothing copied or watched:
//! steps 2 and 3, on one memory and on discrete cards alike) or in the
//! card's memory filled by the CPU through a resizable BAR (step 4). A
//! region the plan does not name, or that cannot be put there, is copied
//! as before. The first run with it learns; the plan is applied from the
//! run after (a region must have been counted ten seconds, one placement
//! in four of five of them).
//!
//! Cost: two relaxed atomic additions per refresh of a copy, a map insert
//! per copy made, a pass over the copies once a second and a file of a few
//! hundred KB a minute.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use victory_umem::place::{Adapter, Cost, Kind, Placement};
use victory_umem::plan::{Learner, Plan, SECONDS};
use victory_umem::regions::{Comparison, Region, RegionSet};

/// `VICTORY_UMEM`: 0 off, 1 `shadow`, 2 `place`.
fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = match std::env::var("VICTORY_UMEM").as_deref().map(str::trim) {
            Ok("shadow") => 1,
            Ok("place") => 2,
            Err(_) if low_memory_default() => {
                tracing::info!("unified memory: on by default with VICTORY_LOW_MEMORY=1 (VICTORY_UMEM=off turns it off)");
                2
            }
            _ => 0,
        };
        match mode {
            1 => tracing::info!("unified memory shadow mode on: the plan is counted and learned beside the copies, nothing is placed"),
            2 => tracing::info!("unified memory: the learned plan is applied (VICTORY_UMEM=place), and counted and learned further"),
            _ => {}
        }
        mode
    })
}

/// Unified memory's default on a 16 GB PC (`VICTORY_LOW_MEMORY=1`), outside
/// the safe preset: a Test 2 on a 16 GB laptop held 5 GB of copies of title
/// memory in the PC's memory beside the title's own and paged to a stop.
/// Placing lets the card read what the plan names where it lies; the first
/// run learns, the runs after apply.
fn low_memory_default() -> bool {
    crate::residency::low_memory_enabled() && std::env::var_os("VICTORY_SAFE").is_none_or(|v| v != "1")
}

/// Whether the copies are counted (shadow mode or placing).
pub(crate) fn on() -> bool {
    mode() > 0
}

/// Apply placements, including allocation-time sharing of engine-owned uploads.
pub(crate) fn applying() -> bool {
    mode() == 2
}

/// Where the learned plans are kept (the runtime sets it; none: nothing
/// is kept, and nothing is placed).
static PLAN_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();

/// See [`PLAN_DIR`].
pub fn use_plan_dir(dir: std::path::PathBuf) {
    let _ = PLAN_DIR.set(dir);
}

/// [`PLAN_DIR`], if the runtime set it.
pub(crate) fn plan_dir() -> Option<&'static std::path::Path> {
    PLAN_DIR.get().map(std::path::PathBuf::as_path)
}

/// The adapter's kind, as the plan file is named by it.
fn adapter_name(a: &Adapter) -> &'static str {
    if a.is_unified() {
        "unified"
    } else if a.bar_bytes > 0 {
        "discrete-bar"
    } else {
        "discrete"
    }
}

fn plan_file() -> Option<std::path::PathBuf> {
    let suffix = if crate::host::late() { "-async" } else { "" };
    Some(PLAN_DIR.get()?.join(format!("plan-{}{suffix}.txt", adapter_name(&adapter()))))
}

/// The plan learned by earlier runs, read once (at the first copy made
/// with `place`).
fn plan() -> &'static Plan {
    static PLAN: OnceLock<Plan> = OnceLock::new();
    PLAN.get_or_init(|| {
        let a = adapter();
        let learned = plan_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| Learner::from_text(&t, adapter_name(&a)))
            .unwrap_or_default();
        let plan = learned.decide_for(SECONDS, &a);
        let [inplace, bar] = plan.counts();
        tracing::info!(
            learned = learned.regions.len(),
            "unified memory plan ({}): {} regions ({} MB) in place, {} ({} MB) in the BAR; the rest copied",
            adapter_name(&a),
            inplace.0,
            inplace.1 >> 20,
            bar.0,
            bar.1 >> 20
        );
        plan
    })
}

/// Where the learned plan puts title memory `[start, start + len)`, with
/// `place` on: in place or in the BAR; `None`: a copy.
pub(crate) fn planned(start: u64, len: u64) -> Option<Placement> {
    if mode() < 2 {
        return None;
    }
    let p = plan().get(start, len)?;
    let at = if p == Placement::Bar { 1 } else { 0 };
    ASKED[at].fetch_add(1, Relaxed);
    Some(p)
}

/// Copies the plan named in place and in the BAR; of them, made so.
static ASKED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static MADE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

static LIVE_BYTES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static PEAK_BYTES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A successful placement, counted until the host buffer is dropped.
pub(crate) struct Applied {
    slot: usize,
    bytes: u64,
}

pub(crate) fn planned_made(bar: bool, bytes: u64) -> Applied {
    let slot = usize::from(bar);
    MADE[slot].fetch_add(1, Relaxed);
    let live = LIVE_BYTES[slot].fetch_add(bytes, Relaxed) + bytes;
    PEAK_BYTES[slot].fetch_max(live, Relaxed);
    Applied { slot, bytes }
}

impl Drop for Applied {
    fn drop(&mut self) {
        LIVE_BYTES[self.slot].fetch_sub(self.bytes, Relaxed);
    }
}

/// Buffer roles counted separately in the session report.
#[derive(Clone, Copy)]
pub(crate) enum BufferClass {
    Buffer,
    Window,
    ExactView,
    AddressBuffer,
    UploadArena,
}

impl BufferClass {
    const ALL: [Self; 5] = [Self::Buffer, Self::Window, Self::ExactView, Self::AddressBuffer, Self::UploadArena];

    fn name(self) -> &'static str {
        match self {
            Self::Buffer => "title_buffer",
            Self::Window => "title_window",
            Self::ExactView => "exact_view",
            Self::AddressBuffer => "address_buffer",
            Self::UploadArena => "command_upload",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Refusal {
    Async,
    Budget,
    MappingBusy,
    Scattered,
    Uncommitted,
    Host,
    GpuUploadUnavailable,
}

impl Refusal {
    const ALL: [Self; 7] = [
        Self::Async, Self::Budget, Self::MappingBusy, Self::Scattered,
        Self::Uncommitted, Self::Host, Self::GpuUploadUnavailable,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Async => "async_submission",
            Self::Budget => "in_place_budget",
            Self::MappingBusy => "mapping_busy",
            Self::Scattered => "noncontiguous_backing",
            Self::Uncommitted => "uncommitted_backing",
            Self::Host => "host_refused",
            Self::GpuUploadUnavailable => "gpu_upload_unavailable",
        }
    }
}

struct BackingTotals {
    live: [AtomicU64; 3],
    peak: [AtomicU64; 3],
    refused_bytes: [AtomicU64; Refusal::ALL.len()],
}

static BACKING: [BackingTotals; BufferClass::ALL.len()] = [const {
    BackingTotals {
        live: [const { AtomicU64::new(0) }; 3],
        peak: [const { AtomicU64::new(0) }; 3],
        refused_bytes: [const { AtomicU64::new(0) }; Refusal::ALL.len()],
    }
}; BufferClass::ALL.len()];

/// Requested backing sizes, counted for the lifetime of the shadow. A GPU
/// buffer's size here does not say whether Windows currently keeps it in VRAM.
pub(crate) struct Backing {
    class: BufferClass,
    bytes: [u64; 3],
}

impl Backing {
    pub(crate) fn new(class: BufferClass, host_copy: u64, gpu_copy: u64, shared: u64) -> Option<Self> {
        if !on() {
            return None;
        }
        let bytes = [host_copy, gpu_copy, shared];
        let totals = &BACKING[class as usize];
        for (i, bytes) in bytes.into_iter().enumerate().filter(|&(_, bytes)| bytes != 0) {
            let live = totals.live[i].fetch_add(bytes, Relaxed) + bytes;
            totals.peak[i].fetch_max(live, Relaxed);
        }
        Some(Self { class, bytes })
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        let totals = &BACKING[self.class as usize];
        for (i, bytes) in self.bytes.into_iter().enumerate().filter(|&(_, bytes)| bytes != 0) {
            totals.live[i].fetch_sub(bytes, Relaxed);
        }
    }
}

pub(crate) fn refused(class: BufferClass, reason: Refusal, bytes: u64) {
    BACKING[class as usize].refused_bytes[reason as usize].fetch_add(bytes, Relaxed);
}

fn report_backing() {
    for (class, totals) in BufferClass::ALL.into_iter().zip(&BACKING) {
        let [host_copy_bytes, gpu_copy_bytes, shared_bytes] = totals.live.each_ref().map(|n| n.load(Relaxed));
        let [peak_host_copy_bytes, peak_gpu_copy_bytes, peak_shared_bytes] = totals.peak.each_ref().map(|n| n.load(Relaxed));
        if peak_host_copy_bytes | peak_gpu_copy_bytes | peak_shared_bytes != 0 {
            tracing::info!(class = class.name(), host_copy_bytes, gpu_copy_bytes, shared_bytes,
                peak_host_copy_bytes, peak_gpu_copy_bytes, peak_shared_bytes, "UMEM buffer backing");
        }
        for (reason, bytes) in Refusal::ALL.into_iter().zip(&totals.refused_bytes) {
            let requested_bytes = bytes.load(Relaxed);
            if requested_bytes != 0 {
                tracing::info!(class = class.name(), reason = reason.name(), requested_bytes, "UMEM placement refusals");
            }
        }
    }
}

pub(crate) fn try_large_buffer() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    applying() && *ON.get_or_init(|| std::env::var_os("VICTORY_UMEM_LARGE_BUFFERS").is_some_and(|v| v == "1"))
}

/// The BAR's bytes the plan may give regions.
pub(crate) fn bar_bytes() -> u64 {
    adapter().bar_bytes
}

/// What runs have counted, read at the first tick and added to.
static LEARNER: Mutex<Option<Learner>> = Mutex::new(None);

static COPIES: RegionSet = RegionSet::new();
static ADAPTER: OnceLock<Adapter> = OnceLock::new();

/// What kind of PC this is, as the host found it at device creation.
pub(crate) fn set_adapter(adapter: Adapter) {
    let _ = ADAPTER.set(adapter);
}

fn adapter() -> Adapter {
    ADAPTER.get().copied().unwrap_or_else(Adapter::discrete)
}

pub(crate) fn discrete_adapter() -> bool {
    !adapter().is_unified()
}

/// A copy of `len` bytes of title memory at `start` was made (`id`: the
/// copy's number): its region, if shadow mode is on.
pub(crate) fn copy_made(id: u64, start: u64, len: u64) -> Option<Arc<Region>> {
    on().then(|| {
        let region = Region::new(start, len, Kind::Buffer, 16);
        region.allow_in_place(victory_umem::place::can_open_in_place(async_blocks_sharing(), false));
        COPIES.insert(id, region)
    })
}

/// The copy `id` was let go.
pub(crate) fn copy_gone(id: u64) {
    COPIES.remove(id);
}

/// What is summed between two lines of the log.
struct Period {
    started_ms: u64,
    frame: u64,
    seconds: u32,
    plan: Cost,
    today: Cost,
    last: Comparison,
}

static PERIOD: Mutex<Option<Period>> = Mutex::new(None);
/// Seconds between two lines.
const LINE_EVERY: u32 = 10;
static LINES: AtomicU64 = AtomicU64::new(0);

/// Once a second (the host's sweep): the plan against today, said every
/// [`LINE_EVERY`] seconds.
pub(crate) fn tick() {
    if !on() {
        return;
    }
    let adapter = adapter();
    let mut learner = LEARNER.lock().unwrap_or_else(|e| e.into_inner());
    let learner = learner.get_or_insert_with(|| {
        plan_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| Learner::from_text(&t, adapter_name(&adapter)))
            .unwrap_or_default()
    });
    let c = COPIES.compare_each(&adapter, |r, used, p| learner.note(r.base(), r.bytes(), used, p));
    static TICKS: AtomicU64 = AtomicU64::new(0);
    let tick = TICKS.fetch_add(1, Relaxed);
    if tick % 60 == 59 {
        save(learner, &adapter);
    }
    if tick.is_multiple_of(u64::from(LINE_EVERY)) {
        report_backing();
    }
    let now = crate::host::coarse_ms();
    let frame = crate::frame::current();
    let mut period = PERIOD.lock().unwrap_or_else(|e| e.into_inner());
    let p = period.get_or_insert_with(|| Period {
        started_ms: now,
        frame,
        seconds: 0,
        plan: Cost::default(),
        today: Cost::default(),
        last: Comparison::default(),
    });
    p.seconds += 1;
    p.plan = p.plan + c.plan;
    p.today = p.today + c.today;
    p.last = c;
    if p.seconds < LINE_EVERY {
        return;
    }
    let frames = frame.saturating_sub(p.frame).max(1);
    let secs = now.saturating_sub(p.started_ms).max(1) as f64 / 1000.0;
    tracing::info!("{}", line(&adapter, &p.last, p.plan, p.today, frames, secs));
    if mode() == 2 {
        let n = |a: &[AtomicU64; 2], i: usize| a[i].load(Relaxed);
        tracing::info!(
            "unified memory placed by the plan so far: in place {} of {} asked, in the BAR {} of {} asked",
            n(&MADE, 0),
            n(&ASKED, 0),
            n(&MADE, 1),
            n(&ASKED, 1)
        );
        tracing::info!(
            in_place_mib = n(&LIVE_BYTES, 0) >> 20,
            gpu_upload_mib = n(&LIVE_BYTES, 1) >> 20,
            peak_in_place_mib = n(&PEAK_BYTES, 0) >> 20,
            peak_gpu_upload_mib = n(&PEAK_BYTES, 1) >> 20,
            "unified memory actual placement"
        );
    }
    LINES.fetch_add(1, Relaxed);
    *period = None;
}

/// Writes the counts (to a file beside, then over the old one: a run that
/// ends while writing leaves the old one whole).
fn save(learner: &Learner, adapter: &Adapter) {
    let Some(file) = plan_file() else { return };
    let text = learner.to_text(adapter_name(adapter));
    let part = file.with_extension("txt.part");
    let done = std::fs::create_dir_all(file.parent().unwrap_or(std::path::Path::new(".")))
        .and_then(|()| std::fs::write(&part, text))
        .and_then(|()| std::fs::rename(&part, &file));
    match done {
        Ok(()) => tracing::debug!(regions = learner.regions.len(), file = %file.display(), "unified memory plan kept"),
        Err(error) => tracing::warn!(%error, file = %file.display(), "unified memory plan not kept"),
    }
}

const MB: f64 = (1u64 << 20) as f64;

/// The log's line: what the copies are, where the plan puts them, and what
/// a frame moves and what is held, today against the plan.
fn line(adapter: &Adapter, last: &Comparison, plan: Cost, today: Cost, frames: u64, secs: f64) -> String {
    let n = frames as f64;
    let per = |b: u64| b as f64 / n / MB;
    let held = |b: u64| b as f64 / MB;
    let [inplace, bar, copied, _] = last.placed;
    format!(
        "unified memory shadow ({kind}, {fps:.1} frames/s over {secs:.0} s): {count} copies of title memory, {total:.0} MB; \
         the plan reads {i} ({i_mb:.0} MB) in place, puts {b} ({b_mb:.0} MB) in the BAR, keeps {c} ({c_mb:.0} MB) copied. \
         A frame, today -> plan: CPU copying {tc:.1} -> {pc:.1} MB, over the bus {tb:.1} -> {pb:.1} MB ({tms:.2} -> {pms:.2} ms). \
         Held beside the title's memory: PC {tr:.0} -> {pr:.0} MB, card {tk:.0} -> {pk:.0} MB.",
        kind = if adapter.is_unified() { "one memory" } else if adapter.bar_bytes > 0 { "discrete, resizable BAR" } else { "discrete" },
        fps = n / secs,
        count = last.regions,
        total = held(last.bytes),
        i = inplace.0,
        i_mb = held(inplace.1),
        b = bar.0,
        b_mb = held(bar.1),
        c = copied.0,
        c_mb = held(copied.1),
        tc = per(today.cpu_copied),
        pc = per(plan.cpu_copied),
        tb = per(today.bus),
        pb = per(plan.bus),
        tms = Cost { bus: today.bus / frames, ..Cost::default() }.bus_ms(adapter),
        pms = Cost { bus: plan.bus / frames, ..Cost::default() }.bus_ms(adapter),
        tr = held(last.today.ram_extra),
        pr = held(last.plan.ram_extra),
        tk = held(last.today.card),
        pk = held(last.plan.card),
    )
}

/// `VICTORY_UMEM_ASYNC=1`: title memory is shared in place (planned buffers,
/// shared upload arenas, the large-buffer trial) with submissions not waited
/// for. What shaders write in place is tracked as in the air until its flight
/// has run (`HostList::defer_in_place_write`); upload blocks stay with their
/// flight until it lands. Off by default.
pub(crate) fn async_sharing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = match std::env::var_os("VICTORY_UMEM_ASYNC") {
            Some(v) => v == "1",
            None => low_memory_default() && std::env::var("VICTORY_UMEM").is_err(),
        };
        if on {
            tracing::info!("UMEM: sharing in place with submissions not waited for (VICTORY_UMEM_ASYNC=1)");
        }
        on
    })
}

/// Whether submissions not waited for rule out sharing title memory in place.
pub(crate) fn async_blocks_sharing() -> bool {
    crate::host::late() && !async_sharing()
}

