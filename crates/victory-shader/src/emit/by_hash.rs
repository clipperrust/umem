//! A program's key by hash (from Larp): the hash a program is known by
//! ([`hash`], the first 16 hex digits of the BLAKE3 of its container, which
//! the saved shaders, the logs and the crash reports name it with), and the
//! digest of the rules that apply to it ([`rules_for`]), which the shader
//! cache keys each translation on. Of Larp's rules by hash only the ray
//! query sites ([`super::sites`]) are here.

use crate::dxbc::Container;

/// The hash `c` is known by, as a number (its 16 hex digits).
pub(super) fn hash(c: &Container) -> u64 {
    let h = blake3::hash(c.raw);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// [`rules_for`] of a program no table names.
pub const NO_RULES: [u8; 32] = [0; 32];

/// The rules by hash that apply to the program in `container`, as one digest
/// of their values (the [`super::sites`] entry, [`super::sites::feed`]);
/// [`NO_RULES`] when none applies. An entry edited, added or removed changes
/// the key of the programs it applies to and of no other.
pub fn rules_for(container: &[u8]) -> [u8; 32] {
    let Ok(c) = Container::parse(container) else {
        return NO_RULES;
    };
    let mut f = Feed(blake3::Hasher::new());
    if super::sites::feed(hash(&c), &mut f) { *f.0.finalize().as_bytes() } else { NO_RULES }
}

/// A canonical encoding of rule values into the digest.
pub(super) struct Feed(blake3::Hasher);

impl Feed {
    pub(super) fn u64(&mut self, v: u64) {
        self.0.update(&v.to_le_bytes());
    }

    pub(super) fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.u64(u64::from(v));
    }

    pub(super) fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for item in items {
            each(self, item);
        }
    }
}
