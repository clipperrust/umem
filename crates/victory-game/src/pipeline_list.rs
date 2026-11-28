//! A pipeline list to pass from one PC to another, so that a PC's first run
//! need not compile every pipeline as it is first drawn: the pipelines earlier
//! runs drew with, as the pipeline book keeps them (`victory-gpu`'s
//! `pipeline::known`), without any of the title's code. A pipeline record
//! names its shaders by the BLAKE3 of the title's own shader container; the
//! PC that takes the list finds those containers in its own copy of the
//! title (`shaders.rpf`, the executable) and translates them itself.
//!
//! The list holds nothing of a GPU or a driver: one list serves NVIDIA and
//! AMD PCs alike; each makes its own driver pipelines (`victory warm`).
//!
//! ```text
//! victory pipeline list 1
//! E <key>           a pipeline drawn with (32 hex digits)
//! P <record>        a pipeline record of the book, hex
//! ```
//!
//! A record: the key (16 bytes), the shader count, per shader its stage (one
//! byte) and the container's BLAKE3 (32 bytes), then whether a graphics state
//! follows and the state.

use std::collections::BTreeSet;

const HEAD: &str = "victory pipeline list 1";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct List {
    /// Keys of the pipelines drawn with.
    pub drawn: BTreeSet<String>,
    /// Pipeline records.
    pub records: Vec<Vec<u8>>,
}

/// A record's key, as hex (as the early list has it).
pub fn key(record: &[u8]) -> Option<String> {
    Some(record.get(..16)?.iter().map(|b| format!("{b:02x}")).collect())
}

/// A record's shaders: stage and container hash; `None` if it does not read.
pub fn shaders(record: &[u8]) -> Option<Vec<(u8, [u8; 32])>> {
    let count = usize::from(*record.get(16)?);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = 17 + 33 * i;
        let head = record.get(at..at + 33)?;
        out.push((head[0], head[1..].try_into().ok()?));
    }
    // A graphics flag must follow the shaders.
    record.get(17 + 33 * count)?;
    Some(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

impl List {
    /// The list of `records` drawn with (their keys in `drawn`); every record
    /// with `all`.
    pub fn of<'a>(records: impl IntoIterator<Item = &'a [u8]>, drawn: &BTreeSet<String>, all: bool) -> List {
        let records: Vec<Vec<u8>> = records
            .into_iter()
            .filter(|r| shaders(r).is_some() && key(r).is_some_and(|k| all || drawn.contains(&k)))
            .map(<[u8]>::to_vec)
            .collect();
        let keys: BTreeSet<String> = records.iter().filter_map(|r| key(r)).collect();
        List { drawn: drawn.intersection(&keys).cloned().collect(), records }
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{HEAD}\n");
        for k in &self.drawn {
            out.push_str(&format!("E {k}\n"));
        }
        for r in &self.records {
            out.push_str(&format!("P {}\n", hex(r)));
        }
        out
    }

    /// A list's text; `Err` if it is no list. Lines that do not read are
    /// passed over and counted.
    pub fn parse(text: &str) -> Result<(List, usize), &'static str> {
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(HEAD) {
            return Err("not a VIctory pipeline list");
        }
        let (mut list, mut bad) = (List::default(), 0);
        for line in lines {
            let line = line.trim();
            match line.split_once(' ') {
                Some(("E", k)) if k.len() == 32 && unhex(k).is_some() => {
                    list.drawn.insert(k.to_ascii_lowercase());
                }
                Some(("P", r)) => match unhex(r).filter(|r| shaders(r).is_some()) {
                    Some(r) => list.records.push(r),
                    None => bad += 1,
                },
                _ if line.is_empty() => {}
                _ => bad += 1,
            }
        }
        Ok((list, bad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: u8, shaders: &[(u8, u8)], graphics: &[u8]) -> Vec<u8> {
        let mut r = vec![key; 16];
        r.push(shaders.len() as u8);
        for &(stage, h) in shaders {
            r.push(stage);
            r.extend([h; 32]);
        }
        r.extend(graphics);
        r
    }

    #[test]
    fn a_list_names_shaders_by_hash_and_carries_no_code() {
        let a = record(1, &[(0, 0xaa), (1, 0xbb)], &[1, 9, 9, 9]);
        let b = record(2, &[(5, 0xcc)], &[0]);
        let drawn: BTreeSet<String> = [key(&a).unwrap(), "ff".repeat(16)].into_iter().collect();
        let list = List::of([a.as_slice(), b.as_slice()], &drawn, false);
        // Only what was drawn with, and only keys it has records of.
        assert_eq!(list.records, std::slice::from_ref(&a));
        assert_eq!(list.drawn, [key(&a).unwrap()].into_iter().collect());
        assert_eq!(shaders(&a).unwrap(), [(0, [0xaa; 32]), (1, [0xbb; 32])]);
        let (back, bad) = List::parse(&list.to_text()).unwrap();
        assert_eq!((back, bad), (list, 0));
        let all = List::of([a.as_slice(), b.as_slice()], &drawn, true);
        assert_eq!(all.records.len(), 2);
    }

    #[test]
    fn what_does_not_read_is_passed_over() {
        assert!(List::parse("something else\n").is_err());
        let good = record(3, &[(1, 0x11)], &[0]);
        let text = format!("{HEAD}\nE {}\nP {}\nP 0102\nP zz\nE short\n\n", key(&good).unwrap(), hex(&good));
        let (list, bad) = List::parse(&text).unwrap();
        assert_eq!(list.records, [good]);
        assert_eq!(bad, 3);
        // A record cut before its graphics flag does not read.
        assert!(shaders(&record(4, &[(1, 2)], &[])).is_none());
    }
}
