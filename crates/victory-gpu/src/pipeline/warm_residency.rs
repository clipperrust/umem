//! Bounded holding area for completed pipelines that no draw has requested.

use std::collections::VecDeque;

pub(super) const LIMIT: usize = 64;

pub(super) struct WarmResidency<T> {
    ready: VecDeque<(usize, T)>,
}

impl<T> WarmResidency<T> {
    pub(super) const fn new() -> Self {
        Self {
            ready: VecDeque::new(),
        }
    }

    pub(super) fn take(&mut self, key: usize) -> Option<T> {
        let index = self.ready.iter().position(|(at, _)| *at == key)?;
        self.ready.remove(index).map(|(_, value)| value)
    }

    pub(super) fn keep(&mut self, key: usize, value: T) -> Option<T> {
        debug_assert!(!self.ready.iter().any(|(at, _)| *at == key));
        self.ready.push_back((key, value));
        if self.ready.len() > LIMIT {
            self.ready.pop_front().map(|(_, value)| value)
        } else {
            None
        }
    }

    pub(super) fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.ready.drain(..).map(|(_, value)| value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn pressure_releases_only_unclaimed_pipelines() {
        let mut cache = WarmResidency::new();
        let in_use = Arc::new(1);
        let unused = Arc::new(2);
        let in_use_probe = Arc::downgrade(&in_use);
        let unused_probe = Arc::downgrade(&unused);
        assert!(cache.keep(1, in_use).is_none());
        assert!(cache.keep(2, unused).is_none());

        let claimed = cache.take(1).unwrap();
        assert!(cache.take(1).is_none());
        assert_eq!(cache.drain().count(), 1);
        assert!(unused_probe.upgrade().is_none());
        assert!(in_use_probe.upgrade().is_some());
        drop(claimed);
        assert!(in_use_probe.upgrade().is_none());

        assert!(cache.keep(2, Arc::new(3)).is_none());
        assert_eq!(*cache.take(2).unwrap(), 3);
    }

    #[test]
    fn the_limit_evicts_the_oldest_speculative_result() {
        let mut cache = WarmResidency::new();
        for key in 0..LIMIT {
            assert!(cache.keep(key, key).is_none());
        }
        assert_eq!(cache.keep(LIMIT, LIMIT), Some(0));
        assert!(cache.take(0).is_none());
        assert_eq!(cache.take(LIMIT / 2), Some(LIMIT / 2));
        assert_eq!(cache.drain().count(), LIMIT - 1);
    }
}
