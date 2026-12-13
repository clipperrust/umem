//! Streamed resources' physical chunks: written once by the loader, final
//! from their placement to their release (ported from Larp). The mechanism
//! is `crate::finals`; this module holds what the pager says.
//!
//! **What the title says.** Every streamed resource is placed by its store's
//! place function on the streaming thread, and every place function ends with
//! `xmem_pager_writeback_ranges_if_unaliased_q(map)`: the walk of the map's
//! physical chunks that writes their cache lines back on the console when the
//! pager's two windows are one. No place function writes a physical chunk,
//! and no code of the title's was found that writes one afterwards. A chunk
//! goes back to the pager through `xmem_stream_free_single_chunk_q(address,
//! size, is_physical)`, or, below 0x801 bytes and for a map with a page
//! count, through `xmem_resource_map_release_q`, which walks the map's
//! chunks. A freed range can be handed out again at once.
//!
//! **What is done with it.** The front end (`apps/victory` `hooks`) detours
//! the three functions and tells this module of each placed physical chunk
//! ([`placed`]) and each released one ([`released`]). A placed chunk's range
//! is final with a new generation; a placement over a final range replaces
//! it, a release ends it, and so does a write of the layer's own.
//!
//! **Where the GPU reads a chunk.** The map names a chunk by its address in
//! the pager's CPU window (window A); the title moves an address `x` with
//! `A <= x < A + size` to `x - A + B` in the GPU window (window B) before the
//! GPU is given it. Final ranges are kept at the addresses the GPU is given
//! ([`Windows::bound`]), where host copies are keyed.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[cfg(windows)]
pub use frame_heap::{FrameHeapSpan, frame_heap_layout, frame_heap_write};
#[cfg(windows)]
pub(crate) use frame_heap::{flush as flush_frame_heap, heap_copy, report as report_frame_heap, retained as frame_heap_retained};
#[cfg(any(windows, test))]
mod frame_heap;
#[cfg(any(windows, test))]
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock, RwLockReadGuard},
};

/// The pager's windows, as the title's globals hold them at a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windows {
    /// Window A's base (`xmem_pager_cpu_window_A`).
    pub cpu: usize,
    /// The bytes of each window (`xmem_pager_window_size`).
    pub size: usize,
    /// Window B's base (`xmem_pager_gpu_window_B`).
    pub gpu: usize,
}

impl Windows {
    /// The address the GPU is given for title address `at`: moved from
    /// window A to window B, as the title does; else itself.
    fn bound(&self, at: usize) -> usize {
        if at >= self.cpu && at - self.cpu < self.size { at - self.cpu + self.gpu } else { at }
    }
}

/// The windows last told: our own writes into window A are found in the
/// registry through them.
static WINDOWS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

fn note_windows(w: Windows) {
    if WINDOWS[1].load(Relaxed) == w.size && WINDOWS[0].load(Relaxed) == w.cpu && WINDOWS[2].load(Relaxed) == w.gpu {
        return;
    }
    WINDOWS[0].store(w.cpu, Relaxed);
    WINDOWS[2].store(w.gpu, Relaxed);
    WINDOWS[1].store(w.size, Relaxed);
    #[cfg(windows)]
    if w.size != 0 && crate::bvh::hooked() {
        crate::rt::window_opened(w.gpu as u64, w.size as u64);
        if w.cpu != w.gpu {
            crate::rt::window_opened(w.cpu as u64, w.size as u64);
        }
    }
    tracing::info!(
        cpu = format_args!("{:#x}", w.cpu),
        gpu = format_args!("{:#x}", w.gpu),
        size = format_args!("{:#x}", w.size),
        "streamed chunks: the pager's windows (a chunk's range is kept at its window-B address)"
    );
}

/// Where the title keeps the pager's windows (window A's base, the size,
/// window B's base: eight bytes each), told before the title runs.
static GLOBALS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// The title's globals of the pager's windows are at these addresses
/// (`apps/victory` `hooks`).
pub fn window_globals(cpu: usize, size: usize, gpu: usize) {
    for (slot, at) in GLOBALS.iter().zip([cpu, size, gpu]) {
        slot.store(at, Relaxed);
    }
}

/// Whether any of `[at, at + len)` lies in either of the pager's windows as
/// the title's globals hold them now (false while they are unknown or
/// unset): `crate::rt` keeps the card ranges of its structure buffers out of
/// them, so a structure's card address is never a title address of streamed
/// memory (a prebuilt structure's name).
pub(crate) fn meets_window(at: u64, len: u64) -> bool {
    let read = |i: usize| match GLOBALS[i].load(Relaxed) {
        0 => 0,
        // SAFETY: an eight-byte global of the title's mapped image.
        g => unsafe { (g as *const u64).read_volatile() },
    };
    let (cpu, size, gpu) = (read(0), read(1), read(2));
    let end = at.saturating_add(len.max(1));
    size != 0 && [cpu, gpu].iter().any(|&base| base != 0 && at < base + size && base < end)
}

/// The window-B address of title address `at` if it lies in window A.
pub(crate) fn alias(at: usize) -> Option<usize> {
    let w = Windows { cpu: WINDOWS[0].load(Relaxed), size: WINDOWS[1].load(Relaxed), gpu: WINDOWS[2].load(Relaxed) };
    if w.size == 0 {
        return None;
    }
    let bound = w.bound(at);
    (bound != at).then_some(bound)
}

/// The title placed a resource whose physical chunks are `chunks` (address
/// in window A as its map names it, bytes): each is final from now on, with
/// a new generation, in place of any final range it overlaps.
pub fn placed(windows: Windows, chunks: &[(usize, usize)]) {
    note_windows(windows);
    for &(title, size) in chunks {
        if title == 0 || size == 0 {
            continue;
        }
        let start = windows.bound(title);
        if let Some(end) = start.checked_add(size) {
            crate::finals::make(crate::finals::Class::Streamed, start, end);
            #[cfg(windows)]
            if !pager_holds(start, end) {
                crate::shadow::stage_streamed_geometry(title, start, end);
            }
        }
    }
}

/// The title gives the physical chunk at `title` (window A), `size` bytes,
/// back to the pager: what is final there stops being so. Called before the
/// title's function runs, so before the range can be handed out again.
pub fn released(windows: Windows, title: usize, size: usize) {
    note_windows(windows);
    let start = windows.bound(title);
    // A late texture readback must never write into a slot the pager has
    // already handed to a different streamed resource.
    #[cfg(windows)]
    if pager_holds(start, start.saturating_add(size)) {
        crate::texback::remapped(start, size);
        crate::descriptor::host::remapped(start, size);
    }
    // The prebuilt structures named in it end (`crate::rt`), at either of
    // its addresses (the title names a structure by the address the card is
    // given, window B's; window A's too, in case).
    #[cfg(windows)]
    {
        crate::rt::released(start, size.max(1));
        if title != start {
            crate::rt::released(title, size.max(1));
        }
    }
    crate::finals::end(start, start.saturating_add(size.max(1)));
}

// Arena routing adapted from VODKA's pieces. CGBJ binds the existing
// sparse shadow backing using the buffer's original title address.
#[cfg(windows)]
static PAGER_ARENA: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();

// VODKA's pieces retire independently of what is still recorded or running
// on the card. Use the original title address in CGBJ and hold the allocation
// identity separately from the GPU backing.
#[cfg(any(windows, test))]
#[derive(Clone)]
pub(crate) struct Allocation {
    end: Arc<RwLock<usize>>,
}

#[cfg(any(windows, test))]
impl Allocation {
    pub(crate) fn writing(&self, end: usize) -> Option<RwLockReadGuard<'_, usize>> {
        let live = self.end.read().unwrap_or_else(|e| e.into_inner());
        (end <= *live).then_some(live)
    }

    #[cfg(windows)]
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.end, &other.end)
    }
}

/// Internal mip handle for a source whose bytes belong to live pager
/// allocations. Each segment retains the identity found at recording.
/// Adjacent allocations may supply consecutive levels of one texture.
#[cfg(any(windows, test))]
#[derive(Clone)]
pub(crate) struct MipHandle {
    first: (Allocation, usize),
    rest: Vec<(Allocation, usize)>,
}

#[cfg(any(windows, test))]
pub(crate) struct MipRead<'a> {
    _first: RwLockReadGuard<'a, usize>,
    _rest: Vec<RwLockReadGuard<'a, usize>>,
}

#[cfg(any(windows, test))]
impl MipHandle {
    /// Pins every contributing segment while CPU or GPU upload preparation
    /// reads from the title. An old handle cannot read a reused suffix.
    pub(crate) fn read(&self) -> Option<MipRead<'_>> {
        let (allocation, end) = &self.first;
        let first = allocation.writing(*end)?;
        let rest = self.rest.iter().map(|(allocation, end)| allocation.writing(*end))
            .collect::<Option<Vec<_>>>()?;
        Some(MipRead { _first: first, _rest: rest })
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct Allocations(BTreeMap<usize, Allocation>);

#[cfg(any(windows, test))]
impl Allocations {
    fn insert(&mut self, at: usize, end: usize) {
        self.0.insert(at, Allocation {
            end: Arc::new(RwLock::new(end)),
        });
    }

    fn find(&self, at: usize, end: usize) -> Option<Allocation> {
        let (_, allocation) = self.0.range(..=at).next_back()?;
        let _live = allocation.writing(end)?;
        Some(allocation.clone())
    }

    fn mip(&self, at: usize, end: usize) -> Option<MipHandle> {
        if at >= end {
            return None;
        }
        let (&first, _) = self.0.range(..=at).next_back()?;
        let mut cursor = at;
        let mut segments = self.0.range(first..end)
            .map_while(|(&start, allocation)| {
                let live = *allocation.end.read().unwrap_or_else(|e| e.into_inner());
                let limit = end.min(live);
                if start > cursor || limit <= cursor {
                    return None;
                }
                cursor = limit;
                Some((allocation.clone(), limit))
            });
        let first = segments.next()?;
        if first.1 == end {
            return Some(MipHandle { first, rest: Vec::new() });
        }
        // An unusually fragmented texture stays on the existing partial
        // mapping path instead of pinning an unbounded number of leases.
        let mut rest = Vec::new();
        for segment in segments.take(31) {
            let complete = segment.1 == end;
            rest.push(segment);
            if complete {
                return Some(MipHandle { first, rest });
            }
        }
        None
    }

    fn retire(&mut self, at: usize) -> Option<usize> {
        let (&start, allocation) = self.0.range(..=at).next_back()?;
        let mut end = allocation.end.write().unwrap_or_else(|e| e.into_inner());
        if at >= *end {
            return None;
        }
        let retired_end = std::mem::replace(&mut *end, at);
        drop(end);
        if at == start {
            self.0.remove(&start);
        }
        Some(retired_end)
    }
}

#[cfg(windows)]
static ALLOCATIONS: std::sync::LazyLock<RwLock<Allocations>> = std::sync::LazyLock::new(RwLock::default);
#[cfg(windows)]
static MIP_REUSE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static STALE_LANDINGS: AtomicUsize = AtomicUsize::new(0);

/// Published by the pager before the allocation address is returned.
#[cfg(windows)]
pub fn pager_allocated(at: usize, len: usize) {
    if let Some(end) = at.checked_add(len).filter(|&end| pager_holds(at, end)) {
        ALLOCATIONS.write().unwrap_or_else(|e| e.into_inner()).insert(at, end);
    }
}

/// Retire the released suffix before the pager can reuse its pages.
#[cfg(windows)]
pub fn pager_retired(at: usize) {
    let released = ALLOCATIONS.write().unwrap_or_else(|e| e.into_inner()).retire(at);
    if let Some(end) = released {
        crate::shadow::retire_pager_pieces(at as u64, end as u64);
        crate::texture::pager_released();
    }
}

#[cfg(windows)]
pub(crate) fn allocation(at: usize, end: usize) -> Option<Allocation> {
    if !pager_holds(at, end) {
        return None;
    }
    ALLOCATIONS.read().unwrap_or_else(|e| e.into_inner()).find(at, end)
}

#[cfg(windows)]
pub(crate) fn mip_handle(at: usize, end: usize) -> Option<MipHandle> {
    if !pager_holds(at, end) {
        return None;
    }
    ALLOCATIONS.read().unwrap_or_else(|e| e.into_inner()).mip(at, end)
}

#[cfg(windows)]
pub(crate) fn note_mip_reuse(bytes: usize) {
    MIP_REUSE.fetch_add(bytes, Relaxed);
}

#[cfg(windows)]
pub(crate) fn note_stale_landing() {
    STALE_LANDINGS.fetch_add(1, Relaxed);
}

#[cfg(windows)]
pub(crate) fn take_reuse_stats() -> (usize, usize) {
    (MIP_REUSE.swap(0, Relaxed), STALE_LANDINGS.swap(0, Relaxed))
}

/// Publishes the new pager's unified title range before the first allocation.
#[cfg(windows)]
pub fn pager_opened(base: usize, size: usize) {
    if let Some(end) = base.checked_add(size) {
        let _ = PAGER_ARENA.set((base, end));
        note_windows(Windows { cpu: base, size, gpu: base });
    }
}

#[cfg(windows)]
pub(crate) fn pager_holds(from: usize, to: usize) -> bool {
    PAGER_ARENA.get().is_some_and(|&(start, end)| start <= from && from < to && to <= end)
}

#[cfg(windows)]
pub(crate) fn pager_active() -> bool {
    PAGER_ARENA.get().is_some()
}

/// Dedicated bytes and process-local budget and use on the renderer's adapter.
#[cfg(windows)]
pub fn local_memory() -> Option<(u64, u64, u64)> {
    let host = crate::host::host()?;
    static DEDICATED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let dedicated = *DEDICATED.get_or_init(|| host.card_details().map_or(0, |card| card.dedicated));
    let (budget, used) = host.local_video_memory()?;
    Some((dedicated, budget, used))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_handles_pin_each_adjacent_allocation_and_refuse_reused_suffixes() {
        let mut allocations = Allocations::default();
        allocations.insert(0x1000, 0x3000);
        allocations.insert(0x3000, 0x5000);
        allocations.insert(0x6000, 0x8000);
        let mip = allocations.mip(0x1800, 0x4800).unwrap();
        assert!(mip.read().is_some());
        assert!(allocations.mip(0x3800, 0x6100).is_none());
        let tail = allocations.mip(0x3200, 0x3800).unwrap();
        assert_eq!(allocations.retire(0x4000), Some(0x5000));
        allocations.insert(0x4000, 0x5000);
        assert!(mip.read().is_none());
        assert!(tail.read().is_some());
        assert!(allocations.mip(0x1800, 0x4800).unwrap().read().is_some());
    }

    #[test]
    fn window_a_moves_to_window_b() {
        let w = Windows { cpu: 0x1000_0000, size: 0x100_0000, gpu: 0x8000_0000 };
        assert_eq!(w.bound(0x1000_0010), 0x8000_0010);
        assert_eq!(w.bound(0x1100_0000), 0x1100_0000);
        assert_eq!(w.bound(0x0fff_ffff), 0x0fff_ffff);
    }

    #[test]
    fn trimmed_and_reissued_ranges_cannot_receive_old_gpu_writes() {
        let mut allocations = Allocations::default();
        allocations.insert(0x1000, 0x4000);
        let old = allocations.find(0x2000, 0x4000).unwrap();
        assert_eq!(allocations.retire(0x3000), Some(0x4000));
        assert!(old.writing(0x3000).is_some());
        assert!(old.writing(0x3001).is_none());
        allocations.insert(0x3000, 0x4000);
        assert!(old.writing(0x4000).is_none());
        assert!(allocations.find(0x3000, 0x4000).is_some());
        assert_eq!(allocations.retire(0x1000), Some(0x3000));
        allocations.insert(0x1000, 0x3000);
        assert!(old.writing(0x2000).is_none());
    }
}
