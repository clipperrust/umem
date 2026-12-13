//! Reserved host buffers for RT and streamed geometry.
//!
//! An RT range retains a span for every tile it can reach. Mapping changes
//! run before the submission's lists on Victory's direct queue. Released
//! tiles can return to the buffer pool only after the unmap's fence completes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

use crate::tiles::BufferTiles;

const TILE: u64 = D3D12_TILED_RESOURCE_TILE_SIZE_IN_BYTES as u64;
const IDLE_MS: u64 = 2000;
const CLASSES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Positions = 0,
    Structures = 1,
    Geometry = 2,
}

pub(crate) struct Sparse {
    id: u64,
    resource: ID3D12Resource,
    width: u64,
    chunk: u64,
}

pub(crate) struct Span {
    sparse: Arc<Sparse>,
    chunks: RangeInclusive<u32>,
}

struct Chunk {
    users: u32,
    tiles: BufferTiles,
    mapped: bool,
    idle_at: u64,
}

struct Buffer {
    resource: ID3D12Resource,
    #[cfg(feature = "diagnostics")]
    width: u64,
    tiles_per_chunk: u32,
    class: Class,
    chunks: BTreeMap<u32, Chunk>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    buffers: BTreeMap<u64, Buffer>,
    pending: BTreeSet<(u64, u32)>,
    // Old idle entries can outlive a subsequent reacquisition of the chunk.
    idle: VecDeque<(u64, u64, u32)>,
    ended: Vec<Buffer>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
static PENDING: AtomicBool = AtomicBool::new(false);
static TIER: AtomicI32 = AtomicI32::new(0);
static WHOLE: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static REFUSED: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static MAPS: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static UNMAPS: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn enabled(device: &ID3D12Device, class: Class) -> bool {
    static ENABLED: [OnceLock<bool>; 2] = [const { OnceLock::new() }; 2];
    let geometry = class == Class::Geometry;
    let switch = if geometry { "VICTORY_STREAM_GEOMETRY" } else { "VICTORY_RT_SPARSE" };
    if !(geometry && crate::streamed::pager_active() || crate::switch::on(switch)) {
        return false;
    }
    *ENABLED[usize::from(geometry)].get_or_init(|| {
        #[cfg(feature = "diagnostics")]
        if crate::replay::record::on() {
            tracing::info!(?class, "buffers use whole allocations for frame capture");
            return false;
        }
        let tier = tiled_tier(device);
        TIER.store(tier, Ordering::Relaxed);
        let enabled = tier >= D3D12_TILED_RESOURCES_TIER_1.0;
        tracing::info!(tier, enabled, ?class, "tiled buffer backing");
        enabled
    })
}

fn tiled_tier(device: &ID3D12Device) -> i32 {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: the feature's output type and size match.
    let supported = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    supported.map_or(0, |()| options.TiledResourcesTier.0)
}

fn reserve(
    device: &ID3D12Device,
    width: u64,
    state: D3D12_RESOURCE_STATES,
) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: a plain device allocation with a matching output pointer.
    unsafe { device.CreateReservedResource(&desc, state, None, &mut resource) }?;
    resource.ok_or_else(windows::core::Error::empty)
}

pub(crate) fn whole(class: Class) {
    WHOLE[class as usize].fetch_add(1, Ordering::Relaxed);
}

fn span_chunks(width: u64, chunk: u64, at: u64, len: u64) -> Option<RangeInclusive<u32>> {
    let end = at.checked_add(len.max(1))?;
    if chunk == 0 || end > width {
        return None;
    }
    Some(u32::try_from(at / chunk).ok()?..=u32::try_from((end - 1) / chunk).ok()?)
}

impl Sparse {
    pub(crate) fn new(
        size: u64,
        chunk: u64,
        state: D3D12_RESOURCE_STATES,
        class: Class,
    ) -> Option<Arc<Self>> {
        let host = crate::host::host()?;
        if chunk == 0 || !chunk.is_multiple_of(TILE) || !enabled(&host.device, class) {
            return None;
        }
        let width = size.max(1).checked_next_multiple_of(chunk)?;
        u32::try_from(width / TILE).ok()?;
        let resource = match reserve(&host.device, width, state) {
            Ok(resource) => resource,
            Err(error) => {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| tracing::warn!(%error, ?class, width, "reserved buffer creation failed; using a whole buffer"));
                return None;
            }
        };
        let mut registry = registry();
        let id = registry.next;
        registry.next += 1;
        registry.buffers.insert(
            id,
            Buffer {
                resource: resource.clone(),
                #[cfg(feature = "diagnostics")]
                width,
                tiles_per_chunk: (chunk / TILE) as u32,
                class,
                chunks: BTreeMap::new(),
            },
        );
        Some(Arc::new(Self {
            id,
            resource,
            width,
            chunk,
        }))
    }

    pub(crate) fn resource(&self) -> &ID3D12Resource {
        &self.resource
    }

    pub(crate) fn span(self: &Arc<Self>, at: u64, len: u64) -> Option<Span> {
        let chunks = span_chunks(self.width, self.chunk, at, len)?;
        let host = crate::host::host()?;
        let mut registry = registry();
        let Registry {
            buffers, pending, ..
        } = &mut *registry;
        let buffer = buffers.get_mut(&self.id)?;
        // Acquire all missing tiles before modifying any existing user count.
        // If allocation fails, the temporary assignments return to the pool.
        let mut new = Vec::new();
        for index in chunks.clone().filter(|i| !buffer.chunks.contains_key(i)) {
            let Some(tiles) = BufferTiles::take(&host.device, buffer.tiles_per_chunk) else {
                if REFUSED[buffer.class as usize].fetch_add(1, Ordering::Relaxed) == 0 {
                    tracing::warn!(class = ?buffer.class, "RT sparse span refused for lack of tile memory");
                }
                return None;
            };
            new.push((
                index,
                Chunk {
                    users: 0,
                    tiles,
                    mapped: false,
                    idle_at: 0,
                },
            ));
        }
        for (index, chunk) in new {
            buffer.chunks.insert(index, chunk);
            pending.insert((self.id, index));
            PENDING.store(true, Ordering::Release);
        }
        for index in chunks.clone() {
            let chunk = buffer
                .chunks
                .get_mut(&index)
                .expect("the entire span owns tiles");
            chunk.users += 1;
        }
        Some(Span {
            sparse: self.clone(),
            chunks,
        })
    }
}

impl Drop for Sparse {
    fn drop(&mut self) {
        let mut registry = registry();
        if let Some(mut buffer) = registry.buffers.remove(&self.id) {
            buffer.chunks.retain(|_, chunk| chunk.mapped);
            if !buffer.chunks.is_empty() {
                registry.ended.push(buffer);
                PENDING.store(true, Ordering::Release);
            }
        }
    }
}

impl Span {
    pub(crate) fn chunks(&self) -> (u64, u32, u32) {
        (self.sparse.id, *self.chunks.start(), *self.chunks.end())
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let id = self.sparse.id;
        let mut registry = registry();
        let Registry {
            buffers,
            pending,
            idle,
            ..
        } = &mut *registry;
        let Some(buffer) = buffers.get_mut(&id) else {
            return;
        };
        for index in self.chunks.clone() {
            let chunk = buffer
                .chunks
                .get_mut(&index)
                .expect("a live span owns its tiles");
            chunk.users -= 1;
            if chunk.users == 0 {
                if chunk.mapped {
                    let now = crate::host::now_ms();
                    chunk.idle_at = now;
                    idle.push_back((now, id, index));
                    PENDING.store(true, Ordering::Release);
                } else {
                    buffer.chunks.remove(&index);
                    pending.remove(&(id, index));
                }
            }
        }
    }
}

struct Mapping {
    resource: ID3D12Resource,
    first: u32,
    count: u32,
    heap: Option<ID3D12Heap>,
    offset: u32,
}

/// Called under the host submission lock after the submission gets a number.
/// The fence signalled after its lists covers these updates too.
pub(crate) fn send(queue: &ID3D12CommandQueue) {
    if !PENDING.load(Ordering::Acquire) {
        return;
    }
    let mut map = Vec::new();
    let mut unmap = Vec::new();
    let mut retired_tiles = Vec::new();
    let mut ended_resources = Vec::new();
    let now = crate::host::now_ms();
    {
        let mut registry = registry();
        let Registry {
            buffers,
            pending,
            idle,
            ended,
            ..
        } = &mut *registry;
        for (id, index) in std::mem::take(pending) {
            let Some(buffer) = buffers.get_mut(&id) else {
                continue;
            };
            let Some(chunk) = buffer.chunks.get_mut(&index) else {
                continue;
            };
            let mut first = index * buffer.tiles_per_chunk;
            for &(offset, count) in &chunk.tiles.runs {
                map.push(Mapping {
                    resource: buffer.resource.clone(),
                    first,
                    count,
                    heap: Some(chunk.tiles.heap.clone()),
                    offset,
                });
                first += count;
            }
            chunk.mapped = true;
            MAPS[buffer.class as usize].fetch_add(1, Ordering::Relaxed);
        }
        while let Some(&(at, id, index)) = idle.front() {
            if now.saturating_sub(at) < IDLE_MS {
                break;
            }
            idle.pop_front();
            let Some(buffer) = buffers.get_mut(&id) else {
                continue;
            };
            if buffer
                .chunks
                .get(&index)
                .is_some_and(|chunk| chunk.users == 0 && chunk.idle_at == at)
                && let Some(chunk) = buffer.chunks.remove(&index)
            {
                unmap.push(null_mapping(buffer, index));
                retired_tiles.push(chunk.tiles);
            }
        }
        for mut buffer in std::mem::take(ended) {
            for (index, chunk) in std::mem::take(&mut buffer.chunks) {
                unmap.push(null_mapping(&buffer, index));
                retired_tiles.push(chunk.tiles);
            }
            ended_resources.push(buffer.resource);
        }
        PENDING.store(!idle.is_empty(), Ordering::Release);
    }
    update(queue, &mut unmap);
    update(queue, &mut map);
    if !retired_tiles.is_empty() {
        crate::host::retire((ended_resources, retired_tiles));
    }
}

fn null_mapping(buffer: &Buffer, index: u32) -> Mapping {
    UNMAPS[buffer.class as usize].fetch_add(1, Ordering::Relaxed);
    Mapping {
        resource: buffer.resource.clone(),
        first: index * buffer.tiles_per_chunk,
        count: buffer.tiles_per_chunk,
        heap: None,
        offset: 0,
    }
}

fn update(queue: &ID3D12CommandQueue, mappings: &mut [Mapping]) {
    let key = |m: &Mapping| {
        (
            m.resource.as_raw() as usize,
            m.heap.as_ref().map_or(0, |h| h.as_raw() as usize),
        )
    };
    mappings.sort_unstable_by_key(key);
    for group in mappings.chunk_by(|a, b| key(a) == key(b)) {
        let coords: Vec<_> = group
            .iter()
            .map(|m| D3D12_TILED_RESOURCE_COORDINATE {
                X: m.first,
                ..Default::default()
            })
            .collect();
        let sizes: Vec<_> = group
            .iter()
            .map(|m| D3D12_TILE_REGION_SIZE {
                NumTiles: m.count,
                ..Default::default()
            })
            .collect();
        let offsets: Vec<_> = group.iter().map(|m| m.offset).collect();
        let counts: Vec<_> = group.iter().map(|m| m.count).collect();
        let heap = group[0].heap.as_ref();
        let flags = vec![
            if heap.is_some() {
                D3D12_TILE_RANGE_FLAG_NONE
            } else {
                D3D12_TILE_RANGE_FLAG_NULL
            };
            group.len()
        ];
        let count = group.len() as u32;
        // SAFETY: the arrays describe in-bounds buffer and heap ranges. Both
        // resources and heaps remain alive through the submission fence.
        unsafe {
            queue.UpdateTileMappings(
                &group[0].resource,
                count,
                Some(coords.as_ptr()),
                Some(sizes.as_ptr()),
                heap,
                count,
                Some(flags.as_ptr()),
                Some(offsets.as_ptr()),
                Some(counts.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        crate::host::compute_plan::tile_mapped();
    }
}

#[cfg(feature = "diagnostics")]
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

#[cfg(feature = "diagnostics")]
pub(crate) fn counts(class: Class) -> Counts {
    let mut counts = Counts {
        tier: TIER.load(Ordering::Relaxed),
        buffers: 0,
        reserved: 0,
        held: 0,
        mapped: 0,
        whole: WHOLE[class as usize].load(Ordering::Relaxed),
        refused: REFUSED[class as usize].load(Ordering::Relaxed),
        maps: MAPS[class as usize].load(Ordering::Relaxed),
        unmaps: UNMAPS[class as usize].load(Ordering::Relaxed),
    };
    let registry = registry();
    for buffer in registry.buffers.values().filter(|b| b.class == class) {
        counts.buffers += 1;
        counts.reserved += buffer.width;
        counts.held += buffer.chunks.len() as u64 * u64::from(buffer.tiles_per_chunk) * TILE;
        counts.mapped += buffer.chunks.values().filter(|c| c.mapped).count() as u64;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_covers_exactly_the_chunks_that_it_touches() {
        assert_eq!(span_chunks(4 * TILE, TILE, TILE, TILE), Some(1..=1));
        assert_eq!(span_chunks(4 * TILE, TILE, TILE - 1, 2), Some(0..=1));
        assert_eq!(span_chunks(4 * TILE, TILE, 4 * TILE - 1, 0), Some(3..=3));
        assert_eq!(span_chunks(4 * TILE, TILE, 4 * TILE - 1, 2), None);
        assert_eq!(span_chunks(u64::MAX, TILE, u64::MAX, 1), None);
    }

    // Exercises the mapping batch on a real D3D12 queue with no title data.
    #[test]
    fn disjoint_buffer_tiles_can_be_mapped_and_replaced() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else {
            return;
        };
        if tiled_tier(&device) < D3D12_TILED_RESOURCES_TIER_1.0 {
            return;
        }
        let mut rig = crate::inplace::Rig::new(&device).unwrap();
        let resource = reserve(&device, 3 * TILE, D3D12_RESOURCE_STATE_COMMON).unwrap();
        let mut heap: Option<ID3D12Heap> = None;
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: 2 * TILE,
            Properties: D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
            ..Default::default()
        };
        // SAFETY: ordinary allocation on the test device.
        unsafe { device.CreateHeap(&desc, &mut heap) }.unwrap();
        let heap = heap.unwrap();
        let mapping = |first, offset, heap: Option<&ID3D12Heap>| Mapping {
            resource: resource.clone(),
            first,
            count: 1,
            heap: heap.cloned(),
            offset,
        };
        update(
            rig.queue(),
            &mut [mapping(0, 1, Some(&heap)), mapping(2, 0, Some(&heap))],
        );
        rig.store(&resource, 0, &[0x5a; 16]).unwrap();
        rig.store(&resource, 2 * TILE, &[0xa5; 16]).unwrap();
        assert_eq!(rig.fetch(&resource, 0, 16).unwrap(), [0x5a; 16]);
        assert_eq!(rig.fetch(&resource, 2 * TILE, 16).unwrap(), [0xa5; 16]);
        update(rig.queue(), &mut [mapping(0, 0, None)]);
        update(rig.queue(), &mut [mapping(1, 1, Some(&heap))]);
        rig.store(&resource, TILE, &[0xc3; 16]).unwrap();
        assert_eq!(rig.fetch(&resource, TILE, 16).unwrap(), [0xc3; 16]);
        assert_eq!(rig.fetch(&resource, 2 * TILE, 16).unwrap(), [0xa5; 16]);
    }
}
