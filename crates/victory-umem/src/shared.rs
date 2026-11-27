//! A value many threads read and one now and then replaces: what an atomic
//! pointer is used for, made of safe parts. A reader takes a reference
//! count on the current value (the lock is held only to clone an `Arc`), so
//! a value is freed exactly when its last reader lets go of it, and no
//! reader ever sees one half replaced.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub struct Shared<T> {
    current: RwLock<Arc<T>>,
    version: AtomicU64,
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self {
            current: RwLock::new(Arc::new(value)),
            version: AtomicU64::new(0),
        }
    }

    /// The current value; it stays alive while the returned `Arc` does,
    /// whatever replaces it meanwhile.
    pub fn load(&self) -> Arc<T> {
        Arc::clone(&self.current.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// Puts `value` in place of the current one, which is returned.
    pub fn store(&self, value: T) -> Arc<T> {
        let value = Arc::new(value);
        let old = std::mem::replace(
            &mut *self.current.write().unwrap_or_else(|e| e.into_inner()),
            value,
        );
        self.version.fetch_add(1, Ordering::Release);
        old
    }

    /// Replaces the value with one made from it; `make` runs under the
    /// write lock, so two updates never start from the same value.
    pub fn update(&self, make: impl FnOnce(&T) -> T) -> Arc<T> {
        let mut current = self.current.write().unwrap_or_else(|e| e.into_inner());
        let next = Arc::new(make(&current));
        *current = Arc::clone(&next);
        drop(current);
        self.version.fetch_add(1, Ordering::Release);
        next
    }

    /// How many times the value was replaced: a reader that kept a value
    /// can tell cheaply whether it is still the current one.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_lives_while_a_reader_holds_it() {
        let shared = Shared::new(vec![1, 2, 3]);
        let held = shared.load();
        let old = shared.store(vec![4]);
        assert!(Arc::ptr_eq(&held, &old));
        assert_eq!(*held, [1, 2, 3]);
        assert_eq!(*shared.load(), [4]);
        assert_eq!(shared.version(), 1);
        drop(old);
        assert_eq!(
            Arc::strong_count(&held),
            1,
            "the reader holds the last reference"
        );
    }

    #[test]
    fn concurrent_updates_are_not_lost() {
        let shared = Shared::new(0u64);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..1000 {
                        shared.update(|n| n + 1);
                        let _ = shared.load();
                    }
                });
            }
        });
        assert_eq!(*shared.load(), 8000);
        assert_eq!(shared.version(), 8000);
    }
}
