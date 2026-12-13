//! Texture readback items adapted from VODKA (GPL-3.0-or-later).
//! CGBJ sends a compatible subresource straight into a CPU-mapped D3D12
//! readback buffer. The item and every recording hold independent references.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};

use victory_umem::budget::{Budget, Reservation};
use windows::Win32::Graphics::Direct3D12::*;

use crate::object::This;
use crate::resource::HostTexture;

const MAX_ITEM: u64 = 8 << 20;
static BUDGET: LazyLock<Arc<Budget>> =
    LazyLock::new(|| Budget::new("texture readback items", 32 << 20));
static ITEMS: AtomicU64 = AtomicU64::new(0);
static COPIED: AtomicU64 = AtomicU64::new(0);

/// Title item shape after format substitution.
#[derive(Clone, Copy)]
pub struct ItemRegion {
    pub level: u32,
    pub slice: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub pitch: u32,
}

pub struct ItemReadback {
    copy: Arc<HostTexture>,
    readback: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    subresource: u32,
    data: usize,
    bytes: u32,
    rows: u32,
    _reservation: Reservation,
}

impl ItemReadback {
    /// Creates storage only when the title and driver agree on the 2D
    /// subresource layout. The caller retains its normal fallback path.
    ///
    /// # Safety
    /// `texture` must be a live title resource kept through the call.
    pub unsafe fn new(texture: usize, region: ItemRegion) -> Option<Arc<Self>> {
        let texture = texture as This;
        if !crate::resource::is_resource(texture) || crate::resource::title_fills(texture) {
            return None;
        }
        let host = crate::host::host()?;
        // The title owns this item and texture. Avoid making an uninitialized
        // target solely for readback if nothing has recorded any use yet.
        let copy = crate::resource::made_copy(texture)?;
        // SAFETY: Arc holds the live resource.
        let desc = unsafe { copy.texture.GetDesc() };
        let mips = u32::from(desc.MipLevels);
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || desc.SampleDesc.Count != 1
            || region.level >= mips
            || region.slice >= u32::from(desc.DepthOrArraySize)
            || region.format != desc.Format.0 as u32
            || desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
        {
            return None;
        }
        let subresource = region.slice * mips + region.level;
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut rows = 0;
        let mut bytes = 0;
        // SAFETY: all outputs hold one entry; the subresource was checked.
        unsafe {
            host.device.GetCopyableFootprints(
                &desc,
                subresource,
                1,
                0,
                Some(&mut footprint),
                Some(&mut rows),
                None,
                Some(&mut bytes),
            );
        }
        let shape = footprint.Footprint;
        if footprint.Offset != 0
            || rows == 0
            || shape.Depth != 1
            || (shape.Width, shape.Height, shape.RowPitch)
                != (region.width, region.height, region.pitch)
        {
            return None;
        }
        let extent = shape.RowPitch.checked_mul(rows)?;
        if bytes == 0 || bytes > u64::from(extent) || u64::from(extent) > MAX_ITEM {
            return None;
        }
        let reservation = BUDGET.try_reserve(u64::from(extent).next_multiple_of(64 << 10))?;
        let readback = host.read_back_buffer(u64::from(extent))?;
        let mut data = std::ptr::null_mut();
        // SAFETY: this new readback is not visible to the GPU or any reader
        // until it has been initialized and published.
        unsafe {
            let no_read = D3D12_RANGE::default();
            readback.Map(0, Some(&no_read), Some(&mut data)).ok()?;
            if data.is_null() {
                readback.Unmap(0, None);
                return None;
            }
            data.cast::<u8>().write_bytes(0, extent as usize);
        }
        ITEMS.fetch_add(1, Relaxed);
        Some(Arc::new(Self {
            copy,
            readback,
            footprint,
            subresource,
            data: data as usize,
            bytes: extent,
            rows,
            _reservation: reservation,
        }))
    }

    pub fn address(&self) -> usize {
        self.data
    }
    pub fn bytes(&self) -> u32 {
        self.bytes
    }
    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// Queues a readback into this item's pinned destination.
    ///
    /// # Safety
    /// `list` is the live open title command list.
    pub unsafe fn record(self: &Arc<Self>, list: usize) -> bool {
        let Some(list) = crate::list::checked_host_list(list as This) else {
            return false;
        };
        list.settle(&self.copy, D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32);
        let src = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: the command borrows the texture; the item holds it.
            pResource: unsafe { std::mem::transmute_copy(&self.copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: self.subresource,
            },
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above for the item's buffer.
            pResource: unsafe { std::mem::transmute_copy(&self.readback) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: self.footprint,
            },
        };
        // SAFETY: the caller gave an open list. Both resources are held
        // until the queue completes, including if the item is freed early.
        unsafe { list.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None) };
        list.hold(Box::new(self.clone()));
        COPIED.fetch_add(u64::from(self.bytes), Relaxed);
        true
    }
}

impl Drop for ItemReadback {
    fn drop(&mut self) {
        // SAFETY: an item or recorded copy owns a reference whenever its
        // persistent mapping may be used.
        unsafe { self.readback.Unmap(0, None) };
    }
}

pub(super) fn report() {
    let made = ITEMS.swap(0, Relaxed);
    let copied_bytes = COPIED.swap(0, Relaxed);
    if made != 0 || copied_bytes != 0 {
        tracing::info!(
            made,
            copied_bytes,
            live_bytes = BUDGET.used(),
            "pager: direct texture readback items"
        );
    }
}
