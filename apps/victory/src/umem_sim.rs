//! Offline placement replay using the same learner as the Windows engine.

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use victory_hle::console::Console;
use victory_umem::place::{
    Adapter, Cost, DEFAULT_IN_PLACE_BYTES, Kind, Placement, Use, can_open_in_place, cost_of,
    place_with,
};
use victory_umem::plan::{Learner, SECONDS};

const MIB: u64 = 1 << 20;

#[derive(Clone, Copy, ValueEnum)]
enum Profile {
    SeriesS,
    SeriesX,
}

#[derive(Args)]
pub(crate) struct Options {
    /// Local title PE32+ executable. The simulator reads its headers without running it.
    exe: PathBuf,
    #[arg(long, value_enum, default_value = "series-s")]
    console: Profile,
    /// Windows GPU upload budget to test. Use 0 to model a PC without GPU upload heaps.
    #[arg(long, default_value_t = 256, value_parser = clap::value_parser!(u64).range(0..=65536))]
    bar_mib: u64,
    /// Effective one-way PCIe bandwidth assumption in GB/s.
    #[arg(long, default_value_t = 16.0)]
    pcie_gbps: f64,
    /// Simulated read-once windows outside title buffers, in MiB.
    #[arg(long, default_value_t = 512, value_parser = clap::value_parser!(u64).range(0..=65536))]
    window_mib: u64,
    /// Simulated frequently read buffers, in MiB.
    #[arg(long, default_value_t = 128, value_parser = clap::value_parser!(u64).range(0..=65536))]
    hot_mib: u64,
    /// Maximum opened title memory, matching VICTORY_INPLACE_MB on Windows.
    #[arg(long, default_value_t = DEFAULT_IN_PLACE_BYTES / MIB, value_parser = clap::value_parser!(u64).range(0..=65536))]
    in_place_mib: u64,
    /// Optional local RDS5 texture packages to include in the modeled streaming workload.
    #[arg(long = "texture")]
    textures: Vec<PathBuf>,
}

struct Sample {
    start: u64,
    used: Use,
    window: bool,
}

pub(crate) fn run(options: Options) -> Result<()> {
    ensure!(
        options.pcie_gbps.is_finite() && options.pcie_gbps > 0.0,
        "PCIe bandwidth must be positive and finite"
    );
    let data = std::fs::read(&options.exe)
        .with_context(|| format!("reading {}", options.exe.display()))?;
    let image = victory_pe::ImageInfo::parse(&data).context("reading title PE32+ image")?;
    println!("File-derived inputs");
    println!(
        "  PE: {} sections, {:.1} MiB on disk, {:.1} MiB virtual image",
        image.sections.len(),
        mib(data.len() as u64),
        mib(u64::from(image.size_of_image))
    );
    drop(data);
    let texture_bytes = texture_inventory(&options.textures)?;
    let console = match options.console {
        Profile::SeriesS => Console::SeriesS,
        Profile::SeriesX => Console::SeriesX,
    };
    let (fast, standard) = console.title_memory();
    println!(
        "  {} configured title budget: {:.1} MiB",
        console.name(),
        mib((fast + standard) as u64)
    );
    let adapter = Adapter {
        bar_bytes: options.bar_mib * MIB,
        bus_gbps: options.pcie_gbps,
        ..Adapter::discrete()
    };
    println!("Simulation assumptions");
    println!("  In-place opening budget: {} MiB", options.in_place_mib);
    println!(
        "  PCIe {:.1} GB/s; GPU upload budget {} MiB",
        adapter.bus_gbps, options.bar_mib
    );
    println!(
        "  Synthetic access pattern: {} MiB read-once windows, {} MiB hot buffers, and a 174 MiB mixed-use heap",
        options.window_mib, options.hot_mib
    );
    println!(
        "  Frames read/write 1% of active dynamic regions. Hot buffers are read 8 times per updated byte."
    );
    println!(
        "  RAM and VRAM below are modeled layer buffers only. Image and title budget are reported separately."
    );
    println!(
        "\n{:<33} {:>12} {:>12} {:>12} {:>12} {:>12}",
        "Placement scenario", "RAM MiB", "VRAM MiB", "CPU MiB/f", "PCIe MiB/f", "Bus est ms/f"
    );
    for split in [false, true] {
        let workload = workload(
            options.window_mib * MIB,
            options.hot_mib * MIB,
            texture_bytes,
            split,
        );
        if !split {
            let baseline = workload
                .iter()
                .map(|s| cost_of(&adapter, &s.used, fallback(&s.used)))
                .fold(Cost::default(), |a, b| a + b);
            print_cost("Copy baseline", baseline, &adapter);
        }
        for asynchronous in [true, false] {
            let cost = replay(
                &adapter,
                &workload,
                asynchronous,
                options.in_place_mib * MIB,
            );
            let label = match (asynchronous, split) {
                (true, false) => "Learned plan, async",
                (false, false) => "Learned plan, sync",
                (true, true) => "Separate buffer scenario, async",
                (false, true) => "Separate buffer scenario, sync",
            };
            print_cost(label, cost, &adapter);
        }
    }
    println!(
        "The separate-buffer scenario models a future split of 27 MiB of constants from 147 MiB of shader-writable memory."
    );
    println!(
        "Placement assumes eligible heap openings succeed. Windows frame time and process memory must be measured in-game."
    );
    reclamation_example();
    Ok(())
}

fn reclamation_example() {
    use victory_umem::reclaim::{Entry, Lifetime, Pressure, select};

    // Synthetic scene transition. One quarter is still referenced, one
    // quarter is recent, and half has aged enough to be dropped.
    let cache = |blocks| {
        (0..blocks)
            .map(|used| Entry {
                used,
                bytes: 16 * MIB,
                local_bytes: 0,
                activity: 0,
                lifetime: match used % 4 {
                    0 => Lifetime::Busy,
                    1 => Lifetime::Recent,
                    2 => Lifetime::Idle,
                    _ => Lifetime::Expired,
                },
            })
            .collect::<Vec<_>>()
    };
    let windows = cache(128);
    let staging = cache(32);
    println!(
        "\nSynthetic cache sweep (2,048 MiB windows, 512 MiB staging, half protected or recent)"
    );
    for pressure in [Pressure::Normal, Pressure::Low, Pressure::Critical] {
        let policy = pressure.policy();
        let windows = select(&windows, policy.windows, 0);
        let staging = select(&staging, policy.staging, 0);
        println!(
            "  {pressure:?}: {:.0} MiB selected for release, {:.0} MiB retained",
            mib(windows.reclaimed + staging.reclaimed),
            mib(windows.remaining + staging.remaining),
        );
    }
}

fn texture_inventory(paths: &[PathBuf]) -> Result<u64> {
    use std::fs::File;
    use victory_core::chunk_store::read_at;
    use victory_game::rds5;
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    for path in paths {
        let canonical = path
            .canonicalize()
            .with_context(|| format!("opening {}", path.display()))?;
        if !seen.insert(canonical) {
            continue;
        }
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut head = [0u8; rds5::HEADER];
        read_at(&file, &mut head, 0).with_context(|| format!("reading {}", path.display()))?;
        let count = rds5::count(&head)
            .with_context(|| format!("invalid RDS5 header in {}", path.display()))?;
        let len = rds5::index_len(count);
        ensure!(
            len as u64 <= size && len <= 16 * MIB as usize,
            "truncated or oversized RDS5 index in {}",
            path.display()
        );
        let mut table = vec![0; len];
        read_at(&file, &mut table, 0)?;
        let index = rds5::parse(&table, size).context("invalid RDS5 index")?;
        total = total
            .checked_add(index.unpacked)
            .context("texture inventory exceeds addressable size")?;
    }
    println!(
        "  RDS5 texture packages: {}, {:.1} MiB unpacked inventory",
        seen.len(),
        mib(total)
    );
    if total != 0 {
        println!(
            "  Texture scenario assumes the supplied inventory is resident together, with 1% updated per frame."
        );
    }
    Ok(total)
}

fn workload(windows: u64, hot: u64, textures: u64, split: bool) -> Vec<Sample> {
    let mut samples = Vec::new();
    let mut start = 0x1_0000_0000;
    let mut add = |kind, bytes: u64, reads, gpu_writes, window| {
        if bytes == 0 {
            return;
        }
        let cpu_written = bytes.div_ceil(100);
        samples.push(Sample {
            start,
            used: Use {
                kind,
                bytes,
                cpu_written,
                gpu_read: cpu_written * reads,
                gpu_writes,
                cpu_reads: gpu_writes,
            },
            window,
        });
        start += bytes.next_multiple_of(1 << 16);
    };
    for (mut bytes, window) in [(windows, true), (hot, false)] {
        while bytes != 0 {
            let size = bytes.min(16 * MIB);
            add(
                Kind::Buffer,
                size,
                if window { 1 } else { 8 },
                false,
                window,
            );
            bytes -= size;
        }
    }
    if split {
        add(Kind::Buffer, 27 * MIB, 1, false, false);
        add(Kind::Buffer, 147 * MIB, 1, true, false);
    } else {
        add(Kind::Buffer, 174 * MIB, 1, true, false);
    }
    add(Kind::TiledTexture, textures, 1, false, false);
    samples
}

fn fallback(used: &Use) -> Placement {
    if used.kind == Kind::TiledTexture {
        Placement::Converted
    } else {
        Placement::Copy
    }
}

fn replay(
    adapter: &Adapter,
    samples: &[Sample],
    asynchronous: bool,
    mut in_place_room: u64,
) -> Cost {
    let uses: Vec<_> = samples.iter().map(|s| s.used).collect();
    let placements = place_with(adapter, &uses, |i| {
        can_open_in_place(asynchronous, samples[i].window)
    });
    let mut learner = Learner::default();
    for _ in 0..SECONDS {
        for (sample, &placement) in samples.iter().zip(&placements) {
            learner.note(sample.start, sample.used.bytes, &sample.used, placement);
        }
    }
    let plan = learner.decide_for(SECONDS, adapter);
    samples
        .iter()
        .map(|sample| {
            let placement = plan
                .get(sample.start, sample.used.bytes)
                .unwrap_or_else(|| fallback(&sample.used));
            let placement = if placement == Placement::InPlace {
                match in_place_room.checked_sub(sample.used.bytes) {
                    Some(left) => {
                        in_place_room = left;
                        placement
                    }
                    None => fallback(&sample.used),
                }
            } else {
                placement
            };
            cost_of(adapter, &sample.used, placement)
        })
        .fold(Cost::default(), |a, b| a + b)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / MIB as f64
}

fn print_cost(label: &str, cost: Cost, adapter: &Adapter) {
    println!(
        "{label:<33} {:>12.1} {:>12.1} {:>12.2} {:>12.2} {:>12.3}",
        mib(cost.ram_extra),
        mib(cost.card),
        mib(cost.cpu_copied),
        mib(cost.bus),
        cost.bus_ms(adapter)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_keeps_writable_memory_and_respects_failed_openings() {
        let adapter = Adapter {
            bar_bytes: 256 * MIB,
            ..Adapter::discrete()
        };
        let samples = workload(512 * MIB, 128 * MIB, 16 * MIB, false);
        let planned = replay(&adapter, &samples, true, DEFAULT_IN_PLACE_BYTES);
        assert_eq!(planned.ram_extra, (174 + 16) * MIB);
        let without_openings = replay(&adapter, &samples, true, 0);
        assert_eq!(without_openings.ram_extra, (512 + 174 + 16) * MIB);
        let no_bar = replay(&Adapter::discrete(), &samples, true, 0);
        assert_eq!(no_bar.ram_extra, (814 + 16) * MIB);
        let split = workload(512 * MIB, 128 * MIB, 16 * MIB, true);
        assert_eq!(
            replay(&adapter, &split, true, DEFAULT_IN_PLACE_BYTES).ram_extra,
            (147 + 16) * MIB
        );
    }
}
