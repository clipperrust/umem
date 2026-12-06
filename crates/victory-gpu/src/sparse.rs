//! Reserved buffers for ray tracing's structure memory and positions' pool
//! (`crate::rt`), as Larp has them (`CreateReservedResource`, card memory
//! mapped chunk by chunk). Not made here: [`Sparse::new`] makes nothing, and
//! `crate::rt` makes every such buffer whole, which is Larp's own path where
//! a card has no tiled resources. The cost: a whole buffer holds its memory
//! from the start (the positions' pool, `VICTORY_RT_POSITIONS_MB`, 512 MiB by
//! default; each block of the title's structure memory at its size).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATES, ID3D12Resource};

/// What a buffer is for, counted apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// The positions' pool.
    Positions = 0,
    /// Blocks of the title's structure memory.
    Structures = 1,
}

/// A reserved buffer; none is made here.
pub(crate) struct Sparse {
    resource: ID3D12Resource,
}

/// Bytes of a [`Sparse`] in use; none is made here.
pub(crate) struct Span {
    _sparse: Arc<Sparse>,
}

/// Buffers made whole in place of reserved ones, by class.
static WHOLE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A buffer of `class` is made whole in place of a reserved one.
pub(crate) fn whole(class: Class) {
    WHOLE[class as usize].fetch_add(1, Relaxed);
}

impl Sparse {
    /// A reserved buffer of `size` bytes: none here (the caller makes the
    /// buffer whole).
    pub(crate) fn new(_size: u64, _chunk: u64, _state: D3D12_RESOURCE_STATES, _class: Class) -> Option<Arc<Sparse>> {
        None
    }

    pub(crate) fn resource(&self) -> &ID3D12Resource {
        &self.resource
    }

    /// The span of `[at, at + len)`.
    pub(crate) fn span(self: &Arc<Self>, _at: u64, _len: u64) -> Option<Span> {
        Some(Span { _sparse: self.clone() })
    }
}

impl Span {
    /// Chunks: first, count, mapped (for diagnostics lines).
    pub(crate) fn chunks(&self) -> (u64, u32, u32) {
        (0, 0, 0)
    }
}

/// The figures of a class for the report (diagnostics).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) struct Counts {
    pub(crate) tier: i32,
    pub(crate) buffers: u64,
    pub(crate) reserved: u64,
    pub(crate) held: u64,
    pub(crate) mapped: u64,
    pub(crate) whole: u64,
    pub(crate) refused: u64,
    pub(crate) maps: u64,
    pub(crate) unmaps: u64,
}

/// [`Counts`] of `class`: every buffer whole.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn counts(class: Class) -> Counts {
    Counts {
        tier: 0,
        buffers: 0,
        reserved: 0,
        held: 0,
        mapped: 0,
        whole: WHOLE[class as usize].load(Relaxed),
        refused: 0,
        maps: 0,
        unmaps: 0,
    }
}
