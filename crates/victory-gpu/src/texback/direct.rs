//! Completed readback buffers for the title's single-surface linear read locks.
//! Title lists are detached at submit. Duplicate executions in a single
//! submission finish before its readbacks are published.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use super::{Back, This, Ticket};

const TARGETS: usize = 64;
const PINNED: usize = 4;
const MAX_BYTES: u64 = 256 << 10;
const IDLE_BUFFERS: usize = 32;
static ON: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(1);
static PUBLISHED: AtomicU64 = AtomicU64::new(0);
static DIRECT: AtomicU64 = AtomicU64::new(0);
static MISSED: AtomicU64 = AtomicU64::new(0);

pub(super) fn allow() {
    if crate::switch::on("VICTORY_DIRECT_READBACK") {
        ON.store(true, Ordering::Release);
        tracing::info!("direct texture readback enabled for checked linear read locks");
    }
}

/// Only finished command lists and closed CPU locks can release the last
/// Arc. A recycled buffer can therefore receive a new GPU copy.
pub(super) struct Buffer {
    bytes: u64,
    resource: Option<ID3D12Resource>,
}

static FREE: Mutex<Vec<Buffer>> = Mutex::new(Vec::new());

impl Buffer {
    pub(super) fn take(host: &crate::host::Host, bytes: u64) -> Option<Arc<Self>> {
        let bytes = bytes.checked_next_multiple_of(64 << 10)?;
        if bytes > MAX_BYTES {
            return None;
        }
        let reused = {
            let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
            free.iter()
                .position(|entry| entry.bytes == bytes)
                .map(|i| free.swap_remove(i))
        };
        let buffer = match reused {
            Some(buffer) => buffer,
            None => Self {
                bytes,
                resource: Some(host.read_back_buffer(bytes)?),
            },
        };
        Some(Arc::new(buffer))
    }

    pub(super) fn resource(&self) -> &ID3D12Resource {
        self.resource.as_ref().expect("live readback buffer")
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        if let Some(resource) = self.resource.take() {
            let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
            if free.len() < IDLE_BUFFERS {
                free.push(Self {
                    bytes: self.bytes,
                    resource: Some(resource),
                });
            }
        }
    }
}

struct Mapping {
    buffer: Arc<Buffer>,
    address: usize,
    ticket: Arc<Ticket>,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping succeeded and no Map caller still holds it.
        unsafe { self.buffer.resource().Unmap(0, None) };
    }
}

struct Reader {
    size: u64,
    water_address: Option<usize>,
    generation: u64,
    latest: Option<((u64, usize), Arc<Mapping>)>,
    maps: usize,
    pinned: Vec<Arc<Mapping>>,
    reading: bool,
    blocked: bool,
}

impl Reader {
    fn new(size: u64) -> Self {
        Self {
            size,
            water_address: None,
            generation: next_generation(),
            latest: None,
            maps: 0,
            pinned: Vec::new(),
            reading: false,
            blocked: false,
        }
    }

    fn pin_latest(&mut self) -> Option<usize> {
        let (_, latest) = self.latest.as_ref()?;
        if !latest.ticket.live() {
            return None;
        }
        if !self.pinned.iter().any(|pin| Arc::ptr_eq(pin, latest)) {
            if self.pinned.len() >= PINNED {
                return None;
            }
            self.pinned.push(latest.clone());
        }
        Some(latest.address)
    }
}

fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

fn readers() -> MutexGuard<'static, HashMap<usize, Reader>> {
    static READERS: OnceLock<Mutex<HashMap<usize, Reader>>> = OnceLock::new();
    READERS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn generation(owner: usize) -> Option<u64> {
    if !ON.load(Ordering::Acquire) && !WATER.load(Ordering::Acquire) {
        return None;
    }
    readers()
        .get(&owner)
        .filter(|reader| reader.reading || reader.water_address.is_some())
        .map(|reader| reader.generation)
}

pub(super) fn requested(owner: usize) -> bool {
    // Registered water textures already match the ordinary readback kinds.
    // The broader Map feature is the only reason to look up other textures.
    ON.load(Ordering::Acquire) && generation(owner).is_some()
}

/// The matched build passes its texture lock as Map's output. Verify the
/// object and read-only mode before interpreting that output as a lock.
fn read_lock(owner: This, out: *mut *mut u8) -> bool {
    let mut lock = [0; 64];
    if !crate::host::read_into(out.cast(), &mut lock) || lock[0x3c] != 1 {
        return false;
    }
    let texture = usize::from_le_bytes(lock[0x30..0x38].try_into().expect("texture pointer"));
    let Some(resource) = texture.checked_add(0x20).filter(|_| texture != 0) else {
        return false;
    };
    let mut pointer = [0; 8];
    crate::host::read_into(resource as *const u8, &mut pointer)
        && usize::from_le_bytes(pointer) == owner as usize
}

fn linear_mapping(owner: This) -> Option<(u64, usize)> {
    if crate::resource::title_fills(owner) {
        return None;
    }
    let (layout, at, _) = crate::resource::title_texture(owner)?;
    let mip = layout.mips.first()?;
    let pitch = mip
        .width
        .checked_mul(layout.desc.element_bytes)?
        .checked_next_multiple_of(256)?;
    (at != 0 && layout.size <= MAX_BYTES && layout.matches_linear_readback(pitch, mip.height))
        .then_some((layout.size, at))
}

// The query item's matched call site reads the returned address immediately.
// Keep its completed resource mapping alive through that use. Other water
// views still have their original title pointers and use the mirrored copy.
static WATER: AtomicBool = AtomicBool::new(false);
static WATER_READS: AtomicU64 = AtomicU64::new(0);

/// A completed water query mapping held for the duration of its CPU read.
pub struct WaterQueryRead(Arc<Mapping>);

impl WaterQueryRead {
    pub fn address(&self) -> usize {
        self.0.address
    }
}

pub fn register_water_query(owner: usize) {
    let resource = owner as This;
    if !crate::resource::is_resource(resource) || !super::legacy_wanted(resource) {
        return;
    }
    let Some((size, at)) = linear_mapping(resource) else { return; };
    let mut readers = readers();
    if readers.len() >= TARGETS && !readers.contains_key(&owner) {
        return;
    }
    let reader = readers.entry(owner).or_insert_with(|| Reader::new(size));
    if reader.size == size {
        reader.water_address = Some(at);
    }
    WATER.store(true, Ordering::Release);
}

pub fn water_query_read(owner: usize, title_address: usize) -> Option<WaterQueryRead> {
    if !WATER.load(Ordering::Acquire) {
        return None;
    }
    let readers = readers();
    let reader = readers.get(&owner)?;
    if reader.water_address != Some(title_address) {
        return None;
    }
    let (_, latest) = reader.latest.as_ref()?;
    if !latest.ticket.live() || latest.ticket.at != title_address {
        return None;
    }
    WATER_READS.fetch_add(1, Ordering::Relaxed);
    Some(WaterQueryRead(latest.clone()))
}

pub(crate) fn register(owner: This) {
    if ON.load(Ordering::Acquire)
        && let Some((size, _)) = linear_mapping(owner)
    {
        let mut readers = readers();
        if readers.len() < TARGETS {
            readers.entry(owner as usize).or_insert_with(|| Reader::new(size));
        }
    }
}

fn eligible(owner: This, read: *const c_void, out: *mut *mut u8, size: u64) -> bool {
    if !read_lock(owner, out) {
        return false;
    }
    if read.is_null() {
        return true;
    }
    let mut range = [0; 16];
    crate::host::read_into(read.cast(), &mut range)
        && range[..8] == [0; 8]
        && (1..=size).contains(&u64::from_le_bytes(
            range[8..].try_into().expect("read extent"),
        ))
}

pub(crate) fn map(
    owner: This,
    subresource: u32,
    read: *const c_void,
    out: *mut *mut u8,
) -> Option<*mut u8> {
    if !ON.load(Ordering::Acquire) || subresource != 0 || out.is_null() {
        return None;
    }
    let mut readers = readers();
    let reader = readers.get_mut(&(owner as usize))?;
    // Count fallback Maps too. Nested Maps need not be unmapped in the
    // order they were issued, so the last Unmap releases all pinned buffers.
    reader.maps += 1;
    if !eligible(owner, read, out, reader.size) {
        reader.blocked = true;
        reader.reading = false;
        reader.generation = next_generation();
        let retired = reader.latest.take();
        drop(readers);
        drop(retired);
        return None;
    }
    if reader.blocked {
        MISSED.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    reader.reading = true;
    if let Some(address) = reader.pin_latest() {
        DIRECT.fetch_add(1, Ordering::Relaxed);
        return Some(address as *mut u8);
    }
    MISSED.fetch_add(1, Ordering::Relaxed);
    None
}

pub(crate) fn unmap(owner: This, subresource: u32) {
    if !ON.load(Ordering::Acquire) || subresource != 0 {
        return;
    }
    let mut readers = readers();
    if let Some(reader) = readers.get_mut(&(owner as usize)) {
        reader.maps = reader.maps.saturating_sub(1);
        if reader.maps == 0 {
            reader.blocked = false;
            let retired = std::mem::take(&mut reader.pinned);
            drop(readers);
            drop(retired);
        }
    }
}

pub(super) fn released(owner: usize) {
    if ON.load(Ordering::Acquire) || WATER.load(Ordering::Acquire) {
        let retired = readers().remove(&owner);
        drop(retired);
    }
}

pub(super) fn land(back: &Back, generation: u64, order: (u64, usize)) {
    let Some(buffer) = back.pooled.as_ref() else {
        return;
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: this buffer has been written by a completed submission.
    if unsafe { buffer.resource().Map(0, None, Some(&mut data)) }.is_err() {
        return;
    }
    let mapping = Mapping {
        buffer: buffer.clone(),
        address: data as usize,
        ticket: back.ticket.clone(),
    };
    if data.is_null() {
        return;
    }
    let mut readers = readers();
    if let Some(reader) = readers.get_mut(&back.ticket.owner)
        && (reader.reading || reader.water_address.is_some())
        && reader.generation == generation
        && back.ticket.live()
        && reader
            .latest
            .as_ref()
            .is_none_or(|(previous, _)| *previous < order)
    {
        let retired = reader.latest.replace((order, Arc::new(mapping)));
        PUBLISHED.fetch_add(1, Ordering::Relaxed);
        drop(readers);
        drop(retired);
    }
}

pub(super) fn declined(owner: usize, generation: u64) {
    let mut readers = readers();
    if let Some(reader) = readers.get_mut(&owner)
        && reader.generation == generation
    {
        reader.generation = next_generation();
        let retired = reader.latest.take();
        drop(readers);
        drop(retired);
    }
}

pub(super) fn report() {
    if ON.load(Ordering::Acquire) || WATER.load(Ordering::Acquire) {
        let published = PUBLISHED.swap(0, Ordering::Relaxed);
        let direct = DIRECT.swap(0, Ordering::Relaxed);
        let missed = MISSED.swap(0, Ordering::Relaxed);
        let water_reads = WATER_READS.swap(0, Ordering::Relaxed);
        if published != 0 || direct != 0 || missed != 0 || water_reads != 0 {
            tracing::info!(published, direct, missed, water_reads, "direct texture readback window");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
    };

    #[test]
    fn a_read_lock_keeps_its_completed_buffer_after_a_newer_copy_and_remapping() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else {
            return;
        };
        let mut rig = crate::inplace::Rig::new(&device).unwrap();
        let owner = 0xc0_1122;
        let ticket = super::super::track(owner, 0x1a_0000, 0x1a_0400);
        let mut reader = Reader::new(1024);
        reader.reading = true;
        let generation = reader.generation;
        readers().insert(owner, reader);
        let layout = victory_formats::texture::Layout::new(&victory_formats::texture::Desc {
            dimension: victory_formats::texture::Dimension::Tex2d,
            width: 64,
            height: 4,
            depth: 1,
            mips: 1,
            element_bytes: 4,
            block: 1,
            samples: 1,
            swizzle: victory_formats::texture::Swizzle::LINEAR,
        })
        .unwrap();
        let mut completed = |value| {
            let resource = rig
                .committed(
                    D3D12_HEAP_TYPE_READBACK,
                    1024,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )
                .unwrap();
            rig.store(&resource, 0, &[value; 1024]).unwrap();
            Back {
                ordinary: None,
                // This test's WARP resources must never enter the host's pool.
                pooled: Some(Arc::new(Buffer {
                    bytes: 0,
                    resource: Some(resource),
                })),
                footprints: Vec::new(),
                rows: Vec::new(),
                mips: 1,
                layout: layout.clone(),
                ticket: ticket.clone(),
                direct_generation: Some(generation),
                mirror: false,
            }
        };
        let first = completed(3);
        let newer = completed(7);
        land(&first, generation, (1, 0));
        let first_address = readers().get_mut(&owner).unwrap().pin_latest().unwrap();
        drop(first);
        land(&newer, generation, (2, 0));
        let newer_address = readers().get_mut(&owner).unwrap().pin_latest().unwrap();
        assert_ne!(first_address, newer_address);
        // SAFETY: this test still holds both mappings as pinned CPU reads.
        assert_eq!(unsafe { *(first_address as *const u8) }, 3);
        assert_eq!(unsafe { *(newer_address as *const u8) }, 7);
        ticket.valid.store(false, Ordering::Release);
        assert!(readers().get_mut(&owner).unwrap().pin_latest().is_none());
        let retired = readers().remove(&owner);
        drop(retired);
    }
}
