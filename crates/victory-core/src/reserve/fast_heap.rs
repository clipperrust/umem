//! mimalloc in place of the system heap (`VICTORY_FAST_HEAP`, on unless `0`;
//! ported from VIctory-xmem's `port_heap`). The layer makes many small,
//! short-lived allocations on every thread for every draw; the system heap
//! serialises more of them than mimalloc's per-thread pages do.
//!
//! mimalloc only takes memory from arenas reserved here, above
//! [`FLOOR`], so the layer's own memory stays out of the range the title's
//! fixed-address reservations use. When no arena can be reserved there,
//! mimalloc takes memory where the system puts it, as the system heap
//! would. Blocks over [`APART`] (or aligned past [`SLICE`]) are their own
//! reservation, also above the floor where there is room.
//!
//! The choice is made once, at the first allocation, before anything is
//! allocated, and never changes, so every block is freed by the allocator
//! that made it. The switch is read without allocating.

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use libmimalloc_sys as mi;
use mimalloc::MiMalloc;
use windows_sys::Win32::System::Environment::GetEnvironmentVariableA;
use windows_sys::Win32::System::Memory as mem;

use super::{RESERVE, retrying};

/// The lowest address of our arenas: above the title's address space.
const FLOOR: usize = 1 << 37;
const CEILING: usize = 1 << 46;
const ARENA: usize = 8 << 30;
const SLICE: usize = 64 << 10;
const APART: usize = 1 << 30;

const UNDECIDED: u8 = 0;
const SYSTEM: u8 = 1;
const FAST: u8 = 2;

static CHOICE: AtomicU8 = AtomicU8::new(UNDECIDED);

const UNSET: u8 = 0;
const BUSY: u8 = 1;
const ABOVE: u8 = 2;
const ANYWHERE: u8 = 3;

static PLACE: AtomicU8 = AtomicU8::new(UNSET);
static GROWING: AtomicBool = AtomicBool::new(false);
static ARENAS: AtomicUsize = AtomicUsize::new(0);
static FIRST: AtomicUsize = AtomicUsize::new(0);

/// Whether mimalloc serves this process: decided at the first call.
#[inline]
pub(super) fn on() -> bool {
    match CHOICE.load(Ordering::Relaxed) {
        FAST => true,
        SYSTEM => false,
        _ => decide(),
    }
}

#[cold]
fn decide() -> bool {
    let pick = if asked_off() { SYSTEM } else { FAST };
    match CHOICE.compare_exchange(UNDECIDED, pick, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => pick == FAST,
        Err(chosen) => chosen == FAST,
    }
}

/// `VICTORY_FAST_HEAP=0` or `off`, read into a stack buffer.
fn asked_off() -> bool {
    let mut value = [0u8; 8];
    // SAFETY: a NUL-terminated name and a buffer of the length given.
    let n = unsafe {
        GetEnvironmentVariableA(c"VICTORY_FAST_HEAP".as_ptr().cast(), value.as_mut_ptr(), value.len() as u32)
    } as usize;
    let value = &value[..n.min(value.len())];
    value == b"0" || value.eq_ignore_ascii_case(b"off")
}

fn reserve(bytes: usize, align: usize, kind: u32, bounds: (usize, usize)) -> *mut c_void {
    let mut requirements = mem::MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: bounds.0 as *mut c_void,
        HighestEndingAddress: bounds.1.wrapping_sub(1) as *mut c_void,
        Alignment: if align > SLICE { align } else { 0 },
    };
    if bounds.1 == 0 {
        requirements.HighestEndingAddress = std::ptr::null_mut();
    }
    let mut parameter = mem::MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = mem::MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // SAFETY: a fresh reservation in this process (a null process handle),
    // with one extended parameter that lives across the call.
    unsafe {
        mem::VirtualAlloc2(
            std::ptr::null_mut(),
            std::ptr::null(),
            bytes,
            kind,
            mem::PAGE_READWRITE,
            &mut parameter,
            1,
        )
    }
}

fn grow() -> bool {
    let at = reserve(ARENA, 0, mem::MEM_RESERVE, (FLOOR, CEILING));
    if at.is_null() {
        return false;
    }
    // SAFETY: a reservation of `ARENA` bytes that is ours alone; mimalloc
    // commits from it as it needs.
    let managed = unsafe { mi::mi_manage_os_memory_ex(at, ARENA, false, false, true, -1, false, std::ptr::null_mut()) };
    if !managed {
        // SAFETY: the reservation made above, not handed to anyone.
        unsafe { mem::VirtualFree(at, 0, mem::MEM_RELEASE) };
        return false;
    }
    let _ = FIRST.compare_exchange(0, at as usize, Ordering::Relaxed, Ordering::Relaxed);
    ARENAS.fetch_add(1, Ordering::Release);
    true
}

fn place() -> u8 {
    loop {
        match PLACE.compare_exchange_weak(UNSET, BUSY, Ordering::Acquire, Ordering::Acquire) {
            Ok(_) => {
                // SAFETY: an option set before mimalloc serves anything.
                unsafe { mi::mi_option_set(mi::mi_option_limit_os_alloc, 1) };
                let place = if grow() {
                    ABOVE
                } else {
                    // SAFETY: as above.
                    unsafe { mi::mi_option_set(mi::mi_option_limit_os_alloc, 0) };
                    ANYWHERE
                };
                PLACE.store(place, Ordering::Release);
                return place;
            }
            Err(UNSET | BUSY) => std::hint::spin_loop(),
            Err(place) => return place,
        }
    }
}

fn more(arenas: usize) -> bool {
    while GROWING.swap(true, Ordering::Acquire) {
        std::hint::spin_loop();
    }
    let grown = ARENAS.load(Ordering::Acquire) != arenas || grow();
    GROWING.store(false, Ordering::Release);
    grown
}

fn retried(make: impl Fn() -> *mut u8) -> *mut u8 {
    let above = match PLACE.load(Ordering::Relaxed) {
        ABOVE => true,
        ANYWHERE => false,
        _ => place() == ABOVE,
    };
    let arenas = ARENAS.load(Ordering::Acquire);
    let at = retrying(&RESERVE, &make);
    if at.is_null() && above && more(arenas) { make() } else { at }
}

fn apart(layout: Layout) -> bool {
    layout.size() > APART || layout.align() > SLICE
}

fn whole(layout: Layout) -> *mut u8 {
    let kind = mem::MEM_RESERVE | mem::MEM_COMMIT;
    let at = reserve(layout.size(), layout.align(), kind, (FLOOR, CEILING));
    if at.is_null() {
        retrying(&RESERVE, || reserve(layout.size(), layout.align(), kind, (0, 0)).cast())
    } else {
        at.cast()
    }
}

/// Where our arenas start (0: none above the floor), for the log.
pub fn first_arena() -> usize {
    FIRST.load(Ordering::Relaxed)
}

/// # Safety
/// As [`GlobalAlloc::alloc`].
pub(super) unsafe fn alloc(layout: Layout, zeroed: bool) -> *mut u8 {
    if apart(layout) {
        // Fresh pages are zero.
        return whole(layout);
    }
    if zeroed {
        // SAFETY: the caller's contract, passed on.
        retried(|| unsafe { MiMalloc.alloc_zeroed(layout) })
    } else {
        // SAFETY: the caller's contract, passed on.
        retried(|| unsafe { MiMalloc.alloc(layout) })
    }
}

/// # Safety
/// As [`GlobalAlloc::dealloc`].
pub(super) unsafe fn dealloc(at: *mut u8, layout: Layout) {
    if apart(layout) {
        // SAFETY: a block [`whole`] reserved by itself.
        unsafe { mem::VirtualFree(at.cast(), 0, mem::MEM_RELEASE) };
    } else {
        // SAFETY: the caller's contract, passed on.
        unsafe { MiMalloc.dealloc(at, layout) }
    }
}

/// # Safety
/// As [`GlobalAlloc::realloc`].
pub(super) unsafe fn realloc(at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
    // SAFETY: the caller's contract: `size` is non-zero and does not
    // overflow when rounded up to the alignment.
    let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
    if !apart(layout) && !apart(new) {
        // SAFETY: the caller's contract, passed on.
        return retried(|| unsafe { MiMalloc.realloc(at, layout, size) });
    }
    // SAFETY: as above.
    let moved = unsafe { alloc(new, false) };
    if !moved.is_null() {
        // SAFETY: both blocks are live and at least the smaller size long.
        unsafe {
            std::ptr::copy_nonoverlapping(at, moved, layout.size().min(size));
            dealloc(at, layout);
        }
    }
    moved
}
