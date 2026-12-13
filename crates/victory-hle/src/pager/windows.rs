//! Title streaming hooks adapted from VODKA (GPL-3.0-or-later).

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use victory_game::hooks::StreamPager;
use windows_sys::Win32::System::{
    Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory},
    Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
        VirtualFree,
    },
    Threading::GetCurrentProcess,
};

use super::arena::{Arena, Error, Kind, PAGE, Pages, Stats};
use super::budget;

#[path = "readback.rs"]
mod readback;

const STOCK: u8 = 0;
const INSTALLED: u8 = 1;
const ACTIVE: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(STOCK);
static TITLE: OnceLock<Title> = OnceLock::new();
static ARENA: Mutex<Option<Arena>> = Mutex::new(None);
static VRAM_PRESSURE: AtomicBool = AtomicBool::new(false);
static ORIGINAL: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];

thread_local! {
    static REFUSAL_STREAK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct Title {
    base: usize,
    abi: StreamPager,
    normal_categories: Mutex<Option<[u64; 10]>>,
}

impl Title {
    fn read(&self, rva: usize) -> u64 {
        // SAFETY: the build table identifies an aligned qword in the
        // mapped title. The caller holds the title lock or is in init.
        unsafe { ((self.base + rva) as *const u64).read_volatile() }
    }

    fn write(&self, rva: usize, value: u64) {
        // SAFETY: as in read.
        unsafe { ((self.base + rva) as *mut u64).write_volatile(value) }
    }

    fn call_lock(&self, rva: usize) {
        // SAFETY: the lock entry and its object are resolved for this build.
        let call: extern "system" fn(usize) = unsafe { std::mem::transmute(self.base + rva) };
        call(self.base + self.abi.lock);
    }

    fn lock(&self) -> TitleLock<'_> {
        self.call_lock(self.abi.lock_fn);
        TitleLock(self)
    }

    fn starve(&self) {
        // SAFETY: byte in the title, written under the title lock.
        unsafe { ((self.base + self.abi.starved) as *mut u8).write_volatile(1) }
    }

    /// The reporting thread only samples the card. All title writes happen
    /// here, under the title's lock, while the caller owns a live image.
    fn apply_pressure(&self) {
        let pressure = VRAM_PRESSURE.load(Ordering::Acquire);
        let mut normal = self
            .normal_categories
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if pressure && normal.is_none() {
            let old: [u64; 10] = std::array::from_fn(|i| self.read(self.abi.categories + 8 * i));
            let next = old.map(|value| (value - value / 4) & !0xffff);
            for (i, bytes) in next.into_iter().enumerate() {
                self.write(self.abi.categories + 8 * i, bytes);
            }
            *normal = Some(old);
            tracing::warn!(?next, "pager: VRAM pressure, streaming categories reduced");
        } else if !pressure && let Some(old) = normal.take() {
            for (i, bytes) in old.into_iter().enumerate() {
                self.write(self.abi.categories + 8 * i, bytes);
            }
            tracing::info!("pager: VRAM pressure eased, streaming categories restored");
        }
    }

    fn report_use(&self, start: Stats, now: Stats) {
        let other = self
            .read(self.abi.used)
            .saturating_sub(start.committed as u64);
        let used = other.saturating_add(now.committed as u64);
        self.write(self.abi.used, used);
        if used > self.read(self.abi.peak) {
            self.write(self.abi.peak, used);
        }
    }
}

struct TitleLock<'a>(&'a Title);
impl Drop for TitleLock<'_> {
    fn drop(&mut self) {
        self.0.call_lock(self.0.abi.unlock_fn);
    }
}

struct HostPages;

impl Pages for HostPages {
    fn allocated(&self, at: usize, len: usize) {
        victory_gpu::streamed::pager_allocated(at, len);
    }

    fn commit(&self, at: usize, len: usize) -> bool {
        // SAFETY: this is a free range inside the reserved arena.
        let done = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, PAGE_READWRITE) };
        if done.is_null() {
            tracing::warn!(at, len, error = %std::io::Error::last_os_error(), "pager: commit refused");
        }
        done as usize == at
    }

    fn decommit(&self, at: usize, len: usize) -> bool {
        victory_gpu::title_memory_freed(at, len);
        // SAFETY: no live allocations or pending writes in these pages.
        let done = unsafe { VirtualFree(at as *mut _, len, MEM_DECOMMIT) } != 0;
        if !done {
            tracing::warn!(at, len, error = %std::io::Error::last_os_error(), "pager: decommit refused, retaining range");
        }
        done
    }

    fn in_flight(&self, at: usize, len: usize) -> bool {
        crate::modules::dstorage::destination_in_flight(at, len)
    }

    fn released(&self, at: usize, len: usize) {
        victory_gpu::streamed::pager_retired(at);
        let Some(t) = TITLE.get() else { return };
        let base = t.read(t.abi.window_a) as usize;
        victory_gpu::streamed::released(
            victory_gpu::streamed::Windows {
                cpu: base,
                gpu: base,
                size: t.read(t.abi.window_size) as usize,
            },
            at,
            len,
        );
    }
}

fn arena() -> MutexGuard<'static, Option<Arena>> {
    ARENA.lock().unwrap_or_else(|e| e.into_inner())
}

fn active() -> Option<&'static Title> {
    (MODE.load(Ordering::Acquire) == ACTIVE)
        .then(|| TITLE.get())
        .flatten()
}

fn report_stats() {
    let adaptive = std::env::var_os("VICTORY_VRAM_PRESSURE_TRIM").is_none_or(|v| v != "0");
    let mut peak_vram = 0;
    let mut min_free_ram = u64::MAX;
    let mut next_report = std::time::Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let vram = victory_gpu::streamed::local_memory();
        let free_ram = physical_bytes();
        if let Some((_, budget, used)) = vram {
            peak_vram = peak_vram.max(used);
            if adaptive && budget != 0 {
                let stressed = VRAM_PRESSURE.load(Ordering::Relaxed);
                let threshold = budget - budget / if stressed { 5 } else { 10 };
                VRAM_PRESSURE.store(used >= threshold, Ordering::Release);
            }
        }
        if let Some(free_ram) = free_ram {
            min_free_ram = min_free_ram.min(free_ram);
        }
        let now = std::time::Instant::now();
        if now >= next_report
            && let Some(s) = arena().as_ref().map(Arena::stats)
        {
            next_report = now + Duration::from_secs(60);
            tracing::info!(
                committed_bytes = s.committed,
                peak_bytes = s.peak,
                live_bytes = s.live_bytes,
                failed_allocations = s.failed,
                refused_releases = s.refused_releases,
                peak_vram_bytes = peak_vram,
                free_ram_low_bytes = (min_free_ram != u64::MAX).then_some(min_free_ram),
                ?vram,
                "pager: usage"
            );
        }
    }
}

fn physical_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the structure is initialized and its size is set for the API.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: Windows writes into the live structure.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullAvailPhys)
}

fn lower_categories(t: &Title) {
    let override_bytes = std::env::var("VICTORY_PAGER_BUDGET_MB").ok().and_then(|value| {
        let bytes = value.trim().parse::<u64>().ok().filter(|&m| m != 0).and_then(|m| m.checked_mul(1 << 20));
        if bytes.is_none() {
            tracing::warn!(%value, "pager: invalid category budget override, using automatic budget");
        }
        bytes
    });
    let (dedicated, budget, _) = victory_gpu::streamed::local_memory().unwrap_or_default();
    let target = budget::target(override_bytes, budget, dedicated);
    let pool = t.read(t.abi.budget);
    let old = std::array::from_fn(|i| t.read(t.abi.categories + 8 * i));
    if let Some(next) = budget::scale(old, pool, target) {
        for (i, bytes) in next.into_iter().enumerate() {
            t.write(t.abi.categories + 8 * i, bytes);
        }
        tracing::info!(
            target_bytes = target,
            native_pool_bytes = pool,
            ?old,
            ?next,
            "pager: category budgets lowered"
        );
    } else {
        tracing::info!(
            target_bytes = target,
            native_pool_bytes = pool,
            dedicated,
            budget,
            "pager: category budgets kept"
        );
    }
}

extern "system" fn init(window_size: u64, pool: u64) -> u64 {
    if MODE.load(Ordering::Acquire) == INSTALLED
        && let Some(t) = TITLE.get()
        && t.read(t.abi.window_a) == 0
    {
        let pre = t.read(t.abi.prereserved_size);
        let size = if t.read(t.abi.prereserved) != 0 && pre != 0 {
            pre
        } else {
            window_size
        } as usize;
        if size >= PAGE && size.is_multiple_of(PAGE) && size / PAGE <= u32::MAX as usize {
            let pointer = crate::modules::xmem::XMemVirtualAlloc(
                std::ptr::null_mut(),
                size,
                MEM_RESERVE,
                0x21,
                PAGE_READWRITE,
            );
            if let Ok(opened) = Arena::new(pointer as usize, size) {
                *arena() = Some(opened);
                t.write(t.abi.window_size, size as u64);
                t.write(t.abi.window_b, pointer as u64);
                t.write(t.abi.window_a, pointer as u64);
                lower_categories(t);
                victory_gpu::streamed::pager_opened(pointer as usize, size);
                MODE.store(ACTIVE, Ordering::Release);
                tracing::info!(
                    arena_bytes = size,
                    committed_bytes = 0,
                    "pager: opened write-watched arena"
                );
                if let Err(error) = std::thread::Builder::new()
                    .name("victory pager stats".into())
                    .spawn(report_stats)
                {
                    tracing::warn!(%error, "pager: could not start usage reporting");
                }
                return 1;
            }
            if !pointer.is_null() {
                victory_gpu::title_memory_freed(pointer as usize, size);
                // SAFETY: only our reservation, never published to the title.
                let _ = unsafe { VirtualFree(pointer, 0, MEM_RELEASE) };
            }
        }
        MODE.store(STOCK, Ordering::Release);
        tracing::warn!(
            size,
            "pager: arena unavailable, using title pager for this session"
        );
    } else if active().is_some() {
        return 0;
    }
    // SAFETY: this detour's original trampoline preserves the two arguments.
    let original: extern "system" fn(u64, u64) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[0].load(Ordering::Acquire)) };
    original(window_size, pool)
}

struct Map {
    bytes: Vec<u8>,
    virtuals: usize,
    physicals: usize,
    kept: u32,
}

impl Map {
    fn read(ptr: *mut u8) -> Option<Self> {
        let mut header = [0u8; 16];
        if !read_memory(ptr, &mut header) {
            return None;
        }
        let [virtuals, physicals] = [usize::from(header[0]), usize::from(header[1])];
        let kept = u32::from(u16::from_le_bytes([header[2], header[3]]));
        let mut bytes = vec![0; 16 + 24 * (virtuals + physicals)];
        if !read_memory(ptr, &mut bytes) || bytes[..4] != header[..4] {
            return None;
        }
        Some(Self {
            bytes,
            virtuals,
            physicals,
            kept,
        })
    }

    fn count(&self) -> usize {
        self.virtuals + self.physicals
    }
    fn kind(&self, i: usize) -> Kind {
        if i < self.virtuals {
            Kind::Cpu
        } else {
            Kind::Gpu
        }
    }
    fn slot(&self, i: usize) -> u32 {
        if i + 1 == self.virtuals { self.kept } else { 0 }
    }
    fn field(&self, at: usize) -> usize {
        u64::from_le_bytes(self.bytes[at..at + 8].try_into().unwrap_or_default()) as usize
    }
    fn address(&self, i: usize) -> usize {
        self.field(24 + 24 * i)
    }
    fn size(&self, i: usize) -> usize {
        self.field(32 + 24 * i)
    }
    fn set(&mut self, i: usize, address: usize) {
        let at = 24 + 24 * i;
        self.bytes[at..at + 8].copy_from_slice(&(address as u64).to_le_bytes());
    }

    fn publish(&mut self, ptr: *mut u8) -> bool {
        if self.count() > 0 {
            let base = self.address(0);
            self.bytes[8..16].copy_from_slice(&(base as u64).to_le_bytes());
        }
        let mut written = 0;
        // SAFETY: the kernel validates the title's destination range.
        unsafe {
            WriteProcessMemory(
                GetCurrentProcess(),
                ptr.cast(),
                self.bytes.as_ptr().cast(),
                self.bytes.len(),
                &mut written,
            ) != 0
                && written == self.bytes.len()
        }
    }
}

pub(super) fn read_memory(ptr: *const u8, bytes: &mut [u8]) -> bool {
    let mut read = 0;
    // SAFETY: the kernel validates the title address. Our output is a live slice.
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            ptr.cast(),
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            &mut read,
        ) != 0
            && read == bytes.len()
    }
}

extern "system" fn alloc(commands: usize, ptr: *mut u8) -> u64 {
    let Some(t) = active() else {
        // SAFETY: typed original trampoline for alloc_map.
        let original: extern "system" fn(usize, *mut u8) -> u64 =
            unsafe { std::mem::transmute(ORIGINAL[1].load(Ordering::Acquire)) };
        return original(commands, ptr);
    };
    let title_lock = t.lock();
    t.apply_pressure();
    let Some(mut map) = Map::read(ptr) else {
        tracing::warn!("pager: allocation refused, unreadable title resource map");
        t.starve();
        return 0;
    };
    let mut guard = arena();
    let Some(arena) = guard.as_mut() else {
        return 0;
    };
    let start = arena.stats();
    let outside = t.read(t.abi.used).saturating_sub(start.committed as u64);
    let budget = t.read(t.abi.budget).saturating_sub(outside) as usize;
    let mut count = 0;
    let result = (|| {
        let mut reserved = arena.reserve_map_blocks(&HostPages, (0..map.count()).map(|i| map.size(i)), budget)?;
        for i in 0..map.count() {
            let at = arena.allocate_map_chunk(&HostPages, map.size(i), map.kind(i), budget, &mut reserved)?;
            map.set(i, at);
            count += 1;
        }
        map.publish(ptr).then_some(()).ok_or(Error::Shape)
    })();
    if let Err(why) = result {
        for i in (0..count).rev() {
            let _ = arena.release(&HostPages, map.address(i), map.size(i), map.kind(i), 0);
        }
        t.starve();
        let failed = arena.stats().failed;
        if failed <= 1 || failed.is_power_of_two() {
            tracing::warn!(?why, failed, budget, "pager: allocation refused");
        }
    }
    t.report_use(start, arena.stats());
    drop(guard);
    drop(title_lock);
    // Give the storage and release threads room when the same caller retries
    // a starved map. Do not wait while holding either allocator lock.
    REFUSAL_STREAK.with(|streak| match result {
        Ok(()) => streak.set(0),
        Err(Error::Budget | Error::Exhausted | Error::Commit) => {
            let attempts = streak.get().saturating_add(1);
            streak.set(attempts);
            if attempts >= 16 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Err(_) => {}
    });
    u64::from(result.is_ok())
}

extern "system" fn free(commands: usize, ptr: *mut u8) {
    let Some(t) = active() else {
        // SAFETY: typed original trampoline for free_map.
        let original: extern "system" fn(usize, *mut u8) =
            unsafe { std::mem::transmute(ORIGINAL[2].load(Ordering::Acquire)) };
        original(commands, ptr);
        return;
    };
    let _lock = t.lock();
    let Some(map) = Map::read(ptr) else {
        tracing::warn!("pager: release refused, unreadable title resource map");
        return;
    };
    let mut guard = arena();
    let Some(arena) = guard.as_mut() else { return };
    let start = arena.stats();
    for i in 0..map.count() {
        let at = map.address(i);
        if at == 0 {
            continue;
        }
        if arena
            .release(&HostPages, at, map.size(i), map.kind(i), map.slot(i))
            .is_err()
        {
            let refused = arena.stats().refused_releases;
            if refused.is_power_of_two() {
                tracing::warn!(
                    at,
                    bytes = map.size(i),
                    refused,
                    "pager: refused release of a nonmatching range"
                );
            }
        }
    }
    t.report_use(start, arena.stats());
}

extern "system" fn span(address: u64, size: u64) -> u64 {
    if active().is_some() {
        return 0;
    }
    // SAFETY: typed original trampoline for span_encode.
    let original: extern "system" fn(u64, u64) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL[3].load(Ordering::Acquire)) };
    original(address, size)
}

/// Calculates the title readback layout with the same address in both windows.
extern "system" fn readback_dest(item: *mut u8) -> u64 {
    let Some(t) = active() else {
        // SAFETY: typed original trampoline for readback_dest.
        let original: extern "system" fn(*mut u8) -> u64 =
            unsafe { std::mem::transmute(ORIGINAL[4].load(Ordering::Acquire)) };
        return original(item);
    };
    let mut checked = [0; 0x60];
    if !read_memory(item, &mut checked) {
        tracing::warn!("pager: readback refused, unreadable item");
        return 0;
    }
    let texture =
        u64::from_le_bytes(checked[0x30..0x38].try_into().unwrap_or_default()) as *const u8;
    if !read_memory(texture, &mut checked[..0x48]) {
        tracing::warn!("pager: readback refused, unreadable texture");
        return 0;
    }
    let calls = &t.abi.readback_calls;
    let at = |rva: usize| t.base + rva;
    // SAFETY: the title's functions at their offsets in this build, with
    // the signatures read in their disassembly.
    let (substitute, blocks, bits, getter, set_getter, copy_wanted, new16, plain_size) = unsafe {
        (
            std::mem::transmute::<usize, extern "system" fn(u32) -> u32>(at(calls.substitute)),
            std::mem::transmute::<usize, extern "system" fn(u32, u32, u32) -> u32>(
                at(calls.blocks),
            ),
            std::mem::transmute::<usize, extern "system" fn(u32) -> u32>(at(calls.bits)),
            std::mem::transmute::<usize, extern "system" fn(*mut u8) -> usize>(at(calls.getter)),
            std::mem::transmute::<usize, extern "system" fn(*mut u8, usize)>(at(calls.set_getter)),
            std::mem::transmute::<usize, extern "system" fn(usize, u8) -> u64>(at(
                calls.copy_wanted
            )),
            std::mem::transmute::<usize, extern "system" fn(u64) -> u64>(at(calls.new16)),
            std::mem::transmute::<usize, extern "system" fn(*mut u8) -> u32>(at(calls.plain_size)),
        )
    };
    // SAFETY: the item the title passed and its texture, alive for the call,
    // at the offsets above.
    unsafe {
        let mut format = u32::from(item.add(0xF).read());
        if (format <= 0x37 && (0x0080_0100_0010_0000u64 >> format) & 1 != 0) || format == 0x76 {
            format = substitute(format);
            item.add(0xF).write(format as u8);
        }
        let texture = item.add(0x30).cast::<*mut u8>().read_unaligned();
        // Block-compressed formats (BC1 to BC5, BC6H and BC7, and 121 to 124):
        // a row of blocks is four rows of pixels.
        let bc = (format.wrapping_sub(0x46) as u8) < 0xF
            || (format.wrapping_sub(0x5E) as u8) < 6
            || (format.wrapping_sub(0x79) as u8) < 4;
        let shift = u32::from(bc) * 2;
        let width = blocks(
            u32::from(item.add(8).cast::<u16>().read_unaligned()),
            format,
            0,
        );
        let height = blocks(
            u32::from(item.add(0xA).cast::<u16>().read_unaligned()),
            format,
            0,
        );
        // Bits times width, in bytes (per row of blocks for a compressed
        // format), on 256 bytes, at least 256.
        let row = (bits(format).wrapping_mul(width) >> ((shift ^ 3) & 31)).wrapping_add(0xFF)
            & 0xFFFF_FF00;
        let pitch = if row >= 0x101 { row } else { 0x100 };
        item.add(0x58).cast::<u32>().write_unaligned(pitch);
        let depth = if item.add(0xE).read() == 3 {
            u32::from(item.add(0xC).cast::<u16>().read_unaligned())
        } else {
            1
        };
        item.add(0x24)
            .cast::<u32>()
            .write_unaligned(depth.wrapping_mul(height).wrapping_mul(pitch >> shift));
        item.add(0x50).cast::<u64>().write_unaligned(0);
        if let Some(size) = readback::prepare(item, texture, format, pitch, getter, set_getter) {
            return u64::from(size);
        }
        // The getter's block: the texture's descriptor (its first 14
        // bytes), the memory flags' low two bits, the item's mip (eight
        // bytes), the bind flags, the kind. The title leaves byte 15 and
        // the last three as its stack held them; here they are 0.
        let mut block = [0u64; 4];
        let b = block.as_mut_ptr().cast::<u8>();
        b.cast::<u64>()
            .write_unaligned(texture.add(0x38).cast::<u64>().read_unaligned());
        b.add(6)
            .cast::<u64>()
            .write_unaligned(texture.add(0x3E).cast::<u64>().read_unaligned());
        b.add(0xE).write(texture.add(0x10).read() & 3);
        b.add(0x10)
            .cast::<u64>()
            .write_unaligned(item.add(0x40).cast::<u64>().read_unaligned());
        b.add(0x18)
            .cast::<u32>()
            .write_unaligned(u32::from(texture.add(0xE).cast::<u16>().read_unaligned()));
        b.add(0x1C).write(item.add(0x48).read());
        set_getter(item, getter(b));
        let mut memory = texture.add(0x18).cast::<u64>().read_unaligned();
        if memory == 0 {
            // The resource's GPU address (its vtable's +88).
            let resource = texture.add(0x20).cast::<*mut usize>().read_unaligned();
            let mut word = [0; 8];
            if !read_memory(resource.cast(), &mut word) {
                return 0;
            }
            let vtable = u64::from_le_bytes(word) as usize;
            if !read_memory(vtable.saturating_add(88) as *const u8, &mut word) {
                return 0;
            }
            let entry = u64::from_le_bytes(word) as usize;
            if entry == 0 {
                return 0;
            }
            let gpu_address: extern "system" fn(*mut usize) -> u64 = std::mem::transmute(entry);
            memory = gpu_address(resource);
        }
        let bytes = u32::from(texture.add(0xC).cast::<u16>().read_unaligned() & 0xFFF)
            .wrapping_mul(texture.add(8).cast::<u32>().read_unaligned());
        if copy_wanted(
            texture.add(0x30).cast::<usize>().read_unaligned(),
            texture.add(0x44).read(),
        ) != 0
        {
            memory = new16(u64::from(bytes));
            item.add(0x50).cast::<u64>().write_unaligned(memory);
        }
        item.add(0x18).cast::<u64>().write_unaligned(memory);
        let size = if bytes != 0 {
            bytes
        } else {
            plain_size(item.add(8))
        };
        item.add(0x24).cast::<u32>().write_unaligned(size);
        u64::from(size)
    }
}

/// Installs the build-checked pager hooks. Until all five detours are in place
/// and init publishes the arena, the detours call their original trampolines.
///
/// # Safety
/// `base` is the mapped, build-verified image, with no title thread started.
pub unsafe fn install(base: usize, abi: StreamPager) {
    let hooks = [
        ("init", abi.init, init as *const () as usize),
        ("alloc", abi.alloc_map, alloc as *const () as usize),
        ("free", abi.free_map, free as *const () as usize),
        ("span encode", abi.span_encode, span as *const () as usize),
        (
            "readback",
            abi.readback_dest,
            readback_dest as *const () as usize,
        ),
    ];
    for (name, function, _) in hooks {
        let mut entry = vec![0; function.entry.len()];
        if !read_memory((base + function.rva) as *const u8, &mut entry) || entry != function.entry {
            tracing::warn!(hook = name, "pager: entry mismatch, using title pager");
            return;
        }
    }
    if TITLE
        .set(Title {
            base,
            abi,
            normal_categories: Mutex::new(None),
        })
        .is_err()
    {
        return;
    }
    for ((name, f, hook), original) in hooks.into_iter().zip(&ORIGINAL) {
        // SAFETY: preflight checked all entries; no title code is running.
        if let Err(error) =
            unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) }
        {
            tracing::warn!(hook = name, %error, "pager: hook installation failed, using title pager");
            return;
        }
    }
    MODE.store(INSTALLED, Ordering::Release);
    tracing::info!("pager: all five streaming hooks installed");
    readback::install(base, abi.readback_items);
}
