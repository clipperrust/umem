//! Read the frame meter and unified-memory diagnostics from two local sessions.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, ensure};

#[derive(Default)]
struct Run {
    intervals_ms: Vec<f64>,
    frame_windows: Vec<f64>,
    preparing_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    private_mb: Vec<f64>,
    dedicated_mb: Vec<f64>,
    shared_mb: Vec<f64>,
    shadow: usize,
    memory_samples: usize,
    startup_private: Option<f64>,
    process_peak: Option<f64>,
    working_peak: Option<f64>,
    physical_total: Option<f64>,
    physical_low: Option<f64>,
    commit_peak: Option<f64>,
    commit_low: Option<f64>,
    faults_peak: Option<f64>,
    umem_in_place_peak: Option<f64>,
    umem_upload_peak: Option<f64>,
    copy_bytes_peak: Option<f64>,
    window_bytes_peak: Option<f64>,
    snapshot_reserve_peak: Option<f64>,
    texture_staging_peak: Option<f64>,
    placement: Option<[u64; 4]>,
}

const INTERVALS: &str = "frame intervals (us):";
const PLACEMENT: &str = "unified memory placed by the plan so far: in place ";

fn number_before(line: &str, boundary: &str) -> Option<f64> {
    let (prefix, _) = line.split_once(boundary)?;
    nonnegative(
        prefix
            .split_whitespace()
            .next_back()?
            .trim_start_matches('('),
    )
}

fn nonnegative(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn placement(line: &str) -> Option<[u64; 4]> {
    let (_, counts) = line.split_once(PLACEMENT)?;
    let (in_place, bar) = counts.split_once(" asked, in the BAR ")?;
    let (placed, asked) = in_place.split_once(" of ")?;
    let (placed_bar, asked_bar) = bar.split_once(" of ")?;
    Some([
        placed.parse().ok()?,
        asked.parse().ok()?,
        placed_bar.parse().ok()?,
        asked_bar.strip_suffix(" asked")?.parse().ok()?,
    ])
}

fn field(line: &str, key: &str) -> Option<f64> {
    line.split_whitespace().find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (name == key).then(|| nonnegative(value)).flatten()
    })
}

fn record(slot: &mut Option<f64>, sample: Option<f64>, compare: impl Fn(f64, f64) -> f64) {
    if let Some(value) = sample {
        *slot = Some(slot.map_or(value, |prior| compare(prior, value)));
    }
}

fn summarize(source: impl BufRead, skip_windows: usize) -> Result<Run> {
    let mut run = Run::default();
    let (mut interval_windows, mut meter_windows) = (0, 0);
    for line in source.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end();
        if let Some((_, intervals)) = line.split_once(INTERVALS) {
            interval_windows += 1;
            if interval_windows > skip_windows {
                run.intervals_ms.extend(
                    intervals
                        .split_whitespace()
                        .filter_map(nonnegative)
                        .map(|us| us / 1000.0),
                );
            }
        }
        // The meter logs one average for each reporting window.
        if line.contains(" fps, ")
            && let Some(ms) = number_before(line, " ms/frame (")
        {
            meter_windows += 1;
            if meter_windows > skip_windows {
                run.frame_windows.push(ms);
                run.preparing_ms.extend(number_before(line, " preparing:"));
                run.gpu_ms.extend(number_before(line, " on the GPU;"));
            }
        }
        if let Some((_, sample)) = line.split_once("memory test sample: ")
            && let Some(private) = field(sample, "private_mib")
        {
            run.memory_samples += 1;
            run.private_mb.push(private);
            if field(sample, "frames") == Some(0.0) {
                record(&mut run.startup_private, Some(private), f64::max);
            }
            record(
                &mut run.process_peak,
                field(sample, "peak_private_mib"),
                f64::max,
            );
            record(
                &mut run.working_peak,
                field(sample, "peak_working_mib"),
                f64::max,
            );
            record(
                &mut run.physical_total,
                field(sample, "physical_total_mib"),
                f64::max,
            );
            record(
                &mut run.physical_low,
                field(sample, "physical_free_mib"),
                f64::min,
            );
            record(&mut run.commit_peak, field(sample, "commit_mib"), f64::max);
            record(
                &mut run.commit_low,
                field(sample, "commit_free_mib"),
                f64::min,
            );
            record(
                &mut run.faults_peak,
                field(sample, "faults_total"),
                f64::max,
            );
        }
        if let Some((_, sample)) = line.split_once("unified memory actual placement") {
            record(
                &mut run.umem_in_place_peak,
                field(sample, "peak_in_place_mib"),
                f64::max,
            );
            record(
                &mut run.umem_upload_peak,
                field(sample, "peak_gpu_upload_mib"),
                f64::max,
            );
        }
        if let Some((_, memory)) = line.split_once("memory: ") {
            run.private_mb
                .extend(number_before(memory, " MB private ("));
            for (peak, end) in [
                (&mut run.copy_bytes_peak, " MB, of them "),
                (&mut run.window_bytes_peak, " MB; snapshot buffers kept:"),
                (&mut run.snapshot_reserve_peak, " MB; staging of textures:"),
            ] {
                record(peak, number_before(memory, end), f64::max);
            }
            if let Some((_, staging)) = memory.split_once("staging of textures: ") {
                record(
                    &mut run.texture_staging_peak,
                    number_before(staging, " MB, "),
                    f64::max,
                );
            }
        }
        if let Some((_, groups)) = line.split_once("video memory as the system counts it, ")
            && let Some((dedicated, shared)) =
                groups.split_once("; the PC's shared with the card: ")
        {
            let current_usage = |group: &str| {
                let (_, usage) = group.split_once(", in use ")?;
                nonnegative(usage.split_once(" MB,")?.0)
            };
            run.dedicated_mb.extend(current_usage(dedicated));
            run.shared_mb.extend(current_usage(shared));
        }
        if line.contains("unified memory shadow (") {
            run.shadow += 1;
        }
        if let Some(counts) = placement(line) {
            run.placement = Some(counts);
        }
    }
    ensure!(
        interval_windows > 0
            || meter_windows > 0
            || !run.private_mb.is_empty()
            || !run.dedicated_mb.is_empty()
            || run.shadow > 0
            || run.placement.is_some(),
        "no frame, memory or placement measurements found"
    );
    run.intervals_ms.sort_unstable_by(f64::total_cmp);
    Ok(run)
}

fn read(path: &Path, skip_windows: usize) -> Result<Run> {
    let log = if path.is_dir() {
        path.join("log.txt")
    } else {
        path.to_owned()
    };
    let file = File::open(&log).with_context(|| format!("opening {}", log.display()))?;
    summarize(BufReader::new(file), skip_windows)
        .with_context(|| format!("reading {}", log.display()))
}

fn mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

fn peak(values: &[f64]) -> Option<f64> {
    values.iter().copied().reduce(f64::max)
}

fn percentile(sorted: &[f64], percent: usize) -> Option<f64> {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
}

impl Run {
    fn metrics(&self) -> [(&'static str, Option<f64>); 22] {
        [
            (
                "Present interval median (ms)",
                percentile(&self.intervals_ms, 50),
            ),
            (
                "Present interval p95 (ms)",
                percentile(&self.intervals_ms, 95),
            ),
            (
                "Present interval p99 (ms)",
                percentile(&self.intervals_ms, 99),
            ),
            ("Frame window average (ms)", mean(&self.frame_windows)),
            ("Preparing, window average (ms)", mean(&self.preparing_ms)),
            ("GPU meter, window average (ms)", mean(&self.gpu_ms)),
            ("Peak sampled private memory (MiB)", peak(&self.private_mb)),
            ("Peak sampled local VRAM (MiB)", peak(&self.dedicated_mb)),
            ("Peak sampled shared VRAM (MiB)", peak(&self.shared_mb)),
            ("Installed usable physical RAM (MiB)", self.physical_total),
            ("Lowest system free RAM (MiB)", self.physical_low),
            ("Pre-frame sampled private peak (MiB)", self.startup_private),
            ("Process peak commit (MiB)", self.process_peak),
            ("Process peak working set (MiB)", self.working_peak),
            ("Peak sampled system commit (MiB)", self.commit_peak),
            ("Lowest system commit headroom (MiB)", self.commit_low),
            ("UMEM peak in-place bytes (MiB)", self.umem_in_place_peak),
            ("UMEM peak GPU upload bytes (MiB)", self.umem_upload_peak),
            ("Peak tracked host copies (MiB)", self.copy_bytes_peak),
            (
                "Peak windows within those copies (MiB)",
                self.window_bytes_peak,
            ),
            ("Peak snapshot reserve (MiB)", self.snapshot_reserve_peak),
            (
                "Peak tracked texture staging (MiB)",
                self.texture_staging_peak,
            ),
        ]
    }

    fn counts(&self, out: &mut String, label: &str) {
        let _ = writeln!(
            out,
            "{label}: {} present intervals, {} frame windows, {} private memory samples, {} local VRAM samples, {} shadow reports",
            self.intervals_ms.len(),
            self.frame_windows.len(),
            self.private_mb.len(),
            self.dedicated_mb.len(),
            self.shadow,
        );
        if self.memory_samples != 0 {
            let _ = writeln!(
                out,
                "{label}: {} clock-based memory samples, highest process page-fault count {} (includes soft faults)",
                self.memory_samples,
                self.faults_peak
                    .map_or_else(|| "unavailable".into(), |n| format!("{n:.0}"))
            );
        }
        if let Some([placed, asked, bar, asked_bar]) = self.placement {
            let _ = writeln!(
                out,
                "{label} final placement counters: in place {placed}/{asked}, in BAR {bar}/{asked_bar}"
            );
        }
    }
}

pub fn report(baseline: &Path, candidate: Option<&Path>, skip_windows: usize) -> Result<String> {
    let baseline = read(baseline, skip_windows)?;
    let candidate = candidate.map(|path| read(path, skip_windows)).transpose()?;
    let mut out = String::new();
    let display = |n: Option<f64>| n.map_or_else(|| "—".into(), |n| format!("{n:.2}"));
    if let Some(candidate) = &candidate {
        let _ = writeln!(
            out,
            "{:<37} {:>10} {:>10} {:>10}",
            "Metric", "Baseline", "Candidate", "Change"
        );
        for ((label, a), (_, b)) in baseline.metrics().into_iter().zip(candidate.metrics()) {
            let change = match (a, b) {
                (Some(a), Some(b)) if a > 0.0 => format!("{:+.1}%", (b / a - 1.0) * 100.0),
                _ => "—".into(),
            };
            let _ = writeln!(
                out,
                "{label:<37} {:>10} {:>10} {change:>10}",
                display(a),
                display(b)
            );
        }
    } else {
        for (label, value) in baseline.metrics() {
            let _ = writeln!(out, "{label:<37} {:>10}", display(value));
        }
    }
    baseline.counts(&mut out, "Baseline");
    if let Some(candidate) = candidate {
        candidate.counts(&mut out, "Candidate");
    }
    if skip_windows > 0 {
        let _ = writeln!(
            out,
            "Skipped the first {skip_windows} frame windows per run for timing. Memory peaks cover the full logs."
        );
    }
    let _ = writeln!(
        out,
        "— means no comparable measurement. GPU meter averages include VIctory's work."
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_frame_meter_memory_and_placement_lines() {
        let log = concat!(
            "\x1b[32m INFO\x1b[0m victory_gpu::host: frame intervals (us): 10000 20000 500000\r\n",
            "INFO victory_gpu::host: 30.0 fps, 33.3 ms/frame (24.2 preparing: copies 3.1 ms 4.2 MB, textures 1.2 ms 3.4 MB; 18.1 on the GPU; 0.1 copying back 0.0 MB), 1 draws/frame\n",
            "INFO memory: 13000 MB private (12000 MB of it in memory); host copies of title memory: 50 alive 900 MB, of them 10 windows outside buffers 300 MB; snapshot buffers kept: 5 reserving 256 MB; staging of textures: 11 alive 75 MB, 4 kept by their texture\n",
            "INFO video memory as the system counts it, with the memory line: the card's own: budget 24000 MB, in use 5000 MB, 400 MB reserved; the PC's shared with the card: budget 16000 MB, in use 1000 MB, 0 MB reserved\n",
            "INFO unified memory shadow (discrete, 30.0 frames/s over 10 s): modeled savings\n",
            "INFO unified memory placed by the plan so far: in place 3 of 5 asked, in the BAR 2 of 4 asked\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        assert_eq!(percentile(&run.intervals_ms, 95), Some(500.0));
        assert_eq!(mean(&run.preparing_ms), Some(24.2));
        assert_eq!(mean(&run.gpu_ms), Some(18.1));
        assert_eq!(peak(&run.private_mb), Some(13000.0));
        assert_eq!(peak(&run.dedicated_mb), Some(5000.0));
        assert_eq!(peak(&run.shared_mb), Some(1000.0));
        assert_eq!(run.copy_bytes_peak, Some(900.0));
        assert_eq!(run.window_bytes_peak, Some(300.0));
        assert_eq!(run.snapshot_reserve_peak, Some(256.0));
        assert_eq!(run.texture_staging_peak, Some(75.0));
        assert_eq!(run.shadow, 1);
        assert_eq!(run.placement, Some([3, 5, 2, 4]));
    }

    #[test]
    fn reads_startup_and_memory_pressure_from_clock_samples() {
        let log = concat!(
            "INFO memory test sample: elapsed_ms=10 frames=0 private_mib=96 peak_private_mib=96 peak_working_mib=80 physical_total_mib=16300 physical_free_mib=12000 commit_mib=3000 commit_free_mib=18000 faults_total=1000\n",
            "INFO memory test sample: elapsed_ms=3010 frames=25 private_mib=9000 peak_private_mib=10000 peak_working_mib=8500 physical_total_mib=16300 physical_free_mib=1800 commit_mib=19000 commit_free_mib=2000 faults_total=20000\n",
            "INFO unified memory actual placement peak_in_place_mib=512 peak_gpu_upload_mib=128\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        assert_eq!(run.memory_samples, 2);
        assert_eq!(run.startup_private, Some(96.0));
        assert_eq!(run.working_peak, Some(8500.0));
        assert_eq!(run.physical_low, Some(1800.0));
        assert_eq!(run.commit_low, Some(2000.0));
        assert_eq!(run.umem_in_place_peak, Some(512.0));
    }

    #[test]
    fn skips_timing_windows_and_leaves_missing_metrics_empty() {
        let log =
            "INFO 1 fps, 1000 ms/frame (0 preparing:)\nINFO 50 fps, 20 ms/frame (0 preparing:)\n";
        let run = summarize(log.as_bytes(), 1).unwrap();
        assert_eq!(run.frame_windows, [20.0]);
        assert_eq!(percentile(&run.intervals_ms, 95), None);
        assert_eq!(peak(&run.private_mb), None);
        assert!(summarize(b"fatal startup error\n".as_slice(), 0).is_err());
    }
}
