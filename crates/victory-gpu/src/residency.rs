//! Host-memory admission for speculative texture work and reusable upload storage.
//!
//! From codec-d/cool_fox (641835a4, fabb872a, c64fc9b4, 08e4574d, e94d277a; the
//! values of the last). Only with `VICTORY_RESIDENCY=1` ([`on`]): the memory
//! of the system is then asked once a second; below 3 GiB of free RAM or 4 GiB
//! of commit (out again above 5 / 6) texture prefetch is limited to 64 MiB a
//! frame and idle scratch and staging blocks are let go; below 1.5 GiB of
//! commit to 16 MiB; the texture pass stops below 512 MiB of commit, new
//! staging blocks for textures picked by index below 1 GiB. With 32 GiB of RAM
//! or less (or `VICTORY_RESIDENCY_LIMITED=1`) the budgets of a smaller PC.
//! Off, nothing here changes anything, except that for 500 ms after the card
//! refused memory (E_OUTOFMEMORY) the texture pass stops ([`upload_refused`]).
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;

/// A WDDM eviction hint for host render targets, depth textures and
/// device-local buffers. Ordinary textures keep their default priority.
/// The target must be a committed resource or its owning heap.
pub(crate) fn prioritize<T: Interface>(device: &ID3D12Device, target: &T) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static UNSUPPORTED: AtomicBool = AtomicBool::new(false);
    if UNSUPPORTED.load(Ordering::Relaxed)
        || !*ENABLED.get_or_init(|| std::env::var_os("VICTORY_RESIDENCY_PRIORITY").is_none_or(|v| v != "0"))
    {
        return;
    }
    let result = (|| {
        let device: ID3D12Device1 = device.cast()?;
        let target: ID3D12Pageable = target.cast()?;
        // SAFETY: one live pageable and one priority, valid through the call.
        unsafe { device.SetResidencyPriority(1, [Some(target)].as_ptr(), [D3D12_RESIDENCY_PRIORITY_HIGH].as_ptr()) }
    })();
    match result {
        Ok(()) => {
            static SAID: OnceLock<()> = OnceLock::new();
            SAID.get_or_init(|| tracing::info!("residency: high priority for render targets, depth buffers and device-local buffers"));
        }
        Err(e) => {
            use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL};
            if matches!(e.code(), E_NOINTERFACE | E_NOTIMPL) {
                UNSUPPORTED.store(true, Ordering::Relaxed);
            }
            static SAID: OnceLock<()> = OnceLock::new();
            SAID.get_or_init(|| tracing::debug!(error = %e, "residency: priority hint failed"));
        }
    }
}

/// `VICTORY_RESIDENCY=1`: the memory budgets of this module (off by default).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RESIDENCY").is_some_and(|v| v == "1"))
}
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);

pub(crate) fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
    }
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

fn sample_commit(now: u64) -> u64 {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_COMMIT.store(status.ullAvailPageFile, Ordering::Relaxed);
    }
    AVAILABLE_COMMIT.load(Ordering::Relaxed)
}

fn has_upload_reserve(commit: u64, bake: bool) -> bool {
    // Keep a protective floor against Rust/game OOM aborts without starving
    // bindless world textures or one-shot ped decoration bakes when steady-state
    // commit headroom sits in the 1-4 GiB range on 32 GiB hosts.
    commit >= if bake { 256 * MIB } else { 512 * MIB }
}

fn has_growth_reserve(commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more headroom than reusing slices already committed inside the
    // staging pool.
    commit >= if bake { 256 * MIB } else { 1024 * MIB }
}

/// Leave commit for game allocations and submissions already in flight while
/// still letting bindless textures and one-shot material bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    if !on() {
        return true;
    }
    has_upload_reserve(sample_commit(now), bake)
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true).
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    if !on() {
        return true;
    }
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_growth_reserve(sample_commit(now), bake)
}

pub(crate) fn pipeline_pressure_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PIPELINE_PRESSURE")
        || crate::pipeline::make::keep_drawn_pipelines())
}

/// Speculative pipelines share the process budget with texture staging.
pub(crate) fn defer_speculative_pipelines() -> bool {
    if !pipeline_pressure_enabled() {
        return false;
    }
    let now = crate::host::coarse_ms();
    let commit = sample_commit(now);
    pressured()
        || now < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
        || commit == u64::MAX
        || commit <= 4 * GIB
}

pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| {
        on() && (std::env::var_os("VICTORY_RESIDENCY_LIMITED").is_some_and(|v| v == "1")
            || memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB))
    })
}

fn next_pressure(was: bool, physical: u64, commit: u64) -> bool {
    if was {
        physical < 5 * GIB || commit < 6 * GIB
    } else {
        physical <= 3 * GIB || commit <= 4 * GIB
    }
}

/// Called by the once-per-second submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    keep_reserve();
    if defer_speculative_pipelines() {
        crate::pipeline::trim_unused_warm_pipelines();
    }
    if !on() {
        return;
    }
    let Some(status) = memory_status() else { return };
    let (physical, commit) = (status.ullAvailPhys, status.ullAvailPageFile);
    HEADROOM.store(physical.min(commit), Ordering::Relaxed);
    let was = pressured();
    let pressure = next_pressure(was, physical, commit);
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host memory pressure: limiting texture prefetch and idle upload storage"
            );
        } else {
            tracing::info!(physical_free_mib = physical >> 20, available_commit_mib = commit >> 20, "host memory pressure cleared");
        }
    }
}

/// The commit reserve (`victory_core::reserve`, `VICTORY_COMMIT_RESERVE_MB`):
/// says when something gave it up (it cannot say so itself: it may be given
/// up inside the heap), stops speculative uploads for a moment then, and
/// takes it again once there is room. Nothing without a reserve.
fn keep_reserve() {
    use victory_core::reserve::{RESERVE, clock_ms};
    if RESERVE.wanted() == 0 {
        return;
    }
    let given_up = RESERVE.take_unreported();
    if given_up > 0 {
        // As after a refusal of the card's: no texture pass for a moment;
        // and idle storage of ours goes ([`take_shed`]).
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
        SHED.store(true, Ordering::Relaxed);
        tracing::warn!(
            times = given_up,
            reserve_mib = RESERVE.wanted() >> 20,
            "Windows refused memory at its commit limit: the commit reserve was given up so that the allocation could go on (close other programs or enlarge the paging file)"
        );
    }
    if !RESERVE.held()
        && let Some(status) = memory_status()
        && RESERVE.retake(status.ullAvailPageFile, clock_ms())
    {
        tracing::info!(reserve_mib = RESERVE.wanted() >> 20, "commit reserve taken again");
    }
}

/// Set when the commit reserve was given up ([`keep_reserve`]).
static SHED: AtomicBool = AtomicBool::new(false);

/// Whether idle storage of ours should go now because the commit reserve
/// was given up since the last call (whatever `VICTORY_RESIDENCY` says).
pub(crate) fn take_shed() -> bool {
    SHED.swap(false, Ordering::Relaxed)
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed)
}

/// True when OS commit headroom is critically low (< 1.5 GiB) or an allocation
/// just failed with `E_OUTOFMEMORY`, requiring emergency throttling.
pub(crate) fn critical_commit() -> bool {
    if !on() {
        return false;
    }
    let now = crate::host::coarse_ms();
    now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) || sample_commit(now) < 1536 * MIB
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

/// Opt-in budgets for the 16 GB system-memory target.
pub(crate) fn low_memory_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LOW_MEMORY").is_some_and(|v| v == "1"))
}

type Pressure = victory_umem::reclaim::Pressure;

struct LowMemoryPressure {
    band: Pressure,
    next_sample_ms: u64,
}

static LOW_MEMORY_PRESSURE: std::sync::Mutex<LowMemoryPressure> = std::sync::Mutex::new(LowMemoryPressure {
    band: Pressure::Normal,
    next_sample_ms: 0,
});

/// Sample at first use and at most four times a second, independently of
/// the sweep. Admission decisions also run while submissions are in flight.
pub(crate) fn low_memory_policy() -> Option<victory_umem::reclaim::Policy> {
    if !low_memory_enabled() {
        return None;
    }
    let mut pressure = LOW_MEMORY_PRESSURE.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::host::coarse_ms();
    if now < pressure.next_sample_ms {
        return Some(pressure.band.policy());
    }
    let first = pressure.next_sample_ms == 0;
    pressure.next_sample_ms = now.saturating_add(250);
    if let Some(sample) = memory_status() {
        let next = pressure.band.update(sample.ullAvailPhys, sample.ullAvailPageFile);
        if first || pressure.band != next {
            let policy = next.policy();
            tracing::info!(
                ?next,
                free_ram_mib = sample.ullAvailPhys >> 20,
                free_commit_mib = sample.ullAvailPageFile >> 20,
                upload_scratch_mib = policy.upload_scratch >> 20,
                allocator_reset_limit = policy.allocator_resets,
                "low-memory cache pressure sampled"
            );
        }
        pressure.band = next;
    }
    Some(pressure.band.policy())
}

/// Opt-in residency policy for the low-memory renderer caches.
pub(crate) fn adaptive_cache() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    low_memory_enabled()
        && *ON.get_or_init(|| std::env::var_os("VICTORY_UMEM_RESIDENCY").is_some_and(|v| v == "1"))
}

pub(crate) fn cache_second(moment: u64) -> u64 {
    (moment & u64::from(u32::MAX)) / 10
}

pub(crate) fn cache_lifetime(used: u64, held: bool, policy: victory_umem::reclaim::Policy, keep_warm: bool) -> victory_umem::reclaim::Lifetime {
    use victory_umem::reclaim::Lifetime;
    if held {
        Lifetime::Busy
    } else if crate::host::long_ago(used, if keep_warm { 15_000 } else { 10_000 }, 4) {
        Lifetime::Expired
    } else if crate::host::long_ago(used, policy.idle_ms, 4) {
        Lifetime::Idle
    } else {
        Lifetime::Recent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        for (commit, bake, lookahead, growth) in [
            (128 * MIB, false, false, false),
            (256 * MIB, true, false, false),
            (512 * MIB, true, true, false),
            (768 * MIB, true, true, false),
            (1024 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, true), bake);
            assert_eq!(has_upload_reserve(commit, false), lookahead);
            assert_eq!(has_growth_reserve(commit, false), growth);
        }
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        assert!(next_pressure(false, 12 * GIB, 4 * GIB));
        assert!(next_pressure(false, 3 * GIB, 16 * GIB));
        assert!(next_pressure(true, 4 * GIB, 7 * GIB));
        assert!(next_pressure(true, 6 * GIB, 5 * GIB));
        assert!(!next_pressure(true, 5 * GIB, 6 * GIB));
        assert!(!next_pressure(false, 4 * GIB, 5 * GIB));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }
}
