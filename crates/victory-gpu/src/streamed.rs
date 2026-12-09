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
            crate::shadow::stage_streamed_geometry(title, start, end);
        }
    }
}

/// The title gives the physical chunk at `title` (window A), `size` bytes,
/// back to the pager: what is final there stops being so. Called before the
/// title's function runs, so before the range can be handed out again.
pub fn released(windows: Windows, title: usize, size: usize) {
    note_windows(windows);
    let start = windows.bound(title);
    // The prebuilt structures named in it end (`crate::rt`), at either of
    // its addresses (the title names a structure by the address the card is
    // given, window B's; window A's too, in case).
    #[cfg(windows)]
    for at in [title, start] {
        crate::rt::released(at, size.max(1));
    }
    crate::finals::end(start, start.saturating_add(size.max(1)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_a_moves_to_window_b() {
        let w = Windows { cpu: 0x1000_0000, size: 0x100_0000, gpu: 0x8000_0000 };
        assert_eq!(w.bound(0x1000_0010), 0x8000_0010);
        assert_eq!(w.bound(0x1100_0000), 0x1100_0000);
        assert_eq!(w.bound(0x0fff_ffff), 0x0fff_ffff);
    }
}
