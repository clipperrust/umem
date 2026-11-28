//! `RDS5`: the engine's texture file (`data/ttdb/**/*.ttpf`), read through
//! DirectStorage. Read from the title's opener (+0xf435f0 in 1.0.2.1: it
//! checks the magic, keeps the low 40 bits of the size field and reads
//! `8 * count` bytes of entries after the 16-byte header) and checked
//! against every file of the title's packages:
//!
//! ```text
//! "RDS5", u32 count, u64 (low 40 bits: bytes the file unpacks to,
//!   counting its first 4 KiB; high bits 0x16 in every file),
//! count u64 entries, 16 bytes (zero in every file),
//! then the chunks, each at a multiple of 256 bytes.
//! ```
//!
//! Entry 0 is not a chunk (a small number, meaning unknown). Each further
//! entry is a chunk: bits 0-23 its offset in 256-byte units, bits 26-29 how
//! it is packed (8 zlib, 1-7 BCPack of that BC number, 0 stored), bits 30-31
//! and 48-63 unknown, bits 32-47 where it unpacks to in 16 KiB units (not
//! exact: two chunks can name the same unit). A chunk ends where the next
//! begins; the last entry starts at the end of the file.
//!
//! In the title's packages 84% of the chunks are zlib (33 GB), 12% BCPack
//! (BC1 9.2 GB, BC7 1.0 GB, the rest a few MB): `victory textures` unpacks
//! the BCPack ones ahead of the title.

pub const MAGIC: &[u8; 4] = b"RDS5";
/// Bytes before the entries.
pub const HEADER: usize = 16;

/// How a chunk is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packing {
    Stored,
    Zlib,
    /// BCPack of this BC number (1-7).
    BcPack(u8),
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    /// Offset in the file.
    pub offset: u64,
    /// Bytes to the next chunk (with the padding to 256 bytes).
    pub span: u64,
    pub packing: Packing,
    /// Where it unpacks to, in 16 KiB units.
    pub unpacked_at: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    /// Bytes the file unpacks to.
    pub unpacked: u64,
    pub chunks: Vec<Chunk>,
}

/// Bytes of header and entries a file of `count` entries starts with.
pub fn index_len(count: u32) -> usize {
    HEADER + 8 * count as usize
}

/// The entry count, from the file's first 16 bytes; `None` if it is no
/// `RDS5` file.
pub fn count(header: &[u8]) -> Option<u32> {
    (header.len() >= HEADER && header[..4] == *MAGIC)
        .then(|| u32::from_le_bytes(header[4..8].try_into().unwrap()))
}

/// The chunks, from the file's first [`index_len`] bytes and its length.
/// Chunks past the end of the file (a file not wholly there) are left out.
pub fn parse(bytes: &[u8], file_len: u64) -> Option<Index> {
    let n = count(bytes)?;
    let entries = bytes.get(HEADER..index_len(n))?;
    let unpacked = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) & ((1 << 40) - 1);
    let e: Vec<u64> = entries
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let offset = |e: u64| (e & 0xff_ffff) * 256;
    let chunks = (1..e.len())
        .filter_map(|i| {
            let at = offset(e[i]);
            let end = e
                .get(i + 1)
                .map_or(file_len, |&next| offset(next))
                .min(file_len);
            (at < end).then(|| Chunk {
                offset: at,
                span: end - at,
                packing: match (e[i] >> 26) & 0xf {
                    0 => Packing::Stored,
                    8 => Packing::Zlib,
                    bc @ 1..=7 => Packing::BcPack(bc as u8),
                    k => Packing::Unknown(k as u8),
                },
                unpacked_at: (e[i] >> 32) as u16,
            })
        })
        .collect();
    Some(Index { unpacked, chunks })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(entries: &[u64], unpacked: u64) -> Vec<u8> {
        let mut b = MAGIC.to_vec();
        b.extend((entries.len() as u32).to_le_bytes());
        b.extend((unpacked | 0x16 << 56).to_le_bytes());
        for e in entries {
            b.extend(e.to_le_bytes());
        }
        b.extend([0; 16]);
        b
    }

    #[test]
    fn chunks_come_from_the_entries() {
        // As the title's ui/platform.ttpf: one zlib chunk at 0x1100, the
        // end at 0x36700.
        let b = file(&[1, 0x0d50_0000_6000_0011, 0x0d50_0020_6000_0367], 0x81000);
        assert_eq!(count(&b), Some(3));
        let index = parse(&b, 0x36700).unwrap();
        assert_eq!(index.unpacked, 0x81000);
        assert_eq!(
            index.chunks,
            [Chunk {
                offset: 0x1100,
                span: 0x36700 - 0x1100,
                packing: Packing::Zlib,
                unpacked_at: 0
            }]
        );
    }

    #[test]
    fn packing_and_flags_are_apart() {
        // BC1 with the high flag bits set (0xc4), BC7 (0x1c), stored (0x00).
        let b = file(
            &[
                0x64,
                0x0b50_001d_c400_0100,
                0x0580_0501_1c00_0200,
                0x0000_0600_0000_0300,
                0x0000_0700_2000_0400,
            ],
            0,
        );
        let p: Vec<_> = parse(&b, 0x40000)
            .unwrap()
            .chunks
            .iter()
            .map(|c| (c.offset, c.packing, c.unpacked_at))
            .collect();
        // The last entry starts at the end of the file: no chunk.
        assert_eq!(
            p,
            [
                (0x10000, Packing::BcPack(1), 0x1d),
                (0x20000, Packing::BcPack(7), 0x501),
                (0x30000, Packing::Stored, 0x600)
            ]
        );
    }

    #[test]
    fn a_file_not_wholly_there_keeps_what_it_has() {
        let b = file(&[1, 0x2000_0010, 0x2000_0020, 0x2000_0030], 0);
        let c = parse(&b, 0x2800).unwrap().chunks;
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].span, 0x800);
        assert_eq!(parse(&b[..20], 0x2800), None);
        assert_eq!(count(b"RDS4\0\0\0\0\0\0\0\0\0\0\0\0"), None);
    }
}
