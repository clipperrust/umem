//! The allocator hook (`VICTORY_ALLOC_HOOK=1`, applied by the launcher's
//! `alloc_hook`): every block the title's heap allocators hand out and take
//! back, told to the layer. Observation only: the title's own allocate and
//! free run as before, with a record of each call beside them.
//!
//! What the title has (game_scarlett_master.exe 1.0.2.1, image offsets, read
//! from its code): its allocators are objects whose function table has 39
//! entries (13 tables, [`TABLES_1_0_2_1`]; three of them 79 or 80 long, the
//! first 39 the same). Entry 0 is allocate(size, alignment): the generic
//! allocate at +0x144fac3c0 goes through +0x140104070, which returns null
//! for size 0 and jumps to entry 0. Entry 2 is free(pointer): in the heap
//! allocator it returns at once for null, then takes the heap's lock
//! (+0x1260 in the object, the engine's spin lock +0x4b40). Entries 24
//! (owns: `[base + 0x10, base + size)`, the base at +0x20 and the size at
//! +0x1230 of the object), 25 (a block's header is valid) and 33 (a block's
//! start; the default returns the pointer) are what +0xbc0e0 asks. Four of
//! the tables free nothing (entry 2 is a `ret`, or an `int3` never reached):
//! allocators let go of all at once, such as the frame allocator.
//!
//! What is placed: entry 0 of each table (entry 2 where it frees) is made to
//! point at a stub of ours ([`alloc_stub`], [`free_stub`]) that calls the
//! title's function and calls [`note_alloc`] / [`note_free`]. The entries'
//! values are compared with [`TABLES_1_0_2_1`] first: another build is left
//! alone. The stubs keep the Windows x64 calling convention (the stack 16
//! bytes aligned at every call, the callee's 32 bytes of home space, every
//! argument register given to the title's function as it came) and come
//! with unwind information ([`unwind_info`]), so that stack walks and
//! exceptions pass through them.
//!
//! The notes go to a ring of [`RING`] records that never allocates and takes
//! no lock: a call is an atomic addition and four stores. A thread of ours
//! takes them ([`drain`]) into a [`Tally`]; a record overwritten before it
//! was taken is counted as lost, never misread.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// One table to hook: its image offset, and the image offsets its entries 0
/// (allocate) and 2 (free) hold in this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookTable {
    pub table: usize,
    pub allocate: usize,
    pub free: usize,
    /// Whether entry 2 frees anything (else it is not hooked).
    pub frees: bool,
}

const fn t(table: usize, allocate: usize, free: usize, frees: bool) -> HookTable {
    HookTable { table, allocate, free, frees }
}

/// game_scarlett_master.exe 1.0.2.1: the allocator tables (entry 33 the
/// default block start, +0x4810).
pub const TABLES_1_0_2_1: [HookTable; 13] = [
    t(0x618_7fe0, 0x4db_8160, 0x1_87b0, true),
    t(0x618_8120, 0x4f8_de40, 0x4f8_86c0, true),
    t(0x618_83a0, 0x221_a620, 0x53e_a000, true),
    t(0x618_8b40, 0x55a_a1c0, 0x4380, false),
    t(0x61d_cb80, 0x242_68d0, 0x242_6910, true),
    t(0x61e_cb50, 0x55a_a650, 0x221_06e0, false),
    t(0x62f_c060, 0x4_b940, 0x4de_7f20, true),
    t(0x65f_51a0, 0x43a_68d0, 0x55c_bb90, true),
    t(0x65f_52e0, 0x8ce0, 0x180_0ad0, true),
    t(0x65f_5420, 0x4db_8160, 0x1_87b0, true),
    t(0x66e_2010, 0x4ba_c5a0, 0x4ba_c620, true),
    t(0x66e_2150, 0x55d_4430, 0x4e8_9130, false),
    t(0x66e_2290, 0x4e3_fb30, 0x4e8_9130, false),
];

/// The stub's stack frame, bytes below the return address (16-byte aligned
/// at the calls it makes: the caller's `rsp` is 8 past a multiple of 16).
const ALLOC_FRAME: u8 = 0x38;
const FREE_FRAME: u8 = 0x48;

fn mov_rax(out: &mut Vec<u8>, value: u64) {
    out.extend([0x48, 0xb8]);
    out.extend(value.to_le_bytes());
}

/// The stub for an allocate (`this` in rcx, size in rdx, alignment in r8):
/// calls `original` with the arguments as they came, then
/// `record(this, size, result, id)`, and returns the result.
pub fn alloc_stub(original: u64, record: u64, id: u32) -> Vec<u8> {
    let f = ALLOC_FRAME;
    let mut c = vec![0x48, 0x83, 0xec, f]; // sub rsp, frame
    c.extend([0x48, 0x89, 0x4c, 0x24, 0x20]); // mov [rsp+0x20], rcx
    c.extend([0x48, 0x89, 0x54, 0x24, 0x28]); // mov [rsp+0x28], rdx
    mov_rax(&mut c, original);
    c.extend([0xff, 0xd0]); // call rax
    c.extend([0x48, 0x89, 0x44, 0x24, 0x30]); // mov [rsp+0x30], rax
    c.extend([0x48, 0x8b, 0x4c, 0x24, 0x20]); // mov rcx, [rsp+0x20]
    c.extend([0x48, 0x8b, 0x54, 0x24, 0x28]); // mov rdx, [rsp+0x28]
    c.extend([0x49, 0x89, 0xc0]); // mov r8, rax
    c.extend([0x41, 0xb9]); // mov r9d, id
    c.extend(id.to_le_bytes());
    mov_rax(&mut c, record);
    c.extend([0xff, 0xd0]); // call rax
    c.extend([0x48, 0x8b, 0x44, 0x24, 0x30]); // mov rax, [rsp+0x30]
    c.extend([0x48, 0x83, 0xc4, f]); // add rsp, frame
    c.push(0xc3); // ret
    c
}

/// The stub for a free (`this` in rcx, the pointer in rdx): calls
/// `record(this, pointer, id)`, puts every argument register back and jumps
/// to `original` with the stack as it came.
pub fn free_stub(original: u64, record: u64, id: u32) -> Vec<u8> {
    let f = FREE_FRAME;
    let mut c = vec![0x48, 0x83, 0xec, f]; // sub rsp, frame
    c.extend([0x48, 0x89, 0x4c, 0x24, 0x20]); // mov [rsp+0x20], rcx
    c.extend([0x48, 0x89, 0x54, 0x24, 0x28]); // mov [rsp+0x28], rdx
    c.extend([0x4c, 0x89, 0x44, 0x24, 0x30]); // mov [rsp+0x30], r8
    c.extend([0x4c, 0x89, 0x4c, 0x24, 0x38]); // mov [rsp+0x38], r9
    c.extend([0x41, 0xb8]); // mov r8d, id
    c.extend(id.to_le_bytes());
    mov_rax(&mut c, record);
    c.extend([0xff, 0xd0]); // call rax
    c.extend([0x48, 0x8b, 0x4c, 0x24, 0x20]); // mov rcx, [rsp+0x20]
    c.extend([0x48, 0x8b, 0x54, 0x24, 0x28]); // mov rdx, [rsp+0x28]
    c.extend([0x4c, 0x8b, 0x44, 0x24, 0x30]); // mov r8, [rsp+0x30]
    c.extend([0x4c, 0x8b, 0x4c, 0x24, 0x38]); // mov r9, [rsp+0x38]
    c.extend([0x48, 0x83, 0xc4, f]); // add rsp, frame
    // jmp [rip+0] and the address: an epilog's jump the unwinder knows.
    c.extend([0xff, 0x25, 0, 0, 0, 0]);
    c.extend(original.to_le_bytes());
    c
}

/// The Windows x64 `UNWIND_INFO` of a stub: version 1, a prolog of one
/// 4-byte `sub rsp, frame` (`UWOP_ALLOC_SMALL`), the code array padded to an
/// even count.
pub fn unwind_info(free: bool) -> [u8; 8] {
    let frame = if free { FREE_FRAME } else { ALLOC_FRAME };
    const UWOP_ALLOC_SMALL: u8 = 2;
    [0x01, 4, 1, 0, 4, UWOP_ALLOC_SMALL | ((frame - 8) / 8) << 4, 0, 0]
}

/// The stubs for some tables laid out in one block of memory, for the
/// launcher to copy, make executable, describe to Windows and point the
/// tables at.
#[derive(Debug, Default)]
pub struct Layout {
    /// The code, then the unwind information.
    pub bytes: Vec<u8>,
    /// `RUNTIME_FUNCTION`s: start, end, unwind information, as offsets in
    /// `bytes` (the block's first byte is their base), in address order.
    pub functions: Vec<[u32; 3]>,
    /// Per table hooked: its number in the list, and where its allocate
    /// stub and, if it frees, its free stub are in `bytes`.
    pub stubs: Vec<(usize, u32, Option<u32>)>,
}

/// Lays out the stubs of `tables` (numbers in `list`) for an image at
/// `image`, calling `alloc_note` / `free_note`.
pub fn layout(list: &[HookTable], tables: &[usize], image: u64, alloc_note: u64, free_note: u64) -> Layout {
    let mut out = Layout::default();
    let mut pending: Vec<(u32, u32, bool)> = Vec::new();
    let place = |bytes: &mut Vec<u8>, code: Vec<u8>| -> (u32, u32) {
        while !bytes.len().is_multiple_of(16) {
            bytes.push(0xcc);
        }
        let at = bytes.len() as u32;
        bytes.extend(code);
        (at, bytes.len() as u32)
    };
    for &i in tables {
        let t = list[i];
        let (a, a_end) = place(&mut out.bytes, alloc_stub(image + t.allocate as u64, alloc_note, i as u32));
        pending.push((a, a_end, false));
        let f = t.frees.then(|| {
            let (f, f_end) = place(&mut out.bytes, free_stub(image + t.free as u64, free_note, i as u32));
            pending.push((f, f_end, true));
            f
        });
        out.stubs.push((i, a, f));
    }
    while !out.bytes.len().is_multiple_of(4) {
        out.bytes.push(0);
    }
    for (start, end, free) in pending {
        let info = out.bytes.len() as u32;
        out.bytes.extend(unwind_info(free));
        out.functions.push([start, end, info]);
    }
    out
}

/// Records the ring holds; a power of two.
pub const RING: usize = 1 << 18;

struct Slot {
    /// `number + 1` of the record in it, set last (0: never written).
    seq: AtomicU64,
    this: AtomicU64,
    a: AtomicU64,
    b: AtomicU64,
}

static SLOTS: OnceLock<Box<[Slot]>> = OnceLock::new();
static HEAD: AtomicU64 = AtomicU64::new(0);

/// Makes the ring (once, before any stub is placed: the stubs' notes do not
/// allocate). 8 MiB.
pub fn ring_init() {
    SLOTS.get_or_init(|| {
        (0..RING)
            .map(|_| Slot { seq: AtomicU64::new(0), this: AtomicU64::new(0), a: AtomicU64::new(0), b: AtomicU64::new(0) })
            .collect()
    });
}

/// Bit of `b` that says a record is a free.
const FREE: u64 = 1 << 63;

// Called by the notes, which exist on x86-64 only.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn put(this: usize, a: u64, b: u64) {
    let Some(slots) = SLOTS.get() else { return };
    let n = HEAD.fetch_add(1, Ordering::Relaxed);
    let slot = &slots[(n as usize) & (RING - 1)];
    // A writer that finds its slot being written (the ring went round
    // meanwhile) still writes it whole: the reader checks `seq` before and
    // after, so a torn record is dropped as lost.
    slot.seq.store(0, Ordering::Relaxed);
    slot.this.store(this as u64, Ordering::Relaxed);
    slot.a.store(a, Ordering::Relaxed);
    slot.b.store(b, Ordering::Relaxed);
    slot.seq.store(n + 1, Ordering::Release);
}

/// What the allocate stub calls: `this` gave `size` bytes at `pointer`
/// (null: refused). Table number `id`.
#[cfg(target_arch = "x86_64")]
pub extern "win64" fn note_alloc(this: usize, size: usize, pointer: usize, id: u32) {
    put(this, pointer as u64, (size as u64 & 0x0000_ffff_ffff_ffff) | u64::from(id & 0x7fff) << 48);
}

/// What the free stub calls: `this` takes back `pointer`. Table number `id`.
#[cfg(target_arch = "x86_64")]
pub extern "win64" fn note_free(this: usize, pointer: usize, id: u32) {
    put(this, pointer as u64, FREE | u64::from(id & 0x7fff) << 48);
}

/// One record taken from the ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    Alloc { this: usize, id: u32, size: u64, pointer: u64 },
    Free { this: usize, id: u32, pointer: u64 },
}

/// Where a reader is in the ring.
#[derive(Debug, Default)]
pub struct Reader {
    next: u64,
    pub lost: u64,
    /// Drains in a row that found the same record not written yet.
    stuck: u32,
}

/// Drains a record may stay unwritten before it is counted as lost (a
/// writer stopped between taking its number and writing).
const STUCK: u32 = 100;

/// Takes every record written since the last call, in order, into `each`.
pub fn drain(reader: &mut Reader, mut each: impl FnMut(Note)) {
    let Some(slots) = SLOTS.get() else { return };
    let head = HEAD.load(Ordering::Acquire);
    if head.saturating_sub(reader.next) > RING as u64 {
        // The writers went round the ring past us.
        let skip = head - RING as u64 - reader.next;
        reader.lost += skip;
        reader.next += skip;
    }
    while reader.next < head {
        let n = reader.next;
        let slot = &slots[(n as usize) & (RING - 1)];
        let seq = slot.seq.load(Ordering::Acquire);
        if seq < n + 1 {
            // Its writer took the number and has not written it yet (the
            // slot still holds the last round's record, or is mid-write):
            // the rest next time, unless it never comes.
            reader.stuck += 1;
            if reader.stuck < STUCK {
                break;
            }
            reader.lost += 1;
            reader.next += 1;
            reader.stuck = 0;
            continue;
        }
        reader.stuck = 0;
        let (this, a, b) = (slot.this.load(Ordering::Relaxed), slot.a.load(Ordering::Relaxed), slot.b.load(Ordering::Relaxed));
        if seq != n + 1 || slot.seq.load(Ordering::Acquire) != seq {
            reader.lost += 1;
        } else {
            let id = ((b >> 48) & 0x7fff) as u32;
            each(if b & FREE != 0 {
                Note::Free { this: this as usize, id, pointer: a }
            } else {
                Note::Alloc { this: this as usize, id, size: b & 0x0000_ffff_ffff_ffff, pointer: a }
            });
        }
        reader.next += 1;
    }
}

/// Counts of one allocator (by its object).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub id: u32,
    pub allocs: u64,
    pub refused: u64,
    pub frees: u64,
    pub bytes: u64,
    pub live: u64,
    pub live_bytes: u64,
    pub most_live_bytes: u64,
}

/// What the notes add up to: per allocator, and the blocks alive (up to
/// [`Tally::MOST`]; past that, sizes of blocks freed are not known).
#[derive(Default)]
pub struct Tally {
    pub by_allocator: HashMap<usize, Counts>,
    blocks: HashMap<u64, (usize, u64)>,
    pub untracked: u64,
    pub unknown_frees: u64,
}

impl Tally {
    /// Blocks kept track of at most (some 40 bytes each).
    pub const MOST: usize = 4 << 20;

    pub fn add(&mut self, note: Note) {
        match note {
            Note::Alloc { this, id, size, pointer } => {
                let c = self.by_allocator.entry(this).or_default();
                c.id = id;
                if pointer == 0 {
                    c.refused += 1;
                    return;
                }
                c.allocs += 1;
                c.bytes += size;
                if self.blocks.len() < Self::MOST {
                    if let Some((was, old)) = self.blocks.insert(pointer, (this, size)) {
                        // Handed out again without a free we saw.
                        let w = self.by_allocator.entry(was).or_default();
                        w.live = w.live.saturating_sub(1);
                        w.live_bytes = w.live_bytes.saturating_sub(old);
                    }
                    let c = self.by_allocator.entry(this).or_default();
                    c.live += 1;
                    c.live_bytes += size;
                    c.most_live_bytes = c.most_live_bytes.max(c.live_bytes);
                } else {
                    self.untracked += 1;
                }
            }
            Note::Free { this, id, pointer } => {
                if pointer == 0 {
                    return;
                }
                let c = self.by_allocator.entry(this).or_default();
                c.id = id;
                c.frees += 1;
                match self.blocks.remove(&pointer) {
                    Some((owner, size)) => {
                        let o = self.by_allocator.entry(owner).or_default();
                        o.live = o.live.saturating_sub(1);
                        o.live_bytes = o.live_bytes.saturating_sub(size);
                    }
                    None => self.unknown_frees += 1,
                }
            }
        }
    }

    /// The allocators, the busiest first.
    pub fn lines(&self, tables: &[HookTable], seconds: f64, lost: u64) -> Vec<String> {
        let mib = |b: u64| b as f64 / (1u64 << 20) as f64;
        let mut all: Vec<(&usize, &Counts)> = self.by_allocator.iter().collect();
        all.sort_by(|a, b| (b.1.allocs + b.1.frees).cmp(&(a.1.allocs + a.1.frees)).then(a.0.cmp(b.0)));
        let mut out = vec![format!(
            "allocator hook: {} allocators seen; blocks tracked {}, untracked {}, frees of blocks not seen {}, records lost {}",
            all.len(),
            self.blocks.len(),
            self.untracked,
            self.unknown_frees,
            lost
        )];
        for (this, c) in all.iter().take(16) {
            let table = tables.get(c.id as usize).map_or(0, |t| t.table);
            out.push(format!(
                "allocator {this:#x} (table +{table:#x}): {:.0} allocs/s, {:.0} frees/s, {:.1} MB/s; alive {} blocks, {:.1} MB (most {:.1} MB); refused {}",
                c.allocs as f64 / seconds,
                c.frees as f64 / seconds,
                mib(c.bytes) / seconds,
                c.live,
                mib(c.live_bytes),
                mib(c.most_live_bytes),
                c.refused
            ));
        }
        out
    }

    /// The per-second counts start again; what is alive stays.
    pub fn next_period(&mut self) {
        for c in self.by_allocator.values_mut() {
            c.allocs = 0;
            c.frees = 0;
            c.bytes = 0;
            c.refused = 0;
        }
    }
}

/// The ring is one for the process: tests that use it take turns.
#[cfg(all(test, target_arch = "x86_64"))]
static RING_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_distinct_and_the_unfreeing_ones_say_so() {
        let mut seen = std::collections::BTreeSet::new();
        for t in TABLES_1_0_2_1 {
            assert!(seen.insert(t.table));
        }
        assert_eq!(TABLES_1_0_2_1.iter().filter(|t| t.frees).count(), 9);
    }

    #[test]
    fn unwind_info_says_the_prolog_the_stubs_have() {
        assert_eq!(unwind_info(false), [1, 4, 1, 0, 4, 0x62, 0, 0]);
        assert_eq!(unwind_info(true), [1, 4, 1, 0, 4, 0x82, 0, 0]);
        // The prolog is the one 4-byte instruction the codes describe.
        assert_eq!(alloc_stub(1, 2, 3)[..4], [0x48, 0x83, 0xec, 0x38]);
        assert_eq!(free_stub(1, 2, 3)[..4], [0x48, 0x83, 0xec, 0x48]);
        // Both frames keep the calls 16-byte aligned (entry: rsp = 8 mod 16).
        assert_eq!((8 + ALLOC_FRAME as usize) % 16, 0);
        assert_eq!((8 + FREE_FRAME as usize) % 16, 0);
        // The epilogs: add rsp then ret, add rsp then jmp [rip+0].
        let a = alloc_stub(1, 2, 3);
        assert_eq!(a[a.len() - 5..], [0x48, 0x83, 0xc4, 0x38, 0xc3]);
        let f = free_stub(0x1122_3344_5566_7788, 2, 3);
        assert_eq!(f[f.len() - 18..f.len() - 8], [0x48, 0x83, 0xc4, 0x48, 0xff, 0x25, 0, 0, 0, 0]);
        assert_eq!(f[f.len() - 8..], 0x1122_3344_5566_7788u64.to_le_bytes());
    }

    #[test]
    fn the_layout_aligns_stubs_and_describes_each_one() {
        let l = layout(&TABLES_1_0_2_1, &[0, 3], 0x1_4000_0000, 0x1111, 0x2222);
        // Table 0 frees (two stubs), table 3 does not (one).
        assert_eq!(l.stubs.len(), 2);
        let (_, a0, f0) = l.stubs[0];
        assert_eq!((a0, l.stubs[1].2), (0, None));
        let f0 = f0.unwrap();
        assert_eq!(f0 % 16, 0);
        assert_eq!(l.functions.len(), 3);
        for [start, end, info] in &l.functions {
            assert!(start < end && end <= info && info % 4 == 0);
            let i = *info as usize;
            assert_eq!(l.bytes[i], 1, "unwind version 1");
        }
        assert!(l.functions.windows(2).all(|w| w[0][1] <= w[1][0]), "in address order, not overlapping");
        // The free stub's unwind information is the free one.
        assert_eq!(l.bytes[l.functions[1][2] as usize + 5], 0x82);
        // The allocate stub calls the title's function at its image offset.
        let target = (0x1_4000_0000u64 + TABLES_1_0_2_1[0].allocate as u64).to_le_bytes();
        assert!(l.bytes[a0 as usize..f0 as usize].windows(8).any(|w| w == target));
    }

    #[test]
    fn the_tally_follows_blocks_and_their_owners() {
        let mut t = Tally::default();
        t.add(Note::Alloc { this: 1, id: 0, size: 100, pointer: 0x1000 });
        t.add(Note::Alloc { this: 1, id: 0, size: 50, pointer: 0x2000 });
        t.add(Note::Alloc { this: 2, id: 6, size: 7, pointer: 0 });
        t.add(Note::Free { this: 1, id: 0, pointer: 0x1000 });
        t.add(Note::Free { this: 1, id: 0, pointer: 0x9999 });
        t.add(Note::Free { this: 1, id: 0, pointer: 0 });
        let a = t.by_allocator[&1];
        assert_eq!((a.allocs, a.frees, a.bytes, a.live, a.live_bytes, a.most_live_bytes), (2, 2, 150, 1, 50, 150));
        assert_eq!(t.by_allocator[&2].refused, 1);
        assert_eq!(t.unknown_frees, 1);
        t.next_period();
        assert_eq!((t.by_allocator[&1].allocs, t.by_allocator[&1].live_bytes), (0, 50));
        let lines = t.lines(&TABLES_1_0_2_1, 1.0, 0);
        assert!(lines[1].contains("(table +0x6187fe0)"), "{lines:?}");
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn the_ring_gives_every_note_once_in_order_and_counts_what_it_lost() {
        let _turn = RING_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        ring_init();
        let mut r = Reader::default();
        drain(&mut r, |_| {}); // what other tests left
        for i in 0..1000u64 {
            note_alloc(7, i as usize, 0x10_0000 + i as usize, 3);
        }
        note_free(7, 0x10_0005, 3);
        let mut got = Vec::new();
        drain(&mut r, |n| got.push(n));
        assert_eq!(got.len(), 1001);
        assert_eq!(got[999], Note::Alloc { this: 7, id: 3, size: 999, pointer: 0x10_0000 + 999 });
        assert_eq!(got[1000], Note::Free { this: 7, id: 3, pointer: 0x10_0005 });
        // Writers that go round the ring past the reader: counted, not misread.
        for i in 0..(RING as u64 + 10) {
            note_free(1, i as usize + 1, 0);
        }
        let mut n = 0;
        drain(&mut r, |_| n += 1);
        assert_eq!(n + r.lost as usize, RING + 10);
        assert!(r.lost >= 10);
    }
}

/// The stubs run for real (x86-64 hosts other than Windows, under Rosetta on
/// an Arm Mac: `cargo test --target x86_64-apple-darwin -p victory-game`),
/// with stand-ins for the title's functions written in assembly that check
/// the stack's alignment the way the Windows convention promises it.
#[cfg(all(test, target_arch = "x86_64", unix))]
mod run {
    use super::*;
    use std::sync::Mutex;

    /// Code placed in executable memory, freed when dropped.
    struct Code(*mut u8, usize);
    impl Code {
        fn new(bytes: &[u8]) -> Code {
            let len = bytes.len().div_ceil(4096) * 4096;
            // SAFETY: a fresh anonymous mapping, written then made executable.
            unsafe {
                let at = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
                assert_ne!(at, libc::MAP_FAILED);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast(), bytes.len());
                assert_eq!(libc::mprotect(at, len, libc::PROT_READ | libc::PROT_EXEC), 0);
                Code(at.cast(), len)
            }
        }
    }
    impl Drop for Code {
        fn drop(&mut self) {
            // SAFETY: our own mapping.
            unsafe { libc::munmap(self.0.cast(), self.1) };
        }
    }

    /// The title's allocate, as a stand-in: rcx + 2 rdx + r8, or 0 if the
    /// stack was not 8 past a multiple of 16 at entry.
    #[unsafe(naked)]
    extern "win64" fn title_alloc(_this: usize, _size: usize, _align: usize) -> usize {
        core::arch::naked_asm!(
            "mov rax, rsp", "and rax, 15", "cmp rax, 8", "jne 2f",
            "lea rax, [rcx + 2*rdx]", "add rax, r8", "ret",
            "2:", "xor eax, eax", "ret",
        )
    }

    static FREED: Mutex<Vec<[usize; 5]>> = Mutex::new(Vec::new());

    /// The title's free, as a stand-in: keeps its four register arguments
    /// and whether the stack was aligned.
    extern "win64" fn title_free(this: usize, pointer: usize, c: usize, d: usize) {
        FREED.lock().unwrap_or_else(|e| e.into_inner()).push([this, pointer, c, d, 0]);
    }

    /// Whether rsp was 8 past a multiple of 16 when this was called.
    #[unsafe(naked)]
    extern "win64" fn aligned_at_entry() -> usize {
        core::arch::naked_asm!("mov rax, rsp", "and rax, 15", "cmp rax, 8", "sete al", "movzx eax, al", "ret")
    }

    static NOTED: Mutex<Vec<[usize; 4]>> = Mutex::new(Vec::new());
    extern "win64" fn record_alloc(this: usize, size: usize, pointer: usize, id: u32) {
        NOTED.lock().unwrap_or_else(|e| e.into_inner()).push([this, size, pointer, id as usize]);
    }
    extern "win64" fn record_free(this: usize, pointer: usize, id: u32) {
        NOTED.lock().unwrap_or_else(|e| e.into_inner()).push([this, pointer, 0, id as usize]);
    }

    #[test]
    fn the_allocate_stub_calls_the_title_aligned_and_returns_what_it_gave() {
        let _turn = RING_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let code = Code::new(&alloc_stub(title_alloc as extern "win64" fn(usize, usize, usize) -> usize as usize as u64, record_alloc as extern "win64" fn(usize, usize, usize, u32) as usize as u64, 9));
        // SAFETY: the stub keeps the allocate's signature.
        let stub: extern "win64" fn(usize, usize, usize) -> usize = unsafe { std::mem::transmute(code.0) };
        NOTED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        assert_eq!(stub(1000, 20, 16), 1056, "the title's result, its call aligned");
        assert_eq!(stub(5, 0, 1), 6);
        let noted = NOTED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(noted, vec![[1000, 20, 1056, 9], [5, 0, 6, 9]]);
    }

    #[test]
    fn the_free_stub_hands_every_register_argument_on() {
        let _turn = RING_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let code = Code::new(&free_stub(title_free as extern "win64" fn(usize, usize, usize, usize) as usize as u64, record_free as extern "win64" fn(usize, usize, u32) as usize as u64, 4));
        // SAFETY: the stub keeps the free's signature (four register words).
        let stub: extern "win64" fn(usize, usize, usize, usize) = unsafe { std::mem::transmute(code.0) };
        NOTED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        FREED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        stub(11, 22, 33, 44);
        let freed = FREED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let noted = NOTED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(freed, vec![[11, 22, 33, 44, 0]]);
        assert_eq!(noted, vec![[11, 22, 0, 4]]);
    }

    #[test]
    fn the_stubs_call_with_the_stack_aligned() {
        let _turn = RING_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        // The record callee is the alignment check: its result is not kept,
        // so have the allocate stub's title function be it.
        let code = Code::new(&alloc_stub(aligned_at_entry as extern "win64" fn() -> usize as usize as u64, record_alloc as extern "win64" fn(usize, usize, usize, u32) as usize as u64, 0));
        // SAFETY: as above; the check takes no arguments.
        let stub: extern "win64" fn(usize, usize, usize) -> usize = unsafe { std::mem::transmute(code.0) };
        assert_eq!(stub(0, 0, 0), 1);
        let code = Code::new(&free_stub(aligned_at_entry as extern "win64" fn() -> usize as usize as u64, record_free as extern "win64" fn(usize, usize, u32) as usize as u64, 0));
        // SAFETY: the free stub jumps to the check with the caller's stack.
        let stub: extern "win64" fn(usize, usize) -> usize = unsafe { std::mem::transmute(code.0) };
        assert_eq!(stub(0, 0), 1, "the jump leaves the caller's alignment as it was");
    }

    #[test]
    fn the_real_notes_go_through_the_stubs_into_the_ring() {
        let _turn = RING_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        ring_init();
        let mut r = Reader::default();
        drain(&mut r, |_| {});
        let a = Code::new(&alloc_stub(title_alloc as extern "win64" fn(usize, usize, usize) -> usize as usize as u64, note_alloc as extern "win64" fn(usize, usize, usize, u32) as usize as u64, 2));
        let f = Code::new(&free_stub(title_free as extern "win64" fn(usize, usize, usize, usize) as usize as u64, note_free as extern "win64" fn(usize, usize, u32) as usize as u64, 2));
        // SAFETY: as above.
        type Alloc = extern "win64" fn(usize, usize, usize) -> usize;
        type Free = extern "win64" fn(usize, usize, usize, usize);
        let (alloc, free) = unsafe { (std::mem::transmute::<*mut u8, Alloc>(a.0), std::mem::transmute::<*mut u8, Free>(f.0)) };
        let p = alloc(0x5000, 64, 16);
        free(0x5000, p, 0, 0);
        let mut got = Vec::new();
        drain(&mut r, |n| got.push(n));
        let mine: Vec<Note> = got.into_iter().filter(|n| matches!(n, Note::Alloc { this: 0x5000, .. } | Note::Free { this: 0x5000, .. })).collect();
        assert_eq!(mine, vec![
            Note::Alloc { this: 0x5000, id: 2, size: 64, pointer: p as u64 },
            Note::Free { this: 0x5000, id: 2, pointer: p as u64 },
        ]);
    }
}
