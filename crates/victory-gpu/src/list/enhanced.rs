//! Console barrier groups eligible for an enhanced D3D12 compute UAV wait.

#[cfg(windows)]
use std::{mem::MaybeUninit, sync::OnceLock};

const GLOBAL: u32 = 0;
const BUFFER: u32 = 2;
const COMPUTE: u32 = 0x80;
const UAV: u32 = 0x10;

#[cfg(windows)]
#[repr(C)]
struct Group {
    kind: u32,
    count: u32,
    barriers: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    sync_before: u32,
    sync_after: u32,
    access_before: u32,
    access_after: u32,
}

const COMPUTE_UAV: Scope = Scope {
    sync_before: COMPUTE,
    sync_after: COMPUTE,
    access_before: UAV,
    access_after: UAV,
};

fn eligible_group(groups: u32, kind: u32, barriers: u32) -> bool {
    groups == 1 && matches!(kind, GLOBAL | BUFFER) && barriers == 1
}

fn eligible_scope(scope: Scope) -> bool {
    scope == COMPUTE_UAV
}

#[cfg(windows)]
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PRECISE_BARRIERS") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRECISE_BARRIERS").is_some_and(|v| v == "1"))
}

/// Captures a decision while the title's barrier descriptions are still live.
#[cfg(windows)]
pub(super) fn classify(count: u32, groups: *const u8) -> bool {
    if count != 1 || groups.is_null() || !on() || !crate::safecopy::on() {
        return false;
    }
    // SAFETY: group and scope contain only integer and raw pointer fields.
    // The guarded read handles unreadable title memory.
    unsafe {
        let Some(group) = read_title::<Group>(groups) else {
            return false;
        };
        if !eligible_group(count, group.kind, group.count) || group.barriers.is_null() {
            return false;
        }
        read_title::<Scope>(group.barriers).is_some_and(eligible_scope)
    }
}

/// `T` must accept any initialized bit pattern in its fields.
#[cfg(windows)]
unsafe fn read_title<T>(at: *const u8) -> Option<T> {
    let mut value = MaybeUninit::<T>::uninit();
    // SAFETY: the caller provides a type valid for copied title bytes, and
    // the classifier has enabled guarded reads.
    unsafe {
        crate::safecopy::copy(value.as_mut_ptr().cast(), at, size_of::<T>())
            .then(|| value.assume_init())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_single_global_or_buffer_barriers_are_candidates() {
        assert!(eligible_group(1, GLOBAL, 1));
        assert!(eligible_group(1, BUFFER, 1));
        for (groups, kind, barriers) in [
            (0, GLOBAL, 1),
            (2, GLOBAL, 1),
            (1, GLOBAL, 0),
            (1, BUFFER, 2),
            (1, 1, 1),
            (1, 3, 1),
        ] {
            assert!(!eligible_group(groups, kind, barriers));
        }
    }

    #[test]
    fn only_exact_compute_uav_scopes_are_candidates() {
        assert!(eligible_scope(COMPUTE_UAV));
        for scope in [
            Scope {
                sync_before: 0,
                ..COMPUTE_UAV
            },
            Scope {
                sync_before: COMPUTE | 0x10,
                ..COMPUTE_UAV
            },
            Scope {
                sync_after: COMPUTE | 0x800,
                ..COMPUTE_UAV
            },
            Scope {
                sync_after: 0x8000_0000,
                ..COMPUTE_UAV
            },
            Scope {
                access_before: UAV | 0x80,
                ..COMPUTE_UAV
            },
            Scope {
                access_after: 0x8000_0000,
                ..COMPUTE_UAV
            },
        ] {
            assert!(!eligible_scope(scope));
        }
    }
}
