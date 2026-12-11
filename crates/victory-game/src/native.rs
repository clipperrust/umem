//! Where the title's own rendering passes begin, for the one build
//! [`crate::subrender::BUILD`]: the hook points of the native renderer
//! (stage 3, `victory_gpu::native`). Each is a function of the title's
//! renderer that records one pass through its render context; found by
//! following the title's effect loader and frame phases (`offline-work.md`,
//! 2026-12-10/11). More are added as a caller census
//! (`VICTORY_CALLERS`, `victory map-callers`) names the functions behind the
//! context's virtual calls.

use crate::hooks::Function;

/// A pass's recording function.
#[derive(Debug, Clone, Copy)]
pub struct PassSite {
    /// What the layer calls it (logs, `VICTORY_NATIVE=<names>`).
    pub name: &'static str,
    pub function: Function,
    /// What is known of it.
    pub about: &'static str,
}

const SITES: &[PassSite] = &[
    PassSite {
        name: "sky-setup",
        // push r14, rsi, rdi, rbp, rbx; sub rsp, 0E0h.
        function: Function { rva: 0x15E_95C0, entry: &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xE0, 0x00, 0x00, 0x00], rip_relative: &[] },
        about: "the sky effect's set-up, which leads to the two recording functions below",
    },
    PassSite {
        name: "sky-constants",
        // push rsi; sub rsp, 20h.
        function: Function { rva: 0x337_CEE0, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        about: "binds a sky pass and dispatches one compute group (context +0x60, +0x160 with 1, 1, 1)",
    },
    PassSite {
        name: "sky",
        // push rsi, rdi, rbx; sub rsp, 0E0h.
        function: Function { rva: 0x337_CF80, entry: &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xE0, 0x00, 0x00, 0x00], rip_relative: &[] },
        about: "binds constants and resources, two compute dispatches and a draw, between markers of id 10",
    },
    PassSite {
        name: "water-setup",
        // push rsi, rdi, rbx; sub rsp, 260h.
        function: Function { rva: 0x587_4DD0, entry: &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x60, 0x02, 0x00, 0x00], rip_relative: &[] },
        about: "the water effect's set-up",
    },
    PassSite {
        name: "water",
        // push r15, r14, r13, r12, rsi, rdi, rbp, rbx (the first five whole instructions, 9 bytes).
        function: Function { rva: 0x291_6230, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56], rip_relative: &[] },
        about: "the water's draw cluster",
    },
];

/// The pass sites for the build whose executable hashes to `blake3_hex`.
pub fn sites(blake3_hex: &str) -> &'static [PassSite] {
    if crate::subrender::BUILD.eq_ignore_ascii_case(blake3_hex) { SITES } else { &[] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_site_has_a_whole_entry_and_its_own_name() {
        let mut names = std::collections::HashSet::new();
        for s in SITES {
            assert!(s.function.entry.len() >= 5, "{}", s.name);
            assert!(names.insert(s.name), "{}", s.name);
            assert!(s.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'), "{}", s.name);
        }
        assert!(sites("not the build").is_empty());
        assert_eq!(sites(crate::subrender::BUILD).len(), SITES.len());
    }
}
