//! Streaming arena allocation, adapted from VODKA's larp-gpu pager (GPL-3.0-or-later).

use std::collections::{BTreeMap, BTreeSet};

pub(super) const PAGE: usize = 64 << 10;
const SLOT: usize = 4 << 10;
const BIG: usize = 61_442;
const MAX_ORDER: usize = 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Error {
    Shape,
    Budget,
    Exhausted,
    Commit,
    Release,
}

pub(super) trait Pages {
    fn commit(&self, address: usize, len: usize) -> bool;
    fn decommit(&self, address: usize, len: usize) -> bool;
    fn allocated(&self, _address: usize, _len: usize) {}
    fn in_flight(&self, address: usize, len: usize) -> bool;
    fn released(&self, address: usize, len: usize);
}

struct Buddy([BTreeSet<u32>; MAX_ORDER + 1]);

impl Buddy {
    fn new(pages: u32) -> Self {
        let mut free = Self(std::array::from_fn(|_| BTreeSet::new()));
        let mut page = 0;
        while page < pages {
            let order = (31 - (pages - page).leading_zeros())
                .min(page.trailing_zeros())
                .min(MAX_ORDER as u32) as usize;
            free.0[order].insert(page);
            page += 1 << order;
        }
        free
    }

    fn take(&mut self, order: usize) -> Option<u32> {
        let (mut found, page) = self
            .0
            .get(order..)?
            .iter()
            .enumerate()
            .filter_map(|(i, set)| Some((order + i, *set.first()?)))
            .min_by_key(|&(_, page)| page)?;
        self.0[found].remove(&page);
        while found > order {
            found -= 1;
            self.0[found].insert(page + (1 << found));
        }
        Some(page)
    }

    fn give(&mut self, mut page: u32, mut order: usize) {
        while order < MAX_ORDER && self.0[order].remove(&(page ^ (1 << order))) {
            page &= !(1 << order);
            order += 1;
        }
        self.0[order].insert(page);
    }
}

fn first_fit(used: u16, slots: u32) -> Option<u32> {
    let mask = ((1u32 << slots) - 1) as u16;
    (0..=16 - slots).find(|&offset| used & (mask << offset) == 0)
}

fn longest_free(used: u16) -> usize {
    let (mut best, mut run) = (0, 0);
    for bit in 0..16 {
        run = if used & (1 << bit) == 0 { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

fn slots_for(bytes: usize) -> u32 {
    bytes.div_ceil(SLOT).clamp(1, 16) as u32
}

fn mask(slots: u32, offset: u32) -> u16 {
    (((1u32 << slots) - 1) as u16) << offset
}

#[derive(Clone, Copy)]
struct Handout {
    kind: Kind,
    shape: Shape,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Block { order: usize, committed: usize },
    Slots(u32),
}

struct SmallPage {
    kind: Kind,
    used: u16,
}

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Stats {
    pub(super) committed: usize,
    pub(super) peak: usize,
    pub(super) failed: u64,
    pub(super) refused_releases: u64,
    pub(super) live_bytes: usize,
}

pub(super) struct Arena {
    base: usize,
    size: usize,
    buddy: Buddy,
    live: BTreeMap<usize, Handout>,
    small: BTreeMap<u32, SmallPage>,
    runs: [[BTreeSet<u32>; 17]; 2],
    resting: Vec<(usize, Handout)>,
    stats: Stats,
}

impl Arena {
    pub(super) fn new(base: usize, size: usize) -> Result<Self, Error> {
        if base == 0
            || !base.is_multiple_of(PAGE)
            || size < PAGE
            || !size.is_multiple_of(PAGE)
            || base.checked_add(size).is_none()
            || size / PAGE > u32::MAX as usize
        {
            return Err(Error::Shape);
        }
        Ok(Self {
            base,
            size,
            buddy: Buddy::new((size / PAGE) as u32),
            live: BTreeMap::new(),
            small: BTreeMap::new(),
            runs: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            resting: Vec::new(),
            stats: Stats::default(),
        })
    }

    pub(super) fn stats(&self) -> Stats {
        self.stats
    }

    fn address(&self, page: u32) -> usize {
        self.base + page as usize * PAGE
    }

    fn page_of(&self, address: usize) -> u32 {
        ((address - self.base) / PAGE) as u32
    }

    fn footprint(shape: Shape) -> usize {
        match shape {
            Shape::Block { committed, .. } => committed,
            Shape::Slots(slots) => slots as usize * SLOT,
        }
    }

    fn set_small(&mut self, page: u32, replacement: Option<SmallPage>) {
        if let Some(old) = self.small.remove(&page) {
            self.runs[usize::from(old.kind == Kind::Gpu)][longest_free(old.used)].remove(&page);
        }
        if let Some(small) = replacement {
            self.runs[usize::from(small.kind == Kind::Gpu)][longest_free(small.used)].insert(page);
            self.small.insert(page, small);
        }
    }

    fn return_range(&mut self, io: &impl Pages, address: usize, handout: Handout) -> bool {
        let page = self.page_of(address);
        match handout.shape {
            Shape::Block { order, committed } => {
                if !io.decommit(address, committed) {
                    return false;
                }
                self.stats.committed -= committed;
                self.buddy.give(page, order);
            }
            Shape::Slots(slots) => {
                let offset = ((address - self.address(page)) / SLOT) as u32;
                let used = self.small[&page].used & !mask(slots, offset);
                if used == 0 {
                    if !io.decommit(self.address(page), PAGE) {
                        return false;
                    }
                    self.stats.committed -= PAGE;
                    self.set_small(page, None);
                    self.buddy.give(page, 0);
                } else {
                    self.set_small(
                        page,
                        Some(SmallPage {
                            kind: handout.kind,
                            used,
                        }),
                    );
                }
            }
        }
        true
    }

    fn settle(&mut self, io: &impl Pages) {
        let mut i = 0;
        while let Some(&(address, handout)) = self.resting.get(i) {
            let len = Self::footprint(handout.shape);
            if io.in_flight(address, len) || !self.return_range(io, address, handout) {
                i += 1;
            } else {
                self.resting.swap_remove(i);
            }
        }
    }

    /// Reserve the whole map's block cost before any small page can charge
    /// the pool. Existing small slots stay usable at the limit (VODKA).
    pub(super) fn reserve_map_blocks(
        &mut self,
        io: &impl Pages,
        mut sizes: impl Iterator<Item = usize>,
        budget: usize,
    ) -> Result<usize, Error> {
        self.settle(io);
        let result = sizes.try_fold(0usize, |total, size| {
            total.checked_add(shape_for(size)?.block_cost()).ok_or(Error::Budget)
        }).and_then(|reserved| {
            if reserved > budget.saturating_sub(self.stats.committed) {
                Err(Error::Budget)
            } else {
                Ok(reserved)
            }
        });
        if result.is_err() {
            self.stats.failed += 1;
        }
        result
    }

    pub(super) fn allocate_map_chunk(
        &mut self,
        io: &impl Pages,
        bytes: usize,
        kind: Kind,
        budget: usize,
        reserved: &mut usize,
    ) -> Result<usize, Error> {
        let result = shape_for(bytes).and_then(|shape| {
            let remaining = reserved.checked_sub(shape.block_cost()).ok_or(Error::Shape)?;
            let allowance = budget.checked_sub(remaining).ok_or(Error::Budget)?;
            let address = self.handout(io, shape, kind, allowance)?;
            *reserved = remaining;
            Ok(address)
        });
        if result.is_err() {
            self.stats.failed += 1;
        }
        result
    }

    #[cfg(test)]
    fn allocate(&mut self, io: &impl Pages, bytes: usize, kind: Kind, budget: usize) -> Result<usize, Error> {
        let mut reserved = self.reserve_map_blocks(io, std::iter::once(bytes), budget)?;
        self.allocate_map_chunk(io, bytes, kind, budget, &mut reserved)
    }

    fn handout(
        &mut self,
        io: &impl Pages,
        shape: Shape,
        kind: Kind,
        budget: usize,
    ) -> Result<usize, Error> {
        if let Shape::Slots(slots) = shape {
            let class = usize::from(kind == Kind::Gpu);
            if let Some(page) = self.runs[class][slots as usize..]
                .iter()
                .filter_map(|set| set.first().copied())
                .min()
            {
                let used = self.small[&page].used;
                let offset = first_fit(used, slots).ok_or(Error::Shape)?;
                self.set_small(
                    page,
                    Some(SmallPage {
                        kind,
                        used: used | mask(slots, offset),
                    }),
                );
                let address = self.address(page) + offset as usize * SLOT;
                self.live.insert(address, Handout { kind, shape });
                self.stats.live_bytes += slots as usize * SLOT;
                io.allocated(address, Self::footprint(shape));
                return Ok(address);
            }
        }
        let (order, committed) = match shape {
            Shape::Block { order, committed } => (order, committed),
            Shape::Slots(_) => (0, PAGE),
        };
        if self
            .stats
            .committed
            .checked_add(committed)
            .is_none_or(|used| used > budget)
        {
            return Err(Error::Budget);
        }
        let page = self.buddy.take(order).ok_or(Error::Exhausted)?;
        let address = self.address(page);
        if !io.commit(address, committed) {
            self.buddy.give(page, order);
            return Err(Error::Commit);
        }
        if let Shape::Slots(slots) = shape {
            self.set_small(
                page,
                Some(SmallPage {
                    kind,
                    used: mask(slots, 0),
                }),
            );
        }
        self.stats.committed += committed;
        self.stats.peak = self.stats.peak.max(self.stats.committed);
        self.stats.live_bytes += Self::footprint(shape);
        self.live.insert(address, Handout { kind, shape });
        io.allocated(address, Self::footprint(shape));
        Ok(address)
    }

    pub(super) fn can_release(&self, address: usize, bytes: usize, kind: Kind, keep: u32) -> bool {
        if address
            .checked_sub(self.base)
            .is_none_or(|offset| offset >= self.size)
        {
            return false;
        }
        self.live.get(&address).is_some_and(|handout| {
            let same_shape = shape_for(bytes) == Ok(handout.shape);
            let slots = match handout.shape {
                Shape::Block { order: 0, .. } => 16,
                Shape::Block { .. } => 0,
                Shape::Slots(slots) => slots,
            };
            same_shape && handout.kind == kind && keep <= slots
        })
    }

    pub(super) fn reject_release(&mut self) {
        self.stats.refused_releases += 1;
    }

    pub(super) fn release(
        &mut self,
        io: &impl Pages,
        address: usize,
        bytes: usize,
        kind: Kind,
        keep: u32,
    ) -> Result<(), Error> {
        if !self.can_release(address, bytes, kind, keep) {
            self.reject_release();
            return Err(Error::Release);
        }
        let mut handout = self.live.remove(&address).ok_or(Error::Release)?;
        if keep == 16 && matches!(handout.shape, Shape::Block { order: 0, .. }) {
            self.live.insert(address, handout);
            return Ok(());
        }
        let (released_at, released_len) = if keep == 0 {
            (address, Self::footprint(handout.shape))
        } else {
            let page = self.page_of(address);
            let slots = match handout.shape {
                Shape::Block { .. } => {
                    self.set_small(
                        page,
                        Some(SmallPage {
                            kind,
                            used: u16::MAX,
                        }),
                    );
                    16
                }
                Shape::Slots(slots) => slots,
            };
            self.live.insert(
                address,
                Handout {
                    kind,
                    shape: Shape::Slots(keep),
                },
            );
            if slots == keep {
                return Ok(());
            }
            handout.shape = Shape::Slots(slots - keep);
            (
                address + keep as usize * SLOT,
                (slots - keep) as usize * SLOT,
            )
        };
        self.stats.live_bytes -= released_len;
        io.released(released_at, released_len);
        if io.in_flight(released_at, released_len) || !self.return_range(io, released_at, handout) {
            self.resting.push((released_at, handout));
        }
        Ok(())
    }
}

impl Shape {
    fn block_cost(self) -> usize {
        match self {
            Self::Block { committed, .. } => committed,
            Self::Slots(_) => 0,
        }
    }
}

fn shape_for(bytes: usize) -> Result<Shape, Error> {
    if bytes < BIG {
        return Ok(Shape::Slots(slots_for(bytes)));
    }
    let committed = bytes.checked_next_multiple_of(PAGE).ok_or(Error::Shape)?;
    let order = (committed / PAGE).next_power_of_two().trailing_zeros() as usize;
    (order <= MAX_ORDER)
        .then_some(Shape::Block { order, committed })
        .ok_or(Error::Shape)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Mock {
        deny: Cell<bool>,
        busy: Cell<bool>,
    }

    impl Pages for Mock {
        fn commit(&self, _: usize, _: usize) -> bool {
            !self.deny.get()
        }
        fn decommit(&self, _: usize, _: usize) -> bool {
            true
        }
        fn in_flight(&self, _: usize, _: usize) -> bool {
            self.busy.get()
        }
        fn released(&self, _: usize, _: usize) {}
    }

    #[test]
    fn vodkas_lowest_aligned_buddy_reunites_and_slot_runs_match() {
        let mut buddy = Buddy::new(7);
        assert_eq!(buddy.take(2), Some(0));
        assert_eq!(buddy.take(1), Some(4));
        assert_eq!(buddy.take(0), Some(6));
        assert_eq!(buddy.take(0), None);
        buddy.give(0, 2);
        assert_eq!(buddy.take(0), Some(0));
        buddy.give(0, 0);
        assert_eq!(buddy.take(2), Some(0));
        assert_eq!(longest_free(0b1111_1111_1000_0011), 5);
        assert_eq!(first_fit(0b1111_1111_1000_0011, 5), Some(2));
    }

    #[test]
    fn exhausted_budget_and_failed_commit_leave_ranges_available() {
        let mut arena = Arena::new(PAGE, PAGE).unwrap();
        let io = Mock::default();
        io.deny.set(true);
        assert_eq!(
            arena.allocate(&io, PAGE, Kind::Cpu, PAGE),
            Err(Error::Commit)
        );
        assert_eq!(arena.stats().committed, 0);
        io.deny.set(false);
        assert_eq!(arena.allocate(&io, PAGE, Kind::Cpu, 0), Err(Error::Budget));
        assert_eq!(arena.allocate(&io, PAGE, Kind::Cpu, PAGE), Ok(PAGE));
        assert_eq!(
            arena.allocate(&io, PAGE, Kind::Cpu, PAGE * 2),
            Err(Error::Exhausted)
        );
        assert_eq!(arena.stats().failed, 3);
    }

    #[test]
    fn a_mixed_map_reserves_blocks_before_opening_small_pages() {
        let io = Mock::default();
        let budget = 2 * PAGE;
        let mut arena = Arena::new(PAGE, 3 * PAGE).unwrap();
        arena.allocate(&io, PAGE, Kind::Cpu, budget).unwrap();
        let mut reserved = arena.reserve_map_blocks(&io, [SLOT, PAGE].into_iter(), budget).unwrap();
        assert_eq!(arena.allocate_map_chunk(&io, SLOT, Kind::Cpu, budget, &mut reserved), Err(Error::Budget));
        assert_eq!(arena.stats().peak, PAGE);

        let mut arena = Arena::new(PAGE, 3 * PAGE).unwrap();
        arena.allocate(&io, SLOT, Kind::Cpu, budget).unwrap();
        let mut reserved = arena.reserve_map_blocks(&io, [SLOT, PAGE].into_iter(), budget).unwrap();
        assert_eq!(arena.allocate_map_chunk(&io, SLOT, Kind::Cpu, budget, &mut reserved), Ok(PAGE + SLOT));
        assert_eq!(arena.allocate_map_chunk(&io, PAGE, Kind::Gpu, budget, &mut reserved), Ok(2 * PAGE));
        assert_eq!(arena.stats().committed, budget);
        assert_eq!(reserved, 0);
    }

    #[test]
    fn double_free_interior_and_unknown_addresses_do_not_change_use() {
        let mut arena = Arena::new(PAGE, 2 * PAGE).unwrap();
        let io = Mock::default();
        let first = arena.allocate(&io, 2 * SLOT, Kind::Cpu, PAGE).unwrap();
        let second = arena.allocate(&io, SLOT, Kind::Cpu, PAGE).unwrap();
        assert_eq!(
            arena.release(&io, first + SLOT, SLOT, Kind::Cpu, 0),
            Err(Error::Release)
        );
        assert_eq!(
            arena.release(&io, 1, SLOT, Kind::Cpu, 0),
            Err(Error::Release)
        );
        assert_eq!(arena.release(&io, first, 2 * SLOT, Kind::Cpu, 0), Ok(()));
        assert_eq!(
            arena.release(&io, first, 2 * SLOT, Kind::Cpu, 0),
            Err(Error::Release)
        );
        assert_eq!(arena.stats().committed, PAGE);
        assert_eq!(arena.release(&io, second, SLOT, Kind::Cpu, 0), Ok(()));
        assert_eq!(arena.stats().committed, 0);
        assert_eq!(arena.stats().refused_releases, 3);
    }

    #[test]
    fn fragmented_runs_and_processor_classes_never_overlap() {
        let mut arena = Arena::new(PAGE, 4 * PAGE).unwrap();
        let io = Mock::default();
        let addresses: Vec<_> = (0..4)
            .map(|_| arena.allocate(&io, 4 * SLOT, Kind::Cpu, 4 * PAGE).unwrap())
            .collect();
        arena
            .release(&io, addresses[1], 4 * SLOT, Kind::Cpu, 0)
            .unwrap();
        let gpu = arena.allocate(&io, SLOT, Kind::Gpu, 4 * PAGE).unwrap();
        let large = arena.allocate(&io, 5 * SLOT, Kind::Cpu, 4 * PAGE).unwrap();
        assert_eq!(gpu, 2 * PAGE);
        assert_eq!(large, 3 * PAGE);
        assert_eq!(
            arena.allocate(&io, 4 * SLOT, Kind::Cpu, 4 * PAGE),
            Ok(addresses[1])
        );
    }

    #[test]
    fn keeps_a_trimmed_prefix_and_does_not_reuse_an_in_flight_suffix() {
        let mut arena = Arena::new(PAGE, 2 * PAGE).unwrap();
        let io = Mock::default();
        let address = arena.allocate(&io, PAGE, Kind::Cpu, PAGE).unwrap();
        io.busy.set(true);
        arena.release(&io, address, PAGE, Kind::Cpu, 2).unwrap();
        assert_eq!(arena.stats().live_bytes, 2 * SLOT);
        assert_eq!(
            arena.allocate(&io, SLOT, Kind::Cpu, PAGE),
            Err(Error::Budget)
        );
        io.busy.set(false);
        assert_eq!(
            arena.allocate(&io, SLOT, Kind::Cpu, PAGE),
            Ok(address + 2 * SLOT)
        );
        arena.release(&io, address, 2 * SLOT, Kind::Cpu, 0).unwrap();
        arena
            .release(&io, address + 2 * SLOT, SLOT, Kind::Cpu, 0)
            .unwrap();
        assert_eq!(arena.stats().committed, 0);
    }
}
