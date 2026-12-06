/// Apply an optional positive cap without raising the original worker count.
pub fn capped(proposed: usize, requested: Option<&str>) -> usize {
    let cap = requested
        .and_then(|text| text.trim().parse::<std::num::NonZeroUsize>().ok())
        .map_or(usize::MAX, std::num::NonZeroUsize::get);
    proposed.max(1).min(cap)
}

#[cfg(test)]
mod tests {
    #[test]
    fn cap_never_raises_parallelism_or_accepts_zero() {
        assert_eq!(super::capped(12, Some(" 4 ")), 4);
        assert_eq!(super::capped(2, Some("8")), 2);
        assert_eq!(super::capped(12, Some("0")), 12);
        assert_eq!(super::capped(12, Some("invalid")), 12);
        assert_eq!(super::capped(0, None), 1);
    }
}
