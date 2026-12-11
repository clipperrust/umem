//! Learning which title memory the card writes and the title's CPU never
//! touches (`VICTORY_GPU_WRITES=learn`; off by default, on in the launcher's
//! Performance: Everything). Nothing is skipped yet: this is the learning
//! half of a learn-and-apply plan for the card's side of unified memory.
//!
//! Every byte a shader writes into a copy of title memory is landed back
//! into title memory (`crate::land`), whether or not the title's CPU ever
//! reads it: 16 MB a frame on the water, 98 MB in one heavy run, which cost
//! the landing thread most of a frame. LarpCity lands only what the title is
//! known to read. Here each 64 KiB page that a landing changed is counted,
//! and now and then one 4 KiB page of it is given a one-shot guard
//! (`PAGE_GUARD`) after it was landed: if the title's code touches the page
//! before the guard expires (a few frames), the page is one the CPU uses.
//! A page that was sampled often and never touched is one a later step can
//! leave on the card.
//!
//! Safe by construction:
//! - Only committed private read-write memory is guarded (the write-watched
//!   title heaps): the layer's own write guards (`crate::watch`) protect view
//!   memory only, so no protection of theirs is replaced or raced.
//! - One 4 KiB page per sample, so the fault that ends a sample clears its
//!   whole guard; the fault handler ([`guard_fault`]) only looks up a fixed
//!   table of atomics, takes no lock and lets the access go on.
//! - The layer's own copies that meet a guard are not counted as the
//!   title's; any other code is, which can only make a page look used.
//! - A guard that something else took off before it expired is not counted.
//!
//! What is learned is kept beside the unified-memory plans, per 64 KiB page,
//! summed over runs: `gpu-writes.txt`. The frame-rate line says how many MB
//! a frame land into pages known to be the card's alone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

const PAGE: usize = 64 << 10;
const KERNEL_PAGE: usize = 4096;
/// Samples out at once.
const SLOTS: usize = 128;
/// New samples a frame, at most.
const PER_FRAME: usize = 16;
/// Frames a sample stays out.
const LASTS: u64 = 4;
/// Samples without a touch before a page counts as the card's alone.
const ENOUGH: u32 = 8;

/// `VICTORY_GPU_WRITES=learn`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_GPU_WRITES").is_ok_and(|v| v.trim() == "learn");
        if on {
            tracing::info!("learning which pages shaders write that the CPU never touches (VICTORY_GPU_WRITES=learn)");
        }
        on
    })
}

/// The 4 KiB page each slot guards, plus one (0: free), what ended it (0:
/// out, 1 touched by the title, 2 by a copy of ours) and the frame it went
/// out.
static ARMED: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static ENDED: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static AT: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

/// Set once a sample went out: until then the fault handler has nothing to
/// look for (and reads no switch from inside a fault).
static SAMPLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From the fault handler (`crate::watch`), for a guard page fault at `at`
/// by the instruction at `code`; `ours`: it is one of the layer's copies.
/// Whether it was a sample's (then the access goes on: the kernel took the
/// guard off). Code of the layer's own executable (the landing that writes
/// the page again, a refresh) is not the title's. No lock, no allocation.
pub(crate) fn guard_fault(at: usize, code: usize, ours: bool) -> bool {
    SAMPLING.load(Relaxed) && end_sample(at, ours || in_layer(code)).is_some()
}

/// The layer's executable image, start and end (set before the first sample).
static LAYER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn in_layer(code: usize) -> bool {
    let (start, end) = (LAYER[0].load(Relaxed) as usize, LAYER[1].load(Relaxed) as usize);
    (start..end).contains(&code)
}

/// Notes the layer's image ([`LAYER`]) once.
fn note_layer() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    if LAYER[1].load(Relaxed) != 0 {
        return;
    }
    // SAFETY: this process's own image, mapped for its whole life; its PE
    // headers are read where they lie.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as usize;
        if base == 0 {
            return;
        }
        let pe = base + std::ptr::read_unaligned((base + 0x3c) as *const u32) as usize;
        // The optional header's SizeOfImage, after the 4-byte signature and the 20-byte file header.
        let size = std::ptr::read_unaligned((pe + 4 + 20 + 56) as *const u32) as usize;
        LAYER[0].store(base as u64, Relaxed);
        LAYER[1].store((base + size) as u64, Relaxed);
    }
}

/// The slot of the sample out over the 4 KiB page holding `at`, now ended.
fn end_sample(at: usize, ours: bool) -> Option<usize> {
    let key = (at / KERNEL_PAGE) as u64 + 1;
    let slot = (0..SLOTS).find(|&s| ARMED[s].load(Relaxed) == key && ENDED[s].load(Relaxed) == 0)?;
    ENDED[slot].store(if ours { 2 } else { 1 }, Relaxed);
    Some(slot)
}

#[derive(Clone, Copy, Default)]
struct Counts {
    /// Landings that changed it (this run), samples ended untouched, samples
    /// the title touched.
    landed: u64,
    untouched: u32,
    touched: u32,
}

#[derive(Default)]
struct Learn {
    pages: HashMap<usize, Counts>,
    /// Pages landed since the last step, as landed.
    recent: Vec<usize>,
    frame: u64,
    /// Bytes landed since the last line: into pages the card alone uses, the
    /// CPU uses, not known yet.
    bytes: [u64; 3],
    last_save: u64,
    read: bool,
}

static LEARN: Mutex<Option<Learn>> = Mutex::new(None);

/// A landing changed `len` bytes of title memory at `at` (`crate::land`).
pub(crate) fn landed(at: usize, len: usize) {
    if !on() || len == 0 {
        return;
    }
    let Ok(mut learn) = LEARN.lock() else { return };
    let learn = learn.get_or_insert_with(Learn::default);
    if !learn.read {
        learn.read = true;
        load(&mut learn.pages);
    }
    let page = at / PAGE;
    let c = learn.pages.entry(page).or_default();
    c.landed += 1;
    let which = if c.touched > 0 { 1 } else if c.untouched >= ENOUGH { 0 } else { 2 };
    learn.bytes[which] += len as u64;
    if learn.recent.last() != Some(&page) && learn.recent.len() < 4096 {
        learn.recent.push(page);
    }
    let frame = crate::frame::current();
    if frame != learn.frame {
        learn.frame = frame;
        step(learn, frame);
    }
}

/// Once a frame: ends the samples that are done, and sends out new ones over
/// pages landed since the last step that are known least.
fn step(learn: &mut Learn, frame: u64) {
    for slot in 0..SLOTS {
        let key = ARMED[slot].load(Relaxed);
        if key == 0 {
            continue;
        }
        let page = ((key - 1) as usize * KERNEL_PAGE) / PAGE;
        let ended = ENDED[slot].load(Relaxed);
        let count = match ended {
            1 => Some(true),
            2 => None,
            _ if frame >= AT[slot].load(Relaxed) + LASTS => {
                // Taken off first, then freed: a touch in between is counted.
                match unguard((key - 1) as usize * KERNEL_PAGE) {
                    Guard::Removed if ENDED[slot].load(Relaxed) == 0 => Some(false),
                    Guard::Removed => (ENDED[slot].load(Relaxed) == 1).then_some(true),
                    // Something else took it off: no answer.
                    Guard::Gone => (ENDED[slot].load(Relaxed) == 1).then_some(true),
                }
            }
            _ => continue,
        };
        if let Some(touched) = count {
            let c = learn.pages.entry(page).or_default();
            if touched {
                c.touched += 1;
            } else {
                c.untouched += 1;
            }
        }
        ENDED[slot].store(0, Relaxed);
        ARMED[slot].store(0, Relaxed);
    }
    let mut recent = std::mem::take(&mut learn.recent);
    recent.sort_unstable();
    recent.dedup();
    recent.sort_by_key(|p| learn.pages.get(p).map_or(0, |c| c.untouched + c.touched));
    let mut sent = 0;
    for page in recent {
        if sent == PER_FRAME {
            break;
        }
        let c = learn.pages.get(&page).copied().unwrap_or_default();
        if c.touched > 0 || c.untouched >= ENOUGH * 4 {
            continue;
        }
        let Some(slot) = (0..SLOTS).find(|&s| ARMED[s].load(Relaxed) == 0) else { break };
        // A different 4 KiB page of the 64 KiB each time.
        let at = page * PAGE + (c.untouched as usize % (PAGE / KERNEL_PAGE)) * KERNEL_PAGE;
        if crate::watch::guarded(at, at + KERNEL_PAGE) {
            continue;
        }
        ENDED[slot].store(0, Relaxed);
        AT[slot].store(frame, Relaxed);
        ARMED[slot].store((at / KERNEL_PAGE) as u64 + 1, Relaxed);
        note_layer();
        SAMPLING.store(true, Relaxed);
        if guard(at) {
            sent += 1;
        } else {
            ARMED[slot].store(0, Relaxed);
        }
    }
    if frame >= learn.last_save + 1800 {
        learn.last_save = frame;
        save(&learn.pages);
    }
}

/// Guards the 4 KiB page at `at` if it is committed private read-write
/// memory.
fn guard(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE, VirtualProtect, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let mut old = 0;
    // SAFETY: valid out pointers; one committed page, its protection kept
    // with the guard flag added, and put back if it changed meanwhile.
    unsafe {
        if VirtualQuery(at as *const _, &mut info, size_of_val(&info)) == 0
            || info.State != MEM_COMMIT
            || info.Type != MEM_PRIVATE
            || info.Protect != PAGE_READWRITE
        {
            return false;
        }
        if VirtualProtect(at as *const _, KERNEL_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old) == 0 {
            return false;
        }
        if old != PAGE_READWRITE {
            let mut again = 0;
            VirtualProtect(at as *const _, KERNEL_PAGE, old, &mut again);
            return false;
        }
    }
    true
}

enum Guard {
    Removed,
    Gone,
}

/// Takes the guard off the page at `at`, if it still has it.
fn unguard(at: usize) -> Guard {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualProtect, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let mut old = 0;
    // SAFETY: valid out pointers; the page's own protection without the flag.
    unsafe {
        if VirtualQuery(at as *const _, &mut info, size_of_val(&info)) == 0 || info.Protect & PAGE_GUARD == 0 {
            return Guard::Gone;
        }
        if VirtualProtect(at as *const _, KERNEL_PAGE, info.Protect & !PAGE_GUARD, &mut old) == 0 {
            return Guard::Gone;
        }
    }
    Guard::Removed
}

fn file() -> Option<std::path::PathBuf> {
    Some(crate::umem::plan_dir()?.join("gpu-writes.txt"))
}

/// Earlier runs' samples (landings are this run's).
fn load(pages: &mut HashMap<usize, Counts>) {
    let Some(text) = file().and_then(|f| std::fs::read_to_string(f).ok()) else { return };
    pages.extend(text.lines().filter_map(parse));
}

/// A line of the file: the page and its samples.
fn parse(line: &str) -> Option<(usize, Counts)> {
    let mut w = line.split_whitespace();
    let page = usize::from_str_radix(w.next()?.trim_start_matches("0x"), 16).ok()?;
    let untouched = w.next()?.parse().ok()?;
    let touched = w.next()?.parse().ok()?;
    Some((page / PAGE, Counts { landed: 0, untouched, touched }))
}

fn render(page: usize, c: &Counts) -> String {
    format!("{:#x} {} {}\n", page * PAGE, c.untouched, c.touched)
}

/// Writes the samples (beside, then over the old file).
fn save(pages: &HashMap<usize, Counts>) {
    let Some(file) = file() else { return };
    let mut text = String::from("# 64 KiB page, samples untouched, samples touched by the title's CPU\n");
    let mut sorted: Vec<_> = pages.iter().filter(|(_, c)| c.untouched + c.touched > 0).collect();
    sorted.sort_by_key(|(p, _)| **p);
    for (page, c) in sorted {
        text.push_str(&render(*page, c));
    }
    let part = file.with_extension("txt.part");
    let _ = std::fs::create_dir_all(file.parent().unwrap_or(std::path::Path::new(".")))
        .and_then(|()| std::fs::write(&part, text))
        .and_then(|()| std::fs::rename(&part, &file));
}

/// The frame-rate line's part.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let Ok(mut learn) = LEARN.lock() else { return };
    let Some(learn) = learn.as_mut() else { return };
    let [card, cpu, unknown] = std::mem::take(&mut learn.bytes).map(|b| b as f64 / frames / (1 << 20) as f64);
    let (mut pages_card, mut pages_cpu) = (0, 0);
    for c in learn.pages.values() {
        if c.touched > 0 {
            pages_cpu += 1;
        } else if c.untouched >= ENOUGH {
            pages_card += 1;
        }
    }
    tracing::info!(
        "shader writes landed per frame: {card:.1} MB into pages the CPU never touched ({pages_card} pages of 64 KiB, \
         could stay on the card), {cpu:.1} MB into pages it uses ({pages_cpu}), {unknown:.1} MB not known yet \
         (VICTORY_GPU_WRITES=learn)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_ends_only_its_own_sample() {
        let slot = SLOTS - 1;
        ARMED[slot].store((0x1234_5000usize / KERNEL_PAGE) as u64 + 1, Relaxed);
        ENDED[slot].store(0, Relaxed);
        assert_eq!(end_sample(0x1234_6000, false), None);
        assert_eq!(end_sample(0x1234_5ff8, false), Some(slot));
        assert_eq!(ENDED[slot].load(Relaxed), 1);
        assert_eq!(end_sample(0x1234_5000, true), None, "an ended sample is not found again");
        ARMED[slot].store(0, Relaxed);
        ENDED[slot].store(0, Relaxed);
    }

    #[test]
    fn the_learned_file_reads_back_and_skips_its_heading() {
        let c = Counts { landed: 3, untouched: 9, touched: 1 };
        let (page, back) = parse(&render(0x10, &c)).unwrap();
        assert_eq!((page, back.untouched, back.touched), (0x10, 9, 1));
        assert!(parse("# 64 KiB page, samples untouched, samples touched by the title's CPU").is_none());
    }

    #[test]
    fn a_guard_goes_on_private_read_write_memory_only_and_comes_off() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE,
            VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery,
        };
        let protection = |at: usize| {
            // SAFETY: plain data filled in by the query.
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer.
            unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
            info.Protect
        };
        // SAFETY: two pages of our own, released at the end.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * KERNEL_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let mut old = 0;
        // SAFETY: the second page of ours.
        unsafe { VirtualProtect((base + KERNEL_PAGE) as *const _, KERNEL_PAGE, PAGE_READONLY, &mut old) };
        assert!(guard(base));
        assert_eq!(protection(base), PAGE_READWRITE | PAGE_GUARD);
        assert!(!guard(base + KERNEL_PAGE), "read-only memory is left alone");
        assert_eq!(protection(base + KERNEL_PAGE), PAGE_READONLY);
        assert!(matches!(unguard(base), Guard::Removed));
        assert_eq!(protection(base), PAGE_READWRITE);
        assert!(matches!(unguard(base), Guard::Gone));
        // SAFETY: ours, as allocated.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn the_layers_own_code_is_known() {
        note_layer();
        assert!(in_layer(a_guard_goes_on_private_read_write_memory_only_and_comes_off as *const () as usize));
        assert!(!in_layer(0x1000));
    }
}
