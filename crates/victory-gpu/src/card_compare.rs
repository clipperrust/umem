//! Sharing post-submission GPU comparisons between declared byte ranges.

use std::ops::Range;

pub(crate) const INLINE_BYTES: u32 = 256 * 1024;
const INLINE_RANGES: usize = 8;

/// Bounds the extra PCIe traffic of fetching declared bytes without a hash.
pub(crate) fn inline_bytes(ranges: impl IntoIterator<Item = Range<u32>>) -> Option<u32> {
    let mut total = 0u32;
    for (index, range) in ranges.into_iter().enumerate() {
        if index >= INLINE_RANGES || range.is_empty() {
            return None;
        }
        total = total.checked_add(range.end - range.start)?;
        if total > INLINE_BYTES {
            return None;
        }
    }
    (total != 0).then_some(total)
}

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
    use super::{INLINE_BYTES, extend, inline_bytes};

    #[test]
    fn inline_readback_uses_exact_byte_counts_and_enforces_both_limits() {
        assert_eq!(inline_bytes([7..11, 63..65, 200..201]), Some(7));
        assert_eq!(
            inline_bytes(std::iter::once(1..INLINE_BYTES + 1)),
            Some(INLINE_BYTES)
        );
        assert_eq!(inline_bytes(std::iter::once(0..INLINE_BYTES + 1)), None);
        assert_eq!(inline_bytes((0..8).map(|i| i * 32..i * 32 + 4)), Some(32));
        assert_eq!(inline_bytes((0..9).map(|i| i * 32..i * 32 + 4)), None);
        assert_eq!(inline_bytes(std::iter::empty()), None);
        assert_eq!(inline_bytes([1..2, 4..4]), None);
    }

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
