//! Item copy and release ABI adapted from VODKA (GPL-3.0-or-later).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use victory_game::hooks::ReadbackItems;
use victory_gpu::{ItemReadback, ItemRegion};

use super::{TITLE, read_memory};

static ENABLED: AtomicBool = AtomicBool::new(false);
static ORIGINAL_COPY: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_FREE: AtomicUsize = AtomicUsize::new(0);
type Items = HashMap<usize, Arc<ItemReadback>>;
static ITEMS: LazyLock<Mutex<Items>> = LazyLock::new(Mutex::default);

static WATER_CREATE: AtomicUsize = AtomicUsize::new(0);
static WATER_READ: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // The matched call site immediately samples the returned address.
    static WATER_MAPPING: RefCell<Option<victory_gpu::WaterQueryRead>> = const { RefCell::new(None) };
}

fn word(at: usize) -> Option<usize> {
    let mut bytes = [0; size_of::<usize>()];
    read_memory(at as *const u8, &mut bytes).then(|| usize::from_le_bytes(bytes))
}

/// Publishes a plain readback item if the format, pitch and dimensions
/// agree with the host. Otherwise the caller makes the title's usual item.
///
/// # Safety
/// Both pointers are the title's live objects, verified by the caller.
pub(super) unsafe fn prepare(
    item: *mut u8,
    texture: *const u8,
    format: u32,
    pitch: u32,
    getter: extern "system" fn(*mut u8) -> usize,
    set_getter: extern "system" fn(*mut u8, usize),
) -> Option<u32> {
    if !ENABLED.load(Ordering::Acquire) {
        return None;
    }
    // Reinitializing the item ends its old destination. Submitted lists
    // keep that mapping, even when the title reuses the item's own address.
    let old = ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(item as usize));
    drop(old);
    // SAFETY: the caller has checked the item's and texture's lengths.
    let (resource, region) = unsafe {
        let resource = texture.add(0x20).cast::<usize>().read_unaligned();
        let region = ItemRegion {
            level: item.add(0x40).cast::<u32>().read_unaligned(),
            slice: item.add(0x44).cast::<u32>().read_unaligned(),
            width: u32::from(item.add(8).cast::<u16>().read_unaligned()),
            height: u32::from(item.add(0xA).cast::<u16>().read_unaligned()),
            format,
            pitch,
        };
        (resource, region)
    };
    if resource == 0 {
        return None;
    }
    // SAFETY: the item keeps its title texture and D3D resource alive.
    let back = unsafe { ItemReadback::new(resource, region) }?;
    #[repr(align(16))]
    struct Layout([u8; 32]);
    let mut description = Layout([0; 32]);
    // SAFETY: the same plain-layout descriptor VODKA gives the title getter.
    unsafe {
        std::ptr::copy_nonoverlapping(item.add(8), description.0.as_mut_ptr(), 14);
        description.0[8] = 0;
        description.0[0xC] &= !0x10;
        description.0[0xE] = texture.add(0x10).read() & 3;
        let bind = u32::from(texture.add(0xE).cast::<u16>().read_unaligned());
        description.0[0x18..0x1C].copy_from_slice(&bind.to_le_bytes());
        description.0[0x1C] = item.add(0x48).read();
    }
    let layout = getter(description.0.as_mut_ptr());
    if layout == 0 {
        return None;
    }
    // The title owns the getter once installed. On a refusal the normal
    // path replaces it through this same setter.
    set_getter(item, layout);
    let methods = word(layout)?;
    let size = word(methods.checked_add(56)?)?;
    let stride = word(methods.checked_add(16)?)?;
    if size == 0 || stride == 0 {
        return None;
    }
    // SAFETY: the layout was just made by the matched title getter.
    let (size, stride) = unsafe {
        (
            std::mem::transmute::<usize, extern "system" fn(usize) -> u64>(size),
            std::mem::transmute::<usize, extern "system" fn(usize, u32, u32, u32, u32) -> u64>(
                stride,
            ),
        )
    };
    let size = size(layout) as u32;
    if size == 0
        || size > back.bytes()
        || (back.rows() > 1 && stride(layout, 0, 1, 0, 0) != u64::from(pitch))
    {
        return None;
    }
    let address = back.address();
    ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(item as usize, back);
    // SAFETY: the caller's item is being initialized. The registry now
    // holds the readback mapping until the title frees the item.
    unsafe {
        item.add(0x18).cast::<usize>().write_unaligned(address);
        item.add(0x50).cast::<usize>().write_unaligned(address);
        item.add(0x24).cast::<u32>().write_unaligned(size);
    }
    Some(size)
}

extern "system" fn copy(context: usize, item: usize) -> u64 {
    let back = ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&item)
        .cloned();
    if let Some(back) = back
        && word(item.saturating_add(0x50)) == Some(back.address())
        && let Some(title) = TITLE.get()
    {
        let abi = title.abi.readback_items;
        let list_field = context.saturating_add(abi.context_list);
        if word(list_field) == Some(0) {
            // SAFETY: the matched context's command-list begin function.
            let begin: extern "system" fn(usize) -> u64 =
                unsafe { std::mem::transmute(title.base + abi.begin) };
            begin(context + abi.context_begin);
        }
        if let Some(list) = word(list_field).filter(|&list| list != 0) {
            // SAFETY: the matched title context holds its open D3D12.X list.
            if unsafe { back.record(list) } {
                return 0;
            }
        }
        tracing::warn!("pager: direct texture readback has no open command list");
        return 0;
    }
    // SAFETY: the detour captured the original with this signature.
    let original: extern "system" fn(usize, usize) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL_COPY.load(Ordering::Acquire)) };
    original(context, item)
}

extern "system" fn free(item: usize) -> u64 {
    let back = ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&item);
    if back
        .as_ref()
        .is_some_and(|back| word(item.saturating_add(0x50)) == Some(back.address()))
    {
        // SAFETY: this is the title's item destructor; it owns both fields.
        unsafe {
            ((item + 0x18) as *mut usize).write_unaligned(0);
            ((item + 0x50) as *mut usize).write_unaligned(0);
        }
        return 0;
    }
    // SAFETY: the detour captured the original with this signature.
    let original: extern "system" fn(usize) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL_FREE.load(Ordering::Acquire)) };
    original(item)
}

pub(super) fn install(base: usize, abi: ReadbackItems) {
    install_water(base, abi);
    let entries = [
        (abi.copy, copy as *const () as usize, &ORIGINAL_COPY),
        (abi.free, free as *const () as usize, &ORIGINAL_FREE),
    ];
    for (function, _, _) in entries {
        let mut bytes = vec![0; function.entry.len()];
        if !read_memory((base + function.rva) as *const u8, &mut bytes) || bytes != function.entry {
            tracing::warn!("pager: texture item entry mismatch, using the title readback path");
            return;
        }
    }
    for (function, hook, original) in entries {
        // SAFETY: matched entries preflighted before the title starts.
        if let Err(error) = unsafe {
            victory_loader::detour(
                base + function.rva,
                function.entry,
                function.rip_relative,
                hook,
                original,
            )
        } {
            tracing::warn!(%error, "pager: texture item hook unavailable, using the title readback path");
            return;
        }
    }
    ENABLED.store(true, Ordering::Release);
    tracing::info!("pager: direct texture item copy and release hooks installed");
}

extern "system" fn water_create(item: usize, layout: usize) -> usize {
    // SAFETY: the byte-checked function and its trampoline have this ABI.
    let original: extern "system" fn(usize, usize) -> usize =
        unsafe { std::mem::transmute(WATER_CREATE.load(Ordering::Acquire)) };
    let result = original(item, layout);
    if WATER_READ.load(Ordering::Acquire) != 0
        && let Some(texture) = word(item.saturating_add(0x288)).filter(|&at| at != 0)
        && let Some(resource) = word(texture.saturating_add(0x20)).filter(|&at| at != 0)
    {
        victory_gpu::register_water_query(resource);
    }
    result
}

extern "system" fn water_read(memory: usize, resource: usize) -> usize {
    // SAFETY: the verified call targets the title's CPU address getter.
    let original: extern "system" fn(usize, usize) -> usize =
        unsafe { std::mem::transmute(WATER_READ.load(Ordering::Acquire)) };
    let fallback = original(memory, resource);
    let read = victory_gpu::water_query_read(resource, fallback);
    let address = read.as_ref().map_or(fallback, victory_gpu::WaterQueryRead::address);
    WATER_MAPPING.with(|held| *held.borrow_mut() = read);
    address
}

fn install_water(base: usize, abi: ReadbackItems) {
    let create = base + abi.water_create.rva;
    let site = base + abi.water_read_rva;
    let mut entry = vec![0; abi.water_create.entry.len()];
    let mut call = [0; 5];
    if !read_memory(create as *const u8, &mut entry) || entry != abi.water_create.entry
        || !read_memory(site as *const u8, &mut call) || call != abi.water_read_entry || call[0] != 0xE8
    {
        tracing::warn!("pager: water query hook mismatch, retaining title CPU views");
        return;
    }
    let displacement = i32::from_le_bytes([call[1], call[2], call[3], call[4]]) as isize;
    let Some(original) = (site + call.len()).checked_add_signed(displacement) else { return; };
    // SAFETY: both matched locations are in the mapped title image. The
    // title has yet to start. If the call cannot be redirected the creation
    // wrapper keeps its original behavior.
    let result = unsafe {
        victory_loader::detour(create, &entry, abi.water_create.rip_relative, water_create as *const () as usize, &WATER_CREATE)
            .and_then(|()| victory_loader::call_site(site, &call, water_read as *const () as usize))
    };
    match result {
        Ok(()) => {
            WATER_READ.store(original, Ordering::Release);
            tracing::info!("pager: water query readback hooks installed");
        }
        Err(error) => tracing::warn!(%error, "pager: water query hook unavailable, retaining title CPU views"),
    }
}
