//! Sharing post-submission GPU comparisons between declared byte ranges.

use std::ops::Range;

/// The existing run's result starts at `result`. If the next piece range
/// overlaps or touches it and the full result fits, return the next range's
/// result index and the new end of the run in both buffers.
pub(crate) fn extend(
    run: Range<u32>,
    next: Range<u32>,
    result: u32,
    capacity: u32,
) -> Option<(u32, u32, u32)> {
    if next.start < run.start || next.start > run.end {
        return None;
    }
    let end = run.end.max(next.end);
    let result_end = result.checked_add(end - run.start)?;
    (result_end <= capacity).then_some((result + (next.start - run.start), end, result_end))
}

#[cfg(test)]
mod tests {
    use super::extend;

    #[test]
    fn result_slots_for_shared_and_adjacent_pieces() {
        assert_eq!(extend(10..13, 12..15, 6, 11), Some((8, 15, 11)));
        assert_eq!(extend(10..13, 11..12, 6, 9), Some((7, 13, 9)));
        assert_eq!(extend(10..13, 13..15, 6, 11), Some((9, 15, 11)));
    }

    #[test]
    fn runs_preserve_gaps_and_result_capacity() {
        assert_eq!(extend(10..13, 14..15, 6, 20), None);
        assert_eq!(extend(10..13, 9..11, 6, 20), None);
        assert_eq!(extend(10..13, 12..15, 6, 10), None);
        assert_eq!(extend(10..13, 12..15, u32::MAX, u32::MAX), None);
    }

    #[test]
    fn disjoint_byte_ranges_keep_their_own_views_of_shared_results() {
        let declared = [10..20, 50..60, 64..75, 128..140];
        let piece = |bytes: &std::ops::Range<u32>| bytes.start / 64..bytes.end.div_ceil(64);
        let mut run = piece(&declared[0]);
        let mut slots = vec![0];
        for bytes in &declared[1..] {
            let (slot, end, _) = extend(run.clone(), piece(bytes), 0, 3).unwrap();
            slots.push(slot);
            run.end = end;
        }
        assert_eq!(run, 0..3);
        assert_eq!(slots, [0, 0, 1, 2]);

        let changed = [true, false, true];
        let landing: Vec<_> = declared.into_iter().zip(slots)
            .filter_map(|(bytes, slot)| changed[slot as usize].then_some(bytes))
            .collect();
        assert_eq!(landing, [10..20, 50..60, 128..140]);
    }
}
