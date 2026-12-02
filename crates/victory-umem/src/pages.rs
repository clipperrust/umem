//! Which pages of a region were written since they were last taken.
//!
//! One bit a page in `AtomicU64` words: marking is a `fetch_or`, taking a
//! `swap` with zero, so any number of threads mark while one takes and no
//! mark is lost. A mark that lands while a word is being taken is either in
//! what this take returns or left for the next one, never in neither.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

/// The written pages of a region of `len` bytes.
pub struct PageSet {
    shift: u32,
    pages: u64,
    words: Box<[AtomicU64]>,
}

impl PageSet {
    /// A set for `bytes` bytes in pages of `1 << page_shift` bytes (12: the
    /// OS's 4 KiB pages; 16: the 64 KiB blocks the layer guards), nothing
    /// written.
    pub fn new(bytes: u64, page_shift: u32) -> Self {
        assert!(page_shift < 63, "pages of 2^{page_shift} bytes");
        let pages = bytes.div_ceil(1 << page_shift);
        let words = (0..pages.div_ceil(64)).map(|_| AtomicU64::new(0)).collect();
        Self {
            shift: page_shift,
            pages,
            words,
        }
    }

    /// Bytes a page.
    pub fn page_bytes(&self) -> u64 {
        1 << self.shift
    }

    /// Pages in the set.
    pub fn pages(&self) -> u64 {
        self.pages
    }

    /// Notes `len` bytes from `offset` as written: every page they touch.
    /// Bytes past the region are left out. Returns how many pages were not
    /// marked before.
    pub fn mark(&self, offset: u64, len: u64) -> u64 {
        let Some(last) = offset
            .checked_add(len)
            .map(|end| end.min(self.pages << self.shift))
        else {
            return self.mark(offset, u64::MAX - offset);
        };
        if len == 0 || offset >= last {
            return 0;
        }
        let (first, end) = (offset >> self.shift, (last - 1) >> self.shift);
        let mut fresh = 0;
        let mut page = first;
        while page <= end {
            let word = page / 64;
            let from = page % 64;
            let to = (end - word * 64).min(63);
            let mask = mask(from, to);
            let old = self.words[word as usize].fetch_or(mask, Ordering::AcqRel);
            fresh += u64::from((!old & mask).count_ones());
            page = (word + 1) * 64;
        }
        fresh
    }

    /// Whether page `page` is marked.
    pub fn is_marked(&self, page: u64) -> bool {
        page < self.pages
            && self.words[(page / 64) as usize].load(Ordering::Acquire) & (1 << (page % 64)) != 0
    }

    /// Pages marked now.
    pub fn marked(&self) -> u64 {
        self.words
            .iter()
            .map(|w| u64::from(w.load(Ordering::Acquire).count_ones()))
            .sum()
    }

    /// The marked pages as byte ranges of the region, each run of pages as
    /// one range, in order; and unmarks them.
    pub fn take(&self) -> Vec<Range<u64>> {
        let mut out: Vec<Range<u64>> = Vec::new();
        let page = self.page_bytes();
        let end = self.pages << self.shift;
        for (i, word) in self.words.iter().enumerate() {
            let mut bits = word.swap(0, Ordering::AcqRel);
            while bits != 0 {
                let from = u64::from(bits.trailing_zeros());
                // the run of ones from `from` on
                let run = u64::from((!(bits >> from)).trailing_zeros());
                let start = (i as u64 * 64 + from) * page;
                let stop = ((i as u64 * 64 + from + run) * page).min(end);
                match out.last_mut() {
                    Some(last) if last.end == start => last.end = stop,
                    _ => out.push(start..stop),
                }
                bits &= !mask(from, from + run - 1);
            }
        }
        out
    }
}

/// Bits `from..=to` of a word.
fn mask(from: u64, to: u64) -> u64 {
    debug_assert!(from <= to && to < 64);
    let high = if to == 63 {
        u64::MAX
    } else {
        (1 << (to + 1)) - 1
    };
    high & !((1 << from) - 1)
}

/// Additional pages of a view after the page containing its first byte.
/// `page_limit` is exclusive. Reject a range with an overflowing end.
pub fn following_pages(address: u64, bytes: u64, page_bytes: u64, page_limit: u64, max_pages: u64) -> std::ops::Range<u64> {
    let Some(end) = address.checked_add(bytes).filter(|_| bytes != 0 && page_bytes != 0) else { return 0..0 };
    let first = (address / page_bytes + 1).min(page_limit);
    let end = end.div_ceil(page_bytes).min(page_limit).min(first.saturating_add(max_pages));
    first..end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn following_pages_stay_inside_the_view_and_budget() {
        const PAGE: u64 = 65536;
        let pages = |address, bytes, limit| following_pages(address, bytes, PAGE, 20, limit).collect::<Vec<_>>();
        assert_eq!(pages(PAGE - 1, 2, 5), [1]);
        assert_eq!(pages(PAGE, PAGE, 5), []);
        assert_eq!(pages(PAGE, 3 * PAGE, 1), [2]);
        assert_eq!(pages(18 * PAGE, 8 * PAGE, 10), [19]);
        assert!(pages(u64::MAX, 2, 10).is_empty());
        assert!(pages(0, 0, 10).is_empty());
    }

    #[test]
    fn marks_every_page_a_write_touches_and_nothing_past_the_end() {
        let set = PageSet::new(10 * 4096 - 100, 12);
        assert_eq!(set.pages(), 10);
        assert_eq!(set.mark(4095, 2), 2); // pages 0 and 1
        assert_eq!(set.mark(4096, 1), 0); // already
        assert_eq!(set.mark(9 * 4096, 1 << 30), 1); // clipped to the last page
        assert_eq!(set.mark(1 << 40, 4), 0);
        assert_eq!(set.mark(5, 0), 0);
        assert!(set.is_marked(0) && set.is_marked(1) && set.is_marked(9) && !set.is_marked(2));
        assert_eq!(set.marked(), 3);
    }

    #[test]
    fn takes_runs_as_ranges_across_words_and_clears_them() {
        let set = PageSet::new(200 * 4096, 12);
        set.mark(60 * 4096, 10 * 4096); // pages 60..70: across the first word's end
        set.mark(130 * 4096, 1);
        set.mark(199 * 4096, 4096);
        assert_eq!(
            set.take(),
            vec![
                60 * 4096..70 * 4096,
                130 * 4096..131 * 4096,
                199 * 4096..200 * 4096
            ]
        );
        assert_eq!(set.marked(), 0);
        assert!(set.take().is_empty());
    }

    #[test]
    fn the_last_range_ends_at_the_region_end_and_full_words_work() {
        let set = PageSet::new(128 * 65536, 16);
        assert_eq!(set.mark(0, u64::MAX), 128);
        assert_eq!(set.take(), vec![0..128 * 65536]);
        let odd = PageSet::new(65537, 16);
        odd.mark(0, 65537);
        assert_eq!(odd.take(), vec![0..2 * 65536]);
    }

    #[test]
    fn no_mark_is_lost_while_threads_mark_and_one_takes() {
        const PAGES: u64 = 4096;
        let set = PageSet::new(PAGES * 4096, 12);
        let taken = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for t in 0..8u64 {
                let set = &set;
                s.spawn(move || {
                    for p in (t..PAGES).step_by(8) {
                        set.mark(p * 4096, 1);
                    }
                });
            }
            s.spawn(|| {
                for _ in 0..200 {
                    taken.lock().unwrap().extend(set.take());
                }
            });
        });
        let mut all = taken.into_inner().unwrap();
        all.extend(set.take());
        let pages: u64 = all.iter().map(|r| (r.end - r.start) / 4096).sum();
        assert_eq!(pages, PAGES, "every page taken exactly once");
    }
}
