//! Read the frame meter and unified-memory diagnostics from two local sessions.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

#[derive(Default)]
struct Run {
    intervals_ms: Vec<f64>,
    frame_windows: Vec<f64>,
    preparing_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    forced_sweep_recording: bool,
    forced_sweeps: u64,
    forced_sweep_wait_ms: f64,
    forced_sweep_peak_ms: f64,
    private_mb: Vec<f64>,
    dedicated_mb: Vec<f64>,
    shared_mb: Vec<f64>,
    shadow: usize,
    memory_samples: usize,
    startup_private: Option<f64>,
    process_peak: Option<f64>,
    working_peak: Option<f64>,
    installed_physical: Option<f64>,
    physical_total: Option<f64>,
    physical_low: Option<f64>,
    commit_peak: Option<f64>,
    commit_low: Option<f64>,
    faults_peak: Option<f64>,
    startup_page_files: Option<[f64; 3]>,
    shutdown_page_files: Option<[f64; 3]>,
    first_frame_sample_ms: Option<f64>,
    final_frame_sample_ms: Option<f64>,
    page_reads: Vec<f64>,
    sustained_page_reads: Option<PagingWindow>,
    pages_in: Vec<f64>,
    pages_out: Vec<f64>,
    active_upload_peak: Option<f64>,
    upload_wait_ms: Option<f64>,
    buffer_retries: [u64; 2],
    umem_in_place_peak: Option<f64>,
    umem_upload_peak: Option<f64>,
    copy_bytes_peak: Option<f64>,
    window_bytes_peak: Option<f64>,
    snapshot_reserve_peak: Option<f64>,
    texture_staging_peak: Option<f64>,
    placement: Option<[u64; 4]>,
    backing_peaks: BTreeMap<String, [u64; 3]>,
    placement_refusals: BTreeMap<(String, String), u64>,
    largest_shared_trial: Option<f64>,
    ownership: Option<OwnershipSample>,
    ownership_stopped: bool,
    upload_feed: UploadFeed,
    streaming: Streaming,
    deferred_pipeline_builds: Option<f64>,
    speculative_pipeline_residency: [Option<f64>; 2],
    prioritized_pipelines: [Option<f64>; 2],
    streamed_geometry: [Option<f64>; 5],
    direct_readback: [Option<f64>; 3],
    root_binds_skipped: Option<f64>,
    refresh_summary: [Option<f64>; 3],
    shader_cache: [Option<f64>; 3],
    gpu_pass_class_ms: [Option<f64>; 2],
    console: Option<String>,
    tester_run: Option<String>,
    result: Option<String>,
    frame_generation: bool,
}

#[derive(Default)]
struct Streaming {
    request_us: Option<f64>,
    queue_us: Option<f64>,
    staging_bytes: Option<f64>,
    staging_waits: Option<f64>,
    scratch_reuses: Option<f64>,
    scratch_allocations: Option<f64>,
    pipeline_us: Option<f64>,
    peak_pipeline_us: Option<f64>,
}

#[derive(Default)]
struct UploadFeed {
    seen: bool,
    arenas: Option<f64>,
    capacity_bytes: Option<f64>,
    ordinary_bytes: Option<f64>,
    live_bytes: Option<f64>,
    live_ranges: Option<f64>,
    fallback_ranges: Option<f64>,
    close_count: Option<f64>,
    close_us: Option<f64>,
    refresh_count: Option<f64>,
    refresh_us: Option<f64>,
}

impl UploadFeed {
    fn read(&mut self, sample: &str) {
        for (value, key) in [
            (&mut self.arenas, "arenas"),
            (&mut self.capacity_bytes, "snapshot_capacity_bytes"),
            (&mut self.ordinary_bytes, "baseline_staged_bytes"),
            (&mut self.live_bytes, "live_staged_bytes"),
            (&mut self.live_ranges, "live_staged_ranges"),
            (&mut self.fallback_ranges, "live_fallback_ranges"),
            (&mut self.close_count, "close_snapshots"),
            (&mut self.close_us, "close_us"),
            (&mut self.refresh_count, "refreshes"),
            (&mut self.refresh_us, "refresh_us"),
        ] {
            let sample = field(sample, key);
            self.seen |= sample.is_some();
            record(value, sample, f64::max);
        }
    }

    fn average_us(elapsed: Option<f64>, count: Option<f64>) -> Option<f64> {
        Some(elapsed? / count.filter(|&n| n > 0.0)?)
    }
}

struct OwnershipSample {
    submissions: u64,
    busy: u64,
    reads: u64,
    writes: u64,
    aliases: u64,
    unresolved: u64,
    peak_pending: u64,
}

impl OwnershipSample {
    fn parse(sample: &str) -> Option<Self> {
        let count = |key| field_value(sample, key)?.parse().ok();
        Some(Self {
            submissions: count("submissions_sampled")?,
            busy: count("mappings_busy")?,
            reads: count("reads_resolved")?,
            writes: count("writes_resolved")?,
            aliases: count("aliased_ranges")?,
            unresolved: count("unresolved")?,
            peak_pending: count("peak_pending_section_capacity")?,
        })
    }
}

#[derive(Clone, Copy)]
struct PagingSample {
    elapsed_ms: f64,
    frames: f64,
    reads_per_sec: f64,
}

#[derive(Clone, Copy)]
struct PagingWindow {
    start: PagingSample,
    end: PagingSample,
    minimum_reads_per_sec: f64,
}

/// Find the highest sustained floor over at least ten seconds of samples.
/// A gap, counter reset, or missing measurement breaks the sample sequence.
fn sustained_paging(samples: &[Option<PagingSample>]) -> Option<PagingWindow> {
    let mut best: Option<PagingWindow> = None;
    let mut start = 0;
    for (end, pair) in samples.windows(2).enumerate() {
        let end = end + 1;
        let [Some(previous), Some(last)] = pair else {
            start = end;
            continue;
        };
        let gap = last.elapsed_ms - previous.elapsed_ms;
        if !(0.0 < gap && gap <= 2_000.0) || last.frames < previous.frames {
            start = end;
            continue;
        }
        while start < end
            && samples[start + 1].is_some_and(|next| last.elapsed_ms - next.elapsed_ms >= 10_000.0)
        {
            start += 1;
        }
        let Some(first) = samples[start] else {
            continue;
        };
        if last.elapsed_ms - first.elapsed_ms < 10_000.0 {
            continue;
        }
        let minimum_reads_per_sec = samples[start..=end]
            .iter()
            .flatten()
            .map(|sample| sample.reads_per_sec)
            .fold(f64::INFINITY, f64::min);
        if minimum_reads_per_sec > 0.0
            && best.is_none_or(|window| minimum_reads_per_sec > window.minimum_reads_per_sec)
        {
            best = Some(PagingWindow {
                start: first,
                end: *last,
                minimum_reads_per_sec,
            });
        }
    }
    best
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
    field_value(line, key).and_then(nonnegative)
}

fn field_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (name == key).then(|| value.trim_matches('"'))
    })
}

fn record(slot: &mut Option<f64>, sample: Option<f64>, compare: impl Fn(f64, f64) -> f64) {
    if let Some(value) = sample {
        *slot = Some(slot.map_or(value, |prior| compare(prior, value)));
    }
}

fn summarize(source: impl BufRead, skip_windows: usize) -> Result<Run> {
    let mut run = Run::default();
    let mut paging_samples = Vec::new();
    let (mut interval_windows, mut meter_windows) = (0, 0);
    for line in source.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end();
        if let Some(console) = line.strip_prefix("Console profile: ") {
            run.console = Some(console.chars().take(24).collect());
        }
        if let Some(test) = line.strip_prefix("Tester run: ") {
            run.tester_run = Some(test.chars().take(120).collect());
        }
        if let Some(result) = line.strip_prefix("Result: ") {
            run.result = Some(result.chars().take(240).collect());
        }
        if let Some(mode) = line.strip_prefix("VICTORY_FRAMEGEN=") {
            run.frame_generation |= matches!(mode, "dlss" | "fsr");
        }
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
        if let Some((_, sample)) = line.split_once("upload feed check ") {
            run.upload_feed.read(sample);
        }
        if let Some((_, sample)) = line.split_once("dstorage streaming window ") {
            let streaming = &mut run.streaming;
            record(&mut streaming.request_us, field(sample, "peak_request_us"), f64::max);
            record(&mut streaming.queue_us, field(sample, "peak_queue_us"), f64::max);
            record(&mut streaming.staging_bytes, field(sample, "staging_peak_bytes"), f64::max);
            record(&mut streaming.staging_waits, field(sample, "staging_waits"), |a, b| a + b);
            record(&mut streaming.scratch_reuses, field(sample, "scratch_reuses"), |a, b| a + b);
            record(&mut streaming.scratch_allocations, field(sample, "scratch_allocations"), |a, b| a + b);
        }
        if let Some((_, sample)) = line.split_once("pipeline wait window ") {
            record(&mut run.streaming.pipeline_us, field(sample, "total_us"), |a, b| a + b);
            record(&mut run.streaming.peak_pipeline_us, field(sample, "peak_us"), f64::max);
        }
        if let Some((_, sample)) = line.split_once("speculative pipeline builds deferred under memory pressure ")
            && let Some(deferred) = field(sample, "deferred")
        {
            *run.deferred_pipeline_builds.get_or_insert(0.0) += deferred;
        }
        if let Some((_, sample)) = line.split_once("speculative pipeline residency ") {
            for (total, field_name) in run.speculative_pipeline_residency.iter_mut()
                .zip(["warm_claimed", "warm_released"])
            {
                if let Some(count) = field(sample, field_name) {
                    *total.get_or_insert(0.0) += count;
                }
            }
        }
        if let Some((_, sample)) = line.split_once("drawn and world-load pipelines claimed ") {
            for (total, key) in run.prioritized_pipelines.iter_mut().zip(["drawn", "world"]) {
                record(total, field(sample, key), |a, b| a + b);
            }
        }
        if let Some((_, sample)) = line.split_once("streamed geometry backing window ") {
            let [live, buffers, fallbacks, uploaded, pager] = &mut run.streamed_geometry;
            record(live, field(sample, "live_bytes"), f64::max);
            record(buffers, field(sample, "new_buffers"), |a, b| a + b);
            record(fallbacks, field(sample, "fallbacks"), |a, b| a + b);
            record(uploaded, field(sample, "uploaded_bytes"), |a, b| a + b);
            record(pager, field(sample, "pager_bytes"), |a, b| a + b);
        }
        if let Some((_, sample)) = line.split_once("direct texture readback window ") {
            for (total, key) in run.direct_readback.iter_mut().zip(["published", "direct", "missed"]) {
                record(total, field(sample, key), |a, b| a + b);
            }
        }
        if let Some((_, sample)) = line.split_once("root constant binds ") {
            record(&mut run.root_binds_skipped, field(sample, "skipped"), f64::max);
        }
        if let Some((_, sample)) = line.split_once("recorded submission refresh ranges ") {
            for (total, key) in run.refresh_summary.iter_mut().zip(["refreshes", "spans", "close_us"]) {
                record(total, field(sample, key), f64::max);
            }
        }
        if let Some((_, sample)) = line.split_once("shaders from the cache and translated so far ") {
            for (total, key) in run.shader_cache.iter_mut().zip(["hits", "misses", "write_failures"]) {
                record(total, field(sample, key), f64::max);
            }
        }
        if let Some((_, sample)) = line.split_once("GPU pass class cost ") {
            let slot = match field_value(sample, "class") {
                Some("bridge") => Some(&mut run.gpu_pass_class_ms[0]),
                Some("title") => Some(&mut run.gpu_pass_class_ms[1]),
                _ => None,
            };
            if let Some(slot) = slot {
                record(slot, field(sample, "total_gpu_ms"), f64::max);
            }
        }
        if line.contains("GPU cleanup sweep timing enabled") {
            run.forced_sweep_recording = true;
        }
        if let Some((_, sample)) = line.split_once("forced GPU cleanup sweep: ")
            && let (Some(wait), Some(cleanup)) = (field(sample, "wait_us"), field(sample, "cleanup_us"))
        {
            run.forced_sweeps += 1;
            run.forced_sweep_wait_ms += wait / 1_000.0;
            run.forced_sweep_peak_ms = run.forced_sweep_peak_ms.max((wait + cleanup) / 1_000.0);
        }
        if let Some((_, sample)) = line.split_once("memory test sample: ")
            && let Some(private) = field(sample, "private_mib")
        {
            run.memory_samples += 1;
            run.private_mb.push(private);
            if field(sample, "frames") == Some(0.0) {
                record(&mut run.startup_private, Some(private), f64::max);
            } else if field(sample, "frames").is_some_and(|frames| frames > 0.0) {
                let elapsed = field(sample, "elapsed_ms");
                record(&mut run.first_frame_sample_ms, elapsed, f64::min);
                record(&mut run.final_frame_sample_ms, elapsed, f64::max);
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
        if let Some((_, hardware)) = line.split_once("memory test hardware: ") {
            record(
                &mut run.installed_physical,
                field(hardware, "installed_physical_mib"),
                f64::max,
            );
        }
        if let Some((_, page_files)) = line.split_once("memory test page files: ")
            && let (Some(count), Some(allocated), Some(used)) = (
                field(page_files, "count"),
                field(page_files, "allocated_mib"),
                field(page_files, "used_mib"),
            )
        {
            let values = Some([count, allocated, used]);
            match page_files.split_whitespace().next() {
                Some("stage=startup") => run.startup_page_files = values,
                Some("stage=shutdown") => run.shutdown_page_files = values,
                _ => {}
            }
        }
        if let Some((_, paging)) = line.split_once("memory test paging: ") {
            if let Some(frames) = field(paging, "frames").filter(|&frames| frames > 0.0) {
                let reads = field(paging, "page_reads_per_sec");
                run.page_reads.extend(reads);
                run.pages_in.extend(field(paging, "pages_in_per_sec"));
                run.pages_out.extend(field(paging, "pages_out_per_sec"));
                paging_samples.push(field(paging, "elapsed_ms").zip(reads).map(
                    |(elapsed_ms, reads_per_sec)| PagingSample {
                        elapsed_ms,
                        frames,
                        reads_per_sec,
                    },
                ));
            } else {
                paging_samples.push(None);
            }
        }
        if let Some((_, upload)) = line.split_once("low-memory submission upload admission") {
            record(
                &mut run.active_upload_peak,
                field(upload, "peak_mib"),
                f64::max,
            );
            record(
                &mut run.upload_wait_ms,
                field(upload, "waited_us").map(|us| us / 1_000.0),
                |a, b| a + b,
            );
        }
        if let Some((_, retry)) = line.split_once("low-memory system buffer retry") {
            for part in retry.split_whitespace() {
                match part {
                    "recovered=true" => run.buffer_retries[0] += 1,
                    "recovered=false" => run.buffer_retries[1] += 1,
                    _ => continue,
                }
                break;
            }
        }
        if let Some((_, sample)) = line.split_once("UMEM buffer backing")
            && let Some(class) = field_value(sample, "class")
        {
            let peaks = run.backing_peaks.entry(class.to_owned()).or_default();
            for (peak, name) in peaks.iter_mut().zip(["peak_host_copy_bytes", "peak_gpu_copy_bytes", "peak_shared_bytes"]) {
                if let Some(bytes) = field_value(sample, name).and_then(|value| value.parse::<u64>().ok()) {
                    *peak = (*peak).max(bytes);
                }
            }
        }
        if let Some((_, sample)) = line.split_once("UMEM placement refusals")
            && let (Some(class), Some(reason), Some(bytes)) = (
                field_value(sample, "class"),
                field_value(sample, "reason"),
                field_value(sample, "requested_bytes").and_then(|value| value.parse::<u64>().ok()),
            )
        {
            let total = run.placement_refusals.entry((class.to_owned(), reason.to_owned())).or_default();
            *total = (*total).max(bytes);
        }
        if let Some((_, sample)) = line.split_once("UMEM large title buffer shared") {
            record(&mut run.largest_shared_trial, field(sample, "bytes").map(|bytes| bytes / 1048576.0), f64::max);
        }
        if let Some((_, sample)) = line.split_once("UMEM ownership census")
            && let Some(ownership) = OwnershipSample::parse(sample)
        {
            run.ownership = Some(ownership);
        }
        if line.contains("UMEM ownership sampling stopped at metadata limit") {
            run.ownership_stopped = true;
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
            || run.placement.is_some()
            || !run.backing_peaks.is_empty()
            || !run.placement_refusals.is_empty()
            || run.largest_shared_trial.is_some()
            || run.ownership.is_some()
            || run.ownership_stopped
            || run.upload_feed.seen
            || run.streaming.request_us.is_some()
            || run.streaming.pipeline_us.is_some()
            || run.deferred_pipeline_builds.is_some()
            || run.speculative_pipeline_residency.iter().any(Option::is_some)
            || run.prioritized_pipelines.iter().any(Option::is_some)
            || run.streamed_geometry.iter().any(Option::is_some)
            || run.direct_readback.iter().any(Option::is_some)
            || run.root_binds_skipped.is_some()
            || run.refresh_summary.iter().any(Option::is_some)
            || run.shader_cache.iter().any(Option::is_some)
            || run.gpu_pass_class_ms.iter().any(Option::is_some),
        "no frame, memory or placement measurements found"
    );
    run.intervals_ms.sort_unstable_by(f64::total_cmp);
    run.page_reads.sort_unstable_by(f64::total_cmp);
    run.sustained_page_reads = sustained_paging(&paging_samples);
    run.pages_in.sort_unstable_by(f64::total_cmp);
    run.pages_out.sort_unstable_by(f64::total_cmp);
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
    fn metrics(&self) -> [(&'static str, Option<f64>); 73] {
        let sweep_recorded = self.forced_sweep_recording || self.forced_sweeps != 0;
        let feed = &self.upload_feed;
        let streaming = &self.streaming;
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
            ("Forced GPU cleanup sweeps", sweep_recorded.then_some(self.forced_sweeps as f64)),
            ("Total forced GPU cleanup wait (ms)", sweep_recorded.then_some(self.forced_sweep_wait_ms)),
            ("Longest forced GPU cleanup (ms)", (self.forced_sweeps != 0).then_some(self.forced_sweep_peak_ms)),
            ("Peak sampled private memory (MiB)", peak(&self.private_mb)),
            ("Peak sampled local VRAM (MiB)", peak(&self.dedicated_mb)),
            ("Peak sampled shared VRAM (MiB)", peak(&self.shared_mb)),
            ("Installed physical RAM (MiB)", self.installed_physical),
            ("Windows usable physical RAM (MiB)", self.physical_total),
            ("Lowest system free RAM (MiB)", self.physical_low),
            ("Pre-frame sampled private peak (MiB)", self.startup_private),
            ("Process peak commit (MiB)", self.process_peak),
            ("Process peak working set (MiB)", self.working_peak),
            ("Peak sampled system commit (MiB)", self.commit_peak),
            ("Lowest system commit headroom (MiB)", self.commit_low),
            (
                "Post-first-frame sample span (seconds)",
                self.final_frame_sample_ms
                    .zip(self.first_frame_sample_ms)
                    .map(|(last, first)| (last - first) / 1_000.0),
            ),
            (
                "System page reads/sec after first frame (p95)",
                percentile(&self.page_reads, 95),
            ),
            (
                "System pages input/sec after first frame (p95)",
                percentile(&self.pages_in, 95),
            ),
            (
                "System pages output/sec after first frame (p95)",
                percentile(&self.pages_out, 95),
            ),
            (
                "Peak active private upload buffers (MiB)",
                self.active_upload_peak,
            ),
            (
                "Total sampled upload admission wait (ms)",
                self.upload_wait_ms,
            ),
            ("UMEM peak in-place bytes (MiB)", self.umem_in_place_peak),
            ("UMEM peak GPU upload bytes (MiB)", self.umem_upload_peak),
            ("Upload feed arenas", feed.arenas),
            ("Upload feed snapshot capacity (MiB)", feed.capacity_bytes.map(|n| n / 1_048_576.0)),
            ("Selected arenas ordinary staged (MiB)", feed.ordinary_bytes.map(|n| n / 1_048_576.0)),
            ("Selected arenas live staged (MiB)", feed.live_bytes.map(|n| n / 1_048_576.0)),
            ("Selected arenas live ranges", feed.live_ranges),
            ("Selected arenas fallback ranges", feed.fallback_ranges),
            ("Upload feed close snapshot attempts", feed.close_count),
            ("Upload feed average close snapshot (us)", UploadFeed::average_us(feed.close_us, feed.close_count)),
            ("Selected arena refreshes", feed.refresh_count),
            ("Selected arenas average refresh (us)", UploadFeed::average_us(feed.refresh_us, feed.refresh_count)),
            ("Slowest sampled storage request (ms)", streaming.request_us.map(|us| us / 1000.0)),
            ("Longest sampled storage queue delay (ms)", streaming.queue_us.map(|us| us / 1000.0)),
            ("Peak sampled storage staging (MiB)", streaming.staging_bytes.map(|bytes| bytes / 1_048_576.0)),
            ("Sampled storage staging waits", streaming.staging_waits),
            ("Sampled storage scratch reuses", streaming.scratch_reuses),
            ("Sampled storage scratch allocations", streaming.scratch_allocations),
            ("Sampled pipeline waits, all threads (ms)", streaming.pipeline_us.map(|us| us / 1000.0)),
            ("Longest sampled pipeline wait (ms)", streaming.peak_pipeline_us.map(|us| us / 1000.0)),
            ("Deferred speculative pipeline builds", self.deferred_pipeline_builds),
            ("Claimed speculative pipelines", self.speculative_pipeline_residency[0]),
            ("Released speculative pipelines", self.speculative_pipeline_residency[1]),
            ("Claimed pipelines from previous draws", self.prioritized_pipelines[0]),
            ("Claimed first-world-load pipelines", self.prioritized_pipelines[1]),
            ("Peak streamed geometry backing (MiB)", self.streamed_geometry[0].map(|bytes| bytes / 1_048_576.0)),
            ("Pooled geometry buffers created", self.streamed_geometry[1]),
            ("Pooled geometry allocation fallbacks", self.streamed_geometry[2]),
            ("Finalized geometry staged (MiB)", self.streamed_geometry[3].map(|bytes| bytes / 1_048_576.0)),
            ("Geometry staged by the pager (MiB)", self.streamed_geometry[4].map(|bytes| bytes / 1_048_576.0)),
            ("Published texture readbacks", self.direct_readback[0]),
            ("Direct texture read locks", self.direct_readback[1]),
            ("Texture read locks that used the fallback", self.direct_readback[2]),
            ("Root constant binds skipped", self.root_binds_skipped),
            ("Recorded refresh steps", self.refresh_summary[0]),
            ("Summarized refresh ranges", self.refresh_summary[1]),
            ("Total CPU time summarizing ranges (ms)", self.refresh_summary[2].map(|us| us / 1_000.0)),
            ("Shader translations reused", self.shader_cache[0]),
            ("New shader translations", self.shader_cache[1]),
            ("Shader cache write failures", self.shader_cache[2]),
            ("Peak sampled bridge GPU work (ms)", self.gpu_pass_class_ms[0]),
            ("Peak sampled title GPU work (ms)", self.gpu_pass_class_ms[1]),
            ("UMEM large shared trial (MiB)", self.largest_shared_trial),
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
        if !self.page_reads.is_empty() || !self.pages_in.is_empty() || !self.pages_out.is_empty() {
            let _ = writeln!(
                out,
                "{label}: {} page-read, {} page-input, and {} page-output samples after the first frame. These counters cover the whole system.",
                self.page_reads.len(),
                self.pages_in.len(),
                self.pages_out.len(),
            );
        }
        if let Some(window) = self.sustained_page_reads {
            let duration = (window.end.elapsed_ms - window.start.elapsed_ms) / 1_000.0;
            let frames_per_sec = (window.end.frames - window.start.frames) / duration;
            let _ = writeln!(
                out,
                "{label}: strongest sustained system page reads were at least {:.2}/s from {:.1}s to {:.1}s into recording. The game began {:.1} frames/s in that interval.",
                window.minimum_reads_per_sec,
                window.start.elapsed_ms / 1_000.0,
                window.end.elapsed_ms / 1_000.0,
                frames_per_sec,
            );
        }
        for (stage, values) in [
            ("startup", self.startup_page_files),
            ("shutdown", self.shutdown_page_files),
        ] {
            if let Some([count, allocated, used]) = values {
                let _ = writeln!(
                    out,
                    "{label}: Windows page files at {stage}: {count:.0} active, {allocated:.0} MiB allocated, {used:.0} MiB in use."
                );
            }
        }
        let [recovered, failed] = self.buffer_retries;
        if recovered != 0 || failed != 0 {
            let _ = writeln!(
                out,
                "{label}: D3D12 system buffer retries after reclaiming idle storage: {recovered} recovered, {failed} failed."
            );
        }
        for (class, &[host, gpu, shared]) in &self.backing_peaks {
            let mib = |bytes| bytes as f64 / 1048576.0;
            let _ = writeln!(out, "{label} UMEM {class} peaks (MiB): host copy {:.2}, GPU copy {:.2}, shared {:.2}", mib(host), mib(gpu), mib(shared));
        }
        for ((class, reason), bytes) in &self.placement_refusals {
            let _ = writeln!(out, "{label} UMEM {class} placement refused for {reason}: {bytes} bytes requested");
        }
        if let Some([placed, asked, bar, asked_bar]) = self.placement {
            let _ = writeln!(
                out,
                "{label} final placement counters: in place {placed}/{asked}, in BAR {bar}/{asked_bar}"
            );
        }
        if let Some(sample) = &self.ownership {
            let _ = writeln!(out,
                "{label}: UMEM ownership sampled {} submissions ({} skipped during remaps). Resolved {} refresh ranges and {} declared write ranges, including {} aliased observations. {} ranges unresolved. Peak pending section capacity {:.2} MiB.",
                sample.submissions, sample.busy, sample.reads, sample.writes, sample.aliases, sample.unresolved,
                sample.peak_pending as f64 / 1048576.0,
            );
        }
        if self.ownership_stopped {
            let _ = writeln!(out, "{label}: UMEM ownership sampling reached its metadata limit before the session ended.");
        }
    }
}

pub fn report(baseline: &Path, candidate: Option<&Path>, skip_windows: usize) -> Result<String> {
    let baseline = read(baseline, skip_windows)?;
    let candidate = candidate.map(|path| read(path, skip_windows)).transpose()?;
    Ok(render_report(&baseline, candidate.as_ref(), skip_windows))
}

fn render_report(baseline: &Run, candidate: Option<&Run>, skip_windows: usize) -> String {
    let mut out = String::new();
    let display = |n: Option<f64>| n.map_or_else(|| "—".into(), |n| format!("{n:.2}"));
    if let Some(candidate) = candidate {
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
            "Skipped the first {skip_windows} frame windows per run for timing. Memory peaks and cleanup sweeps cover the full logs."
        );
    }
    let _ = writeln!(
        out,
        "— means no comparable measurement. GPU meter averages include VIctory's work."
    );
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayComparison {
    pub baseline: PlayRun,
    pub candidate: PlayRun,
    pub metrics: Vec<PlayMetric>,
    pub details: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayRun {
    pub filename: String,
    pub intervals: usize,
    pub console: Option<String>,
    pub tester_run: Option<String>,
    pub result: Option<String>,
    pub frame_generation: bool,
}

#[derive(Serialize)]
pub struct PlayMetric {
    pub name: &'static str,
    pub baseline: Option<f64>,
    pub candidate: Option<f64>,
}

impl PlayRun {
    fn from_log(path: &Path, run: &Run) -> Self {
        Self {
            filename: path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            intervals: run.intervals_ms.len(),
            console: run.console.clone(),
            tester_run: run.tester_run.clone(),
            result: run.result.clone(),
            frame_generation: run.frame_generation,
        }
    }
}

/// Compare two exported play reports with the same measurements as the CLI.
pub fn compare_play_reports(baseline_path: &Path, candidate_path: &Path) -> Result<PlayComparison> {
    ensure!(
        baseline_path != candidate_path,
        "Choose a different report for the second run."
    );
    let baseline = read(baseline_path, 0).context("Could not read the baseline report")?;
    let candidate = read(candidate_path, 0).context("Could not read the comparison report")?;
    let metric = |name, baseline, candidate| PlayMetric { name, baseline, candidate };
    let frames = |name, quantile| {
        metric(
            name,
            percentile(&baseline.intervals_ms, quantile),
            percentile(&candidate.intervals_ms, quantile),
        )
    };
    let ms = |elapsed: Option<f64>| elapsed.map(|us| us / 1000.0);
    let mut metrics = vec![
        frames("Typical frame (ms)", 50),
        frames("Slow frames, p95 (ms)", 95),
        frames("Slow frames, p99 (ms)", 99),
        metric("Submission preparation per frame (ms)", mean(&baseline.preparing_ms), mean(&candidate.preparing_ms)),
        metric("Peak process commit (MiB)", baseline.process_peak, candidate.process_peak),
        metric(
            "Peak local VRAM (MiB)",
            peak(&baseline.dedicated_mb),
            peak(&candidate.dedicated_mb),
        ),
        metric(
            "System page reads/sec, p95",
            percentile(&baseline.page_reads, 95),
            percentile(&candidate.page_reads, 95),
        ),
        metric(
            "Longest pipeline wait (ms)",
            ms(baseline.streaming.peak_pipeline_us),
            ms(candidate.streaming.peak_pipeline_us),
        ),
        metric(
            "Longest storage queue delay (ms)",
            ms(baseline.streaming.queue_us),
            ms(candidate.streaming.queue_us),
        ),
        metric(
            "Pipelines claimed from earlier draws",
            baseline.prioritized_pipelines[0],
            candidate.prioritized_pipelines[0],
        ),
        metric(
            "Peak pooled geometry (MiB)",
            baseline.streamed_geometry[0].map(|bytes| bytes / 1_048_576.0),
            candidate.streamed_geometry[0].map(|bytes| bytes / 1_048_576.0),
        ),
        metric("Direct texture read locks", baseline.direct_readback[1], candidate.direct_readback[1]),
        metric("Root constant binds skipped", baseline.root_binds_skipped, candidate.root_binds_skipped),
        metric("Recorded refresh steps", baseline.refresh_summary[0], candidate.refresh_summary[0]),
        metric("Summarized refresh ranges", baseline.refresh_summary[1], candidate.refresh_summary[1]),
        metric("Total CPU time summarizing ranges (ms)", ms(baseline.refresh_summary[2]), ms(candidate.refresh_summary[2])),
        metric("Shader translations reused", baseline.shader_cache[0], candidate.shader_cache[0]),
        metric("New shader translations", baseline.shader_cache[1], candidate.shader_cache[1]),
        metric("Shader cache write failures", baseline.shader_cache[2], candidate.shader_cache[2]),
        metric("Peak sampled bridge GPU work (ms)", baseline.gpu_pass_class_ms[0], candidate.gpu_pass_class_ms[0]),
        metric("Peak sampled title GPU work (ms)", baseline.gpu_pass_class_ms[1], candidate.gpu_pass_class_ms[1]),
    ];
    metrics.retain(|row| row.baseline.is_some() || row.candidate.is_some());
    Ok(PlayComparison {
        baseline: PlayRun::from_log(baseline_path, &baseline),
        candidate: PlayRun::from_log(candidate_path, &candidate),
        metrics,
        details: render_report(&baseline, Some(&candidate), 0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_compares_saved_reports_with_sample_counts_and_run_results() {
        let directory = tempfile::tempdir().unwrap();
        let baseline = directory.path().join("baseline.txt");
        let candidate = directory.path().join("reserve-compiler.txt");
        std::fs::write(&baseline, concat!(
            "Result: Game closed\r\n",
            "INFO frame intervals (us): 10000 20000 40000\n",
            "INFO pipeline wait window total_us=12000 peak_us=7000\n",
        )).unwrap();
        std::fs::write(&candidate, concat!(
            "Console profile: series-s\nTester run: Reserve a compiler\nResult: Session stopped\nVICTORY_FRAMEGEN=dlss\n",
            "INFO frame intervals (us): 12000 18000 30000\n",
            "INFO dstorage streaming window peak_queue_us=10000\n",
            "INFO drawn and world-load pipelines claimed drawn=3 world=4\n",
            "INFO streamed geometry backing window live_bytes=2097152 new_buffers=2 fallbacks=1 uploaded_bytes=1048576\n",
            "INFO streamed geometry backing window live_bytes=1048576 new_buffers=1 fallbacks=0 uploaded_bytes=1048576\n",
            "INFO direct texture readback window published=4 direct=3 missed=1\n",
            "INFO direct texture readback window published=5 direct=4 missed=1\n",
            "INFO root constant binds issued=10 skipped=5\n",
            "INFO root constant binds issued=20 skipped=10\n",
            "INFO recorded submission refresh ranges steps=280 refreshes=200 spans=80 close_us=1200\n",
            "INFO recorded submission refresh ranges steps=600 refreshes=400 spans=160 close_us=2500\n",
            "INFO shaders from the cache and translated so far hits=40 misses=2 write_failures=0\n",
            "INFO GPU pass class cost class=bridge total_gpu_ms=2.5\n",
            "INFO GPU pass class cost class=bridge total_gpu_ms=1.0\n",
            "INFO GPU pass class cost class=title total_gpu_ms=18.0\n",
        )).unwrap();
        let comparison = compare_play_reports(&baseline, &candidate).unwrap();
        assert_eq!(comparison.baseline.intervals, 3);
        assert_eq!(comparison.candidate.filename, "reserve-compiler.txt");
        assert_eq!(comparison.candidate.tester_run.as_deref(), Some("Reserve a compiler"));
        assert_eq!(comparison.candidate.console.as_deref(), Some("series-s"));
        assert_eq!(comparison.candidate.result.as_deref(), Some("Session stopped"));
        assert!(comparison.candidate.frame_generation);
        let row = |name| comparison.metrics.iter().find(|row| row.name == name).unwrap();
        assert_eq!((row("Slow frames, p99 (ms)").baseline, row("Slow frames, p99 (ms)").candidate), (Some(40.0), Some(30.0)));
        assert_eq!((row("Longest storage queue delay (ms)").baseline, row("Longest storage queue delay (ms)").candidate), (None, Some(10.0)));
        assert_eq!(row("Pipelines claimed from earlier draws").candidate, Some(3.0));
        assert_eq!(row("Peak pooled geometry (MiB)").candidate, Some(2.0));
        assert_eq!(row("Direct texture read locks").candidate, Some(7.0));
        assert_eq!(row("Root constant binds skipped").candidate, Some(10.0));
        assert_eq!(row("Recorded refresh steps").candidate, Some(400.0));
        assert_eq!(row("Summarized refresh ranges").candidate, Some(160.0));
        assert_eq!(row("Total CPU time summarizing ranges (ms)").candidate, Some(2.5));
        assert_eq!(row("Shader translations reused").candidate, Some(40.0));
        assert_eq!(row("New shader translations").candidate, Some(2.0));
        assert_eq!(row("Shader cache write failures").candidate, Some(0.0));
        assert_eq!(row("Peak sampled bridge GPU work (ms)").candidate, Some(2.5));
        assert_eq!(row("Peak sampled title GPU work (ms)").candidate, Some(18.0));
        assert!(comparison.details.contains("Texture read locks that used the fallback"));
        assert!(comparison.details.contains("Present interval p99 (ms)"));
        assert!(compare_play_reports(&baseline, &baseline).is_err());
    }

    #[test]
    fn compares_streaming_window_peaks_and_counts() {
        let log = concat!(
            "INFO dstorage streaming window peak_request_us=20000 peak_queue_us=70000 staging_peak_bytes=2097152 staging_waits=1 scratch_reuses=8 scratch_allocations=2\n",
            "INFO dstorage streaming window peak_request_us=40000 peak_queue_us=30000 staging_peak_bytes=1048576 staging_waits=3 scratch_reuses=4 scratch_allocations=1\n",
            "INFO pipeline wait window total_us=12000 peak_us=7000\n",
            "INFO pipeline wait window total_us=8000 peak_us=5000\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        let metrics: BTreeMap<_, _> = run.metrics().into_iter().collect();
        assert_eq!(metrics["Slowest sampled storage request (ms)"], Some(40.0));
        assert_eq!(metrics["Longest sampled storage queue delay (ms)"], Some(70.0));
        assert_eq!(metrics["Peak sampled storage staging (MiB)"], Some(2.0));
        assert_eq!(metrics["Sampled storage staging waits"], Some(4.0));
        assert_eq!(metrics["Sampled storage scratch reuses"], Some(12.0));
        assert_eq!(metrics["Sampled storage scratch allocations"], Some(3.0));
        assert_eq!(metrics["Sampled pipeline waits, all threads (ms)"], Some(20.0));
        assert_eq!(metrics["Longest sampled pipeline wait (ms)"], Some(7.0));
    }

    #[test]
    fn upload_feed_totals_and_pipeline_deferrals_are_compared() {
        let log = concat!(
            "INFO upload feed check baseline_staged_bytes=1048576 live_staged_bytes=1048576 live_staged_ranges=2 live_fallback_ranges=1\n",
            "INFO upload feed check baseline_staged_bytes=1048576 live_staged_bytes=2097152 live_staged_ranges=3 live_fallback_ranges=1 arenas=4 snapshot_capacity_bytes=16777216 close_snapshots=5 close_us=150 refreshes=10 refresh_us=500\n",
            "INFO speculative pipeline builds deferred under memory pressure deferred=5\n",
            "INFO speculative pipeline builds deferred under memory pressure deferred=2\n",
            "INFO speculative pipeline residency warm_claimed=2 warm_released=4\n",
            "INFO speculative pipeline residency warm_claimed=0 warm_released=1\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        let metrics: BTreeMap<_, _> = run.metrics().into_iter().collect();
        assert_eq!(metrics["Upload feed arenas"], Some(4.0));
        assert_eq!(metrics["Upload feed snapshot capacity (MiB)"], Some(16.0));
        assert_eq!(metrics["Selected arenas ordinary staged (MiB)"], Some(1.0));
        assert_eq!(metrics["Selected arenas live staged (MiB)"], Some(2.0));
        assert_eq!(metrics["Selected arenas live ranges"], Some(3.0));
        assert_eq!(metrics["Selected arenas fallback ranges"], Some(1.0));
        assert_eq!(metrics["Upload feed average close snapshot (us)"], Some(30.0));
        assert_eq!(metrics["Selected arenas average refresh (us)"], Some(50.0));
        assert_eq!(UploadFeed::average_us(Some(0.0), Some(0.0)), None);
        assert_eq!(run.deferred_pipeline_builds, Some(7.0));
        assert_eq!(run.speculative_pipeline_residency, [Some(2.0), Some(5.0)]);
    }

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
    fn compares_cleanup_waits_and_distinguishes_zero_sweeps_from_missing_data() {
        let frames = "INFO frame intervals (us): 10000\n";
        let old = summarize(frames.as_bytes(), 0).unwrap();
        let counts = |run: &Run| run.metrics().into_iter().find(|(name, _)| *name == "Forced GPU cleanup sweeps").unwrap().1;
        assert_eq!(counts(&old), None);

        let log = format!("{frames}INFO GPU cleanup sweep timing enabled adaptive=true\n");
        let none = summarize(log.as_bytes(), 0).unwrap();
        assert_eq!(counts(&none), Some(0.0));

        let log = format!("{log}INFO forced GPU cleanup sweep: wait_us=25000 cleanup_us=5000\nINFO forced GPU cleanup sweep: wait_us=10000 cleanup_us=2000\n");
        let run = summarize(log.as_bytes(), 0).unwrap();
        assert_eq!(counts(&run), Some(2.0));
        assert_eq!(run.forced_sweep_wait_ms, 35.0);
        assert_eq!(run.forced_sweep_peak_ms, 30.0);
    }

    #[test]
    fn ownership_summary_uses_the_latest_cumulative_census() {
        let log = concat!(
            "INFO UMEM ownership census submissions_sampled=1 mappings_busy=0 reads_resolved=3 writes_resolved=0 aliased_ranges=1 unresolved=4 peak_pending_section_capacity=0\n",
            "INFO UMEM ownership census submissions_sampled=10 mappings_busy=2 reads_resolved=7 writes_resolved=3 aliased_ranges=2 unresolved=8 peak_pending_section_capacity=4194304\n",
            "WARN UMEM ownership sampling stopped at metadata limit reason=views\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        let mut output = String::new();
        run.counts(&mut output, "Candidate");
        assert!(output.contains("sampled 10 submissions (2 skipped during remaps)"));
        assert!(output.contains("including 2 aliased observations"));
        assert!(output.contains("Peak pending section capacity 4.00 MiB"));
        assert!(output.contains("reached its metadata limit"));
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
    fn keeps_backing_peaks_and_does_not_add_cumulative_refusals() {
        let log = concat!(
            "INFO UMEM buffer backing class=\"title_buffer\" peak_host_copy_bytes=30 peak_gpu_copy_bytes=20 peak_shared_bytes=0\n",
            "INFO UMEM buffer backing class=title_buffer peak_host_copy_bytes=30 peak_gpu_copy_bytes=20 peak_shared_bytes=40\n",
            "INFO UMEM placement refusals class=title_buffer reason=async_submission requested_bytes=100\n",
            "INFO UMEM placement refusals class=title_buffer reason=async_submission requested_bytes=150\n",
            "INFO UMEM large title buffer shared bytes=134217728 start=0x34000000\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        assert_eq!(run.backing_peaks["title_buffer"], [30, 20, 40]);
        assert_eq!(run.placement_refusals[&("title_buffer".into(), "async_submission".into())], 150);
        assert_eq!(run.largest_shared_trial, Some(128.0));
    }

    #[test]
    fn reads_hardware_paging_and_active_upload_pressure() {
        let log = concat!(
            "INFO memory test hardware: installed_physical_mib=16384\n",
            "INFO memory test page files: stage=startup count=1 allocated_mib=4096 used_mib=120\n",
            "INFO memory test page files: stage=shutdown count=2 allocated_mib=8192 used_mib=1100\n",
            "INFO memory test sample: elapsed_ms=1000 frames=1 private_mib=9000\n",
            "INFO memory test sample: elapsed_ms=601000 frames=18001 private_mib=10000\n",
            "INFO memory test paging: elapsed_ms=900 frames=0 page_reads_per_sec=200.00 pages_in_per_sec=400.00\n",
            "INFO memory test paging: elapsed_ms=1000 frames=1 page_reads_per_sec=0.00 pages_in_per_sec=0.00\n",
            "INFO memory test paging: elapsed_ms=2000 frames=31 page_reads_per_sec=27.50 pages_in_per_sec=unavailable pages_out_per_sec=2.00\n",
            "INFO low-memory submission upload admission active_mib=120 peak_mib=288 threshold_mib=128 waited_us=8200\n",
            "INFO low-memory submission upload admission active_mib=40 peak_mib=300 threshold_mib=128 waited_us=350\n",
            "INFO low-memory system buffer retry kind=\"upload\" size=67108864 released_bytes=33554432 recovered=true\n",
            "INFO low-memory system buffer retry kind=\"shared\" size=67108864 released_bytes=33554432 recovered=false\n",
            "INFO low-memory system buffer retry recovered=unavailable\n",
        );
        let run = summarize(log.as_bytes(), 0).unwrap();
        assert_eq!(run.installed_physical, Some(16384.0));
        assert_eq!(run.startup_page_files, Some([1.0, 4096.0, 120.0]));
        assert_eq!(run.shutdown_page_files, Some([2.0, 8192.0, 1100.0]));
        assert_eq!(run.first_frame_sample_ms, Some(1000.0));
        assert_eq!(run.final_frame_sample_ms, Some(601000.0));
        assert_eq!(run.page_reads, [0.0, 27.5]);
        assert_eq!(run.pages_in, [0.0]);
        assert_eq!(run.pages_out, [2.0]);
        assert_eq!(run.active_upload_peak, Some(300.0));
        assert!((run.upload_wait_ms.unwrap() - 8.55).abs() < 1e-9);
        assert_eq!(run.buffer_retries, [1, 1]);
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

    #[test]
    fn reports_sustained_page_reads_and_frame_progress_without_bridging_gaps() {
        let mut log =
            String::from("INFO memory test sample: elapsed_ms=0 frames=0 private_mib=1000\n");
        for second in 1..=29 {
            let rate = match second {
                1..=8 => "500",
                9..=10 => continue,
                11..=17 => "500",
                18 => "unavailable",
                24 => "1000",
                _ => "35",
            };
            let frames = 50 + second.min(19);
            writeln!(
                log,
                "INFO memory test paging: elapsed_ms={} frames={frames} page_reads_per_sec={rate}",
                second * 1_000,
            )
            .unwrap();
        }
        let run = summarize(log.as_bytes(), 0).unwrap();
        let interval = run.sustained_page_reads.unwrap();
        assert_eq!(interval.start.elapsed_ms, 19_000.0);
        assert_eq!(interval.end.elapsed_ms, 29_000.0);
        assert_eq!(interval.minimum_reads_per_sec, 35.0);
        let mut output = String::new();
        run.counts(&mut output, "Candidate");
        assert!(output.contains("at least 35.00/s from 19.0s to 29.0s"));
        assert!(output.contains("began 0.0 frames/s"));
    }
}
