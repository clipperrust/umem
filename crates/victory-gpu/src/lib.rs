//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

#[cfg(windows)]
mod ambient;
#[cfg(windows)]
mod live;
#[cfg(any(windows, test))]
mod card_compare;
#[cfg(windows)]
mod lightprobe;
#[cfg(any(windows, test))]
mod queue_plan;
#[cfg(windows)]
mod texlate;
#[cfg(windows)]
mod texstore;
#[cfg(all(windows, feature = "diagnostics"))]
mod capture;
#[cfg(windows)]
pub mod callers;
#[cfg(windows)]
mod compose;
pub mod console;
#[cfg(all(windows, feature = "diagnostics"))]
mod copystat;
/// Release builds' heap: the system's, with a refused allocation asked again
/// once the commit reserve is given up (`VICTORY_COMMIT_RESERVE_MB`), where
/// Rust would abort the process. Diagnostics builds have `copystat`'s.
#[cfg(all(windows, not(feature = "diagnostics")))]
#[global_allocator]
static HEAP: victory_core::reserve::Heap = victory_core::reserve::Heap;
#[cfg(all(windows, feature = "diagnostics"))]
mod faultbook;
#[cfg(windows)]
mod cores;
#[cfg(windows)]
mod cullfirst;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod drivercache;
#[cfg(windows)]
mod gpuwrites;
#[cfg(windows)]
mod gpusensors;
#[cfg(windows)]
pub mod native;
#[cfg(windows)]
mod draw;
pub mod dxgi;
#[cfg(windows)]
pub mod external;
#[cfg(windows)]
pub mod framegen;
#[cfg(windows)]
pub mod streamline;
#[cfg(any(windows, test))]
mod framegen_depth;
#[cfg(any(windows, test))]
mod fg_projection;
pub mod fence;
#[cfg_attr(not(windows), allow(dead_code))]
mod finals;
pub mod frame;
#[cfg(any(test, all(windows, feature = "diagnostics")))]
mod gpu_passes;
#[cfg(any(windows, feature = "diagnostics", test))]
mod geometry;
#[cfg(all(windows, feature = "diagnostics"))]
mod book;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod port;
#[cfg(windows)]
mod port_cbv;
#[cfg(windows)]
pub mod port_descriptors;
#[cfg(windows)]
mod port_journal;
#[cfg(windows)]
mod land;
pub mod list;
pub mod object;
#[cfg(windows)]
mod ownership;
#[cfg(windows)]
pub mod overlay;
#[cfg(windows)]
pub mod window;
#[cfg(windows)]
pub mod bvh;
#[cfg(windows)]
mod rt;
#[cfg(windows)]
mod sparse;
pub mod pipeline;
#[cfg(windows)]
mod picked;
#[cfg(windows)]
mod pool;
#[cfg(all(windows, feature = "diagnostics"))]
mod popwatch;
#[cfg(windows)]
mod primitive;
pub mod query;
pub mod queue;
#[cfg(feature = "diagnostics")]
pub mod replay;
#[cfg(windows)]
mod residency;
#[cfg(any(windows, test))]
mod remap_ranges;
pub mod resource;
pub mod root;
#[cfg(any(windows, test))]
mod root_constants;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod sampler;
pub mod shader_cache;
pub mod shader_replace;
#[cfg(windows)]
mod memory;
#[cfg(any(windows, test))]
mod gpu_readonly;
#[cfg(windows)]
pub mod nvprofile;
#[cfg(windows)]
mod shadow;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod streamed;
#[cfg(windows)]
mod tiles;
pub mod signature;
#[cfg(any(windows, test))]
mod sweep_policy;
#[cfg(any(windows, test))]
mod submission_ranges;
mod switch;
#[cfg(all(windows, feature = "diagnostics"))]
mod ab;
#[cfg(windows)]
mod tdr;
#[cfg(windows)]
mod texture;
pub mod timeline;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod umem;
#[cfg(windows)]
pub use umem::use_plan_dir as use_umem_plan_dir;
#[cfg(windows)]
mod upload;
#[cfg(any(windows, test))]
mod upload_feed;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod texback;
#[cfg(windows)]
pub use texback::item::{ItemReadback, ItemRegion};
#[cfg(windows)]
pub use texback::{WaterQueryRead, register_water_query, water_query_read};

#[cfg(windows)]
pub use host::on_failure;

/// Whether `switch` is on now, if it is one of those `VICTORY_AB` turns on and
/// off while the title runs (`ab`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}

#[cfg(windows)]
/// Blocks until every queued host pipeline is made, at most two minutes
/// (the title's render phases are built: `apps/victory` `hooks`).
pub fn wait_until_pipelines_made() {
    HOLDING_INPUT.store(true, std::sync::atomic::Ordering::Relaxed);
    let began = std::time::Instant::now();
    let queued = pipeline::make::waiting();
    while pipeline::make::waiting() > 0 && began.elapsed() < std::time::Duration::from_secs(120) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    tracing::info!(
        queued_at_its_start = queued,
        left = pipeline::make::waiting(),
        ms = began.elapsed().as_millis() as u64,
        "pipelines: the title's render phases are built; it was held until the queued pipelines were made"
    );
    HOLDING_INPUT.store(false, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(windows)]
pub fn set_world_pipeline_loading(open: bool) {
    pipeline::make::set_world_pipeline_loading(open);
}

#[cfg(windows)]
pub fn allow_direct_readback() {
    texback::allow_direct_readback();
}

/// The title is held until its pipelines are made: input is not given to it.
static HOLDING_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the title is held until its pipelines are made
/// ([`wait_until_pipelines_made`]): `victory-hle` gameinput gives it no input.
pub fn holding_input() -> bool {
    HOLDING_INPUT.load(std::sync::atomic::Ordering::Relaxed)
}

/// What is printed with each frame report (`victory-hle` gameinput's line).
static ON_EVERY_REPORT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Sets what is printed with each frame report.
pub fn on_every_report(report: fn()) {
    let _ = ON_EVERY_REPORT.set(report);
}

/// More of what is printed with each frame report (diagnostics).
pub(crate) static ON_REPORT: std::sync::Mutex<Vec<fn()>> = std::sync::Mutex::new(Vec::new());

/// Adds to what is printed with each frame report.
pub fn on_report(report: fn()) {
    ON_REPORT.lock().unwrap_or_else(|e| e.into_inner()).push(report);
}

/// What the frame is at (`copystat::phase`), for the sampling profiler.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn frame_phase() -> u32 {
    copystat::phase()
}

/// Frames accepted by the swap chain, for the independent hang watchdog.
#[cfg(windows)]
pub fn frames_presented() -> u64 {
    host::PRESENTED_FRAMES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Frames the title has begun (its frame waits that ended), for logs.
pub fn frames_begun() -> u64 {
    frame::current()
}
#[cfg(windows)]
pub use inplace::{title_memory_freeing, title_memory_section, title_memory_section_gone, title_memory_view};
#[cfg(windows)]
pub use gpu_readonly::{title_gpu_protection, title_gpu_protection_lost, title_gpu_protection_tracked};
#[cfg(windows)]
pub use watch::{
    Remapping, kernel_writing, title_memory_allocated, title_memory_freed, title_memory_reading, title_memory_remapped,
    title_memory_remap_ranges, title_memory_remapping, title_memory_remapping_of, title_memory_splitting,
    title_memory_unmapping, title_memory_written,
    writing as kernel_will_write,
};
