//! The title's memory allocators, looked at from the outside
//! (`VICTORY_ALLOCATORS=1`; nothing is changed): a census of the objects in
//! its allocator table, the function table each points at and the first
//! fields of each, logged 30 and 150 seconds after the start. What it is for:
//! finding the allocators' allocate and free, with their arguments, in the
//! code those function tables name, so that a later hook can tell the layer
//! of every block the title allocates and frees.
//!
//! What the title has (game_scarlett_master.exe 1.0.2.1, image offsets):
//! +0x4fc99c0 returns allocator `type` of `master`:
//! `table[master * 9 + 1 + type]` of 8-byte entries, the table at
//! +0xaad45b0 (taken from the function's own `lea`, after its bytes were
//! checked). +0xbc0e0 (211 callers) asks allocators 1 and 3 of master 0
//! whether a block is theirs and valid, through their function tables
//! (+0xc0 owns, +0x108 block start, +0xc8 valid header), and hands
//! pointers that are no heap's to +0x4d9c130. The allocate and free entries
//! are 0 and 2 (`alloc_hook`).
//!
//! Everything is read through [`Memory`], which on Windows is
//! `ReadProcessMemory` on our own process: memory that is not readable
//! fails the read instead of faulting, so a wrong guess costs a line in the
//! log, never the run. Another build's bytes differ and nothing is read.

/// Where a build keeps its allocator table.
pub struct Build {
    pub label: &'static str,
    /// The image offset of the allocator lookup, and its bytes.
    pub lookup: usize,
    pub bytes: &'static [u8],
    /// Where in those bytes the `lea`'s 32-bit displacement is, and where
    /// the instruction after it begins (what the displacement counts from).
    pub disp_at: usize,
    pub next_at: usize,
    /// Masters, allocators a master, bytes a master, offset of allocator 0.
    pub masters: usize,
    pub types: usize,
    pub stride: usize,
    pub first: usize,
}

/// game_scarlett_master.exe 1.0.2.1.
pub const GAME_1_0_2_1: Build = Build {
    label: "1.0.2.1",
    lookup: 0x4fc_99c0,
    // movzx eax, cl; lea rcx, [rip+disp]; lea rax, [rax+rax*8];
    // lea rax, [rcx+rax*8]; movzx ecx, dl; mov rax, [rax+rcx*8+8]; ret
    bytes: &[
        0x0f, 0xb6, 0xc1, 0x48, 0x8d, 0x0d, 0xe6, 0xab, 0xb0, 0x05, 0x48, 0x8d, 0x04, 0xc0, 0x48, 0x8d, 0x04, 0xc1,
        0x0f, 0xb6, 0xca, 0x48, 0x8b, 0x44, 0xc8, 0x08, 0xc3,
    ],
    disp_at: 6,
    next_at: 10,
    // Stores reach the second master's entries; four are looked at.
    masters: 4,
    types: 8,
    stride: 0x48,
    first: 8,
};

/// Function table entries read at most, and object fields shown.
const ENTRIES: usize = 64;
const FIELDS: usize = 16;

/// Reads of memory that fail instead of faulting.
pub trait Memory {
    /// Fills `out` from `at`; false if any of it is not readable.
    fn read(&self, at: usize, out: &mut [u8]) -> bool;
}

fn u64_at(memory: &dyn Memory, at: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    memory.read(at, &mut b).then(|| u64::from_le_bytes(b))
}

/// The allocator table's address, if the lookup's bytes are the build's.
pub fn table(memory: &dyn Memory, base: usize, size: usize, build: &Build) -> Result<usize, &'static str> {
    if build.lookup.checked_add(build.bytes.len()).is_none_or(|end| end > size) {
        return Err("the lookup lies outside the image");
    }
    let mut there = vec![0u8; build.bytes.len()];
    if !memory.read(base + build.lookup, &mut there) {
        return Err("the lookup is not readable");
    }
    if there != build.bytes {
        return Err("the lookup's bytes differ (another build of the title)");
    }
    let disp = i32::from_le_bytes(there[build.disp_at..build.disp_at + 4].try_into().expect("4 bytes"));
    let at = (base + build.lookup + build.next_at).checked_add_signed(disp as isize).ok_or("bad displacement")?;
    if at < base || at - base >= size {
        return Err("the table lies outside the image");
    }
    Ok(at)
}

/// One allocator object of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// The (master, type) entries that hold it.
    pub slots: Vec<(usize, usize)>,
    pub object: usize,
    /// Its function table's image offset (`None`: not in the image, or the
    /// object was not readable).
    pub table: Option<usize>,
    /// The function table's entries as image offsets, up to the first that
    /// is not in the image.
    pub entries: Vec<usize>,
    /// The object's first 8-byte fields that could be read.
    pub fields: Vec<u64>,
}

/// The objects in the build's allocator table.
pub fn census(memory: &dyn Memory, base: usize, size: usize, build: &Build) -> Result<Vec<Seen>, &'static str> {
    let at = table(memory, base, size, build)?;
    let inside = |a: u64| (a as usize).checked_sub(base).filter(|&o| o < size);
    let mut out: Vec<Seen> = Vec::new();
    for master in 0..build.masters {
        for kind in 0..build.types {
            let entry = at + master * build.stride + build.first + kind * 8;
            let Some(object) = u64_at(memory, entry).filter(|&o| o != 0) else { continue };
            let object = object as usize;
            if let Some(seen) = out.iter_mut().find(|s| s.object == object) {
                seen.slots.push((master, kind));
                continue;
            }
            let fields: Vec<u64> = (0..FIELDS).map_while(|i| u64_at(memory, object + 8 * i)).collect();
            let table = fields.first().and_then(|&t| inside(t));
            let entries = table
                .map(|t| (0..ENTRIES).map_while(|i| u64_at(memory, base + t + 8 * i).and_then(inside)).collect())
                .unwrap_or_default();
            out.push(Seen { slots: vec![(master, kind)], object, table, entries, fields });
        }
    }
    Ok(out)
}

/// The census as lines for the log.
pub fn lines(build: &Build, seen: &[Seen]) -> Vec<String> {
    let mut out = vec![format!("allocator census ({}): {} objects in the table", build.label, seen.len())];
    for s in seen {
        let slots: Vec<String> = s.slots.iter().map(|(m, t)| format!("{m}.{t}")).collect();
        out.push(format!(
            "allocator {} at {:#x}: function table {}, {} entries",
            slots.join(" "),
            s.object,
            s.table.map_or("not in the image".into(), |t| format!("+{t:#x}")),
            s.entries.len()
        ));
        for (row, chunk) in s.entries.chunks(8).enumerate() {
            let e: Vec<String> = chunk.iter().map(|o| format!("+{o:#x}")).collect();
            out.push(format!("  slots {:#05x}: {}", row * 64, e.join(" ")));
        }
        let f: Vec<String> = s.fields.iter().skip(1).map(|v| format!("{v:#x}")).collect();
        out.push(format!("  fields from +8: {}", f.join(" ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Readable memory: 8-byte aligned words at their addresses.
    #[derive(Default)]
    struct Fake(BTreeMap<usize, u8>);

    impl Fake {
        fn put(&mut self, at: usize, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.0.insert(at + i, *b);
            }
        }
        fn word(&mut self, at: usize, v: u64) {
            self.put(at, &v.to_le_bytes());
        }
    }

    impl Memory for Fake {
        fn read(&self, at: usize, out: &mut [u8]) -> bool {
            for (i, o) in out.iter_mut().enumerate() {
                match self.0.get(&(at + i)) {
                    Some(b) => *o = *b,
                    None => return false,
                }
            }
            true
        }
    }

    const BASE: usize = 0x1_4000_0000;
    const SIZE: usize = 0xb06_d000;

    fn title() -> Fake {
        let mut m = Fake::default();
        m.put(BASE + GAME_1_0_2_1.lookup, GAME_1_0_2_1.bytes);
        m
    }

    #[test]
    fn the_table_comes_from_the_checked_lookup() {
        let m = title();
        assert_eq!(table(&m, BASE, SIZE, &GAME_1_0_2_1), Ok(BASE + 0xaad_45b0));
        let mut other = title();
        other.put(BASE + GAME_1_0_2_1.lookup + 20, &[0x90]);
        assert!(table(&other, BASE, SIZE, &GAME_1_0_2_1).is_err(), "another build is left alone");
        assert!(table(&Fake::default(), BASE, SIZE, &GAME_1_0_2_1).is_err(), "unreadable: nothing");
        assert!(table(&m, BASE, 0x100, &GAME_1_0_2_1).is_err(), "outside the image");
    }

    #[test]
    fn objects_their_function_tables_and_fields_are_read_and_shared_ones_once() {
        let mut m = title();
        let at = BASE + 0xaad_45b0;
        for master in 0..4 {
            for kind in 0..8 {
                m.word(at + master * 0x48 + 8 + kind * 8, 0);
            }
        }
        let (a, b) = (0x7000_0000usize, 0x7100_0000usize);
        m.word(at + 8 + 8, a as u64); // 0.1
        m.word(at + 8 + 3 * 8, b as u64); // 0.3
        m.word(at + 0x48 + 8 + 3 * 8, b as u64); // 1.3, the same object
        m.word(at + 8 + 5 * 8, 0xdead_0000); // 0.5, unreadable
        // a's function table in the image, three entries, then data
        let vt = BASE + 0x5f4_2000;
        m.word(a, vt as u64);
        m.word(a + 8, 0x1234);
        for (i, f) in [0x10_0000usize, 0x10_0040, 0x10_0080].iter().enumerate() {
            m.word(vt + 8 * i, (BASE + f) as u64);
        }
        m.word(vt + 24, 0x55);
        // b points outside the image
        m.word(b, 0x9999);
        let seen = census(&m, BASE, SIZE, &GAME_1_0_2_1).unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].slots, vec![(0, 1)]);
        assert_eq!(seen[0].table, Some(0x5f4_2000));
        assert_eq!(seen[0].entries, vec![0x10_0000, 0x10_0040, 0x10_0080]);
        assert_eq!(seen[0].fields, vec![vt as u64, 0x1234]);
        assert_eq!(seen[1].slots, vec![(0, 3), (1, 3)]);
        assert_eq!((seen[1].table, seen[1].entries.len()), (None, 0));
        assert_eq!((seen[2].table, seen[2].fields.len()), (None, 0), "an unreadable object costs nothing");
        let text = lines(&GAME_1_0_2_1, &seen).join("\n");
        assert!(text.contains("allocator 0.1 at 0x70000000: function table +0x5f42000, 3 entries"));
        assert!(text.contains("slots 0x000: +0x100000 +0x100040 +0x100080"));
        assert!(text.contains("allocator 0.3 1.3"));
    }
}
