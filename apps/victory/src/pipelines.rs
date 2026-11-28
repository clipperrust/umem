//! `victory pipelines export <file>` and `victory pipelines import <file>`:
//! the pipelines earlier runs drew with, passed from one PC to another
//! (`victory_game::pipeline_list`: keys, shader hashes, graphics states; no
//! code of the title). Importing finds the shaders in this PC's own copy of
//! the title and adds the pipelines to the pipeline book, so that `victory
//! warm --used` (Prepare) makes them before the first run, and runs start
//! them early while the title loads.
//!
//! The book's files (in the cache folder's `pipelines`): `known-shaders.bin`
//! (stage, BLAKE3, length, container), `known-pipelines.bin` (length,
//! record), `early-pipelines.txt` (keys drawn with). Close the title first:
//! a run writes them too.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use victory_game::pipeline_list::{self, List};
use victory_shader::{Container, FourCC};

const SHADERS: &str = "known-shaders.bin";
const PIPELINES: &str = "known-pipelines.bin";
const EARLY: &str = "early-pipelines.txt";

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// The book's pipeline records.
fn records(dir: &Path) -> Vec<Vec<u8>> {
    let bytes = std::fs::read(dir.join(PIPELINES)).unwrap_or_default();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(head) = bytes.get(at..at + 4) {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(entry) = bytes.get(at + 4..at + 4 + size) else { break };
        out.push(entry.to_vec());
        at += 4 + size;
    }
    out
}

/// The hashes of the book's shaders, and where its last whole entry ends.
fn shader_hashes(dir: &Path) -> (HashSet<[u8; 32]>, u64) {
    let bytes = std::fs::read(dir.join(SHADERS)).unwrap_or_default();
    let (mut out, mut at) = (HashSet::new(), 0usize);
    while let Some(head) = bytes.get(at..at + 37) {
        let size = u32::from_le_bytes([head[33], head[34], head[35], head[36]]) as usize;
        if at + 37 + size > bytes.len() {
            break;
        }
        out.insert(head[1..33].try_into().unwrap());
        at += 37 + size;
    }
    (out, at as u64)
}

fn drawn(dir: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(dir.join(EARLY))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| l.len() == 32)
        .map(str::to_owned)
        .collect()
}

pub fn export(file: &Path, all: bool) -> Result<()> {
    let dir = folder()?;
    let records = records(&dir);
    if records.is_empty() {
        bail!(
            "no pipelines recorded in {} yet: play with the launcher first (its runs record them, VICTORY_PIPELINE_BOOK=1)",
            dir.display()
        );
    }
    let list = List::of(records.iter().map(Vec::as_slice), &drawn(&dir), all);
    std::fs::write(file, list.to_text()).with_context(|| format!("writing {}", file.display()))?;
    println!(
        "{}: {} pipelines ({} drawn with) of {} recorded; no code of the game is in it",
        file.display(),
        list.records.len(),
        list.drawn.len(),
        records.len()
    );
    Ok(())
}

/// Every shader container of the title's files under `paths`, by BLAKE3.
pub(crate) fn containers(paths: &[PathBuf]) -> Result<HashMap<[u8; 32], Vec<u8>>> {
    let mut out = HashMap::new();
    let files: Vec<PathBuf> = paths
        .iter()
        .flat_map(|p| walkdir::WalkDir::new(p).into_iter().filter_map(Result::ok))
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            name == "shaders.rpf" || name.ends_with(".exe")
        })
        .collect();
    for path in files {
        let data = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        // By its bytes as unpacked, and cut to the size its header gives (the
        // title may hand either to Direct3D).
        let mut add = |bytes: &[u8]| {
            let Ok(c) = Container::parse(bytes) else { return };
            if c.part(FourCC::DXIL).or(c.part(FourCC::ACCC)).is_none() {
                return;
            }
            let total = bytes.get(0x18..0x1c).map_or(bytes.len(), |t| u32::from_le_bytes(t.try_into().unwrap()) as usize);
            let cut = &bytes[..total.min(bytes.len())];
            for b in if cut.len() == bytes.len() { vec![bytes] } else { vec![bytes, cut] } {
                out.entry(*blake3::hash(b).as_bytes()).or_insert_with(|| b.to_vec());
            }
        };
        for r in victory_game::sgd5::records(&data) {
            if let Some(b) = r.unpack() {
                add(&b);
            }
        }
        for at in memchr::memmem::find_iter(&data, b"DXBC") {
            // Raw containers in the executable: only their own bytes.
            let total = data.get(at + 0x18..at + 0x1c).map_or(0, |t| u32::from_le_bytes(t.try_into().unwrap()) as usize);
            if let Some(bytes) = data.get(at..at + total) {
                add(bytes);
            }
        }
    }
    Ok(out)
}

pub fn import(file: &Path, paths: Vec<PathBuf>) -> Result<()> {
    let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let (list, bad) = List::parse(&text).map_err(anyhow::Error::msg)?;
    let dir = folder()?;
    std::fs::create_dir_all(&dir)?;
    let paths = crate::default_paths(paths)?;
    println!("looking for the game's shaders under {paths:?}");
    let found = containers(&paths)?;
    println!("{} shader containers in the game's files", found.len());
    let have_keys: HashSet<String> = records(&dir).iter().filter_map(|r| pipeline_list::key(r)).collect();
    let (mut have_shaders, shaders_end) = shader_hashes(&dir);
    let (mut new_shaders, mut new_pipelines) = (Vec::new(), Vec::new());
    let (mut added, mut known, mut missing) = (0, 0, 0);
    let mut added_keys = BTreeSet::new();
    for record in &list.records {
        let Some(key) = pipeline_list::key(record) else { continue };
        if have_keys.contains(&key) {
            known += 1;
            continue;
        }
        let shaders = pipeline_list::shaders(record).unwrap_or_default();
        if !shaders.iter().all(|(_, h)| have_shaders.contains(h) || found.contains_key(h)) {
            missing += 1;
            continue;
        }
        for (stage, hash) in shaders {
            if have_shaders.insert(hash) {
                let container = &found[&hash];
                new_shaders.push(stage);
                new_shaders.extend(hash);
                new_shaders.extend((container.len() as u32).to_le_bytes());
                new_shaders.extend(container);
            }
        }
        new_pipelines.extend((record.len() as u32).to_le_bytes());
        new_pipelines.extend(record);
        added_keys.insert(key);
        added += 1;
    }
    // Shaders first: a pipeline is never written before its shaders.
    append(&dir.join(SHADERS), shaders_end, &new_shaders)?;
    let pipelines_end = {
        let bytes = std::fs::read(dir.join(PIPELINES)).unwrap_or_default();
        let mut at = 0usize;
        while let Some(head) = bytes.get(at..at + 4) {
            let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
            if at + 4 + size > bytes.len() {
                break;
            }
            at += 4 + size;
        }
        at as u64
    };
    append(&dir.join(PIPELINES), pipelines_end, &new_pipelines)?;
    // The drawn keys of what this PC has now.
    let mut early = drawn(&dir);
    let before = early.len();
    let now: HashSet<String> = have_keys.iter().cloned().chain(added_keys).collect();
    early.extend(list.drawn.iter().filter(|k| now.contains(*k)).cloned());
    let part = dir.join("early-pipelines.txt.part");
    std::fs::write(&part, early.iter().cloned().collect::<Vec<_>>().join("\n"))?;
    std::fs::rename(&part, dir.join(EARLY))?;
    println!(
        "imported {added} pipelines ({} new drawn with); {known} known already; {missing} with shaders not in this copy of the game (another version?){}",
        early.len() - before,
        if bad > 0 { format!("; {bad} lines did not read") } else { String::new() }
    );
    if added > 0 {
        println!("next: Prepare (victory warm --used) makes them for this PC's GPU and driver");
    } else if missing > 0 && known == 0 {
        println!("none of its shaders are in this copy of the game: was the list made with another version?");
    }
    Ok(())
}

/// Adds `bytes` at `end` (a torn tail after the last whole entry is cut off).
fn append(path: &Path, end: u64, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(path)?;
    f.set_len(end)?;
    use std::io::Seek;
    f.seek(std::io::SeekFrom::Start(end))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}
