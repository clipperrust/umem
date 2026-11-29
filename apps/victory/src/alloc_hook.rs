//! The allocator hook (`VICTORY_ALLOC_HOOK=1`; off without it), placed
//! before the title runs: `victory_game::alloc_hook` has what it is and the
//! stubs. Here: the tables' entries are checked against the build's, the
//! stubs are copied into executable memory of ours and described to
//! Windows (`RtlAddFunctionTable`), the entries are pointed at them, and a
//! thread of ours takes the notes and logs, every ten seconds, what each
//! allocator handed out and took back ("allocator hook").
//! `VICTORY_ALLOC_LIFETIMES=1` beside it also logs, once a minute, how long
//! the blocks lived (`victory_game::lifetimes`, "block lifetimes").
//!
//! Nothing the title does changes: its allocate and free run as before.
//! A table whose entries are not the expected ones is left alone, and if
//! none is as expected nothing is placed.

use std::time::{Duration, Instant};

use victory_game::alloc_hook::{
    Reader, TABLES_1_0_2_1, Tally, drain, layout, note_alloc, note_free, ring_init,
};
use victory_game::lifetimes::Lifetimes;
use windows_sys::Win32::System::Diagnostics::Debug::{
    FlushInstructionCache, IMAGE_RUNTIME_FUNCTION_ENTRY, IMAGE_RUNTIME_FUNCTION_ENTRY_0, RtlAddFunctionTable,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Entries an allocator table has.
const ENTRIES: usize = 39;

/// Places the hook if asked for. The image at `base` (`size` bytes) is
/// mapped and none of its code has run yet.
pub fn apply(base: usize, size: usize) {
    if std::env::var_os("VICTORY_ALLOC_HOOK").is_none_or(|v| v != "1") {
        return;
    }
    let tables = &TABLES_1_0_2_1;
    // The tables as this build has them, or left alone.
    let entry = |rva: usize, slot: usize| -> Option<usize> {
        let at = rva.checked_add(slot * 8)?;
        (at + 8 <= size).then(|| {
            // SAFETY: inside the mapped image (checked), read-only data.
            unsafe { std::ptr::read_unaligned((base + at) as *const usize) }
        })
    };
    let chosen: Vec<usize> = (0..tables.len())
        .filter(|&i| {
            let t = tables[i];
            t.table + ENTRIES * 8 <= size
                && entry(t.table, 0) == Some(base + t.allocate)
                && entry(t.table, 2) == Some(base + t.free)
        })
        .collect();
    println!("allocator hook: {} of {} allocator tables are this build's", chosen.len(), tables.len());
    if chosen.is_empty() {
        println!("allocator hook: nothing placed (another build of the title)");
        return;
    }
    ring_init();
    let notes = (
        note_alloc as extern "win64" fn(usize, usize, usize, u32) as usize as u64,
        note_free as extern "win64" fn(usize, usize, u32) as usize as u64,
    );
    let placed = layout(tables, &chosen, base as u64, notes.0, notes.1);
    let len = placed.bytes.len();
    // SAFETY: a fresh allocation of ours.
    let block = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
    if block.is_null() {
        println!("allocator hook: no memory for the stubs; nothing placed");
        return;
    }
    let mut was: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: `len` bytes of ours; then executable, never written again.
    let ready = unsafe {
        std::ptr::copy_nonoverlapping(placed.bytes.as_ptr(), block, len);
        VirtualProtect(block.cast(), len, PAGE_EXECUTE_READ, &mut was) != 0
            && FlushInstructionCache(GetCurrentProcess(), block.cast(), len) != 0
    };
    // The stubs' unwind information, for as long as the process runs.
    let functions: &'static [IMAGE_RUNTIME_FUNCTION_ENTRY] = Box::leak(
        placed
            .functions
            .iter()
            .map(|&[start, end, info]| IMAGE_RUNTIME_FUNCTION_ENTRY {
                BeginAddress: start,
                EndAddress: end,
                Anonymous: IMAGE_RUNTIME_FUNCTION_ENTRY_0 { UnwindInfoAddress: info },
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    // SAFETY: the entries live forever and describe our block.
    let described = ready && unsafe { RtlAddFunctionTable(functions.as_ptr(), functions.len() as u32, block as u64) };
    if !described {
        println!("allocator hook: the stubs could not be made executable and described; nothing placed");
        return;
    }
    let mut hooked = (0, 0);
    for &(i, alloc, free) in &placed.stubs {
        let t = tables[i];
        let point = |slot: usize, at: u32| {
            let entry = (base + t.table + slot * 8) as *mut usize;
            let mut old: PAGE_PROTECTION_FLAGS = 0;
            // SAFETY: one entry of a table checked above; its page is made
            // writable for the store and put back. No title code runs yet.
            unsafe {
                if VirtualProtect(entry.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
                    return false;
                }
                std::ptr::write_unaligned(entry, block as usize + at as usize);
                VirtualProtect(entry.cast(), 8, old, &mut old);
            }
            true
        };
        if point(0, alloc) {
            hooked.0 += 1;
        }
        if let Some(f) = free
            && point(2, f)
        {
            hooked.1 += 1;
        }
    }
    println!(
        "allocator hook: allocate hooked in {} tables, free in {} (stubs at {block:p}); a line every 10 s",
        hooked.0, hooked.1
    );
    let lifetimes = std::env::var_os("VICTORY_ALLOC_LIFETIMES").is_some_and(|v| v == "1");
    let spawned = std::thread::Builder::new().name("allocator hook".into()).spawn(move || {
        let (mut reader, mut tally) = (Reader::default(), Tally::default());
        let mut since = Instant::now();
        let mut ages = lifetimes.then(|| Lifetimes::new(Tally::MOST));
        let (start, mut aged) = (Instant::now(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let now = start.elapsed();
            drain(&mut reader, |n| {
                tally.add(n);
                if let Some(a) = &mut ages {
                    a.add(n, now);
                }
            });
            if let Some(a) = &ages
                && aged.elapsed() >= Duration::from_secs(60)
            {
                for line in a.lines(&TABLES_1_0_2_1, start.elapsed(), reader.lost) {
                    tracing::info!("{line}");
                }
                aged = Instant::now();
            }
            let secs = since.elapsed().as_secs_f64();
            if secs >= 10.0 {
                for line in tally.lines(&TABLES_1_0_2_1, secs, reader.lost) {
                    tracing::info!("{line}");
                }
                tally.next_period();
                since = Instant::now();
            }
        }
    });
    if let Err(e) = spawned {
        println!("allocator hook: its thread did not start ({e}); notes are kept but not read");
    }
}
