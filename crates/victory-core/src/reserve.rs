//! A reserve of committed memory held back from the start, given up the
//! moment Windows refuses an allocation so that the allocation can be tried
//! again: what turns "commit limit reached" from an abrupt crash (the title
//! traps on the null it gets, our own code aborts) into a warning.
//!
//! `VICTORY_COMMIT_RESERVE_MB=<n>` (0, the default: none). The reserve is
//! committed and never touched, so it costs commit charge only, no physical
//! memory: it moves the moment the limit is hit, it does not lower it.
//! Once given up it is taken again when the system has room for it four
//! times over and [`REST_MS`] have passed.
//!
//! Every state change is one atomic step, so any thread, the heap's
//! allocator among them, may give it up at any time, and it is given up at
//! most once per taking. Giving it up neither allocates nor logs (it may
//! run inside the allocator); [`take_unreported`] says afterwards how often
//! it happened.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Where the reserve's memory comes from.
pub trait Backing {
    /// `bytes` committed, or `None`.
    fn commit(&self, bytes: usize) -> Option<usize>;
    /// Gives back what [`Backing::commit`] returned.
    fn free(&self, at: usize, bytes: usize);
}

/// The least time between giving the reserve up and taking it again.
pub const REST_MS: u64 = 30_000;

pub struct Reserve<B> {
    backing: B,
    /// Bytes asked for (0: no reserve).
    wanted: AtomicUsize,
    /// Where it is while it is held (0: not held).
    at: AtomicUsize,
    /// When it was last given up, in [`clock_ms`] (0: never).
    given_up_ms: AtomicU64,
    given_up: AtomicU64,
    unreported: AtomicU64,
}

impl<B: Backing> Reserve<B> {
    pub const fn new(backing: B) -> Self {
        Self {
            backing,
            wanted: AtomicUsize::new(0),
            at: AtomicUsize::new(0),
            given_up_ms: AtomicU64::new(0),
            given_up: AtomicU64::new(0),
            unreported: AtomicU64::new(0),
        }
    }

    /// Asks for a reserve of `bytes` and takes it now if it can; whether it
    /// is held. Called once, before anything may give it up.
    pub fn arm(&self, bytes: usize) -> bool {
        self.wanted.store(bytes, Ordering::Relaxed);
        bytes > 0 && self.take(bytes)
    }

    fn take(&self, bytes: usize) -> bool {
        if self.at.load(Ordering::Acquire) != 0 {
            return true;
        }
        let Some(at) = self.backing.commit(bytes).filter(|&a| a != 0) else {
            return false;
        };
        if self
            .at
            .compare_exchange(0, at, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            // Another thread took it meanwhile: one reserve is enough.
            self.backing.free(at, bytes);
        }
        true
    }

    /// Gives the reserve up, if it is held: whether it was (the caller then
    /// tries its allocation again).
    pub fn give_up(&self) -> bool {
        let at = self.at.swap(0, Ordering::AcqRel);
        if at == 0 {
            return false;
        }
        self.backing.free(at, self.wanted.load(Ordering::Relaxed));
        self.given_up_ms.store(clock_ms().max(1), Ordering::Relaxed);
        self.given_up.fetch_add(1, Ordering::Relaxed);
        self.unreported.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Takes the reserve again if it was given up, [`REST_MS`] have passed
    /// since (at `now_ms`), and the system has room for it four times over
    /// (`available_commit` bytes). Whether it is held now.
    pub fn retake(&self, available_commit: u64, now_ms: u64) -> bool {
        let bytes = self.wanted.load(Ordering::Relaxed);
        if bytes == 0 {
            return false;
        }
        if self.at.load(Ordering::Acquire) != 0 {
            return true;
        }
        let since = self.given_up_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(since) < REST_MS || available_commit < 4 * bytes as u64 {
            return false;
        }
        self.take(bytes)
    }

    /// Whether the reserve is held.
    pub fn held(&self) -> bool {
        self.at.load(Ordering::Acquire) != 0
    }

    /// Bytes asked for.
    pub fn wanted(&self) -> usize {
        self.wanted.load(Ordering::Relaxed)
    }

    /// How often it was given up since the start.
    pub fn given_up_count(&self) -> u64 {
        self.given_up.load(Ordering::Relaxed)
    }

    /// How often it was given up since the last call (for the log).
    pub fn take_unreported(&self) -> u64 {
        self.unreported.swap(0, Ordering::Relaxed)
    }
}

/// Milliseconds since the first call (monotonic; no allocation).
pub fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Runs `allocate`, and once more after giving the reserve up if it
/// returned null.
pub fn retrying<B: Backing, T>(reserve: &Reserve<B>, mut allocate: impl FnMut() -> *mut T) -> *mut T {
    let at = allocate();
    if at.is_null() && reserve.give_up() {
        return allocate();
    }
    at
}

#[cfg(windows)]
pub use fast_heap::first_arena;
#[cfg(windows)]
pub use system::{Heap, RESERVE, System, arm_from_env};

#[cfg(windows)]
mod fast_heap;

#[cfg(windows)]
mod system {
    use super::{Backing, Reserve, retrying};
    use std::alloc::{GlobalAlloc, Layout};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
    };

    /// Committed, never touched memory of the process.
    pub struct System;

    impl Backing for System {
        fn commit(&self, bytes: usize) -> Option<usize> {
            // SAFETY: a fresh allocation at an address of the system's choice.
            let at = unsafe {
                VirtualAlloc(std::ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS)
            };
            (!at.is_null()).then_some(at as usize)
        }

        fn free(&self, at: usize, _bytes: usize) {
            // SAFETY: an allocation `commit` made, freed once (the caller
            // took it out of the reserve atomically).
            unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
        }
    }

    /// The process's reserve.
    pub static RESERVE: Reserve<System> = Reserve::new(System);

    /// Takes the reserve `VICTORY_COMMIT_RESERVE_MB` asks for (none
    /// without it); its size in bytes if it is held.
    pub fn arm_from_env() -> Option<usize> {
        let mb: usize = std::env::var("VICTORY_COMMIT_RESERVE_MB").ok()?.trim().parse().ok()?;
        let bytes = mb.checked_mul(1 << 20)?;
        RESERVE.arm(bytes).then_some(bytes)
    }

    /// The system's heap, with one more try after giving the reserve up
    /// when it refuses (Rust aborts the process on a refused allocation).
    pub struct Heap;

    // SAFETY: every call goes to the allocator chosen once, before the
    // first allocation ([`super::fast_heap`]), with the caller's arguments; a
    // refused one is only asked again.
    unsafe impl GlobalAlloc for Heap {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if super::fast_heap::on() {
                // SAFETY: the caller's contract, passed on.
                return unsafe { super::fast_heap::alloc(layout, false) };
            }
            // SAFETY: the caller's contract, passed on.
            retrying(&RESERVE, || unsafe { std::alloc::System.alloc(layout) })
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            if super::fast_heap::on() {
                // SAFETY: the caller's contract, passed on.
                return unsafe { super::fast_heap::alloc(layout, true) };
            }
            // SAFETY: the caller's contract, passed on.
            retrying(&RESERVE, || unsafe { std::alloc::System.alloc_zeroed(layout) })
        }

        unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
            if super::fast_heap::on() {
                // SAFETY: the caller's contract, passed on.
                return unsafe { super::fast_heap::dealloc(at, layout) };
            }
            // SAFETY: the caller's contract, passed on.
            unsafe { std::alloc::System.dealloc(at, layout) }
        }

        unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            if super::fast_heap::on() {
                // SAFETY: the caller's contract, passed on.
                return unsafe { super::fast_heap::realloc(at, layout, size) };
            }
            // SAFETY: the caller's contract, passed on; a refused realloc
            // leaves the block as it was, so it may be asked again.
            retrying(&RESERVE, || unsafe { std::alloc::System.realloc(at, layout, size) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Hands out fake addresses and keeps what is out, refusing on demand.
    #[derive(Default)]
    struct Fake {
        out: Mutex<Vec<usize>>,
        next: AtomicUsize,
        refuse: std::sync::atomic::AtomicBool,
    }

    impl Backing for Fake {
        fn commit(&self, _bytes: usize) -> Option<usize> {
            if self.refuse.load(Ordering::Relaxed) {
                return None;
            }
            let at = (self.next.fetch_add(1, Ordering::Relaxed) + 1) << 16;
            self.out.lock().unwrap().push(at);
            Some(at)
        }

        fn free(&self, at: usize, _bytes: usize) {
            let mut out = self.out.lock().unwrap();
            let i = out.iter().position(|&a| a == at).expect("freed what was out");
            out.swap_remove(i);
        }
    }

    impl Backing for &Fake {
        fn commit(&self, bytes: usize) -> Option<usize> {
            (*self).commit(bytes)
        }
        fn free(&self, at: usize, bytes: usize) {
            (*self).free(at, bytes)
        }
    }

    #[test]
    fn no_reserve_unless_asked() {
        let fake = Fake::default();
        let r = Reserve::new(&fake);
        assert!(!r.arm(0));
        assert!(!r.give_up());
        assert!(!r.retake(u64::MAX, u64::MAX));
        assert!(fake.out.lock().unwrap().is_empty());
    }

    #[test]
    fn given_up_once_then_retaken_after_rest_with_room() {
        let fake = Fake::default();
        let r = Reserve::new(&fake);
        assert!(r.arm(1 << 20));
        assert!(r.held());
        assert!(r.give_up());
        assert!(!r.give_up(), "only once per taking");
        assert_eq!((r.given_up_count(), r.take_unreported(), r.take_unreported()), (1, 1, 0));
        assert!(fake.out.lock().unwrap().is_empty(), "its memory went back");
        let at = r.given_up_ms.load(Ordering::Relaxed);
        assert!(!r.retake(u64::MAX, at + REST_MS - 1), "not before the rest");
        assert!(!r.retake((4 << 20) - 1, at + REST_MS), "not without room for it four times");
        assert!(r.retake(4 << 20, at + REST_MS));
        assert_eq!(fake.out.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_allocation_refused_is_tried_once_more_after_giving_up() {
        let fake = Fake::default();
        let r = Reserve::new(&fake);
        r.arm(4096);
        let mut tries = 0;
        let mut x = 7u8;
        let got = retrying(&r, || {
            tries += 1;
            if tries == 1 { std::ptr::null_mut() } else { &raw mut x }
        });
        assert!(!got.is_null() && tries == 2);
        let mut tries = 0;
        let got = retrying(&r, || {
            tries += 1;
            std::ptr::null_mut::<u8>()
        });
        assert!(got.is_null() && tries == 1, "no reserve left: no second try");
    }

    #[test]
    fn a_refused_reserve_is_not_held_and_threads_give_it_up_once() {
        let fake = Fake::default();
        fake.refuse.store(true, Ordering::Relaxed);
        let r = Reserve::new(&fake);
        assert!(!r.arm(1 << 20));
        fake.refuse.store(false, Ordering::Relaxed);
        assert!(r.retake(u64::MAX, u64::MAX));
        let given = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    if r.give_up() {
                        given.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(given.load(Ordering::Relaxed), 1);
        assert!(fake.out.lock().unwrap().is_empty());
    }
}
