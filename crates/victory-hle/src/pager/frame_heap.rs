//! Frame heap writeback, flip and draw-packet ABI from VODKA v0.7.0
//! (GPL-3.0-or-later). CGBJ keeps the normal watch for other writers.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use victory_game::hooks::FrameHeap;
use victory_gpu::streamed::{FrameHeapSpan, frame_heap_layout, frame_heap_write};

use super::windows::read_memory;

const HEAPS: usize = 6;
const SLOTS: usize = 3;
static TABLE: OnceLock<(usize, FrameHeap)> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIGINAL: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];
static JOB_WRITES: Mutex<[(usize, usize); 3]> = Mutex::new([(0, 0); 3]);

fn read<const N: usize>(address: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    read_memory(address as *const u8, &mut bytes).then_some(bytes)
}

fn pointer(address: usize) -> Option<usize> {
    read(address).map(usize::from_le_bytes)
}

fn word(address: usize) -> Option<usize> {
    read(address).map(|bytes| u32::from_le_bytes(bytes) as usize)
}

fn field(bytes: &[u8], offset: usize) -> Option<usize> {
    let end = offset.checked_add(size_of::<usize>())?;
    Some(usize::from_le_bytes(
        bytes.get(offset..end)?.try_into().ok()?,
    ))
}

fn layout(base: usize, abi: FrameHeap) -> Option<Vec<FrameHeapSpan>> {
    let mut spans = Vec::with_capacity((HEAPS - 1) * SLOTS);
    for heap in 1..HEAPS {
        let bytes = word(base + abi.sizes + 4 * heap)?;
        let slots = word(base + abi.counts + 4 * heap)?;
        if slots > SLOTS {
            return None;
        }
        for slot in 0..slots {
            let start = pointer(base + abi.buffers + size_of::<usize>() * (SLOTS * heap + slot))?;
            if start != 0 && bytes != 0 {
                spans.push(FrameHeapSpan {
                    start,
                    end: start.checked_add(bytes)?,
                    card_owned: heap == 4,
                });
            }
        }
    }
    if let Some(start) = pointer(base + abi.transient.base).filter(|&at| at != 0)
        && let Some(bytes) = pointer(base + abi.transient.size).filter(|&len| len != 0)
    {
        spans.push(FrameHeapSpan {
            start,
            end: start.checked_add(bytes)?,
            card_owned: false,
        });
    }
    Some(spans)
}

fn enqueue_pages(batch: usize) -> Option<()> {
    let &(base, abi) = TABLE.get()?;
    let pool = abi.transient;
    let page = word(base + pool.page_size)?;
    if !page.is_power_of_two() {
        return None;
    }
    let most = word(base + pool.page_count)?.min(4096);
    let mut entry = pointer(batch.checked_add(pool.batch_entries)?)?;
    let mut pages = 0;
    for _ in 0..4096 {
        if entry == 0 {
            return Some(());
        }
        let fields = read::<0x78>(entry)?;
        for (head, next) in [(pool.freed, pool.freed_next), (pool.taken, pool.taken_next)] {
            let mut node = field(&fields, head)?;
            while node != 0 {
                if pages >= most.saturating_mul(2) {
                    return None;
                }
                let node_fields = read::<0x40>(node)?;
                let at = field(&node_fields, pool.memory)?;
                frame_heap_write(at, page);
                pages += 1;
                node = field(&node_fields, next)?;
            }
        }
        entry = field(&fields, pool.entry_next)?;
    }
    None
}

extern "system" fn enqueue_lists(batch: usize, b: usize, c: usize) -> u64 {
    // SAFETY: the byte-checked entry's trampoline uses the same ABI.
    let original: extern "system" fn(usize, usize, usize) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[3].load(Ordering::Acquire)) };
    if ACTIVE.load(Ordering::Acquire) && batch != 0 {
        let _ = enqueue_pages(batch);
    }
    original(batch, b, c)
}

extern "system" fn enqueue_batch(queue: usize, batch: usize, c: usize) -> u64 {
    // SAFETY: the byte-checked entry's trampoline uses the same ABI.
    let original: extern "system" fn(usize, usize, usize) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[4].load(Ordering::Acquire)) };
    if ACTIVE.load(Ordering::Acquire) && batch != 0 {
        let _ = enqueue_pages(batch);
    }
    original(queue, batch, c)
}

extern "system" fn writeback(at: usize, bytes: usize) -> u64 {
    // SAFETY: the byte-checked entry's original trampoline.
    let original: extern "system" fn(usize, usize) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[0].load(Ordering::Acquire)) };
    if ACTIVE.load(Ordering::Acquire)
        && frame_heap_write(at, bytes)
        && let Some(&(base, abi)) = TABLE.get()
        && let Some(bases) = read::<24>(base + abi.bases + 8)
    {
        let slot = bases
            .as_chunks::<8>()
            .0
            .iter()
            .position(|slot| usize::from_le_bytes(*slot) == at);
        if let Some(slot) = slot {
            let mut marks = JOB_WRITES.lock().unwrap_or_else(|e| e.into_inner());
            marks[slot] = (at, at + bytes);
        }
    }
    original(at, bytes)
}

extern "system" fn flip() -> u64 {
    // SAFETY: the byte-checked entry's original trampoline.
    let original: extern "system" fn() -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[1].load(Ordering::Acquire)) };
    if ACTIVE.load(Ordering::Acquire)
        && let Some(&(base, abi)) = TABLE.get()
    {
        // The title stops the render workers for this call. The ring
        // globals still describe the frame being published.
        frame_heap_layout(layout(base, abi).unwrap_or_default());
        let marked = std::mem::take(&mut *JOB_WRITES.lock().unwrap_or_else(|e| e.into_inner()));
        for (i, (previous, written)) in marked.into_iter().enumerate() {
            let heap = i + 1;
            if let Some(start) = pointer(base + abi.bases + 8 * heap)
                && let Some(bottom) = word(base + abi.cursors + 8 * heap)
                && let Some(end) = start.checked_add(bottom)
            {
                let first = if previous == start { written } else { start };
                if first < end {
                    frame_heap_write(first, end - first);
                }
            }
        }
    }
    original()
}

extern "system" fn drawpacket(item: usize, model: usize, a: u64, b: u64, e: u64) -> u64 {
    // SAFETY: the byte-checked entry's original trampoline and its five arguments.
    let original: extern "system" fn(usize, usize, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[2].load(Ordering::Acquire)) };
    let result = original(item, model, a, b, e);
    if ACTIVE.load(Ordering::Acquire)
        && let Some(&(_, abi)) = TABLE.get()
        && item != 0
    {
        // SAFETY: the matched function's caller keeps the draw packet
        // alive, including the record pointer, through this return.
        let record = unsafe { ((item + abi.draw_address) as *const usize).read_unaligned() };
        frame_heap_write(record, abi.draw_bytes);
    }
    result
}

/// # Safety
/// `base` is the verified mapped title image and its threads have yet to start.
pub unsafe fn install(base: usize, abi: FrameHeap) {
    let entries = [
        (abi.writeback, writeback as *const () as usize),
        (abi.flip, flip as *const () as usize),
        (abi.drawpacket, drawpacket as *const () as usize),
        (abi.enqueue_lists, enqueue_lists as *const () as usize),
        (abi.enqueue_batch, enqueue_batch as *const () as usize),
    ];
    for (function, _) in entries {
        let target = base + function.rva;
        let mut bytes = vec![0; function.entry.len()];
        if !read_memory(target as *const u8, &mut bytes) || bytes != function.entry {
            tracing::warn!(rva = function.rva, "frame heap feed: title entry mismatch");
            return;
        }
    }
    if TABLE.set((base, abi)).is_err() {
        return;
    }
    for ((function, hook), original) in entries.into_iter().zip(&ORIGINAL) {
        // SAFETY: all matched code was checked before patching, and the
        // caller keeps the title stopped until installation finishes.
        if let Err(error) = unsafe {
            victory_loader::detour(
                base + function.rva,
                function.entry,
                function.rip_relative,
                hook,
                original,
            )
        } {
            tracing::warn!(%error, "frame heap feed: title hooks unavailable");
            return;
        }
    }
    ACTIVE.store(true, Ordering::Release);
    tracing::info!("frame heap feed: writeback, flip, draw-packet and enqueue hooks installed");
}
