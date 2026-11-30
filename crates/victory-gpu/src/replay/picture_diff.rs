/// Exact comparison of the RGB pixels in two replay images of one present.
pub(super) fn compare(a: &[u8], b: &[u8]) -> Option<(usize, usize, u8, Option<usize>)> {
    if a.is_empty() || a.len() != b.len() || !a.len().is_multiple_of(3) {
        return None;
    }
    let mut changed = 0;
    let mut max_error = 0;
    let mut first = None;
    for (index, (a, b)) in a.chunks_exact(3).zip(b.chunks_exact(3)).enumerate() {
        let error = a.iter().zip(b).map(|(&a, &b)| a.abs_diff(b)).max().unwrap();
        if error > 0 {
            changed += 1;
            max_error = max_error.max(error);
            first.get_or_insert(index);
        }
    }
    Some((a.len() / 3, changed, max_error, first))
}

#[cfg(test)]
#[test]
fn counts_changed_pixels_and_largest_channel_difference() {
    let a = [1, 2, 3, 11, 20, 30, 35, 1, 0];
    let b = [1, 2, 3, 12, 20, 0, 35, 2, 0];
    assert_eq!(compare(&a, &a), Some((3, 0, 0, None)));
    assert_eq!(compare(&a, &b), Some((3, 2, 30, Some(1))));
    assert_eq!(compare(&a[..2], &b[..2]), None);
    assert_eq!(compare(&a, &b[..6]), None);
}
