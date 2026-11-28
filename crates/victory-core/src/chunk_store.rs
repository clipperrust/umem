//! Unpacked chunks of a title file, kept on disk so that no run unpacks
//! them again: the BCPack texture chunks the console's DirectStorage
//! hardware unpacks and we unpack on the CPU (20-60 MB/s a core), stored
//! as the plain BC blocks they unpack to (5-17% larger).
//!
//! One store per title file, `<dir>/<name>-<hash>.bcn`, named by the
//! file's name and length (the title opens files by paths of its own
//! drives, a tool by the host's). It belongs to the file of that length and
//! modification time and is begun again when either changes:
//!
//! ```text
//! "VBCN", u32 version, u64 file length, u64 modification time,
//! then records: u64 offset, u32 length, u8 BC number, 3 bytes 0,
//!   u64 checksum of the data (FNV-1a), the data.
//! ```
//!
//! A chunk is found by where it is in the file, its BC number and the
//! bytes it unpacks to (the request's destination size): a request the
//! store does not have is unpacked as before, and may be added. Records are
//! appended whole and indexed only once written; a record cut short (the
//! process ended while writing) is dropped when the store is opened again,
//! and one whose data does not match its checksum is not used.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

const MAGIC: &[u8; 4] = b"VBCN";
const VERSION: u32 = 1;
const HEADER: u64 = 24;
const RECORD: u64 = 24;
/// No chunk is larger (the largest in the title's files unpacks to 4 MiB).
const MOST: u32 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    /// Where the packed chunk is in the title file.
    pub offset: u64,
    pub bc: u8,
    /// Bytes it unpacks to.
    pub len: u32,
}

pub struct Store {
    path: PathBuf,
    /// Data offsets and checksums of the records.
    index: RwLock<HashMap<Key, (u64, u64)>>,
    /// For appending; reads open handles of their own.
    writer: Mutex<File>,
    reader: File,
}

/// FNV-1a, 64 bits.
pub fn checksum(data: &[u8]) -> u64 {
    // Eight lanes at once would be faster; a chunk read from disk is slower still.
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The store's file name for a title file of `len` bytes: by its name,
/// letters folded (Windows names are not case sensitive), and length.
pub fn name_for(source: &Path, len: u64) -> String {
    let name = source.to_string_lossy();
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let mut key = name.clone().into_bytes();
    key.extend(len.to_le_bytes());
    let shown: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect();
    format!("{shown}-{:08x}.bcn", checksum(&key) as u32)
}

impl Store {
    /// The store in `dir` for the title file at `source`, of `len` bytes
    /// and modified at `modified` (any number that changes when it does).
    pub fn open(dir: &Path, source: &Path, len: u64, modified: u64) -> io::Result<Store> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(name_for(source, len));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let mut header = [0u8; HEADER as usize];
        let fits = file.read_exact(&mut header).is_ok()
            && header[..4] == *MAGIC
            && header[4..8] == VERSION.to_le_bytes()
            && header[8..16] == len.to_le_bytes()
            && header[16..24] == modified.to_le_bytes();
        let mut index = HashMap::new();
        let end = if fits {
            scan(&mut file, &mut index)?
        } else {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            let mut h = MAGIC.to_vec();
            h.extend(VERSION.to_le_bytes());
            h.extend(len.to_le_bytes());
            h.extend(modified.to_le_bytes());
            file.write_all(&h)?;
            HEADER
        };
        // Drop a torn tail.
        file.set_len(end)?;
        file.seek(SeekFrom::Start(end))?;
        let reader = File::open(&path)?;
        Ok(Store {
            path,
            index: RwLock::new(index),
            writer: Mutex::new(file),
            reader,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.index.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The chunks it has.
    pub fn keys(&self) -> Vec<Key> {
        self.index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }

    pub fn has(&self, key: Key) -> bool {
        self.index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&key)
    }

    /// Fills `out` (`key.len` bytes) with the chunk; false if the store does
    /// not have it, or has it damaged.
    pub fn get(&self, key: Key, out: &mut [u8]) -> bool {
        if out.len() != key.len as usize {
            return false;
        }
        let Some(&(at, sum)) = self
            .index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        else {
            return false;
        };
        if read_at(&self.reader, out, at).is_ok() && checksum(out) == sum {
            return true;
        }
        // Damaged: forgotten, so that a later `put` writes it again.
        self.index
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        false
    }

    /// Adds a chunk (once: a key it has is left as it is).
    pub fn put(&self, key: Key, data: &[u8]) -> io::Result<()> {
        if data.len() != key.len as usize || key.len > MOST {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "chunk length"));
        }
        if self.has(key) {
            return Ok(());
        }
        let sum = checksum(data);
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if self.has(key) {
            return Ok(());
        }
        let at = w.stream_position()?;
        let mut record = Vec::with_capacity(RECORD as usize + data.len());
        record.extend(key.offset.to_le_bytes());
        record.extend(key.len.to_le_bytes());
        record.extend([key.bc, 0, 0, 0]);
        record.extend(sum.to_le_bytes());
        record.extend(data);
        if let Err(e) = w.write_all(&record) {
            // Not indexed; the next record starts where this one did.
            let _ = w.set_len(at);
            let _ = w.seek(SeekFrom::Start(at));
            return Err(e);
        }
        self.index
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (at + RECORD, sum));
        Ok(())
    }
}

/// Indexes the records after the header; returns where the last whole one ends.
fn scan(file: &mut File, index: &mut HashMap<Key, (u64, u64)>) -> io::Result<u64> {
    let size = file.metadata()?.len();
    let mut at = HEADER;
    let mut r = [0u8; RECORD as usize];
    while at + RECORD <= size {
        read_at(file, &mut r, at)?;
        let offset = u64::from_le_bytes(r[..8].try_into().unwrap());
        let len = u32::from_le_bytes(r[8..12].try_into().unwrap());
        let sum = u64::from_le_bytes(r[16..24].try_into().unwrap());
        let end = at + RECORD + u64::from(len);
        if len == 0 || len > MOST || r[13..16] != [0; 3] || end > size {
            break;
        }
        index.insert(
            Key {
                offset,
                bc: r[12],
                len,
            },
            (at + RECORD, sum),
        );
        at = end;
    }
    Ok(at)
}

#[cfg(unix)]
/// Fills `out` from `file` at `at`, whatever else reads the file meanwhile.
pub fn read_at(file: &File, out: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, out, at)
}

#[cfg(windows)]
/// Fills `out` from `file` at `at`, whatever else reads the file meanwhile.
pub fn read_at(file: &File, mut out: &mut [u8], mut at: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !out.is_empty() {
        match file.seek_read(out, at) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                out = &mut out[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("victory-chunk-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    const SRC: &str = r"G:\data\ttdb\maps\ttdb_maps_0_7.ttpf";

    #[test]
    fn chunks_come_back_and_outlive_the_store() {
        let d = dir("back");
        let a = Key {
            offset: 0x1d00,
            bc: 1,
            len: 64,
        };
        let b = Key {
            offset: 0x9000,
            bc: 7,
            len: 32,
        };
        {
            let s = Store::open(&d, Path::new(SRC), 100, 7).unwrap();
            assert!(s.is_empty());
            s.put(a, &[1; 64]).unwrap();
            s.put(b, &[2; 32]).unwrap();
            s.put(a, &[9; 64]).unwrap(); // kept as it was
            assert!(s.put(Key { len: 8, ..a }, &[0; 7]).is_err());
        }
        // Found by name and length, wherever the file is.
        let s = Store::open(
            &d,
            Path::new("/mnt/game/data/ttdb/maps/TTDB_MAPS_0_7.ttpf"),
            100,
            7,
        )
        .unwrap();
        assert_eq!(s.len(), 2);
        let mut out = [0u8; 64];
        assert!(s.get(a, &mut out));
        assert_eq!(out, [1; 64]);
        let mut out = [0u8; 32];
        assert!(s.get(b, &mut out));
        assert_eq!(out, [2; 32]);
        // Another size, BC number or place is another chunk.
        assert!(!s.get(Key { len: 32, ..a }, &mut out));
        assert!(!s.get(Key { bc: 1, ..b }, &mut out));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names_are_kept_apart() {
        assert_eq!(
            name_for(Path::new(SRC), 5),
            name_for(Path::new("ttdb_maps_0_7.TTPF"), 5)
        );
        assert_ne!(name_for(Path::new(SRC), 5), name_for(Path::new(SRC), 6));
        assert_ne!(
            name_for(Path::new(SRC), 5),
            name_for(Path::new("ttdb_maps_1_7.ttpf"), 5)
        );
        assert!(name_for(Path::new(SRC), 5).starts_with("ttdb_maps_0_7.ttpf-"));
    }

    #[test]
    fn a_changed_file_begins_its_store_again() {
        let d = dir("changed");
        let k = Key {
            offset: 0,
            bc: 1,
            len: 8,
        };
        Store::open(&d, Path::new(SRC), 100, 7)
            .unwrap()
            .put(k, &[3; 8])
            .unwrap();
        assert_eq!(Store::open(&d, Path::new(SRC), 100, 7).unwrap().len(), 1);
        assert_eq!(Store::open(&d, Path::new(SRC), 100, 8).unwrap().len(), 0);
        assert_eq!(Store::open(&d, Path::new(SRC), 100, 7).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn torn_and_damaged_records_are_not_used() {
        let d = dir("torn");
        let (a, b) = (
            Key {
                offset: 0,
                bc: 1,
                len: 16,
            },
            Key {
                offset: 256,
                bc: 1,
                len: 16,
            },
        );
        let path = {
            let s = Store::open(&d, Path::new(SRC), 1, 1).unwrap();
            s.put(a, &[5; 16]).unwrap();
            s.put(b, &[6; 16]).unwrap();
            s.path().to_owned()
        };
        // The second record cut short, a byte of the first's data changed.
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(bytes.len() - 3);
        bytes[(HEADER + RECORD) as usize] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let s = Store::open(&d, Path::new(SRC), 1, 1).unwrap();
        assert_eq!(s.len(), 1);
        let mut out = [0u8; 16];
        assert!(!s.get(a, &mut out));
        assert!(!s.get(b, &mut out));
        // Both written again, after the last whole record; the later record wins.
        s.put(a, &[5; 16]).unwrap();
        s.put(b, &[6; 16]).unwrap();
        drop(s);
        let s = Store::open(&d, Path::new(SRC), 1, 1).unwrap();
        assert!(s.get(a, &mut out));
        assert_eq!(out, [5; 16]);
        assert!(s.get(b, &mut out));
        assert_eq!(out, [6; 16]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
