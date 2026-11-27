//! Bytes that may be held of one kind of memory (the PC's, the card's, the
//! part of the card's the CPU can map), given out as reservations that give
//! them back when they are dropped, so that no path can forget to.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A limit, what is held under it, and the most ever held.
pub struct Budget {
    name: &'static str,
    limit: AtomicU64,
    used: AtomicU64,
    peak: AtomicU64,
    refused: AtomicU64,
}

/// Bytes held of a [`Budget`] until this is dropped.
#[must_use = "the bytes go back when the reservation is dropped"]
pub struct Reservation {
    budget: Arc<Budget>,
    bytes: u64,
}

impl Budget {
    pub fn new(name: &'static str, limit: u64) -> Arc<Self> {
        Arc::new(Self {
            name,
            limit: AtomicU64::new(limit),
            used: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        })
    }

    /// `bytes` more, if they fit under the limit; else none, and counted.
    /// Many threads may ask at once: what they hold together never passes
    /// the limit.
    pub fn try_reserve(self: &Arc<Self>, bytes: u64) -> Option<Reservation> {
        let mut used = self.used.load(Ordering::Relaxed);
        loop {
            let limit = self.limit.load(Ordering::Relaxed);
            let Some(next) = used.checked_add(bytes).filter(|&n| n <= limit) else {
                self.refused.fetch_add(1, Ordering::Relaxed);
                return None;
            };
            match self
                .used
                .compare_exchange_weak(used, next, Ordering::AcqRel, Ordering::Relaxed)
            {
                Ok(_) => {
                    self.peak.fetch_max(next, Ordering::Relaxed);
                    return Some(Reservation {
                        budget: Arc::clone(self),
                        bytes,
                    });
                }
                Err(now) => used = now,
            }
        }
    }

    /// A new limit. What is held above it stays held; nothing more is given
    /// until it is under it again.
    pub fn set_limit(&self, limit: u64) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn limit(&self) -> u64 {
        self.limit.load(Ordering::Relaxed)
    }

    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }

    /// The most held at once since the start.
    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }

    /// Reservations refused since the start.
    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    /// What may still be reserved.
    pub fn available(&self) -> u64 {
        self.limit().saturating_sub(self.used())
    }
}

impl Reservation {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Gives back what is held past `bytes` (nothing if it holds less).
    pub fn shrink_to(&mut self, bytes: u64) {
        if bytes < self.bytes {
            self.budget
                .used
                .fetch_sub(self.bytes - bytes, Ordering::AcqRel);
            self.bytes = bytes;
        }
    }

    pub fn budget(&self) -> &Arc<Budget> {
        &self.budget
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Reservation({} bytes of {})",
            self.bytes, self.budget.name
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_give_their_bytes_back_when_dropped() {
        let ram = Budget::new("ram", 100);
        let a = ram.try_reserve(60).unwrap();
        assert!(ram.try_reserve(41).is_none());
        let mut b = ram.try_reserve(40).unwrap();
        assert_eq!((ram.used(), ram.available(), ram.refused()), (100, 0, 1));
        b.shrink_to(10);
        assert_eq!(ram.used(), 70);
        drop(a);
        drop(b);
        assert_eq!((ram.used(), ram.peak()), (0, 100));
        assert!(
            ram.try_reserve(u64::MAX).is_none(),
            "no overflow past the limit"
        );
    }

    #[test]
    fn a_lower_limit_keeps_what_is_held_and_refuses_more() {
        let card = Budget::new("card", 100);
        let held = card.try_reserve(80).unwrap();
        card.set_limit(50);
        assert!(card.try_reserve(1).is_none());
        assert_eq!(card.available(), 0);
        drop(held);
        assert!(card.try_reserve(50).is_some());
    }

    #[test]
    fn threads_together_never_hold_more_than_the_limit() {
        let budget = Budget::new("shared", 1000);
        let most = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..2000 {
                        if let Some(r) = budget.try_reserve(7) {
                            most.fetch_max(budget.used(), Ordering::Relaxed);
                            drop(r);
                        }
                    }
                });
            }
        });
        assert!(most.load(Ordering::Relaxed) <= 1000);
        assert!(budget.peak() <= 1000);
        assert_eq!(budget.used(), 0);
    }
}
