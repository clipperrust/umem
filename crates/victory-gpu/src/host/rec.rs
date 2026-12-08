//! A host list's D3D12 list, with barrier calls joined
//! (`VICTORY_JOIN_BARRIERS=1`; off by default; A/B-able with
//! `VICTORY_AB=<s>,VICTORY_JOIN_BARRIERS`).
//!
//! The state changes the host asks for (`crate::list::ensure_state`, the
//! aliasing before a texture's first upload) and the title's own barriers
//! wait here instead of going to the list at once; they go, in the order
//! they were asked for, in one call, at the next use of the list for
//! anything else. Every use goes through [`Rec`]'s `Deref`, so nothing is
//! recorded before a barrier asked for earlier. In a replay of capture
//! replay5 joining the calls that had no work between them saved 2.4 ms of
//! 79.5 (2,490 calls joined, 1,619 of them a texture's state change after
//! its upload followed by the next texture's aliasing).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

pub(crate) const COMPUTE_UAV: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
    SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
    SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
    AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
};

pub(crate) fn supports_enhanced(device: &ID3D12Device) -> bool {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    // SAFETY: the output type and size match the feature being queried.
    let known = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS12,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
        )
    };
    known.is_ok() && options.EnhancedBarriersSupported.as_bool()
}

/// # Safety
/// The list is open and its device supports enhanced barriers.
pub(crate) unsafe fn record_compute_uav(list: &ID3D12GraphicsCommandList7) {
    // SAFETY: the caller's; the description is live through the call.
    unsafe {
        list.Barrier(&[D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 {
                pGlobalBarriers: &COMPUTE_UAV,
            },
        }]);
    }
}

/// Whether barriers are held now (`VICTORY_JOIN_BARRIERS=1`, or its phase
/// of `VICTORY_AB`).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_BARRIERS") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_JOIN_BARRIERS").is_some_and(|v| v == "1"))
}

/// Barriers held. Their resources are borrowed: the list's states hold the
/// textures (`HostList::transition`), and the title's barriers name what
/// the title keeps alive until the list has run.
struct Held(Vec<D3D12_RESOURCE_BARRIER>);

// SAFETY: borrowed interface pointers of free-threaded objects.
unsafe impl Send for Held {}

/// Since the last frame-rate line: barrier calls asked for while held, and
/// calls made of them.
pub(crate) static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static GROUPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static EMPTY_LISTS_SKIPPED: AtomicU64 = AtomicU64::new(0);

fn track_empty_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_SKIP_EMPTY_LISTS"))
}

pub(crate) fn count_group(scoped: bool) {
    GROUPS[usize::from(scoped)].fetch_add(1, Relaxed);
}

pub(crate) struct Rec {
    list: ID3D12GraphicsCommandList,
    enhanced: OnceLock<Option<ID3D12GraphicsCommandList7>>,
    depth_bounds: OnceLock<Option<ID3D12GraphicsCommandList1>>,
    touched: AtomicBool,
    any: AtomicBool,
    held: Mutex<Held>,
}

impl Rec {
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Self {
        Self {
            list,
            enhanced: OnceLock::new(),
            depth_bounds: OnceLock::new(),
            touched: AtomicBool::new(!track_empty_lists()),
            any: AtomicBool::new(false),
            held: Mutex::new(Held(Vec::new())),
        }
    }

    pub(crate) fn depth_bounds_list(&self) -> Option<&ID3D12GraphicsCommandList1> {
        let list = self
            .depth_bounds
            .get_or_init(|| self.list.cast().ok())
            .as_ref()?;
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.touch();
        Some(list)
    }

    fn touch(&self) {
        if !self.touched.load(Relaxed) {
            self.touched.store(true, Relaxed);
        }
    }

    /// The close still flushes every queued barrier. Closing an otherwise
    /// untouched list does not by itself record GPU work.
    pub(crate) unsafe fn close(&self) -> windows::core::Result<()> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        // SAFETY: the caller owns the open command list.
        unsafe { self.list.Close() }
    }

    pub(crate) fn recording_started(&self) {
        self.touched.store(!track_empty_lists(), Relaxed);
    }

    pub(crate) fn skip_empty(&self) -> bool {
        if self.touched.load(Relaxed) {
            return false;
        }
        #[cfg(feature = "diagnostics")]
        if super::timing() || crate::replay::record::on() {
            return false;
        }
        EMPTY_LISTS_SKIPPED.fetch_add(1, Relaxed);
        true
    }

    /// # Safety
    /// The list is open. Returns false without recording when unavailable.
    pub(crate) unsafe fn compute_uav_barrier(&self) -> bool {
        let enhanced = self.enhanced.get_or_init(|| {
            let mut device: Option<ID3D12Device> = None;
            // SAFETY: `device` is a writable interface output.
            unsafe { self.list.GetDevice(&mut device) }.ok()?;
            if !supports_enhanced(&device?) {
                return None;
            }
            self.list.cast().ok()
        });
        let Some(list) = enhanced else { return false };
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.touch();
        // SAFETY: the caller's; support was queried on the owning device.
        unsafe { record_compute_uav(list) };
        true
    }

    /// Records `barriers` now, or holds them for the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        self.touch();
        if !on() {
            // (What was held while it was on goes first.)
            if self.any.load(Relaxed) {
                self.flush();
            }
            // SAFETY: the caller's.
            unsafe { self.list.ResourceBarrier(barriers) };
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        // A resource whose state changes again: what is held goes first, so
        // that no call holds two changes of one resource.
        if barriers
            .iter()
            .filter_map(named)
            .any(|r| held.0.iter().filter_map(named).any(|h| h == r))
        {
            // SAFETY: as in `flush`.
            unsafe { self.list.ResourceBarrier(&held.0) };
            held.0.clear();
            STATS[1].fetch_add(1, Relaxed);
        }
        // SAFETY: a plain copy of the descriptions; nothing is released
        // through them (their pointers are borrowed, `ManuallyDrop`).
        held.0
            .extend(barriers.iter().map(|b| unsafe { std::ptr::read(b) }));
        STATS[0].fetch_add(1, Relaxed);
        self.any.store(true, Relaxed);
    }

    /// What is held goes to the list, in one call.
    fn flush(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.any.store(false, Relaxed);
        if held.0.is_empty() {
            return;
        }
        // SAFETY: the barriers were asked for on this open list, in order;
        // their resources are alive (`Held`).
        unsafe { self.list.ResourceBarrier(&held.0) };
        held.0.clear();
        STATS[1].fetch_add(1, Relaxed);
    }
}

/// The resource a state change or aliasing names (its interface pointer).
fn named(b: &D3D12_RESOURCE_BARRIER) -> Option<usize> {
    // SAFETY: the union's member is the one `Type` says; a pointer read.
    unsafe {
        let p: Option<&ID3D12Resource> = match b.Type {
            D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => b.Anonymous.Transition.pResource.as_ref(),
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => b.Anonymous.Aliasing.pResourceAfter.as_ref(),
            _ => None,
        };
        p.map(|r| windows::core::Interface::as_raw(r) as usize)
    }
}

impl std::ops::Deref for Rec {
    type Target = ID3D12GraphicsCommandList;

    /// The list, with what is held recorded first.
    fn deref(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.touch();
        &self.list
    }
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    let empty = EMPTY_LISTS_SKIPPED.swap(0, Relaxed);
    if empty != 0 {
        tracing::info!(
            empty,
            "untouched GPU command lists skipped (VICTORY_SKIP_EMPTY_LISTS)"
        );
    }
    let [asked, made] = [0, 1].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if asked > 0.0 {
        tracing::info!(
            "barrier calls per frame (VICTORY_JOIN_BARRIERS): {asked:.0} asked for, {made:.0} made of them"
        );
    }
    let [fallback, scoped] = GROUPS
        .each_ref()
        .map(|n| n.swap(0, Relaxed) as f64 / frames);
    if fallback > 0.0 || scoped > 0.0 {
        tracing::info!(
            "barrier groups per frame (VICTORY_PRECISE_BARRIERS): {scoped:.1} compute UAV, {fallback:.1} legacy"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_an_untouched_list_leaves_it_empty_but_a_barrier_marks_it() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else {
            return;
        };
        // SAFETY: plain device calls for a private allocator and list.
        let (allocator, raw): (_, ID3D12GraphicsCommandList) = unsafe {
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let raw = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .unwrap();
            (allocator, raw)
        };
        let list = Rec::new(raw);
        list.touched.store(false, Relaxed);
        // SAFETY: our open list. It has never been submitted.
        unsafe { list.close() }.unwrap();
        assert!(list.skip_empty());
        // SAFETY: the list is closed, and the allocator has never run.
        unsafe { list.list.Reset(&allocator, None) }.unwrap();
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
            },
            ..Default::default()
        };
        // SAFETY: a global UAV barrier on our open list.
        unsafe {
            list.barriers(&[barrier]);
            list.close().unwrap();
        }
        assert!(!list.skip_empty());
    }
}
