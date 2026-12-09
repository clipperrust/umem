//! Bounded holding area for completed pipelines that no draw has requested.

use std::collections::VecDeque;

pub(super) const LIMIT: usize = 64;

pub(super) struct WarmResidency<T> {
    ready: VecDeque<(usize, u8, T)>,
}

impl<T> WarmResidency<T> {
    pub(super) const fn new() -> Self {
        Self {
            ready: VecDeque::new(),
        }
    }

    pub(super) fn take(&mut self, key: usize) -> Option<T> {
        let index = self.ready.iter().position(|(at, _, _)| *at == key)?;
        self.ready.remove(index).map(|(_, _, value)| value)
    }

    pub(super) fn keep(&mut self, key: usize, value: T, priority: u8, limit: usize) -> Option<T> {
        debug_assert!(!self.ready.iter().any(|(at, _, _)| *at == key));
        let discard = if self.ready.len() >= limit {
            let weakest = self
                .ready
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, rank, _))| *rank);
            match weakest {
                Some((i, (_, rank, _))) if *rank <= priority => self.ready.remove(i),
                _ => return Some(value),
            }
        } else {
            None
        };
        self.ready.push_back((key, priority, value));
        discard.map(|(_, _, value)| value)
    }

    pub(super) fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.ready.drain(..).map(|(_, _, value)| value)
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
        assert!(cache.keep(1, in_use, 0, LIMIT).is_none());
        assert!(cache.keep(2, unused, 0, LIMIT).is_none());

        let claimed = cache.take(1).unwrap();
        assert!(cache.take(1).is_none());
        assert_eq!(cache.drain().count(), 1);
        assert!(unused_probe.upgrade().is_none());
        assert!(in_use_probe.upgrade().is_some());
        drop(claimed);
        assert!(in_use_probe.upgrade().is_none());

        assert!(cache.keep(2, Arc::new(3), 0, LIMIT).is_none());
        assert_eq!(*cache.take(2).unwrap(), 3);
    }

    #[test]
    fn the_limit_evicts_the_oldest_speculative_result() {
        let mut cache = WarmResidency::new();
        for key in 0..LIMIT {
            assert!(cache.keep(key, key, 0, LIMIT).is_none());
        }
        assert_eq!(cache.keep(LIMIT, LIMIT, 0, LIMIT), Some(0));
        assert!(cache.take(0).is_none());
        assert_eq!(cache.take(LIMIT / 2), Some(LIMIT / 2));
        assert_eq!(cache.drain().count(), LIMIT - 1);
    }

    #[test]
    fn a_prior_draw_survives_cold_world_load_results() {
        let mut cache = WarmResidency::new();
        assert_eq!(cache.keep(1, "drawn", 2, 2), None);
        assert_eq!(cache.keep(2, "warm", 0, 2), None);
        assert_eq!(cache.keep(3, "world", 1, 2), Some("warm"));
        assert_eq!(cache.keep(4, "cold", 0, 2), Some("cold"));
        assert_eq!(cache.take(1), Some("drawn"));
        assert_eq!(cache.take(3), Some("world"));
    }
}
