use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use victory_pe::{FunctionRange, FunctionTable};

const PREFIX: &str = "caller census ";
const LEGACY_ROWS: usize = 80;
const MAX_ROWS: usize = 144;

#[derive(Default)]
struct Evidence {
    hash: Option<blake3::Hash>,
    snapshot: Option<Snapshot>,
}

struct Snapshot {
    expected_rows: usize,
    every: u64,
    boundary_every: Option<u64>,
    dropped: u64,
    boundary_dropped: u64,
    sites: Vec<Site>,
}

struct Site {
    samples: u64,
    operation: String,
    caller: u32,
    parent: u32,
}

impl Snapshot {
    fn header(line: &str) -> Option<Self> {
        let (_, fields) = line.rsplit_once(')')?;
        let mut plain;
        let fields = if fields.contains("\x1b[") {
            // Tracing styles the field names and equals signs even in saved logs.
            let mut pieces = fields.split("\x1b[");
            plain = pieces.next()?.to_owned();
            for piece in pieces {
                plain.push_str(piece.split_once('m')?.1);
            }
            plain.as_str()
        } else {
            fields
        };
        let get = |name| {
            fields.split_whitespace().find_map(|word| {
                let (key, value) = word.split_once('=')?;
                (key == name).then(|| value.parse::<u64>().ok()).flatten()
            })
        };
        let expected_rows =
            get("rows").or_else(|| get("kept").map(|kept| kept.min(LEGACY_ROWS as u64)))?;
        Some(Self {
            expected_rows: usize::try_from(expected_rows).ok()?,
            every: get("every")?,
            boundary_every: get("boundary_every"),
            dropped: get("dropped").unwrap_or_default(),
            boundary_dropped: get("boundary_dropped").unwrap_or_default(),
            sites: Vec::new(),
        })
    }
}

impl Site {
    fn parse(line: &str) -> Option<Self> {
        let [samples, operation, caller, "<-", parent] =
            line.split_whitespace().collect::<Vec<_>>()[..]
        else {
            return None;
        };
        let rva = |word: &str| u32::from_str_radix(word.strip_prefix("+0x")?, 16).ok();
        Some(Self {
            samples: samples.parse().ok()?,
            operation: operation.to_owned(),
            caller: rva(caller)?,
            parent: rva(parent)?,
        })
    }
}

impl Evidence {
    fn from_path(path: &Path) -> Result<Self> {
        let mut evidence = Self::default();
        if path.is_dir() {
            evidence.read_path(&path.join("log.txt"))?;
            evidence.read_path(&path.join("output.txt"))?;
        } else {
            evidence.read_path(path)?;
        }
        Ok(evidence)
    }

    fn read_path(&mut self, path: &Path) -> Result<()> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        self.read(BufReader::new(file))
            .with_context(|| format!("reading {}", path.display()))
    }

    fn read(&mut self, reader: impl BufRead) -> Result<()> {
        let mut pending = None::<Snapshot>;
        for line in reader.split(b'\n') {
            let line = line?;
            let text = String::from_utf8_lossy(&line);
            if let Some(build) = text.trim().strip_prefix("build ")
                && let Some((_, hash)) = build.rsplit_once('(')
                && let Some(hash) = hash.strip_suffix(')')
                && let Ok(hash) = blake3::Hash::from_hex(hash)
            {
                ensure!(
                    self.hash.is_none_or(|previous| previous == hash),
                    "report contains multiple title builds"
                );
                self.hash = Some(hash);
            }
            let Some((_, message)) = text.split_once(PREFIX) else {
                continue;
            };
            if message.starts_with('(') {
                self.keep_complete(pending.take());
                pending = Snapshot::header(message);
            } else if let Some(snapshot) = &mut pending
                && let Some(site) = Site::parse(message)
                && snapshot.sites.len() < MAX_ROWS
            {
                snapshot.sites.push(site);
            }
        }
        self.keep_complete(pending);
        Ok(())
    }

    fn keep_complete(&mut self, snapshot: Option<Snapshot>) {
        if let Some(snapshot) = snapshot
            && !snapshot.sites.is_empty()
            && snapshot.sites.len() >= snapshot.expected_rows
        {
            self.snapshot = Some(snapshot);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Caller {
    Range(FunctionRange),
    Unresolved(u32),
    Missing,
}

impl Caller {
    fn resolve(table: &FunctionTable, rva: u32) -> Self {
        if rva == 0 {
            Self::Missing
        } else if let Some(range) = table.caller_at(rva) {
            Self::Range(range)
        } else {
            Self::Unresolved(rva)
        }
    }
}

impl std::fmt::Display for Caller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Range(range) => write!(f, "{:#x}..{:#x}", range.start, range.end),
            Self::Unresolved(rva) => write!(f, "unresolved return RVA {rva:#x}"),
            Self::Missing => f.write_str("no second title frame"),
        }
    }
}

pub fn run(executable: &Path, report: &Path) -> Result<()> {
    let evidence = Evidence::from_path(report)?;
    let expected = evidence.hash.context("The report has no title build hash. Export the full launcher report or use the session folder.")?;
    let snapshot = evidence.snapshot.context("No complete caller census in the report. Enable Graphics and allocator census and record at least two minutes of gameplay.")?;
    let image =
        fs::read(executable).with_context(|| format!("reading {}", executable.display()))?;
    ensure!(
        blake3::hash(&image) == expected,
        "The executable does not match the report's title build hash ({expected})."
    );
    let table = FunctionTable::parse(&image).context("reading the title's x64 function ranges")?;
    drop(image);

    println!("Title image BLAKE3 {expected}");
    println!(
        "Latest complete census: {} logged site pairs, one sample per {} list calls, {} dropped list samples.",
        snapshot.sites.len(),
        snapshot.every,
        snapshot.dropped
    );
    if let Some(every) = snapshot.boundary_every {
        println!(
            "Explicit closes and submits: one sample per {every} calls of each kind, {} dropped boundary samples.",
            snapshot.boundary_dropped
        );
    }
    println!("Rows are ranked within each operation. RVAs are relative to the original image.");

    let mut groups = BTreeMap::new();
    for site in snapshot.sites {
        let order = match site.operation.as_str() {
            "list_close" => 0,
            "queue_submit" => 1,
            _ => 2,
        };
        let key = (
            order,
            site.operation,
            Caller::resolve(&table, site.caller),
            Caller::resolve(&table, site.parent),
        );
        let total = groups.entry(key).or_insert(0u64);
        *total = total.saturating_add(site.samples);
    }
    let mut rows: Vec<_> = groups.into_iter().collect();
    rows.sort_unstable_by(|(a, a_count), (b, b_count)| {
        (&a.0, &a.1)
            .cmp(&(&b.0, &b.1))
            .then(b_count.cmp(a_count))
            .then(a.cmp(b))
    });
    for ((_, operation, caller, parent), samples) in rows {
        println!("{operation:<22} {samples:>8}  {caller} <- {parent}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_latest_complete_cumulative_census() {
        let report = concat!(
            "INFO caller census (list calls) kept=1 every=256\n",
            "INFO caller census 1 draw +0x1018 <- +0x0000\n",
            "INFO caller census (list calls) \x1b[3mrows\x1b[0m\x1b[2m=\x1b[0m2 every=256 boundary_every=16 dropped=4\n",
            "INFO caller census 26 queue_submit +0x3010 <- +0x4002\n",
            "INFO unrelated line\n",
            "INFO caller census 12 draw +0x1018 <- +0x0000\n",
            "INFO caller census (list calls) rows=2 every=256 boundary_every=16\n",
            "INFO caller census 30 queue_submit +0x3010 <- +0x4002\n",
        );
        let mut evidence = Evidence::default();
        evidence.read(report.as_bytes()).unwrap();
        let snapshot = evidence.snapshot.unwrap();
        assert_eq!(snapshot.boundary_every, Some(16));
        assert_eq!(snapshot.dropped, 4);
        assert_eq!(
            snapshot
                .sites
                .iter()
                .map(|site| site.samples)
                .collect::<Vec<_>>(),
            [26, 12]
        );
        assert_eq!(snapshot.sites[0].operation, "queue_submit");
        assert_eq!(snapshot.sites[0].caller, 0x3010);
        assert_eq!(snapshot.sites[1].parent, 0);
    }

    #[test]
    fn accepts_a_build_hash_from_the_launcher_output_and_rejects_mixed_builds() {
        let first = blake3::hash(b"first fixture");
        let second = blake3::hash(b"second fixture");
        let mut evidence = Evidence::default();
        evidence
            .read(format!("--- Game output ---\nbuild          unknown ({first})\r\n").as_bytes())
            .unwrap();
        assert_eq!(evidence.hash, Some(first));
        assert!(
            evidence
                .read(format!("build          unknown ({second})\n").as_bytes())
                .is_err()
        );
    }
}
