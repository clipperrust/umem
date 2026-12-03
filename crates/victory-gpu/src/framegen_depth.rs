//! Validate the physical depth interval in the title's temporal inputs.

pub(crate) const INVERTED: u32 = 1 << 3;
pub(crate) const INFINITE: u32 = 1 << 4;

pub(crate) fn valid(near: f32, far: f32, flags: u32) -> bool {
    if near.is_nan() || far.is_nan() {
        return false;
    }
    // With reversed depth the title sometimes names the far distance first.
    let (near, far) = if flags & INVERTED != 0 && near > far {
        (far, near)
    } else {
        (near, far)
    };
    near.is_finite() && near > 0.0 && far > near && (far.is_finite() || flags & INFINITE != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_titles_reversed_depth_distances() {
        assert!(valid(10_000.0, 0.15, INVERTED));
        assert!(valid(0.15, 10_000.0, INVERTED));
        assert!(!valid(10_000.0, 0.15, 0));
    }

    #[test]
    fn rejects_invalid_intervals_and_honors_infinite_depth() {
        assert!(!valid(f32::NAN, 0.15, INVERTED));
        assert!(!valid(0.0, 10_000.0, 0));
        assert!(!valid(0.15, 0.15, INVERTED));
        assert!(!valid(0.15, f32::INFINITY, 0));
        assert!(valid(0.15, f32::INFINITY, INFINITE));
        assert!(valid(f32::INFINITY, 0.15, INFINITE | INVERTED));
    }
}
