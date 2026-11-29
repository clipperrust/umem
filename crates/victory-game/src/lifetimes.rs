//! How long the title's blocks live (`VICTORY_ALLOC_LIFETIMES=1`, beside the
//! allocator hook): per allocator, the blocks freed by how long they were
//! alive, and the blocks still alive by how old they are. What it is for:
//! seeing whether freeing and placing memory by block would pay before any of
//! it is built. It only counts: nothing here says that memory may be let go
//! of (a record the ring lost can be a free, or a block handed out again).
//!
//! Times are the reader's (when it took the note from the ring), so an age is
//! off by as much as the time between two of its drains.

use std::collections::HashMap;
use std::time::Duration;

use crate::alloc_hook::{HookTable, Note};

/// Upper ends of the age classes, in seconds; the last class has none. Five
/// minutes is the longest the layer holds freed memory.
const EDGES: [u64; 4] = [1, 10, 60, 300];

/// The classes' names, one more than [`EDGES`].
const NAMES: [&str; 5] = ["<1s", "1-10s", "10-60s", "1-5min", "5min+"];

fn class(age: Duration) -> usize {
    EDGES
        .iter()
        .position(|&s| age < Duration::from_secs(s))
        .unwrap_or(EDGES.len())
}

/// Blocks and their bytes in one class.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sum {
    pub blocks: u64,
    pub bytes: u64,
}

impl Sum {
    fn add(&mut self, size: u64) {
        self.blocks += 1;
        self.bytes += size;
    }
}

#[derive(Debug, Clone, Copy)]
struct Block {
    this: usize,
    size: u64,
    born: Duration,
}

/// What one allocator's blocks did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ages {
    /// Its table's number in the hooked list.
    pub id: u32,
    /// Blocks freed, by how long they had lived.
    pub freed: [Sum; 5],
    /// Blocks handed out again with no free seen: a free the ring lost, or an
    /// allocator that lets go of everything at once.
    pub reused: Sum,
}

/// The blocks alive and what became of the others.
#[derive(Debug, Default)]
pub struct Lifetimes {
    live: HashMap<u64, Block>,
    by_allocator: HashMap<usize, Ages>,
    /// Blocks not followed because [`Lifetimes::most`] were already.
    pub untracked: u64,
    most: usize,
}

impl Lifetimes {
    /// Follows at most `most` blocks at a time (some 50 bytes each).
    pub fn new(most: usize) -> Lifetimes {
        Lifetimes {
            most,
            ..Lifetimes::default()
        }
    }

    /// Takes one note of the hook's, read at `now` (from any fixed start).
    pub fn add(&mut self, note: Note, now: Duration) {
        match note {
            Note::Alloc {
                this,
                id,
                size,
                pointer,
            } => {
                if pointer == 0 {
                    return;
                }
                self.by_allocator.entry(this).or_default().id = id;
                if let Some(old) = self.live.remove(&pointer) {
                    self.by_allocator
                        .entry(old.this)
                        .or_default()
                        .reused
                        .add(old.size);
                }
                if self.live.len() < self.most {
                    self.live.insert(
                        pointer,
                        Block {
                            this,
                            size,
                            born: now,
                        },
                    );
                } else {
                    self.untracked += 1;
                }
            }
            Note::Free { pointer, .. } => {
                // A block not seen handed out has no known age.
                if let Some(b) = self.live.remove(&pointer) {
                    let age = now.saturating_sub(b.born);
                    self.by_allocator.entry(b.this).or_default().freed[class(age)].add(b.size);
                }
            }
        }
    }

    /// One allocator's counts.
    pub fn of(&self, this: usize) -> Option<&Ages> {
        self.by_allocator.get(&this)
    }

    /// The blocks alive at `now`, per allocator, by age.
    pub fn alive(&self, now: Duration) -> HashMap<usize, [Sum; 5]> {
        let mut out: HashMap<usize, [Sum; 5]> = HashMap::new();
        for b in self.live.values() {
            out.entry(b.this).or_default()[class(now.saturating_sub(b.born))].add(b.size);
        }
        out
    }

    /// The report: a heading, then two lines for each of the 8 allocators
    /// with the most bytes freed or alive. `lost` is the reader's count.
    pub fn lines(&self, tables: &[HookTable], now: Duration, lost: u64) -> Vec<String> {
        let alive = self.alive(now);
        let total = |s: &[Sum; 5]| s.iter().map(|s| s.bytes).sum::<u64>();
        let weight = |this: &usize, a: &Ages| total(&a.freed) + alive.get(this).map_or(0, &total);
        let mut all: Vec<(&usize, &Ages)> = self.by_allocator.iter().collect();
        all.sort_by(|a, b| weight(b.0, b.1).cmp(&weight(a.0, a.1)).then(a.0.cmp(b.0)));
        let show = |s: &[Sum; 5]| {
            NAMES
                .iter()
                .zip(s)
                .map(|(name, s)| {
                    format!(
                        "{name} {} ({:.1} MB)",
                        s.blocks,
                        s.bytes as f64 / (1u64 << 20) as f64
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut out = vec![format!(
            "block lifetimes: {} allocators; {} blocks followed, {} not; records lost {lost}",
            all.len(),
            self.live.len(),
            self.untracked
        )];
        for (this, a) in all.into_iter().take(8) {
            let table = tables.get(a.id as usize);
            let kind = if table.is_some_and(|t| !t.frees) {
                ", frees no single block"
            } else {
                ""
            };
            out.push(format!(
                "block lifetimes: allocator {this:#x} (table +{:#x}{kind}) freed after: {}; reused with no free seen {}",
                table.map_or(0, |t| t.table),
                show(&a.freed),
                a.reused.blocks
            ));
            out.push(format!(
                "block lifetimes: allocator {this:#x} alive, by age: {}",
                show(&alive.get(this).copied().unwrap_or_default())
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alloc_hook::TABLES_1_0_2_1;

    fn at(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    fn alloc(this: usize, size: u64, pointer: u64) -> Note {
        Note::Alloc {
            this,
            id: 0,
            size,
            pointer,
        }
    }

    fn free(this: usize, pointer: u64) -> Note {
        Note::Free {
            this,
            id: 0,
            pointer,
        }
    }

    #[test]
    fn a_class_ends_where_the_next_begins() {
        let of = |ms| class(Duration::from_millis(ms));
        assert_eq!(
            [of(0), of(999), of(1000), of(9_999), of(10_000)],
            [0, 0, 1, 1, 2]
        );
        assert_eq!(
            [of(60_000), of(299_999), of(300_000), of(9_000_000)],
            [3, 3, 4, 4]
        );
    }

    #[test]
    fn freed_blocks_are_counted_by_their_age_for_the_allocator_that_gave_them() {
        let mut l = Lifetimes::new(16);
        l.add(alloc(1, 100, 0x1000), at(0));
        l.add(alloc(1, 50, 0x2000), at(0));
        l.add(free(1, 0x1000), at(0));
        // Freed through another object: still the giver's block.
        l.add(free(2, 0x2000), at(20));
        // A free of a block never seen, and a null one, count nowhere.
        l.add(free(1, 0x9999), at(20));
        l.add(free(1, 0), at(20));
        let a = l.of(1).unwrap();
        assert_eq!(
            a.freed[0],
            Sum {
                blocks: 1,
                bytes: 100
            }
        );
        assert_eq!(
            a.freed[2],
            Sum {
                blocks: 1,
                bytes: 50
            }
        );
        assert_eq!(l.of(2), None);
        assert!(l.alive(at(20)).is_empty());
    }

    #[test]
    fn a_block_handed_out_again_gets_no_lifetime_and_starts_anew() {
        let mut l = Lifetimes::new(16);
        l.add(alloc(1, 100, 0x1000), at(0));
        l.add(alloc(2, 30, 0x1000), at(400));
        let one = l.of(1).unwrap();
        assert_eq!(
            one.reused,
            Sum {
                blocks: 1,
                bytes: 100
            }
        );
        assert_eq!(one.freed, [Sum::default(); 5]);
        assert_eq!(
            l.alive(at(401))[&2][1],
            Sum {
                blocks: 1,
                bytes: 30
            }
        );
    }

    #[test]
    fn past_the_most_it_follows_blocks_are_counted_as_not_followed() {
        let mut l = Lifetimes::new(1);
        l.add(alloc(1, 1, 0x1000), at(0));
        l.add(alloc(1, 1, 0x2000), at(0));
        l.add(alloc(1, 1, 0), at(0)); // refused: not a block
        assert_eq!(l.untracked, 1);
        // A block handed out again still fits: it takes its own place.
        l.add(alloc(1, 2, 0x1000), at(1));
        assert_eq!(l.untracked, 1);
        assert_eq!(l.alive(at(1))[&1].iter().map(|s| s.blocks).sum::<u64>(), 1);
    }

    #[test]
    fn the_report_names_allocators_that_free_no_single_block() {
        let mut l = Lifetimes::new(16);
        let keeps = TABLES_1_0_2_1.iter().position(|t| !t.frees).unwrap() as u32;
        l.add(
            Note::Alloc {
                this: 5,
                id: keeps,
                size: 1 << 20,
                pointer: 0x1000,
            },
            at(0),
        );
        let lines = l.lines(&TABLES_1_0_2_1, at(400), 3);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("records lost 3"), "{lines:?}");
        assert!(lines[1].contains("frees no single block"), "{lines:?}");
        assert!(lines[2].contains("5min+ 1 (1.0 MB)"), "{lines:?}");
    }
}
