//! DirectStorage scratch is private while checked out. Idle buffers share a
//! small budget across workers and can be dropped without touching requests.

use std::ops::{Deref, DerefMut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use victory_umem::reclaim::TextureReadPool;

pub(crate) struct Pool {
    idle: Mutex<TextureReadPool>,
    budget: usize,
    reuses: AtomicU64,
    allocations: AtomicU64,
}

impl Pool {
    pub(crate) const fn new(budget: usize) -> Self {
        Self {
            idle: Mutex::new(TextureReadPool::new()),
            budget,
            reuses: AtomicU64::new(0),
            allocations: AtomicU64::new(0),
        }
    }

    pub(crate) fn get(
        &self,
        size: usize,
        zeroed: bool,
    ) -> Result<Scratch<'_>, std::collections::TryReserveError> {
        let mut bytes = if size != 0 && size <= self.budget {
            self.idle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(size)
        } else {
            Vec::new()
        };
        if bytes.capacity() < size {
            bytes.try_reserve_exact(size - bytes.len())?;
            self.allocations.fetch_add(1, Ordering::Relaxed);
        } else if size != 0 {
            self.reuses.fetch_add(1, Ordering::Relaxed);
        }
        if zeroed {
            bytes.clear();
        }
        bytes.resize(size, 0);
        Ok(Scratch { pool: self, bytes })
    }

    pub(crate) fn take_counts(&self) -> (u64, u64) {
        (
            self.reuses.swap(0, Ordering::Relaxed),
            self.allocations.swap(0, Ordering::Relaxed),
        )
    }
}

pub(crate) struct Scratch<'a> {
    pool: &'a Pool,
    bytes: Vec<u8>,
}

impl Deref for Scratch<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl DerefMut for Scratch<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        let bytes = std::mem::take(&mut self.bytes);
        if bytes.capacity() != 0 && bytes.capacity() <= self.pool.budget {
            let rejected = self
                .pool
                .idle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .put(bytes, self.pool.budget);
            drop(rejected);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_buffers_stay_private_and_zeroed_reuse_clears_old_bytes() {
        let pool = Pool::new(32);
        let mut first = pool.get(16, true).unwrap();
        first.fill(0xab);
        let second = pool.get(16, true).unwrap();
        assert_eq!(&*second, &[0; 16]);
        drop(first);
        let mut reused = pool.get(16, true).unwrap();
        assert_eq!(&*reused, &[0; 16]);
        reused.fill(0xcd);
        assert_eq!(&*second, &[0; 16]);
        assert_eq!(pool.take_counts(), (1, 2));
    }

    #[test]
    fn idle_budget_is_bounded_and_large_or_failed_requests_still_use_fallible_allocation() {
        let pool = Pool::new(16);
        let first = pool.get(16, true).unwrap();
        let second = pool.get(16, true).unwrap();
        drop((first, second));
        let small = pool.get(16, false).unwrap();
        let other = pool.get(16, false).unwrap();
        drop((small, other));
        drop(pool.get(32, true).unwrap());
        drop(pool.get(32, true).unwrap());
        assert!(pool.get(usize::MAX, true).is_err());
        assert_eq!(pool.take_counts(), (1, 5));
    }
}
