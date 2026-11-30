//! One frame's D3D12 work recorded and run again, to find out what it costs
//! the card and to try changes on it in seconds (docs/replay.md).
//!
//! `record` hooks the host's D3D12 objects (`hook`) and keeps what a frame
//! needs; `snap` writes one frame down; `play` runs it. `wire` is what a
//! capture holds, `pso` pipeline descriptions, `states` the states textures
//! are in, `edit` the experiments, `gpu` helpers.

#[cfg(windows)]
mod edit;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod hook;
#[cfg(windows)]
pub mod play;
#[cfg(windows)]
mod pso;
#[cfg(windows)]
pub mod record;
#[cfg(windows)]
mod snap;
#[cfg(windows)]
mod states;
#[cfg_attr(not(windows), allow(dead_code))]
mod wire;
mod geometry;
#[cfg(any(windows, test))]
mod picture_diff;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

/// Locate a capture folder, or the latest capture with `frame.bin` inside a session.
pub fn find(folder: &Path) -> Result<PathBuf> {
    if folder.join("frame.bin").exists() {
        return Ok(folder.to_owned());
    }
    let mut best: Option<(u32, PathBuf)> = None;
    for entry in std::fs::read_dir(folder)
        .with_context(|| format!("{}", folder.display()))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(n) = name.strip_prefix("capture-").and_then(|n| n.parse().ok()) else {
            continue;
        };
        if entry.path().join("frame.bin").exists() && best.as_ref().is_none_or(|b| b.0 < n) {
            best = Some((n, entry.path()));
        }
    }
    best.map(|b| b.1)
        .ok_or_else(|| anyhow!("no capture (frame.bin) in {}", folder.display()))
}

/// Inspect capture metadata on any host, without loading shaders or GPU resources.
pub fn summary(folder: &Path) -> Result<String> {
    use std::fmt::Write as _;
    use wire::{Cmd, Frame, MISSING};

    let path = find(folder)?.join("frame.bin");
    let frame = Frame::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let counts = frame
        .lists
        .iter()
        .enumerate()
        .map(|(i, list)| {
            Cmd::all(&list.commands.0)
                .map(|cmds| cmds.len())
                .with_context(|| format!("reading list {i}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut commands = 0usize;
    let mut missing = 0usize;
    for (submit, item) in frame.submits.iter().enumerate() {
        for &list in &item.lists {
            if list == MISSING {
                missing += 1;
            } else {
                commands += counts.get(list as usize).with_context(|| {
                    format!("submission {submit} refers to missing list {list}")
                })?;
            }
        }
    }
    let mut out = format!(
        "Adapter: {} (vendor {:#06x}, device {:#06x})\nSubmissions: {}, recorded lists: {}, missing list references: {missing}\nSubmitted commands: {commands}\nResources: {}, pipelines: {}, shader blobs: {}\n",
        frame.adapter,
        frame.vendor,
        frame.device,
        frame.submits.len(),
        frame.lists.len(),
        frame.resources.len(),
        frame.pipelines.len(),
        frame.codes.len()
    );
    for (index, present) in frame.presents.iter().enumerate() {
        let _ = writeln!(
            out,
            "Present {}: {}x{} after {} submissions",
            index + 1,
            present.width,
            present.height,
            present.submits
        );
    }
    for note in &frame.notes {
        let _ = writeln!(out, "Recorder note: {note}");
    }
    Ok(out)
}

/// Audit input-assembler command metadata on any host.
pub fn geometry_summary(folder: &Path) -> Result<String> {
    let path = find(folder)?.join("frame.bin");
    let frame = wire::Frame::read(&path).with_context(|| format!("reading {}", path.display()))?;
    geometry::report(&frame)
}
