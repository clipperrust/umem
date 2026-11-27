//! The title's memory regions by address, each with its written pages and
//! a frame's counts of how it is used (the input [`crate::place`] needs).
//!
//! Regions are held by `Arc`: a thread that found one keeps it alive while
//! it works on it, even if the title frees it and the table lets it go.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::pages::PageSet;
use crate::place::{Kind, Placement, Use};

/// One region of the title's memory.
pub struct Region {
    base: u64,
    bytes: u64,
    kind: Kind,
    /// Pages the CPU wrote since they were last taken.
    pub written: PageSet,
    placement: AtomicU8,
    cpu_written: AtomicU64,
    gpu_read: AtomicU64,
    gpu_writes: AtomicBool,
    cpu_reads: AtomicBool,
}

impl Region {
    pub fn new(base: u64, bytes: u64, kind: Kind, page_shift: u32) -> Self {
        Self {
            base,
            bytes,
            kind,
            written: PageSet::new(bytes, page_shift),
            placement: AtomicU8::new(code(Placement::Copy)),
            cpu_written: AtomicU64::new(0),
            gpu_read: AtomicU64::new(0),
            gpu_writes: AtomicBool::new(false),
            cpu_reads: AtomicBool::new(false),
        }
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn end(&self) -> u64 {
        self.base + self.bytes
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn contains(&self, address: u64) -> bool {
        (self.base..self.end()).contains(&address)
    }

    /// The CPU wrote `len` bytes at `address` (clipped to the region).
    pub fn cpu_wrote(&self, address: u64, len: u64) {
        let Some(offset) = address.checked_sub(self.base) else {
            return;
        };
        let len = len.min(self.bytes.saturating_sub(offset));
        self.written.mark(offset, len);
        self.cpu_written.fetch_add(len, Ordering::Relaxed);
    }

    /// The CPU read it back.
    pub fn cpu_read(&self) {
        self.cpu_reads.store(true, Ordering::Relaxed);
    }

    /// The GPU read `bytes` of it.
    pub fn gpu_read(&self, bytes: u64) {
        self.gpu_read.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Shaders write it.
    pub fn gpu_wrote(&self) {
        self.gpu_writes.store(true, Ordering::Relaxed);
    }

    /// The frame's use, and the counts start again (what the CPU and GPU
    /// do of it from then on is the next frame's).
    pub fn take_use(&self) -> Use {
        Use {
            kind: self.kind,
            bytes: self.bytes,
            cpu_written: self.cpu_written.swap(0, Ordering::Relaxed),
            gpu_read: self.gpu_read.swap(0, Ordering::Relaxed),
            gpu_writes: self.gpu_writes.load(Ordering::Relaxed),
            cpu_reads: self.cpu_reads.load(Ordering::Relaxed),
        }
    }

    pub fn placement(&self) -> Placement {
        decode(self.placement.load(Ordering::Acquire))
    }

    pub fn set_placement(&self, p: Placement) {
        self.placement.store(code(p), Ordering::Release);
    }
}

impl std::fmt::Debug for Region {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Region({:#x}+{:#x} {:?}, {:?})",
            self.base,
            self.bytes,
            self.kind,
            self.placement()
        )
    }
}

fn code(p: Placement) -> u8 {
    match p {
        Placement::InPlace => 0,
        Placement::Bar => 1,
        Placement::Copy => 2,
        Placement::Converted => 3,
    }
}

fn decode(c: u8) -> Placement {
    match c {
        0 => Placement::InPlace,
        1 => Placement::Bar,
        3 => Placement::Converted,
        _ => Placement::Copy,
    }
}

/// A region that would overlap one already in the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overlap {
    pub with: u64,
}

/// The regions, none overlapping, by base address.
#[derive(Default)]
pub struct RegionTable {
    by_base: RwLock<BTreeMap<u64, Arc<Region>>>,
}

impl RegionTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `region`, unless it overlaps one there.
    pub fn insert(&self, region: Region) -> Result<Arc<Region>, Overlap> {
        if region.bytes == 0 {
            return Err(Overlap { with: region.base });
        }
        let mut map = self.by_base.write().unwrap_or_else(|e| e.into_inner());
        // the one below it, and the first at or after its base
        let below = map
            .range(..region.base)
            .next_back()
            .filter(|(_, r)| r.end() > region.base);
        let above = map
            .range(region.base..)
            .next()
            .filter(|(b, _)| **b < region.end());
        if let Some((&with, _)) = below.or(above) {
            return Err(Overlap { with });
        }
        let region = Arc::new(region);
        map.insert(region.base, Arc::clone(&region));
        Ok(region)
    }

    /// Takes the region at `base` out; whoever still holds it keeps it.
    pub fn remove(&self, base: u64) -> Option<Arc<Region>> {
        self.by_base
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&base)
    }

    /// The region holding `address`.
    pub fn find(&self, address: u64) -> Option<Arc<Region>> {
        let map = self.by_base.read().unwrap_or_else(|e| e.into_inner());
        map.range(..=address)
            .next_back()
            .map(|(_, r)| r)
            .filter(|r| r.contains(address))
            .cloned()
    }

    /// Every region, in address order.
    pub fn all(&self) -> Vec<Arc<Region>> {
        self.by_base
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.by_base.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A frame's end: every region's use taken, placed on `adapter`, and the
    /// placement noted on each region. Returns what the placement costs.
    pub fn replan(&self, adapter: &crate::place::Adapter) -> crate::place::Cost {
        let regions = self.all();
        let uses: Vec<Use> = regions.iter().map(|r| r.take_use()).collect();
        let placements = crate::place::place(adapter, &uses);
        for (r, &p) in regions.iter().zip(&placements) {
            r.set_placement(p);
        }
        crate::place::cost(adapter, &uses, &placements)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Adapter;

    #[test]
    fn regions_are_found_by_any_address_and_never_overlap() {
        let table = RegionTable::new();
        table
            .insert(Region::new(0x1000, 0x1000, Kind::Buffer, 12))
            .unwrap();
        table
            .insert(Region::new(0x3000, 0x2000, Kind::Buffer, 12))
            .unwrap();
        assert_eq!(
            table
                .insert(Region::new(0x1800, 0x100, Kind::Buffer, 12))
                .err(),
            Some(Overlap { with: 0x1000 })
        );
        assert_eq!(
            table
                .insert(Region::new(0x2800, 0x1000, Kind::Buffer, 12))
                .err(),
            Some(Overlap { with: 0x3000 })
        );
        assert!(
            table
                .insert(Region::new(0x2000, 0x1000, Kind::Buffer, 12))
                .is_ok(),
            "touching is not overlapping"
        );
        assert_eq!(table.find(0x4fff).map(|r| r.base()), Some(0x3000));
        assert!(table.find(0x5000).is_none());
        assert!(table.find(0x0fff).is_none());
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn a_removed_region_lives_on_for_whoever_holds_it() {
        let table = RegionTable::new();
        table
            .insert(Region::new(0x10000, 0x10000, Kind::Buffer, 16))
            .unwrap();
        let held = table.find(0x10010).unwrap();
        let removed = table.remove(0x10000).unwrap();
        assert!(Arc::ptr_eq(&held, &removed));
        drop(removed);
        held.cpu_wrote(0x10010, 4);
        assert_eq!(held.written.marked(), 1);
        assert!(table.find(0x10010).is_none());
    }

    #[test]
    fn writes_are_clipped_to_the_region_and_counted_for_the_frame() {
        let r = Region::new(0x1000, 0x2000, Kind::Buffer, 12);
        r.cpu_wrote(0x2f00, 0x1000); // runs past the end
        r.cpu_wrote(0x0800, 0x100); // before the region: ignored
        r.gpu_read(0x4000);
        let u = r.take_use();
        assert_eq!((u.cpu_written, u.gpu_read), (0x100, 0x4000));
        assert_eq!(r.take_use().cpu_written, 0, "counts are per frame");
        assert_eq!(r.written.take(), vec![0x1000..0x2000]);
    }

    #[test]
    fn replanning_places_every_region_from_its_frame() {
        let table = RegionTable::new();
        let constants = table
            .insert(Region::new(0, 1 << 20, Kind::Buffer, 16))
            .unwrap();
        let hot = table
            .insert(Region::new(1 << 20, 1 << 20, Kind::Buffer, 16))
            .unwrap();
        let texture = table
            .insert(Region::new(2 << 20, 1 << 20, Kind::TiledTexture, 16))
            .unwrap();
        constants.cpu_wrote(0, 1 << 20);
        constants.gpu_read(1 << 20);
        hot.cpu_wrote(1 << 20, 4096);
        hot.gpu_read(64 << 20);
        let a = Adapter {
            bar_bytes: 4 << 20,
            ..Adapter::discrete()
        };
        let cost = table.replan(&a);
        assert_eq!(constants.placement(), Placement::InPlace);
        assert_eq!(hot.placement(), Placement::Bar);
        assert_eq!(texture.placement(), Placement::Converted);
        assert_eq!(cost.ram_extra, 1 << 20, "only the texture's staging");
    }
}
