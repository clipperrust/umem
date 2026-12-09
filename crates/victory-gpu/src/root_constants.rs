//! Exact root-constant values last emitted for one host root signature.

pub(crate) const DWORDS: usize = 64;

pub(crate) struct RootConstants {
    valid: u64,
    words: [u32; DWORDS],
}

impl Default for RootConstants {
    fn default() -> Self {
        Self { valid: 0, words: [0; DWORDS] }
    }
}

impl RootConstants {
    pub(crate) fn clear(&mut self) {
        self.valid = 0;
    }

    /// A dispatch overwrote one word outside the full parameter update.
    pub(crate) fn forget(&mut self, param: u32) {
        self.valid &= !1u64.checked_shl(param).unwrap_or(0);
    }

    /// Each parameter has a fixed packed offset and width in this signature.
    /// Returns true when the entire parameter is still set to these values.
    pub(crate) fn already_bound(&mut self, param: u32, offset: usize, values: &[u32]) -> bool {
        let Some(bit) = 1u64.checked_shl(param) else { return false; };
        let Some(room) = self.words.get_mut(offset..offset.saturating_add(values.len())) else {
            self.valid &= !bit;
            return false;
        };
        if self.valid & bit != 0 && room == values {
            return true;
        }
        room.copy_from_slice(values);
        self.valid |= bit;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_previously_bound_words_in_this_signature() {
        let [mut graphics, mut compute] = [RootConstants::default(), RootConstants::default()];
        assert!(!graphics.already_bound(0, 0, &[0, 0]));
        assert!(!graphics.already_bound(3, 2, &[1, 2]));
        assert!(graphics.already_bound(0, 0, &[0, 0]));
        assert!(graphics.already_bound(3, 2, &[1, 2]));
        assert!(!compute.already_bound(0, 0, &[0, 0]));
        assert!(!graphics.already_bound(3, 2, &[1, 3]));
        assert!(graphics.already_bound(3, 2, &[1, 3]));
        graphics.forget(3);
        assert!(graphics.already_bound(0, 0, &[0, 0]));
        assert!(!graphics.already_bound(3, 2, &[1, 3]));

        graphics.clear();
        assert!(!graphics.already_bound(0, 0, &[0, 0]));
        assert!(!graphics.already_bound(3, 2, &[1, 3]));
        assert!(compute.already_bound(0, 0, &[0, 0]));
        assert!(!graphics.already_bound(3, 63, &[1, 3]));
        assert!(!graphics.already_bound(3, 2, &[1, 3]));
    }
}
