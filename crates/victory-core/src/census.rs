//! A bounded count of things seen, for diagnostics that sample a hot path
//! (which game function made a graphics call, and so on): at most `most`
//! different keys are kept, so a census can never grow without end; what
//! does not fit is counted as dropped.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Census<K> {
    counts: Mutex<BTreeMap<K, u64>>,
    most: usize,
    samples: AtomicU64,
    dropped: AtomicU64,
}

impl<K: Ord + Clone> Census<K> {
    /// A census that keeps at most `most` different keys.
    pub const fn new(most: usize) -> Self {
        Self {
            counts: Mutex::new(BTreeMap::new()),
            most,
            samples: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    /// Counts `key` once.
    pub fn note(&self, key: K) {
        self.samples.fetch_add(1, Ordering::Relaxed);
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = counts.get_mut(&key) {
            *n += 1;
        } else if counts.len() < self.most {
            counts.insert(key, 1);
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The `n` keys counted most, most first (ties in key order).
    pub fn top(&self, n: usize) -> Vec<(K, u64)> {
        let counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<(K, u64)> = counts.iter().map(|(k, v)| (k.clone(), *v)).collect();
        drop(counts);
        all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        all.truncate(n);
        all
    }

    /// Different keys kept.
    pub fn keys(&self) -> usize {
        self.counts.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Everything counted, kept or not.
    pub fn samples(&self) -> u64 {
        self.samples.load(Ordering::Relaxed)
    }

    /// Samples of keys that did not fit.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Whether this is the `every`-th call on this thread (0: never). Cheap: a
/// thread-local counter, no shared cache line.
pub fn sampled(every: u32) -> bool {
    thread_local! {
        static CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    if every == 0 {
        return false;
    }
    CALLS.with(|c| {
        let n = c.get().wrapping_add(1);
        c.set(if n >= every { 0 } else { n });
        n >= every
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_ranks_keys() {
        let c = Census::new(10);
        for k in [3, 1, 3, 2, 3, 1] {
            c.note(k);
        }
        assert_eq!(c.top(2), vec![(3, 3), (1, 2)]);
        assert_eq!((c.keys(), c.samples(), c.dropped()), (3, 6, 0));
    }

    #[test]
    fn never_holds_more_than_its_bound() {
        let c = Census::new(4);
        for k in 0..100u32 {
            c.note(k);
        }
        c.note(0);
        assert_eq!(c.keys(), 4);
        assert_eq!(c.dropped(), 96);
        assert_eq!(c.samples(), 101);
        assert_eq!(c.top(1), vec![(0, 2)], "keys kept go on counting");
    }

    #[test]
    fn sampling_takes_one_call_in_every() {
        let taken = (0..1000).filter(|_| sampled(10)).count();
        assert_eq!(taken, 100);
        assert!(!(0..50).any(|_| sampled(0)));
        assert_eq!((0..7).filter(|_| sampled(1)).count(), 7);
    }

    #[test]
    fn threads_lose_no_samples() {
        let c = Census::new(16);
        std::thread::scope(|s| {
            for t in 0..8u32 {
                let c = &c;
                s.spawn(move || {
                    for i in 0..1000 {
                        c.note((t + i) % 8);
                    }
                });
            }
        });
        assert_eq!(c.samples(), 8000);
        assert_eq!(c.top(8).iter().map(|e| e.1).sum::<u64>(), 8000);
    }
}
