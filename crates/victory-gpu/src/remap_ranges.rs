//! Range exclusion for texture reads during physical-page remaps.
//! The remapper declares whole views that it may temporarily unmap.
//! Adapted from ProjectLeonida/mandy's scoped remap design.

use std::sync::{Condvar, Mutex, TryLockError};

type Span = (usize, usize);
const ALL: Span = (0, usize::MAX);

fn overlaps(sorted: &[Span], (from, to): Span) -> bool {
    if from >= to {
        return false;
    }
    let first = sorted.partition_point(|&(_, end)| end <= from);
    sorted.get(first).is_some_and(|&(start, _)| start < to)
}

fn coalesce(ranges: &mut Vec<Span>) {
    ranges.sort_unstable();
    let mut len = 0;
    for i in 0..ranges.len() {
        let (start, end) = ranges[i];
        if len > 0 && start <= ranges[len - 1].1 {
            ranges[len - 1].1 = ranges[len - 1].1.max(end);
        } else {
            ranges[len] = (start, end);
            len += 1;
        }
    }
    ranges.truncate(len);
}

#[derive(Default)]
struct State {
    changing: Vec<Span>,
    reading: Vec<Span>,
}

pub(crate) struct Ranges {
    state: Mutex<State>,
    changed: Condvar,
}

impl Ranges {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                changing: Vec::new(),
                reading: Vec::new(),
            }),
            changed: Condvar::new(),
        }
    }

    /// The caller serializes remaps. Mark the ranges before waiting for
    /// existing readers so new overlapping reads cannot starve a remap.
    pub(crate) fn change(&self, ranges: &[Span]) -> Change<'_> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        assert!(state.changing.is_empty(), "remaps must be serialized");
        state
            .changing
            .extend(ranges.iter().copied().filter(|&(a, b)| a < b));
        if state.changing.is_empty() {
            state.changing.push(ALL);
        } else {
            coalesce(&mut state.changing);
        }
        let state = self
            .changed
            .wait_while(state, |s| {
                s.reading.iter().any(|&read| overlaps(&s.changing, read))
            })
            .unwrap_or_else(|e| e.into_inner());
        drop(state);
        Change(self)
    }

    pub(crate) fn read(&self, start: usize, len: usize, wait: bool) -> Option<Read<'_>> {
        let span = (start, start.saturating_add(len));
        let blocked = |state: &mut State| overlaps(&state.changing, span);
        let mut state = if wait {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.changed
                .wait_while(state, blocked)
                .unwrap_or_else(|e| e.into_inner())
        } else {
            match self.state.try_lock() {
                Ok(state) => state,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return None,
            }
        };
        if !wait && blocked(&mut state) {
            return None;
        }
        state.reading.push(span);
        Some(Read(self, span))
    }
}

pub(crate) struct Change<'a>(&'a Ranges);

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .changing
            .clear();
        self.0.changed.notify_all();
    }
}

pub(crate) struct Read<'a>(&'a Ranges, Span);

impl Drop for Read<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = state.reading.iter().position(|&r| r == self.1) {
            state.reading.swap_remove(at);
        }
        let may_wake = overlaps(&state.changing, self.1);
        drop(state);
        if may_wake {
            self.0.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_overlaps_wait_and_unknown_remaps_hold_everything() {
        let ranges = Ranges::new();
        let guard = ranges.change(&[(30, 34), (10, 18), (17, 20), (34, 40), (27, 27)]);
        assert_eq!(ranges.state.lock().unwrap().changing, [(10, 20), (30, 40)]);
        assert!(ranges.read(20, 10, false).is_some());
        assert!(ranges.read(40, 1, false).is_some());
        assert!(ranges.read(9, 2, false).is_none());
        assert!(ranges.read(29, 2, false).is_none());
        drop(guard);
        let guard = ranges.change(&[]);
        assert!(ranges.read(100, 10, false).is_none());
        drop(guard);
        assert!(ranges.read(100, 10, false).is_some());
    }

    #[test]
    fn a_nonblocking_read_falls_back_when_the_range_table_is_busy() {
        let ranges = Ranges::new();
        let table = ranges.state.lock().unwrap();
        let (sent, read) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                sent.send(ranges.read(100, 10, false).is_none()).unwrap();
            });
            let result = read.recv_timeout(std::time::Duration::from_secs(5));
            drop(table);
            assert_eq!(result, Ok(true));
        });
    }

    #[test]
    fn writer_declares_its_span_and_waits_for_the_last_reader() {
        use std::time::{Duration, Instant};

        let ranges = Ranges::new();
        std::thread::scope(|scope| {
            // These guards must drop before the scope joins the writer,
            // including when an assertion fails.
            let first = ranges.read(8, 16, true).unwrap();
            let second = ranges.read(8, 16, true).unwrap();
            let (entered, changed) = std::sync::mpsc::channel();
            let writer_ranges = &ranges;
            scope.spawn(move || {
                let _write = writer_ranges.change(&[(16, 32)]);
                entered.send(()).unwrap();
            });
            let timeout = Duration::from_secs(5);
            let deadline = Instant::now() + timeout;
            while ranges.state.lock().unwrap().changing.is_empty() {
                assert!(Instant::now() < deadline, "writer never declared its remap");
                std::thread::yield_now();
            }
            drop(first);
            assert!(changed.try_recv().is_err());
            drop(second);
            changed
                .recv_timeout(timeout)
                .expect("writer still blocked after both readers left");
        });
    }
}
