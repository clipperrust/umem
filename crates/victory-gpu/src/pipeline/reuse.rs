//! Bounded, weak lookup of live pipelines. A bucket is only a hint. The
//! caller verifies the complete description before using the result.

use std::sync::{Arc, Weak};

const BUCKETS: usize = 1 << 14;

pub(super) struct Live<T>(Box<[Weak<T>]>);

impl<T> Live<T> {
    pub(super) fn new() -> Self {
        let empty = Weak::new();
        Self(vec![empty; BUCKETS].into_boxed_slice())
    }

    pub(super) fn get(&self, key_prefix: u16) -> Option<Arc<T>> {
        self.0[usize::from(key_prefix) % BUCKETS].upgrade()
    }

    pub(super) fn remember(&mut self, key_prefix: u16, value: &Arc<T>) {
        self.0[usize::from(key_prefix) % BUCKETS] = Arc::downgrade(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_replacement_and_lookup_add_no_retained_owners() {
        let mut cache = Live::new();
        let first = Arc::new(1);
        let second = Arc::new(2);
        cache.remember(0, &first);
        assert_eq!(Arc::strong_count(&first), 1);
        assert_eq!(cache.get(0).as_deref(), Some(&1));
        cache.remember(BUCKETS as u16, &second);
        assert_eq!(cache.get(0).as_deref(), Some(&2));
        assert_eq!(Arc::strong_count(&first), 1);
        drop(second);
        assert!(cache.get(0).is_none());
    }
}
