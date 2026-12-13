//! Category scaling from VODKA's streaming pager (GPL-3.0-or-later).

const ALIGN: u64 = (64 << 10) - 1;

pub(super) fn target(override_bytes: Option<u64>, budget: u64, dedicated: u64) -> u64 {
    let bytes = override_bytes.unwrap_or_else(|| {
        if dedicated == 0 || dedicated >= 10 << 30 || budget == 0 {
            return 0;
        }
        budget.min(dedicated) / 3
    });
    bytes & !ALIGN
}

pub(super) fn scale(categories: [u64; 10], pool: u64, target: u64) -> Option<[u64; 10]> {
    if target == 0 || target >= pool {
        return None;
    }
    Some(
        categories.map(|bytes| {
            (u128::from(bytes) * u128::from(target) / u128::from(pool)) as u64 & !ALIGN
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_target_uses_the_smaller_local_budget_on_smaller_cards() {
        let gib = 1 << 30;
        assert_eq!(target(None, 6 * gib, 8 * gib), 2 * gib);
        assert_eq!(target(None, 12 * gib, 12 * gib), 0);
        assert_eq!(target(None, 0, 8 * gib), 0);
        assert_eq!(target(None, 4 * gib, 0), 0);
        assert_eq!(target(Some(3 * gib), 12 * gib, 12 * gib), 3 * gib);
    }

    #[test]
    fn scales_categories_by_native_pool_and_preserves_it() {
        let page = ALIGN + 1;
        let categories = [9 * page; 10];
        assert_eq!(scale(categories, 6 * page, 2 * page), Some([3 * page; 10]));
        assert_eq!(scale(categories, 6 * page, 6 * page), None);
        assert_eq!(scale(categories, 0, 2 * page), None);
        assert_eq!(scale(categories, 6 * page, 0), None);
    }
}
