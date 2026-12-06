//! `victory textures`: unpacks the BCPack chunks of the title's texture
//! files (`*.ttpf`, `victory_game::rds5`) into the BCPack cache, so that
//! runs with `VICTORY_BCPACK_CACHE=1` read plain BC blocks instead of
//! unpacking them on the CPU while the title streams. Once per copy of
//! the title; goes on where it stopped (chunks the store has are skipped).
//!
//! A chunk is stored under its place in the file and the bytes its stream
//! holds ([`victory_formats::bcpack::unpacked_size`]); a request of the
//! title for another size is unpacked as before.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result};
use victory_core::chunk_store::{Key, Store, read_at};
use victory_formats::bcpack::{self, Tables};
use victory_game::rds5::{self, Packing};

pub fn run(paths: Vec<PathBuf>, jobs: Option<usize>) -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let dir = cfg.cache_subdir("bcpack")?;
    let paths = crate::default_paths(paths)?;
    let files: Vec<PathBuf> = paths
        .iter()
        .flat_map(|p| walkdir::WalkDir::new(p).into_iter().filter_map(Result::ok))
        .filter(|e| {
            e.file_type().is_file()
                && e.path()
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("ttpf"))
        })
        .map(|e| e.into_path())
        .collect();
    anyhow::ensure!(!files.is_empty(), "no .ttpf files under {paths:?}");
    let tables = Tables::builtin().map_err(|e| anyhow::anyhow!("{e}"))?;
    let jobs = crate::preparation_workers(jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get())));
    println!(
        "BCPack cache: {}; {} texture files, {jobs} workers",
        dir.display(),
        files.len()
    );
    let started = Instant::now();
    let mut total = Totals::default();
    let mut unreadable = 0;
    for path in &files {
        match one(path, &dir, &tables, jobs) {
            Ok(t) => {
                if t.chunks > 0 {
                    println!(
                        "{}: {} BCPack chunks, {} added ({:.0} MB), {} failed",
                        path.display(),
                        t.chunks,
                        t.added,
                        t.out_bytes as f64 / 1e6,
                        t.failed
                    );
                }
                total.add(&t);
            }
            Err(e) => {
                unreadable += 1;
                println!("{}: skipped: {e:#}", path.display());
            }
        }
    }
    let secs = started.elapsed().as_secs_f64();
    println!(
        "done in {secs:.0} s: {} BCPack chunks, {} added ({:.2} GB unpacked, {:.0} MB/s), {} failed",
        total.chunks,
        total.added,
        total.out_bytes as f64 / 1e9,
        total.out_bytes as f64 / 1e6 / secs.max(0.001),
        total.failed
    );
    anyhow::ensure!(
        unreadable == 0 && total.failed == 0,
        "texture cache is incomplete: {unreadable} file(s) skipped, {} chunk(s) failed. Re-run after checking the files above; cached chunks will be reused.",
        total.failed
    );
    Ok(())
}

#[derive(Default)]
struct Totals {
    chunks: usize,
    added: usize,
    failed: usize,
    out_bytes: u64,
}

impl Totals {
    fn add(&mut self, t: &Totals) {
        self.chunks += t.chunks;
        self.added += t.added;
        self.failed += t.failed;
        self.out_bytes += t.out_bytes;
    }
}

fn one(path: &Path, dir: &Path, tables: &Tables, jobs: usize) -> Result<Totals> {
    let file = File::open(path).context("opening")?;
    let meta = file.metadata()?;
    let mut head = [0u8; rds5::HEADER];
    read_at(&file, &mut head, 0).context("reading the header")?;
    let count = rds5::count(&head).context("not an RDS5 texture file")?;
    let index_len = rds5::index_len(count);
    anyhow::ensure!(index_len as u64 <= meta.len(), "the texture index is truncated");
    let mut index = vec![0u8; index_len];
    read_at(&file, &mut index, 0).context("reading the entries")?;
    let index = rds5::parse(&index, meta.len()).context("entries")?;
    let chunks: Vec<_> = index
        .chunks
        .iter()
        .filter_map(|c| match c.packing {
            Packing::BcPack(bc) => Some((c.offset, c.span, bc)),
            _ => None,
        })
        .collect();
    if chunks.is_empty() {
        return Ok(Totals::default());
    }
    // As the runtime opens it: modification time in whole seconds.
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let store = Store::open(dir, path, meta.len(), modified).context("opening its store")?;
    let had: std::collections::HashSet<(u64, u8)> =
        store.keys().iter().map(|k| (k.offset, k.bc)).collect();
    let chunks: Vec<_> = chunks
        .into_iter()
        .filter(|&(offset, _, bc)| !had.contains(&(offset, bc)))
        .collect();
    let all = index
        .chunks
        .iter()
        .filter(|c| matches!(c.packing, Packing::BcPack(_)))
        .count();
    let next = AtomicUsize::new(0);
    let (added, failed, out_bytes) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0));
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(offset, span, bc)) = chunks.get(i) else {
                        break;
                    };
                    match unpack(&file, offset, span, bc, tables) {
                        Some(data) => {
                            let key = Key {
                                offset,
                                bc,
                                len: data.len() as u32,
                            };
                            if store.put(key, &data).is_ok() {
                                added.fetch_add(1, Ordering::Relaxed);
                                out_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
                            } else {
                                failed.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        None => {
                            failed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    Ok(Totals {
        chunks: all,
        added: added.into_inner(),
        failed: failed.into_inner(),
        out_bytes: out_bytes.into_inner(),
    })
}

/// The chunk's BC blocks, or `None` if its stream does not unpack whole.
fn unpack(file: &File, offset: u64, span: u64, bc: u8, tables: &Tables) -> Option<Vec<u8>> {
    let mut src = vec![0u8; usize::try_from(span).ok()?];
    read_at(file, &mut src, offset).ok()?;
    let len = bcpack::unpacked_size(bc, &src, tables).ok()?;
    let mut out = vec![0u8; len];
    bcpack::decode(bc, &src, &mut out, tables).ok()?;
    Some(out)
}
