//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};
use super::warm_residency::WarmResidency;

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// Taken before a draw or dispatch requested it.
    was_early: AtomicBool,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    made: OnceLock<Option<Made>>,
    /// A recording or synchronous caller needs this result.
    needed: AtomicBool,
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    drawn: AtomicBool,
    warm_rank: AtomicU8,
    /// A pass over the screen ([`GraphicsState::screen_pass`]) or a confirmed
    /// opening-scene / bake producer that must never sit behind cold RT shaders.
    screen: bool,
    /// Confirmed first-scene / bake producer prepared early even on a cold cache.
    scene_input: bool,
    /// Why this pipeline is intentionally skipped (e.g. RT resolve without BVH).
    left_out: Option<&'static str>,
    ray_consumer: bool,
    pub(super) is_builder: bool,
    /// Of the title's culling chain ([`crate::cullfirst`]): a first use
    /// waits for it past the frame's budget.
    cull: bool,
}

enum Made {
    Own(HostPipeline),
    // Only an owner is cached, so aliases never form a chain.
    Reused(Arc<Pending>),
}

struct WarmPipeline {
    owner: Weak<Pending>,
    host: HostPipeline,
}

static WARM: Mutex<WarmResidency<WarmPipeline>> = Mutex::new(WarmResidency::new());
static WARM_CLAIMED: AtomicU64 = AtomicU64::new(0);
static WARM_RELEASED: AtomicU64 = AtomicU64::new(0);
static DRAWN_CLAIMED: AtomicU64 = AtomicU64::new(0);
static WORLD_CLAIMED: AtomicU64 = AtomicU64::new(0);

const WORLD_WARM: u8 = 1;
const DRAWN_WARM: u8 = 2;
const WORLD_START_LIMIT: usize = 128;
const DRAWN_WARM_LIMIT: usize = 128;
static WORLD_LOAD: AtomicBool = AtomicBool::new(false);
static WORLD_STARTED: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn keep_drawn_pipelines() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_KEEP_DRAWN_PIPELINES"))
}

pub(crate) fn set_world_pipeline_loading(open: bool) {
    WORLD_LOAD.store(keep_drawn_pipelines() && open, Ordering::Relaxed);
}

/// The warm result has never been published to a command list. Return its
/// owner to the idle state so a later use can reload or rebuild it.
fn return_to_idle(warm: &WarmPipeline) {
    if let Some(p) = warm.owner.upgrade() {
        p.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
    }
}

pub(super) fn trim_unused_warm_pipelines() {
    let released = {
        let mut warm = WARM.lock().unwrap_or_else(|e| e.into_inner());
        warm.drain().inspect(return_to_idle).collect::<Vec<_>>()
    };
    WARM_RELEASED.fetch_add(released.len() as u64, Ordering::Relaxed);
    // Driver objects are released outside the cache lock.
    drop(released);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReuseMode {
    Off,
    Measure,
    Reuse,
}

fn reuse_mode() -> ReuseMode {
    static MODE: OnceLock<ReuseMode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_READY_PIPELINES").as_deref() {
        Ok("measure") => ReuseMode::Measure,
        Ok("reuse") => ReuseMode::Reuse,
        _ => ReuseMode::Off,
    })
}

fn world_pipeline_slot() -> bool {
    if !WORLD_LOAD.load(Ordering::Relaxed) || crate::frame::current() == 0
        || WORLD_STARTED.load(Ordering::Relaxed) >= WORLD_START_LIMIT
    {
        return false;
    }
    static FIRST: OnceLock<Instant> = OnceLock::new();
    FIRST.get_or_init(Instant::now).elapsed() < Duration::from_secs(120)
        && !crate::residency::defer_speculative_pipelines()
        && WORLD_STARTED.fetch_update(Ordering::Relaxed, Ordering::Relaxed,
            |count| (count < WORLD_START_LIMIT).then_some(count + 1)).is_ok()
}

fn ready_cache() -> &'static Mutex<super::reuse::Live<Pending>> {
    static CACHE: OnceLock<Mutex<super::reuse::Live<Pending>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(super::reuse::Live::new()))
}

static CHECKED_REUSE: AtomicU64 = AtomicU64::new(0);
static MATCHED_REUSE: AtomicU64 = AtomicU64::new(0);
static REUSED: AtomicU64 = AtomicU64::new(0);

fn named(shaders: &[Arc<Shader>], name: &[u8]) -> bool {
    shaders
        .iter()
        .any(|s| s.stage == "compute" && s.container.windows(name.len()).any(|w| w == name))
}

fn left_out(resolve: bool, activate: bool) -> Option<&'static str> {
    static SKIP_RT_RESOLVE: OnceLock<bool> = OnceLock::new();
    let skip_rt = *SKIP_RT_RESOLVE.get_or_init(|| {
        if super::builder_requested() {
            return false;
        }
        // Without BVH, ~1,000 CS_RaytracingResolve shaders shade no hits while
        // clogging the cold compiler queue; skip unless VICTORY_RT_RESOLVE=1.
        std::env::var_os("VICTORY_RT_RESOLVE").is_none_or(|v| v == "0")
    });
    if skip_rt && resolve {
        return Some("shades ray-tracing hits without BVH, left out");
    }
    static SKIP_ACTIVATE_RAYS: OnceLock<bool> = OnceLock::new();
    let skip_activate = *SKIP_ACTIVATE_RAYS.get_or_init(|| {
        if super::builder_requested() {
            return std::env::var_os("VICTORY_ACTIVATE_RAYS").is_some_and(|v| v == "0");
        }
        std::env::var_os("VICTORY_ACTIVATE_RAYS").is_none_or(|v| v == "0")
    });
    if skip_activate && activate {
        return Some("ray activation shader without BVH, left out");
    }
    None
}

/// Confirmed first-scene producers. Prepare these at creation even on a cold
/// launch so cutscene lighting, tiling, and bakes never miss their first frame.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| {
        matches!(
            s.hash.as_str(),
            "970c4fbb3b017c0e"
                | "068c90badc86f1fd"
                | "e4a7e088c7780ce8"
                | "ebe4e53f031f5249"
                | "2cc4c197ee29e291"
                | "369cbe906ea72764"
        ) || crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str())
    })
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    /// What the host driver compiles for it, one key per shader
    /// ([`Queue::pop_early`]): the shared container, never freed.
    fn stage_keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.shaders.iter().map(|s| Arc::as_ptr(s) as usize)
    }

    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        let scene_input = scene_input(&shaders);
        let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
            && shaders.iter().all(|s| s.stage != "mesh"))
            || scene_input;
        let resolve = named(&shaders, b"CS_RaytracingResolve");
        let activate = named(&shaders, b"CS_ScreenProbes_ActivateRays");
        let left_out = left_out(resolve, activate);
        Pending {
            screen,
            scene_input,
            left_out,
            ray_consumer: resolve || activate,
            is_builder: false,
            cull: crate::cullfirst::on()
                && shaders.iter().any(|s| crate::cullfirst::of_container(s.stage, &s.container)),
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            was_early: AtomicBool::new(false),
            was_slow: AtomicBool::new(false),
            made: OnceLock::new(),
            needed: AtomicBool::new(false),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
            drawn: AtomicBool::new(false),
            warm_rank: AtomicU8::new(0),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn same_pipeline_as(&self, other: &Self) -> bool {
        self.key == other.key
            && self.shaders.len() == other.shaders.len()
            && self
                .shaders
                .iter()
                .zip(&other.shaders)
                .all(|(a, b)| Arc::ptr_eq(a, b))
            && match (&self.graphics, &other.graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => a.same_pipeline_as(b),
                _ => false,
            }
    }

    fn ready_bucket(&self) -> Option<u16> {
        if reuse_mode() == ReuseMode::Off
            || self.shaders.is_empty()
            || self.screen
            || self.ray_consumer
            || self.is_builder
        {
            return None;
        }
        u16::from_str_radix(self.key.get(..4)?, 16).ok()
    }

    fn host_pipeline(&self) -> Option<&HostPipeline> {
        match self.made.get()?.as_ref()? {
            Made::Own(host) => Some(host),
            Made::Reused(source) => match source.made.get()?.as_ref()? {
                Made::Own(host) => Some(host),
                Made::Reused(_) => None,
            },
        }
    }

    fn claim_warm(&self) {
        if self.made.get().is_some() || !crate::residency::pipeline_pressure_enabled() {
            return;
        }
        self.needed.store(true, Ordering::Relaxed);
        let claimed = {
            let mut warm = WARM.lock().unwrap_or_else(|e| e.into_inner());
            warm.take(std::ptr::from_ref(self) as usize).is_some_and(|entry| {
                self.made.set(Some(Made::Own(entry.host))).is_ok()
            })
        };
        if claimed {
            WARM_CLAIMED.fetch_add(1, Ordering::Relaxed);
            match self.warm_rank.load(Ordering::Relaxed) {
                WORLD_WARM => { WORLD_CLAIMED.fetch_add(1, Ordering::Relaxed); }
                DRAWN_WARM => { DRAWN_CLAIMED.fetch_add(1, Ordering::Relaxed); }
                _ => {}
            }
            notify_ready();
        }
    }

    fn park_warm(self: &Arc<Self>, host: HostPipeline) -> Option<HostPipeline> {
        let discard = {
            let mut warm = WARM.lock().unwrap_or_else(|e| e.into_inner());
            // The first requester takes this same lock before starting or
            // waiting for work. Never park its result after that handoff.
            if self.needed.load(Ordering::Relaxed) || self.made.get().is_some() {
                return Some(host);
            }
            let entry = WarmPipeline { owner: Arc::downgrade(self), host };
            let discard = if crate::residency::defer_speculative_pipelines() {
                Some(entry)
            } else {
                let limit = if keep_drawn_pipelines() { DRAWN_WARM_LIMIT } else { super::warm_residency::LIMIT };
                warm.keep(Arc::as_ptr(self) as usize, entry, self.warm_rank.load(Ordering::Relaxed), limit)
            };
            if let Some(discard) = &discard {
                return_to_idle(discard);
            }
            discard
        };
        if discard.is_some() {
            WARM_RELEASED.fetch_add(1, Ordering::Relaxed);
        }
        drop(discard);
        None
    }

    fn make(self: &Arc<Self>, can_park: bool) {
        // Not through `OnceLock::get_or_init`: a worker the driver's compiler
        // crashed under stays inside the call for good (see [`guard_start`]),
        // and anyone else asking would wait for it forever.
        if self.made.get().is_none() {
            let mut bucket = None;
            let made = if is_bad_key(&self.key) {
                SKIPPED_BAD.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(key = self.key, shaders = ?self.shaders, "not made: the driver's compiler crashed on it before");
                None
            } else {
                if !can_park || self.warm_rank.load(Ordering::Relaxed) == 0 || self.needed.load(Ordering::Relaxed) {
                    bucket = self.ready_bucket();
                }
                let matched = bucket.and_then(|bucket| {
                    CHECKED_REUSE.fetch_add(1, Ordering::Relaxed);
                    let previous = ready_cache()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(bucket);
                    previous.filter(|other| self.same_pipeline_as(other))
                });
                if matched.is_some() {
                    MATCHED_REUSE.fetch_add(1, Ordering::Relaxed);
                }
                if let Some(previous) = matched.filter(|_| reuse_mode() == ReuseMode::Reuse) {
                    Some(Made::Reused(previous))
                } else {
                    let _building = crate::timeline::span("pipeline: build a host pipeline");
                    let began = Instant::now();
                    let made = HostPipeline::new(&self.shaders, self.graphics.as_deref());
                    super::library::note_time(&self.key, began.elapsed().as_millis() as u64);
                    made.map(Made::Own)
                }
            };
            if let Some(bucket) = bucket {
                let reused = matches!(made, Some(Made::Reused(_)));
                let remember = matches!(made, Some(Made::Own(_)));
                if self.made.set(made).is_ok() {
                    if reused {
                        REUSED.fetch_add(1, Ordering::Relaxed);
                    } else if remember {
                        ready_cache()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remember(bucket, self);
                    }
                }
            } else {
                let made = match made {
                    Some(Made::Own(host)) if can_park => match self.park_warm(host) {
                        Some(host) => Some(Made::Own(host)),
                        None => return,
                    },
                    made => made,
                };
                let _ = self.made.set(made);
            }
        }
        notify_ready();
    }
}

/// Pipelines not made for being on the list of those the driver's compiler
/// crashes on.
static SKIPPED_BAD: AtomicU64 = AtomicU64::new(0);

/// The keys of the pipelines the driver's compiler crashed or hung on
/// (`warm-bad.txt` beside the pipeline library). Recorded entries use
/// `<key> fp=<fingerprint> ...` so older binaries still see the key in
/// column one while driver or translator changes retry them automatically;
/// bare `<key> ...` lines remain compatible and `#` begins a comment.
/// Loaded on first use; `VICTORY_WARM_BAD=0` leaves the file unread.
static BAD_KEYS: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

fn bad_keys<R>(f: impl FnOnce(&mut std::collections::HashSet<String>) -> R) -> R {
    let mut keys = BAD_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let keys = keys.get_or_insert_with(|| {
        if super::known::bad_list_disabled() {
            return Default::default();
        }
        let listed = super::library::folder()
            .and_then(|d| std::fs::read_to_string(d.join(super::known::WARM_BAD_FILE)).ok())
            .unwrap_or_default();
        if listed.is_empty() {
            return Default::default();
        }
        super::known::parse_bad_keys(&listed, &super::known::fingerprint())
    });
    f(keys)
}

fn is_bad_key(key: &str) -> bool {
    bad_keys(|keys| keys.contains(key))
}

/// Whether the driver's compiler crashes are caught
/// (`VICTORY_COMPILER_GUARD=0`: not).
fn guard_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COMPILER_GUARD").is_none_or(|v| v != "0"))
}

/// Worker threads that can be told apart by the guard, over the run.
const MAX_SLOTS: usize = 128;
/// Per worker slot: its compile crashed (set in the handler), where.
static CRASHED: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];
static FAULT_ADDR: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static FAULT_RIP: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
/// The event the handler signals (a Win32 handle).
static CRASH_EVENT: AtomicUsize = AtomicUsize::new(0);
/// What each slot's worker is making, and whether it takes passes over the
/// screen alone. Never locked by the handler.
static ACTIVE_JOBS: Mutex<Vec<Option<(Arc<Pending>, bool)>>> = Mutex::new(Vec::new());

thread_local! {
    /// This worker's slot (`usize::MAX`: none).
    static WORKER_SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// Whether this thread is inside the compile of a pipeline.
    static COMPILING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A worker's compile of `p`: noted for the guard while it lasts.
struct Compile {
    slot: usize,
}

impl Compile {
    fn begin(slot: usize, p: &Arc<Pending>, screens_only: bool) -> Compile {
        if slot < MAX_SLOTS && guard_on() {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if jobs.len() < MAX_SLOTS {
                jobs.resize(MAX_SLOTS, None);
            }
            jobs[slot] = Some((p.clone(), screens_only));
            COMPILING.set(true);
        }
        Compile { slot }
    }
}

impl Drop for Compile {
    fn drop(&mut self) {
        if COMPILING.replace(false) && self.slot < MAX_SLOTS {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = jobs.get_mut(self.slot) {
                *job = None;
            }
        }
    }
}

/// Installs the handler for the driver's compiler crashing (AMD's does on an
/// RX 9070 XT, and not on the same pipelines in every run: an access of the
/// first pages in `amdxc64.dll`) and the thread that deals with what it
/// left. The handler does the least there is: it notes where, signals, and
/// leaves the worker asleep for good. No allocation, no lock, no file: the
/// crash may have been under any of them. The watcher puts the pipeline on
/// the list of those left out (`warm-bad.txt`), says it is not made, gives
/// the worker's place in the counts back and starts another worker.
fn guard_start() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    use windows_sys::Win32::System::Threading::CreateEventW;
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !guard_on() {
        return;
    }
    ONCE.call_once(|| {
        // SAFETY: an unnamed auto-reset event, no security attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            tracing::warn!("no event for the driver's compiler crashes: they are not caught");
            return;
        }
        CRASH_EVENT.store(event as usize, Ordering::Release);
        let spawned = std::thread::Builder::new().name("victory-pipeline-watch".into()).spawn(watch);
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "no thread for the driver's compiler crashes: they are not caught");
            return;
        }
        // SAFETY: a handler that lives as long as the process.
        unsafe {
            AddVectoredExceptionHandler(1, Some(compiler_crashed));
        }
        tracing::info!("the driver's compiler crashing on a worker is caught (VICTORY_COMPILER_GUARD=0: not)");
    });
}

/// The handler: a worker inside a compile read or wrote one of the first
/// pages. See [`guard_start`].
unsafe extern "system" fn compiler_crashed(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::Threading::{SetEvent, Sleep};
    const ACCESS_VIOLATION: i32 = 0xc000_0005_u32 as i32;
    const CONTINUE_SEARCH: i32 = 0;
    // SAFETY: the system passes a live record.
    let record = unsafe { &*(*info).ExceptionRecord };
    if record.ExceptionCode != ACCESS_VIOLATION || record.NumberParameters < 2 || record.ExceptionInformation[1] >= 0x10000 {
        return CONTINUE_SEARCH;
    }
    if !COMPILING.try_with(|c| c.get()).unwrap_or(false) {
        return CONTINUE_SEARCH;
    }
    let slot = WORKER_SLOT.try_with(|s| s.get()).unwrap_or(usize::MAX);
    if slot >= MAX_SLOTS {
        return CONTINUE_SEARCH;
    }
    let _ = COMPILING.try_with(|c| c.set(false));
    FAULT_ADDR[slot].store(record.ExceptionInformation[1] as u64, Ordering::Relaxed);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the system passes a live context.
    FAULT_RIP[slot].store(unsafe { (*(*info).ContextRecord).Rip }, Ordering::Relaxed);
    CRASHED[slot].store(true, Ordering::Release);
    let event = CRASH_EVENT.load(Ordering::Acquire);
    if event != 0 {
        // SAFETY: the event lives as long as the process.
        unsafe { SetEvent(event as windows_sys::Win32::Foundation::HANDLE) };
    }
    loop {
        // SAFETY: a plain sleep.
        unsafe { Sleep(u32::MAX - 1) };
    }
}

/// The thread that deals with the workers the compiler crashed under.
fn watch() {
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    loop {
        let event = CRASH_EVENT.load(Ordering::Acquire);
        // SAFETY: the event lives as long as the process.
        unsafe { WaitForSingleObject(event as windows_sys::Win32::Foundation::HANDLE, INFINITE) };
        for slot in 0..MAX_SLOTS {
            if CRASHED[slot].swap(false, Ordering::AcqRel) {
                lost(slot);
            }
        }
    }
}

/// The worker at `slot` is gone with the pipeline it was making.
fn lost(slot: usize) {
    let job = {
        let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        jobs.get_mut(slot).and_then(Option::take)
    };
    let Some((p, screens_only)) = job else {
        return;
    };
    tracing::error!(
        key = p.key,
        shaders = ?p.shaders,
        rip = format_args!("{:#x}", FAULT_RIP[slot].load(Ordering::Relaxed)),
        address = format_args!("{:#x}", FAULT_ADDR[slot].load(Ordering::Relaxed)),
        "the driver's compiler crashed making a pipeline: it is left out, the worker is replaced"
    );
    let known = bad_keys(|keys| !keys.insert(p.key.clone()));
    if !known && let Some(dir) = super::library::folder() {
        use std::io::Write;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(super::known::WARM_BAD_FILE));
        if let Ok(mut f) = file {
            let fingerprint = super::known::fingerprint();
            let reason = format!("ended the compiler in a run: {:?}", p.shaders);
            let _ = writeln!(f, "{}", super::known::format_bad_entry(&p.key, &fingerprint, &reason));
        }
    }
    let _ = p.made.set(None);
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).done(slot);
    release_worker_slot(
        p.was_early.load(Ordering::Relaxed),
        p.was_slow.load(Ordering::Relaxed),
    );
    {
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        drained();
    }
    if !spawn_worker(screens_only) {
        if !screens_only {
            let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            queue.general_workers = queue.general_workers.saturating_sub(1);
            AVAILABLE.notify_all();
        }
        tracing::warn!("no worker to take the place of the one the compiler crashed under");
    }
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

fn notify_ready() {
    let (lock, done) = &DONE;
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    done.notify_all();
}

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        // TUFF's shorter first-use wait for ordinary draws and dispatches.
        // Opening-scene producers and screen passes have their own budget.
        let default = if crate::switch::on("VICTORY_LIMIT_PIPELINE_STALLS") { 25 } else { 500 };
        let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(default);
        tracing::info!(millis, "host pipeline wait budget per frame");
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);
static WARMUP_DEFERRED: AtomicU64 = AtomicU64::new(0);

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some()
        || (p.ray_consumer && super::builder_requested() && !super::builder_usable())
    {
        return None;
    }
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() {
        p.claim_warm();
        if p.made.get().is_none() {
            start(p, REQUESTED);
            if p.cull {
                wait_made(p, crate::cullfirst::LONGEST);
            } else {
                wait(p, crate::frame::current());
            }
        }
    }
    let host = p.host_pipeline();
    if host.is_some() && p.graphics.is_some() && keep_drawn_pipelines()
        && !p.drawn.load(Ordering::Relaxed) && !p.drawn.swap(true, Ordering::Relaxed)
    {
        super::library::note_drawn(&p.key);
    }
    host
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    if p.left_out.is_some() {
        return false;
    }
    p.claim_warm();
    p.make(false);
    p.made.get().is_some_and(|made| made.is_some())
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it),
/// or if it is a confirmed opening-scene / bake producer.
pub(crate) fn early(p: &Arc<Pending>) {
    if p.left_out.is_some() {
        return;
    }
    if p.shaders.is_empty() {
        return;
    }
    let previously_requested = super::library::wanted_early(&p.key);
    let mut rank = 0;
    if keep_drawn_pipelines() && p.graphics.is_some() && !p.screen && !p.ray_consumer && !p.is_builder {
        if super::library::previously_drawn(&p.key) {
            rank = DRAWN_WARM;
        } else if !previously_requested && world_pipeline_slot() {
            rank = WORLD_WARM;
        }
    }
    p.warm_rank.store(rank, Ordering::Relaxed);
    if p.scene_input || previously_requested || rank != 0 {
        if !p.scene_input && crate::residency::defer_speculative_pipelines() {
            WARMUP_DEFERRED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, if p.scene_input { REQUESTED } else { EARLY });
    }
}

/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

static STREAM_WAITS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn report_stream_waits() {
    let [total_us, peak_us] = STREAM_WAITS.each_ref().map(|value| value.swap(0, Ordering::Relaxed));
    tracing::info!(total_us, peak_us, "pipeline wait window");
}

/// Waits for `p` until it is made, at most `longest`, whatever the
/// frame's budget ([`crate::cullfirst`]).
fn wait_made(p: &Pending, longest: Duration) {
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() {
        let rest = longest.saturating_sub(started.elapsed());
        if rest.is_zero() {
            tracing::warn!(shaders = ?p.shaders, "culling: a pipeline of the culling chain is still not made after 10 s");
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Pending, frame: u64) {
    let screen = p.screen && screens_first();
    let budget = if screen { screen_budget() } else { wait_budget() };
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((u64::MAX, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        if shared {
            spent.1 += left;
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let waiting = crate::timeline::span("pipeline: first use waits for a host pipeline");
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let waited = started.elapsed().min(left);
    waiting.end();
    static SAMPLED: OnceLock<bool> = OnceLock::new();
    if *SAMPLED.get_or_init(|| crate::switch::on("VICTORY_FRAME_SAMPLES")) {
        let elapsed = started.elapsed().as_micros() as u64;
        STREAM_WAITS[0].fetch_add(elapsed, Ordering::Relaxed);
        STREAM_WAITS[1].fetch_max(elapsed, Ordering::Relaxed);
    }
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

const NOT_QUEUED: u8 = 0;
const EARLY: u8 = 1;
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "0") {
            usize::MAX
        } else {
            (worker_count(None, std::thread::available_parallelism().map_or(2, |n| n.get())) / 4).max(1)
        }
    })
}

struct Queue {
    /// Requested passes over the screen: before all others, and the only ones
    /// [`SCREEN_WORKERS`] take.
    screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    early_now: usize,
    general_workers: usize,
    requested: VecDeque<Arc<Pending>>,
    /// Every shader a popped pipeline had ([`Pending::stage_keys`]): the
    /// first pipeline with one has the driver compile it.
    started: BTreeSet<usize>,
    /// Of those, the ones whose first pipeline a worker is still making, by
    /// worker slot, until it has made it ([`Queue::done`]).
    compiling: Vec<(usize, usize)>,
}

/// How far into the early lane [`Queue::pop_early`] looks for a pipeline
/// whose new shaders no other worker is compiling (LarpCity #4434: a
/// material's variants run past 64 in the world's load; 4 such starts were
/// left at 256 in a model of its 22,882 pipelines).
const EARLY_SCAN: usize = 256;

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            early_now: 0,
            general_workers: 0,
            requested: VecDeque::new(),
            started: BTreeSet::new(),
            compiling: Vec::new(),
        }
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_as(p, priority, slow_limit() != usize::MAX && super::library::slow(&p.key))
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else if p.warm_rank.load(Ordering::Relaxed) == DRAWN_WARM {
            self.early.push_front(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    /// Forget queued starts nobody has needed yet. A later request can
    /// enqueue the pipeline normally. Promoted jobs keep their urgent entry.
    fn cancel_speculation(&mut self) -> u64 {
        let mut cancelled = 0;
        for p in self.early.drain(..).chain(self.slow.drain(..)) {
            if p.queue_state.load(Ordering::Relaxed) == EARLY {
                p.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
                cancelled += 1;
            }
        }
        cancelled
    }

    /// Worker `worker` has made what it took last (or is gone).
    fn done(&mut self, worker: usize) {
        self.compiling.retain(|&(w, _)| w != worker);
    }

    /// The first early pipeline none of whose shaders another worker is
    /// compiling for the first time, within [`EARLY_SCAN`] of the front;
    /// else the front one. The host driver compiles a new shader at the
    /// first pipeline it comes with and reuses it for every later one
    /// (NVIDIA, cold cache: about 5 s for a new mesh and pixel pair, 37 ms
    /// once both are compiled), and the title creates a material's variants
    /// one after another: taken in order, the workers started the same new
    /// shader at once and the driver compiled it once per worker (LarpCity
    /// #4434: 5,943 such starts of 22,882, 8,354 s of process time; 7 and
    /// 7,164 s, -14 %, with this). Only the order changes.
    fn pop_early(&mut self) -> Option<Arc<Pending>> {
        // An early entry can have been promoted and claimed already.
        while self.early.front().is_some_and(|p| p.queue_state.load(Ordering::Relaxed) != EARLY) {
            self.early.pop_front();
        }
        let compiling = &self.compiling;
        let at = if compiling.is_empty() {
            0
        } else {
            self.early
                .iter()
                .take(EARLY_SCAN)
                .position(|p| {
                    p.queue_state.load(Ordering::Relaxed) == EARLY
                        && !p.stage_keys().any(|k| compiling.iter().any(|&(_, c)| c == k))
                })
                .unwrap_or(0)
        };
        self.early.remove(at)
    }

    fn pop(&mut self, worker: usize, screens_only: bool, slow_limit: usize, reserve_worker: bool) -> Option<Arc<Pending>> {
        self.done(worker);
        // An early entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == EARLY)
        };
        let mut was_slow = false;
        let mut was_early = false;
        let mut p = self.screen.pop_front();
        if p.is_none() && !screens_only {
            p = self.requested.pop_front();
            if p.is_none() && (!reserve_worker || self.early_now < self.general_workers.saturating_sub(1).max(1)) {
                p = self.pop_early();
                if p.is_none() && self.slow_now < slow_limit {
                    p = unclaimed(&mut self.slow);
                    was_slow = p.is_some();
                }
                was_early = p.is_some();
            }
        }
        let p = p?;
        for key in p.stage_keys() {
            if self.started.insert(key) {
                self.compiling.push((worker, key));
            }
        }
        self.early_now += usize::from(was_early);
        self.slow_now += usize::from(was_slow);
        p.was_early.store(was_early, Ordering::Relaxed);
        p.was_slow.store(was_slow, Ordering::Relaxed);
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }

    fn finish_early(&mut self, was_slow: bool) {
        self.early_now -= 1;
        self.slow_now -= usize::from(was_slow);
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

fn reserve_worker() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PIPELINE_RESERVE_WORKER")) && crate::frame::current() != 0
}

fn release_worker_slot(was_early: bool, was_slow: bool) {
    if was_early {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.finish_early(was_slow);
        AVAILABLE.notify_all();
    }
}

/// Start or promote work for a draw without waiting behind the entire early
/// list. Queue changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make(false);
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

fn next(worker: usize, screens_only: bool) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !screens_only && crate::residency::defer_speculative_pipelines() {
            let cancelled = queue.cancel_speculation();
            if cancelled != 0 {
                WARMUP_DEFERRED.fetch_add(cancelled, Ordering::Relaxed);
                if WAITING.fetch_sub(cancelled, Ordering::Relaxed) == cancelled {
                    drop(queue);
                    drained();
                    queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        if let Some(p) = queue.pop(worker, screens_only, slow_limit(), reserve_worker()) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    worker_count_for(asked, processors, false)
}

fn worker_count_for(asked: Option<usize>, processors: usize, limited_ram: bool) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None if limited_ram => (processors * 3 / 4).clamp(2, 8),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// `VICTORY_COMPILE_RAM_GUARD=1` (off by default until a run measures it;
/// from VODKA 0.5.3/0.5.4, LarpCity #129 / #239 / PR #209): the pipeline
/// workers follow the PC's memory. Each driver compile holds a few hundred
/// MB while it runs; a cold cache on a 16 GB PC with eight of them at once
/// pushes the title's own memory to the paging file.
/// - Unless `VICTORY_PIPELINE_WORKERS` says otherwise, at most
///   [`ram_worker_cap`] workers for the RAM installed.
/// - A worker other than the first [`THROTTLED_WORKERS`] waits before it
///   takes a pipeline while free commit or free RAM is under 2 GiB, until
///   both are over 3 GiB again ([`wait_for_memory_headroom`]). It holds
///   nothing while it waits, so whatever the title waits for is still made
///   by the first ones.
fn compile_ram_guard() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_COMPILE_RAM_GUARD");
        if on {
            tracing::info!("pipeline workers follow free memory (VICTORY_COMPILE_RAM_GUARD)");
        }
        on
    })
}

/// Workers that never wait for memory ([`wait_for_memory_headroom`]).
const THROTTLED_WORKERS: usize = 2;
const MEMORY_LOW_BYTES: u64 = 2 << 30;
const MEMORY_RESUME_BYTES: u64 = 3 << 30;

/// The most workers for `total_ram` bytes installed (a 16 GB PC reports a
/// little under 16 GiB): 4 to 16 GB, 6 to 24 GB, 8 to 32 GB, no cap over.
fn ram_worker_cap(total_ram: u64) -> Option<usize> {
    const GIB: u64 = 1 << 30;
    match total_ram {
        0 => None,
        t if t <= 17 * GIB => Some(4),
        t if t <= 25 * GIB => Some(6),
        t if t <= 33 * GIB => Some(8),
        _ => None,
    }
}

/// Free commit and free RAM, in bytes.
fn memory_headroom() -> Option<(u64, u64)> {
    crate::residency::memory_status().map(|s| (s.ullAvailPageFile, s.ullAvailPhys))
}

/// Whether a worker that waits for memory may go on: both over the resume
/// line once it waits, both over the low line before.
fn headroom_enough(waiting: bool, (commit, physical): (u64, u64)) -> bool {
    let line = if waiting { MEMORY_RESUME_BYTES } else { MEMORY_LOW_BYTES };
    commit >= line && physical >= line
}

/// Before worker `slot` takes a pipeline ([`compile_ram_guard`]).
fn wait_for_memory_headroom(slot: usize) {
    static CHECKS: AtomicU64 = AtomicU64::new(0);
    static WAITING: AtomicU64 = AtomicU64::new(0);
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if slot < THROTTLED_WORKERS || !compile_ram_guard() {
        return;
    }
    // A sample every eighth pipeline while nobody waits.
    if WAITING.load(Ordering::Relaxed) == 0 && !CHECKS.fetch_add(1, Ordering::Relaxed).is_multiple_of(8) {
        return;
    }
    let Some(mut headroom) = memory_headroom() else { return };
    if headroom_enough(false, headroom) {
        return;
    }
    WAITING.fetch_add(1, Ordering::Relaxed);
    if !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            free_commit_mib = headroom.0 >> 20,
            free_ram_mib = headroom.1 >> 20,
            "pipeline workers: memory low, all but {THROTTLED_WORKERS} wait until 3 GiB of RAM and commit are free"
        );
    }
    while !headroom_enough(true, headroom) {
        std::thread::sleep(std::time::Duration::from_millis(100));
        match memory_headroom() {
            Some(h) => headroom = h,
            None => break,
        }
    }
    WAITING.fetch_sub(1, Ordering::Relaxed);
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let asked = std::env::var("VICTORY_PIPELINE_WORKERS").ok().and_then(|v| v.trim().parse().ok());
        let mut workers = worker_count_for(
            asked,
            std::thread::available_parallelism().map_or(2, |n| n.get()),
            crate::residency::limited_host_ram(),
        );
        if asked.is_none()
            && compile_ram_guard()
            && let Some(cap) = crate::residency::memory_status().and_then(|s| ram_worker_cap(s.ullTotalPhys))
        {
            workers = workers.min(cap);
        }
        tracing::info!(workers, "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        guard_start();
        let general_workers = (0..workers).filter(|_| spawn_worker(false)).count();
        for _ in 0..screens {
            spawn_worker(true);
        }
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).general_workers = general_workers;
        general_workers != 0
    })
}

/// Starts one worker: one for passes over the screen alone, or one of the
/// others.
fn spawn_worker(screens_only: bool) -> bool {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name(format!("victory-pipelines-{slot}"))
        .spawn(move || {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL,
            };
            WORKER_SLOT.set(slot);
            // Below the title's own threads (loading, recording),
            // and the streaming one, which is below normal itself
            // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
            let lowest = !screens_only && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
            let background = if lowest { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
            let mut priority = None;
            loop {
                if !screens_only {
                    wait_for_memory_headroom(slot);
                }
                let p = next(slot, screens_only);
                // When the title is waiting for its pipelines, give the work
                // normal thread priority. Return to background priority
                // before taking on gameplay compiles.
                let next_priority = if crate::holding_input() { THREAD_PRIORITY_NORMAL } else { background };
                if priority != Some(next_priority) {
                    // SAFETY: a plain call on our own thread.
                    unsafe { let _ = SetThreadPriority(GetCurrentThread(), next_priority); }
                    priority = Some(next_priority);
                }
                let was_early = p.was_early.load(Ordering::Relaxed);
                let was_slow = p.was_slow.load(Ordering::Relaxed);
                let can_park = crate::residency::pipeline_pressure_enabled()
                    && p.graphics.is_some() && !p.screen && !p.ray_consumer && !p.is_builder;
                {
                    // (If the compiler crashes in here this thread never
                    // returns: `lost` does what follows for it.)
                    let _compile = Compile::begin(slot, &p, screens_only);
                    p.make(can_park);
                }
                // Its new shaders are compiled: others may take them now.
                QUEUE.lock().unwrap_or_else(|e| e.into_inner()).done(slot);
                release_worker_slot(was_early, was_slow);
                if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
                    drained();
                } else {
                    super::library::save(false);
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "no pipeline worker");
        false
    } else {
        true
    }
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved (at most every 20 s).
fn drained() {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
        report_ready_reuse();
    }
    super::library::save(false);
}

pub(super) fn report_ready_reuse() {
    let deferred = WARMUP_DEFERRED.swap(0, Ordering::Relaxed);
    if deferred != 0 {
        tracing::info!(deferred, "speculative pipeline builds deferred under memory pressure");
    }
    let warm_claimed = WARM_CLAIMED.swap(0, Ordering::Relaxed);
    let warm_released = WARM_RELEASED.swap(0, Ordering::Relaxed);
    if warm_claimed != 0 || warm_released != 0 {
        tracing::info!(warm_claimed, warm_released, "speculative pipeline residency");
    }
    if keep_drawn_pipelines() {
        let drawn = DRAWN_CLAIMED.swap(0, Ordering::Relaxed);
        let world = WORLD_CLAIMED.swap(0, Ordering::Relaxed);
        if drawn != 0 || world != 0 {
            tracing::info!(drawn, world, "drawn and world-load pipelines claimed");
        }
    }
    if reuse_mode() != ReuseMode::Off {
        tracing::info!(
            checked = CHECKED_REUSE.load(Ordering::Relaxed),
            exact_matches = MATCHED_REUSE.load(Ordering::Relaxed),
            reused = REUSED.load(Ordering::Relaxed),
            "ready pipeline reuse"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
        assert_eq!(worker_count_for(None, 8, true), 6);
        assert_eq!(worker_count_for(None, 16, true), 8);
        assert_eq!(worker_count_for(None, 24, true), 8);
        assert_eq!(worker_count_for(Some(12), 8, true), 12);
    }

    #[test]
    fn the_ram_guard_caps_workers_and_waits_between_its_two_lines() {
        const GIB: u64 = 1 << 30;
        assert_eq!(ram_worker_cap(15 * GIB + GIB / 2), Some(4));
        assert_eq!(ram_worker_cap(24 * GIB), Some(6));
        assert_eq!(ram_worker_cap(32 * GIB - 1), Some(8));
        assert_eq!(ram_worker_cap(64 * GIB), None);
        assert!(headroom_enough(false, (2 * GIB, 2 * GIB)));
        assert!(!headroom_enough(false, (4 * GIB, 2 * GIB - 1)));
        assert!(!headroom_enough(true, (2 * GIB + 1, 8 * GIB)));
        assert!(headroom_enough(true, (3 * GIB, 3 * GIB)));
    }

    #[test]
    fn one_worker_remains_available_for_requested_work() {
        let mut queue = Queue::new();
        queue.general_workers = 2;
        let ordinary = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let slow = Arc::new(Pending::new(Vec::new(), None));
        assert_eq!(queue.push_as(&ordinary, EARLY, false), Some(true));
        assert_eq!(queue.push_as(&promoted, EARLY, false), Some(true));
        assert_eq!(queue.push_as(&slow, EARLY, true), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, true).unwrap(), &ordinary));
        assert!(queue.pop(0, false, 1, true).is_none());

        assert_eq!(queue.push_as(&promoted, REQUESTED, false), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, true).unwrap(), &promoted));
        assert_eq!(queue.early_now, 1);
        assert!(queue.pop(0, false, 1, true).is_none());
        queue.finish_early(false);
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, true).unwrap(), &slow));
        assert_eq!(queue.slow_now, 1);
        queue.finish_early(true);
        assert_eq!((queue.early_now, queue.slow_now), (0, 0));
    }

    #[test]
    fn the_early_lane_passes_over_a_shader_another_worker_compiles_first() {
        let shader = |stage: &'static str, name: &str| super::super::shader(stage, name.as_bytes());
        let [m1, m2, m3] = ["dedup m1", "dedup m2", "dedup m3"].map(|n| shader("mesh", n));
        let [pa, pb, pc, pd] = ["dedup pa", "dedup pb", "dedup pc", "dedup pd"].map(|n| shader("pixel", n));
        let of = |m: &Arc<Shader>, p: &Arc<Shader>| Arc::new(Pending::new(vec![m.clone(), p.clone()], None));
        let names = |p: Arc<Pending>| p.shaders.iter().map(|s| s.hash.clone()).collect::<Vec<_>>();
        let mut queue = Queue::new();
        let [a1, a2, b1, c1] = [of(&m1, &pa), of(&m1, &pb), of(&m2, &pc), of(&m3, &pd)];
        for p in [&a1, &a2, &b1, &c1] {
            queue.push_as(p, EARLY, false);
        }
        let take = |queue: &mut Queue, worker| names(queue.pop(worker, false, 1, false).unwrap());
        assert_eq!(take(&mut queue, 0), names(a1.clone()));
        // m1 is being compiled by worker 0: a2 waits rather than compile it twice.
        assert_eq!(take(&mut queue, 1), names(b1.clone()));
        // Worker 0 made a1: m1 is compiled, and a2 is next again, in order.
        queue.done(0);
        assert_eq!(take(&mut queue, 0), names(a2.clone()));
        assert_eq!(take(&mut queue, 1), names(c1.clone()));
        assert!(queue.pop(2, false, 1, false).is_none());
    }

    #[test]
    fn pressure_cancels_only_speculation_and_it_can_be_requested_later() {
        let mut queue = Queue::new();
        let early = Arc::new(Pending::new(Vec::new(), None));
        let slow = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        assert_eq!(queue.push_as(&early, EARLY, false), Some(true));
        assert_eq!(queue.push_as(&slow, EARLY, true), Some(true));
        assert_eq!(queue.push_as(&requested, EARLY, false), Some(true));
        assert_eq!(queue.push_as(&requested, REQUESTED, false), Some(false));
        assert_eq!(queue.cancel_speculation(), 2);
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &requested));
        assert!(queue.pop(0, false, 1, false).is_none());
        assert_eq!(queue.push_as(&slow, REQUESTED, false), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &slow));
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    /// A pipeline the compiler crashed on is not made again: no compile.
    #[test]
    fn a_pipeline_on_the_bad_list_is_not_compiled() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "bad-pipeline-test".to_owned();
        bad_keys(|keys| keys.insert(p.key.clone()));
        let before = SKIPPED_BAD.load(Ordering::Relaxed);
        let p = Arc::new(p);
        p.make(false);
        assert!(matches!(p.made.get(), Some(None)));
        assert!(SKIPPED_BAD.load(Ordering::Relaxed) > before);
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        assert!(ready(&p).is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &earlier));
        assert!(queue.pop(0, false, 1, false).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &long));
        assert!(queue.pop(0, false, 1, false).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(0, false, 1, false).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &longer));
        assert!(queue.pop(0, false, 1, false).is_none());
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(0, true, 1, false).unwrap(), &screen));
        assert!(queue.pop(0, true, 1, false).is_none());
        assert!(Arc::ptr_eq(&queue.pop(0, false, 1, false).unwrap(), &world));
    }
}
