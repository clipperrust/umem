//! Memory `allocate_upload` (`list.rs`) hands out: the title's CPU writes
//! it and its shaders read it at the same address (the structure builder's
//! instance descriptions lie there).
//!
//! The console's GPU addresses have 40 bits, and a translated shader that
//! reads by address has no more (`victory_shader`'s `Lower::memory`): memory
//! from the process heap lies above 2^40 and was read at another address, as
//! zeros. So this memory is taken in blocks of 64 KiB out of arenas in
//! [4 GiB, 2^37), as upstream VIctory 0f637570 and 6d021fe3 place it (there
//! an allocation of its own each). An arena is a title buffer to the host
//! copies ([`crate::shadow`]) and lives as long as the process: the directory
//! of memory by address ([`crate::memory`]) keeps the copy it found at an
//! address for good, so the same addresses must stay the same copy.
//! `VICTORY_UPLOAD_LOW=0`: from the process heap, as before.

use std::sync::{Mutex, OnceLock};

use crate::upload_feed::{self, ARENA_BYTES as ARENA, BLOCK_BYTES as BLOCK};

struct Arena {
    at: usize,
    /// Per block whether it is handed out.
    taken: Vec<bool>,
    shared: bool,
}

static ARENAS: Mutex<Vec<Arena>> = Mutex::new(Vec::new());

/// Upload memory of one request, zeroed, given back when dropped.
pub(crate) struct Upload(Kind);

enum Kind {
    /// Address, bytes.
    Low(usize, usize),
    Heap(Vec<u8>),
}

fn low() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_LOW").is_none_or(|v| v != "0"))
}

/// The first place of `n` free blocks side by side.
fn gap(taken: &[bool], n: usize) -> Option<usize> {
    let mut free = 0;
    for (i, &t) in taken.iter().enumerate() {
        free = if t { 0 } else { free + 1 };
        if free == n {
            return Some(i + 1 - n);
        }
    }
    None
}

/// Fresh zeroed memory in [4 GiB, 2^37) (where the directory of memory by
/// address reaches, `MEMORY_PAGES`), write-watched as the title's own
/// pools are (copies then take only written pages).
pub(crate) fn reserve(len: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        MEM_ADDRESS_REQUIREMENTS, MEM_COMMIT, MEM_EXTENDED_PARAMETER, MEM_RESERVE, MemExtendedParameterAddressRequirements,
        PAGE_READWRITE, VirtualAlloc2,
    };
    const MEM_WRITE_WATCH: u32 = 0x20_0000;
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: (1usize << 32) as *mut _,
        HighestEndingAddress: ((1usize << 37) - 1) as *mut _,
        Alignment: 0,
    };
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // SAFETY: a fresh allocation; the parameter points at `requirements`,
    // which outlives the call.
    let at = unsafe {
        VirtualAlloc2(
            std::ptr::null_mut(),
            std::ptr::null(),
            len,
            MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
            PAGE_READWRITE,
            &mut parameter,
            1,
        )
    } as usize;
    (at != 0).then_some(at)
}

fn register_arena(at: usize, bytes: usize, arenas: &[Arena]) -> bool {
    if crate::umem::applying() {
        let held: usize = arenas.iter().filter(|a| a.shared).map(|a| a.taken.len() * BLOCK).sum();
        let admission = victory_umem::place::admit_upload_arena(bytes as u64, held as u64, crate::inplace::remaining_bytes(), crate::umem::async_blocks_sharing());
        let reason = if let Err(reason) = admission {
            reason
        } else if let Some(host) = crate::host::made_host() {
            match crate::inplace::place_upload_arena(&host.device, at, bytes as u64) {
                Ok(placed) => {
                    crate::shadow::register_shared_upload(at, bytes, placed);
                    tracing::info!(bytes, shared_arena_bytes = held + bytes, "UMEM command-list upload arena shares its original pages");
                    return true;
                }
                Err(error) => {
                    tracing::debug!(%error, "could not bind original upload arena pages");
                    "driver declined the shared heap or buffer"
                }
            }
        } else {
            "host device not initialized"
        };
        tracing::info!(bytes, reason, "UMEM command-list upload arena using ordinary registration");
    }
    crate::shadow::register_upload(at, bytes);
    upload_feed::select(at, bytes);
    tracing::info!(at = format_args!("{at:#x}"), bytes, "memory for lists' uploads, where shaders reach it by address");
    false
}

impl Upload {
    pub(crate) fn new(len: usize) -> Option<Upload> {
        if !low() {
            return Some(Upload(Kind::Heap(vec![0; len])));
        }
        let n = len.max(1).div_ceil(BLOCK);
        let mut arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
        let found = arenas.iter().enumerate().find_map(|(a, arena)| Some((a, gap(&arena.taken, n)?)));
        let (a, first) = match found {
            Some(place) => place,
            None => {
                let blocks = n.max(ARENA / BLOCK);
                let bytes = blocks.checked_mul(BLOCK)?;
                let at = reserve(bytes)?;
                let shared = register_arena(at, bytes, &arenas);
                arenas.push(Arena { at, taken: vec![false; blocks], shared });
                (arenas.len() - 1, 0)
            }
        };
        let arena = &mut arenas[a];
        arena.taken[first..first + n].fill(true);
        let at = arena.at + first * BLOCK;
        // SAFETY: the blocks are the arena's and nobody else's now.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, len) };
        upload_feed::allocated(at, n * BLOCK);
        Some(Upload(Kind::Low(at, len)))
    }

    pub(crate) fn start(&mut self) -> *mut u8 {
        match &mut self.0 {
            Kind::Low(at, _) => *at as *mut u8,
            Kind::Heap(block) => block.as_mut_ptr(),
        }
    }

    pub(crate) fn feed_span(&self) -> Option<(usize, usize)> {
        let Kind::Low(at, len) = self.0 else { return None };
        upload_feed::tracks(at, len).then_some((at, len))
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let Kind::Low(at, len) = self.0 else { return };
        let mut arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arena) = arenas.iter_mut().find(|a| (a.at..a.at + a.taken.len() * BLOCK).contains(&at)) {
            let first = (at - arena.at) / BLOCK;
            let blocks = len.max(1).div_ceil(BLOCK);
            upload_feed::released(at, blocks * BLOCK);
            arena.taken[first..first + blocks].fill(false);
        }
    }
}

/// The block handed out that holds `address`: its start and bytes (whole
/// [`BLOCK`]s).
pub(crate) fn block(address: usize) -> Option<(usize, usize)> {
    let arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
    let arena = arenas.iter().find(|a| (a.at..a.at + a.taken.len() * BLOCK).contains(&address))?;
    let first = (address - arena.at) / BLOCK;
    let n = arena.taken[first..].iter().take_while(|t| **t).count();
    (n > 0).then_some((arena.at + first * BLOCK, n * BLOCK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_arena_reads_cpu_writes_through_the_registered_buffer() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        let mut rig = crate::inplace::Rig::new(&device).unwrap();
        let base = reserve(2 * BLOCK).unwrap();
        let placed = crate::inplace::place_upload_arena(&device, base, (2 * BLOCK) as u64).unwrap();
        crate::shadow::register_shared_upload(base, 2 * BLOCK, placed);
        let address = base + BLOCK + 8;
        let shadow = crate::shadow::find(address as u64, 4).unwrap();
        assert!(shadow.in_place());
        for value in [1u32, 0xdead_beef] {
            // SAFETY: inside our arena; fetch waits for the preceding GPU read.
            unsafe { (address as *mut u32).write(value) };
            assert_eq!(rig.fetch(&shadow.buffer, shadow.offset(address as u64), 4).unwrap(), value.to_ne_bytes());
        }
        crate::shadow::unregister(base, base as u64);
        assert!(crate::shadow::peek(address as u64, 4).is_none());
        drop(shadow);
        // SAFETY: all GPU reads completed and the test owns the whole allocation.
        unsafe { windows_sys::Win32::System::Memory::VirtualFree(base as _, 0, windows_sys::Win32::System::Memory::MEM_RELEASE) };
    }

    #[test]
    fn blocks_lie_below_40_bits_and_are_used_again_zeroed() {
        let mut a = Upload::new(100).unwrap();
        let mut b = Upload::new(BLOCK + 1).unwrap();
        let (pa, pb) = (a.start(), b.start());
        assert!((pa as usize) >= 1 << 32 && (pb as usize) + 2 * BLOCK <= 1 << 40);
        assert!((pa as usize).is_multiple_of(BLOCK) && pa != pb);
        // SAFETY: 100 bytes were handed out.
        unsafe { pa.write_bytes(0xab, 100) };
        drop(a);
        // The lowest free place (another test may have taken it meanwhile;
        // zeroed either way).
        let mut c = Upload::new(100).unwrap();
        // SAFETY: as above.
        assert!(unsafe { std::slice::from_raw_parts(c.start(), 100) }.iter().all(|&x| x == 0));
        // More than an arena.
        let mut d = Upload::new(ARENA + 1).unwrap();
        // SAFETY: the bytes were handed out.
        unsafe { d.start().add(ARENA).write(1) };
        drop(b);
    }

    #[test]
    fn a_gap_is_blocks_side_by_side() {
        assert_eq!(gap(&[true, false, true, false, false, true], 1), Some(1));
        assert_eq!(gap(&[true, false, true, false, false, true], 2), Some(3));
        assert_eq!(gap(&[true, false, true, false, false, true], 3), None);
    }
}
