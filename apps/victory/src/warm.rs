//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 128;
/// Small queues can spread work over more workers without making tiny batches.
const MIN_BATCH: usize = 40;
/// Recycle between jobs if the driver and shader translations need more than this.
const WORKER_PRIVATE_LIMIT: usize = 768 << 20;
const MEMORY_CHECK_INTERVAL: usize = 8;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);
/// A worker could not read the pipeline book. Its remaining jobs are retryable.
const EXIT_PIPELINE_BOOK: i32 = 65;
const EXIT_RECYCLE: i32 = 66;

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;
/// Pipelines the driver or translator refused, by fingerprint: not tried
/// again until either changes (`--again` tries them).
const REFUSED_FILE: &str = "warm-refused.txt";
/// Memory Windows keeps beside the workers, and what one is let use before
/// it is recycled.
const RESERVE: u64 = 4 << 30;
const PER_WORKER: u64 = 768 << 20;
/// How often a waiting worker looks whether memory now allows it.
const MEMORY_POLL: Duration = Duration::from_secs(3);
/// Microseconds the workers spent in the driver's compiler.
static DRIVER_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn folder() -> Result<PathBuf> {
    victory_core::Config::load()?.cache_subdir("pipelines")
}

pub fn probe_mesh(mesh: u64, pixel: u64) -> Result<()> {
    let dir = folder()?;
    let which = known::mesh_pair(&dir, mesh, pixel);
    anyhow::ensure!(
        !which.is_empty(),
        "no recorded graphics states for mesh {mesh:016x} and pixel {pixel:016x} in {}",
        dir.display()
    );
    println!("Checking {} recorded pipeline states for mesh {mesh:016x}, pixel {pixel:016x}", which.len());
    known::use_translations(dir.with_file_name("shaders"));
    let mut checked = 0;
    known::make(&dir, &which, |index, result| match result {
        None => println!("Checking recorded pipeline #{index}"),
        Some((ms, result)) => {
            checked += 1;
            match result {
                Ok(()) => println!("Recorded pipeline #{index}: created after {ms:.1} ms"),
                Err(why) => println!("Recorded pipeline #{index}: refused after {ms:.1} ms: {why}"),
            }
        }
    })?;
    anyhow::ensure!(checked == which.len(), "could not read all matching states from the pipeline cache");
    Ok(())
}

/// Leave memory for Windows and the pipeline library while workers compile.
fn automatic_jobs(cores: usize, available_bytes: Option<u64>) -> usize {
    let by_memory = available_bytes.map_or(4, |available| {
        available.saturating_sub(RESERVE) / PER_WORKER
    });
    most_jobs(cores).min(by_memory as usize).max(1)
}

/// As many workers as the processor would take.
fn most_jobs(cores: usize) -> usize {
    (cores.saturating_mul(2) / 3).clamp(1, 10)
}

/// Whether memory now has room for one more worker.
fn room_for_another() -> bool {
    memory_headroom().is_some_and(|available| available >= RESERVE + PER_WORKER)
}

/// The size of NVIDIA's shader cache on disk, where the made pipelines go.
fn driver_cache_bytes() -> Option<u64> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let dir = Path::new(&local).join("NVIDIA").join("DXCache");
    let entries = std::fs::read_dir(dir).ok()?;
    Some(entries.filter_map(|e| e.ok()?.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
}

fn memory_headroom() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: zero is valid and the API fills a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: status is writable for the duration of the call.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0)
        .then_some(status.ullAvailPhys.min(status.ullAvailPageFile))
}

fn select_pipelines(
    records: &[known::RecordedPipeline],
    done: &HashSet<&str>,
    bad: &HashSet<String>,
    early: &HashSet<&str>,
    again: bool,
    used: bool,
    limit: Option<usize>,
) -> Vec<usize> {
    // Keep first-use priority, then keep variants of the same shaders close
    // together so a worker can reuse their translations and compiler state.
    let mut all: Vec<usize> = (0..records.len())
        .filter(|&n| {
            let key = records[n].key.as_str();
            (again || !done.contains(key))
                && (again || !bad.contains(key))
                && (!used || early.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| {
        let record = &records[n];
        (!early.contains(record.key.as_str()), record.shader_order, &record.key)
    });
    all.truncate(limit.unwrap_or(usize::MAX));
    all
}

/// Previously refused mesh PSOs get a retry with the new count mode.
/// Keep unrelated refusals and any outcome already recorded with the retry.
fn recorded_refusals(text: &str, fingerprint: &str, retry_fingerprint: &str) -> HashSet<String> {
    let previous = text.lines().filter(|line| {
        !line.contains("D3D12 mesh pipeline refused (0x80070057)")
    }).collect::<Vec<_>>().join("\n");
    let mut refused = known::parse_bad_keys(&previous, fingerprint);
    refused.extend(known::parse_bad_keys(text, retry_fingerprint));
    refused
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, these: Option<String>) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    let began = Instant::now();
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    let fingerprint = known::fingerprint();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join(known::WARM_BAD_FILE);
    let records = known::indexed_records(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
        {
            done.insert(key);
        }
    }
    let bad: HashSet<String> = if known::bad_list_disabled() {
        HashSet::new()
    } else {
        let text = std::fs::read_to_string(&bad_file).unwrap_or_default();
        known::parse_bad_keys(&text, &fingerprint)
    };
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    let refused_file = dir.join(REFUSED_FILE);
    // Refusals now include the alternate mesh-count attempt. Keep successful
    // warmup records and crash quarantines as they are.
    let refusal_fingerprint = blake3::hash(format!("{fingerprint}:alternate-mesh-counts").as_bytes())
        .to_hex()[..16].to_owned();
    let refused_before = recorded_refusals(
        &std::fs::read_to_string(&refused_file).unwrap_or_default(),
        &fingerprint,
        &refusal_fingerprint,
    );
    let mut skipped = bad.clone();
    skipped.extend(refused_before.iter().filter(|key| !done.contains(key.as_str())).cloned());
    let all = select_pipelines(&records, &done, &skipped, &early, again, used, limit);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let asked = jobs.is_some();
    let jobs = crate::preparation_workers(jobs.unwrap_or_else(|| {
        let available = memory_headroom();
        let workers = automatic_jobs(cores, available);
        tracing::info!(workers, cores, available_mib = ?available.map(|bytes| bytes >> 20),
            "automatic pipeline preparation worker limit");
        workers
    }));
    // Chosen by memory at the start: more join while memory has room.
    let most = if asked { jobs } else { crate::preparation_workers(most_jobs(cores)).max(jobs) };
    println!(
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {jobs} processes",
        records.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    let refused_skipped = refused_before.len().saturating_sub(refused_before.iter().filter(|k| done.contains(k.as_str())).count());
    if refused_skipped > 0 && !again {
        println!("{refused_skipped} refused by this driver before: not tried again (--again tries them)");
    }
    if most > jobs {
        println!("Up to {most} processes while memory has room.");
    }
    let cache_before = driver_cache_bytes();
    if all.is_empty() {
        println!("No saved pipelines need preparation.");
        return Ok(());
    }
    println!("Up to {AT_ONCE} pipelines per worker, grouped by shader.");
    let state = Mutex::new(WarmStats::default());
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    let refused_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&refused_file)?);
    let recycled = run_batches_growing(
        &all,
        jobs,
        most,
        room_for_another,
        |batch| start_worker(batch, &records),
        |n, ms, result| {
            let key = &records[n].key;
            if ms >= SLOW_MS {
                let _ = writeln!(lock(&slow_out), "\n{key} {ms:.0}");
            }
            let mut state = lock(&state);
            state.times.push(ms);
            let created = match result {
                Ok(()) => true,
                Err(reason) => {
                    if known::refusal_lasts(&reason) {
                        let _ = writeln!(lock(&refused_out), "{}", known::format_bad_entry(key, &refusal_fingerprint, &reason));
                    }
                    state.refusals.entry(reason).or_default().note(n, early.contains(key.as_str()));
                    false
                }
            };
            let count = state.times.len() + state.crashed;
            if count == 1 || count.is_multiple_of(250) {
                println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
            }
            drop(state);
            if created {
                let _ = writeln!(lock(&done_out), "{fingerprint} {key}");
            }
        },
        |n, why| {
            let key = &records[n].key;
            println!("pipeline {n} {key}: {why}");
            let _ = writeln!(lock(&bad_out), "{}", known::format_bad_entry(key, &fingerprint, &why));
            lock(&state).crashed += 1;
        },
    )?;
    let WarmStats { mut times, refusals, crashed } = state.into_inner().unwrap_or_else(|e| e.into_inner());
    let refused: usize = refusals.values().map(|group| group.count).sum();
    for (reason, group) in refusals {
        println!(
            "Refused pipelines: {} ({reason}); {} previously drawn",
            group.count, group.previously_drawn
        );
        for index in group.examples {
            let record = &records[index];
            let [first, second] = record.shader_order;
            println!("  pipeline #{index} {} shaders {first:016x}/{second:016x}", record.key);
        }
    }
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    let elapsed = began.elapsed().as_secs_f64();
    let build_seconds = times.iter().sum::<f64>() / 1e3;
    println!(
        "{} created, {refused} refused, {crashed} crashed or timed out in {elapsed:.1} s ({recycled} workers recycled early for memory); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {build_seconds:.1} s",
        times.len() - refused,
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0)
    );
    let driver_seconds = DRIVER_US.load(Ordering::Relaxed) as f64 / 1e6;
    println!(
        "Of the {build_seconds:.0} s: {driver_seconds:.0} s in the driver's compiler, {:.0} s reading and preparing shaders",
        (build_seconds - driver_seconds).max(0.0)
    );
    if let (Some(before), Some(after)) = (cache_before, driver_cache_bytes()) {
        println!(
            "NVIDIA shader cache: {:.2} GB before, {:.2} GB after{}",
            before as f64 / 1e9,
            after as f64 / 1e9,
            if after <= before && times.len() > 1000 {
                " (did not grow: the driver may be dropping pipelines; raise its Shader Cache Size)"
            } else {
                ""
            }
        );
    }
    Ok(())
}

#[derive(Default)]
struct WarmStats {
    times: Vec<f64>,
    refusals: BTreeMap<String, RefusalGroup>,
    crashed: usize,
}

#[derive(Default)]
struct RefusalGroup {
    count: usize,
    previously_drawn: usize,
    examples: Vec<usize>,
}

impl RefusalGroup {
    fn note(&mut self, index: usize, previously_drawn: bool) {
        self.count += 1;
        self.previously_drawn += usize::from(previously_drawn);
        if self.examples.len() < 3 {
            self.examples.push(index);
        }
    }
}

#[cfg(test)]
fn run_batches(
    all: &[usize],
    jobs: usize,
    start: impl Fn(&[usize]) -> Result<Child> + Sync,
    each: impl Fn(usize, f64, Result<(), String>) + Sync,
    bad: impl Fn(usize, String) + Sync,
) -> Result<usize> {
    run_batches_growing(all, jobs, jobs, || false, start, each, bad)
}

/// `jobs` workers at once, and up to `most` while `room` says memory has
/// room for one more (asked before each batch of those past `jobs`).
fn run_batches_growing(
    all: &[usize],
    jobs: usize,
    most: usize,
    room: impl Fn() -> bool + Sync,
    start: impl Fn(&[usize]) -> Result<Child> + Sync,
    each: impl Fn(usize, f64, Result<(), String>) + Sync,
    bad: impl Fn(usize, String) + Sync,
) -> Result<usize> {
    let most = most.max(jobs);
    let batch_size = all.len().div_ceil(most).clamp(MIN_BATCH, AT_ONCE);
    let chunks: Vec<&[usize]> = all.chunks(batch_size).collect();
    let next = AtomicUsize::new(0);
    let recycled = AtomicUsize::new(0);
    // Stop launching workers after a setup failure. In-flight workers can still report.
    let failure = OnceLock::new();
    std::thread::scope(|s| {
        for worker in 0..most.min(chunks.len()) {
            let (next, recycled, failure, chunks, room, start, each, bad) =
                (&next, &recycled, &failure, &chunks, &room, &start, &each, &bad);
            s.spawn(move || {
                loop {
                    // One past the first `jobs` waits for room, and gives up
                    // when the work runs out first.
                    if worker >= jobs {
                        while !room() {
                            if next.load(Ordering::Relaxed) >= chunks.len() || failure.get().is_some() {
                                return;
                            }
                            std::thread::sleep(MEMORY_POLL);
                        }
                    }
                    let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                    let mut rest = chunk;
                    while !rest.is_empty() {
                        if failure.get().is_some() {
                            return;
                        }
                        let outcome = start(rest)
                            .context("could not start warm worker")
                            .and_then(|process| child(process, rest, &each));
                        match outcome {
                            Ok(WorkerExit::Failed(made, why)) => {
                                let remaining = &rest[made..];
                                let Some((&n, after)) = remaining.split_first() else {
                                    break;
                                };
                                bad(n, why);
                                rest = after;
                            }
                            Ok(WorkerExit::Complete) => break,
                            Ok(WorkerExit::Recycle(made)) => {
                                recycled.fetch_add(1, Ordering::Relaxed);
                                rest = &rest[made..];
                            }
                            Err(error) => {
                                let _ = failure.set(error);
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    failure.into_inner().map_or_else(|| Ok(recycled.into_inner()), Err)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn start_worker(these: &[usize], records: &[known::RecordedPipeline]) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, NORMAL_PRIORITY_CLASS};
    let mut flags = NORMAL_PRIORITY_CLASS;
    if std::env::var_os("VICTORY_NO_CONSOLE").is_some_and(|value| value == "1") {
        flags |= CREATE_NO_WINDOW;
    }
    let exe = std::env::current_exe().context("could not locate the warm worker executable")?;
    let list: Vec<String> = these.iter().map(|&n| format!("{n}:{}", records[n].offset)).collect();
    Command::new(&exe)
        .args(["warm", "--these", &list.join(",")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(flags)
        .spawn()
        .with_context(|| format!("could not spawn {}", exe.display()))
}

enum WorkerExit {
    Complete,
    Recycle(usize),
    Failed(usize, String),
}

fn child(
    mut process: Child,
    expected: &[usize],
    mut each: impl FnMut(usize, f64, Result<(), String>),
) -> Result<WorkerExit> {
    let Some(out) = process.stdout.take() else {
        let _ = process.kill();
        process.wait().context("warm worker stdout unavailable, failed to reap worker")?;
        anyhow::bail!("warm worker stdout unavailable");
    };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        let watchdog = s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                let left = LONGEST.saturating_sub(lock(&heard).elapsed());
                if left.is_zero() {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
                std::thread::park_timeout(left);
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            if let Some(ms) = line.strip_prefix("driver ").and_then(|ms| ms.parse::<f64>().ok()) {
                DRIVER_US.fetch_add((ms * 1e3) as u64, Ordering::Relaxed);
                continue;
            }
            let mut words = line.splitn(5, ' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
                && expected.get(made) == Some(&n)
            {
                let result = match there {
                    "1" => Ok(()),
                    "0" => Err(words.next().unwrap_or("reason unavailable").to_owned()),
                    _ => continue,
                };
                made += 1;
                each(n, ms, result);
            }
        }
        over.store(true, Ordering::Relaxed);
        watchdog.thread().unpark();
    });
    let status = lock(&process).wait();
    if status.as_ref().is_ok_and(|s| s.code() == Some(EXIT_PIPELINE_BOOK)) {
        anyhow::bail!("warm worker could not read the pipeline cache; remaining pipelines are still pending");
    }
    if status.as_ref().is_ok_and(|s| s.code() == Some(EXIT_RECYCLE)) {
        anyhow::ensure!(made > 0 && made < expected.len(), "warm worker exited without a batch to resume");
        return Ok(WorkerExit::Recycle(made));
    }
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        anyhow::ensure!(made == expected.len(), "warm worker exited before reporting all assigned pipelines");
        return Ok(WorkerExit::Complete);
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    Ok(WorkerExit::Failed(made, why))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these = these.split(',').map(|job| {
        let (n, offset) = job.split_once(':').context("invalid warm job")?;
        Ok((n.parse::<usize>()?, offset.parse::<u64>()?))
    }).collect::<Result<Vec<_>>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    let total = these.len();
    let mut completed = 0;
    let result = known::make_at(dir, these, |n, came| {
        if came.is_some() && writeln!(out, "driver {:.3}", known::take_driver_ms()).is_err() {
            std::process::exit(1);
        }
        let told = match &came {
            None => writeln!(out, "at {n}"),
            Some((ms, Ok(()))) => writeln!(out, "made {n} {ms:.2} 1"),
            Some((ms, Err(why))) => writeln!(out, "made {n} {ms:.2} 0 {why}"),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
        if came.is_some() {
            completed += 1;
            if completed < total && completed.is_multiple_of(MEMORY_CHECK_INTERVAL)
                && victory_hle::modules::xmem::process_memory()
                    .is_some_and(|memory| memory.PrivateUsage >= WORKER_PRIVATE_LIMIT)
            {
                std::process::exit(EXIT_RECYCLE);
            }
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    if let Err(error) = result {
        eprintln!("reading saved pipelines: {error}");
        std::process::exit(EXIT_PIPELINE_BOOK);
    }
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    #[test]
    fn automatic_pipeline_workers_fit_cpu_and_memory_headroom() {
        const GIB: u64 = 1 << 30;
        assert_eq!(automatic_jobs(24, Some(2 * GIB)), 1);
        assert_eq!(automatic_jobs(24, Some(7 * GIB)), 4);
        assert_eq!(automatic_jobs(24, Some(16 * GIB)), 10);
        assert_eq!(automatic_jobs(3, Some(16 * GIB)), 2);
        assert_eq!(automatic_jobs(24, None), 4);
        assert_eq!(automatic_jobs(1, Some(0)), 1);
    }

    fn fake_child(script: &str, stdout: Stdio) -> Result<Child> {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        Ok(Command::new(cmd)
            .args(["/d", "/c"])
            .raw_arg(script)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()?)
    }

    #[test]
    fn missing_executable_leaves_the_batch_pending() {
        let missing = std::env::temp_dir().join(format!("victory-missing-worker-{}.exe", std::process::id()));
        assert!(!missing.try_exists().unwrap());
        let starts = AtomicUsize::new(0);
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        let result = run_batches(
            &[7, 8, 9],
            1,
            |_| {
                starts.fetch_add(1, Ordering::Relaxed);
                Ok(Command::new(&missing).spawn()?)
            },
            |n, _, _| lock(&done).push(n),
            |n, _| lock(&bad).push(n),
        );
        assert_eq!(starts.load(Ordering::Relaxed), 1);
        assert!(lock(&done).is_empty());
        assert!(lock(&bad).is_empty());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("start warm worker"));
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn extra_workers_wait_for_memory_and_all_work_is_done() {
        let keys: Vec<usize> = (0..3 * MIN_BATCH).collect();
        for room in [false, true] {
            let done = Mutex::new(Vec::new());
            let threads = Mutex::new(HashSet::new());
            run_batches_growing(
                &keys,
                1,
                3,
                || room,
                |rest| {
                    lock(&threads).insert(std::thread::current().id());
                    let script: Vec<String> = rest.iter().map(|n| format!("echo made {n} 1 1")).collect();
                    fake_child(&script.join("&"), Stdio::piped())
                },
                |n, _, _| lock(&done).push(n),
                |_, _| panic!("unexpected bad pipeline"),
            )
            .unwrap();
            let mut done = lock(&done).clone();
            done.sort_unstable();
            assert_eq!(done, keys);
            if !room {
                assert_eq!(lock(&threads).len(), 1, "no room: only the first worker runs");
            }
        }
        assert!(known::refusal_lasts("D3D12 graphics pipeline refused (0x80070057)"));
        assert!(!known::refusal_lasts("D3D12 graphics pipeline refused (0x887a0005)"));
        assert!(!known::refusal_lasts("recorded shader missing or unreadable"));
    }

    #[test]
    fn missing_stdout_is_a_startup_failure() {
        let error = run_batches(
            &[1, 2],
            1,
            |_| fake_child("exit /b 0", Stdio::null()),
            |_, _, _| panic!("unexpected completion"),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("stdout"));
    }

    #[test]
    fn unreadable_pipeline_book_leaves_jobs_pending() {
        let error = run_batches(
            &[1, 2],
            1,
            |_| fake_child(&format!("exit /b {EXIT_PIPELINE_BOOK}"), Stdio::piped()),
            |_, _, _| panic!("unexpected completion"),
            |_, _| panic!("a cache read failure must not quarantine a pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("remaining pipelines are still pending"));
    }

    #[test]
    fn worker_exit_records_the_failed_pipeline_and_resumes() {
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9],
            1,
            |rest| match rest {
                [7, 8, 9] => fake_child("echo made 7 3.5 1&exit /b 7", Stdio::piped()),
                [9] => fake_child("echo made 9 2.0 0 invalid recorded pipeline", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| lock(&bad).push((n, why)),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(7, 3.5, Ok(())), (9, 2.0, Err("invalid recorded pipeline".into()))]);
        let bad = lock(&bad);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].0, 8);
        assert!(!bad[0].1.is_empty());
    }

    #[test]
    fn worker_recycling_resumes_the_unfinished_jobs_without_quarantining_them() {
        let done = Mutex::new(Vec::new());
        let recycled = run_batches(
            &[7, 8, 9],
            1,
            |rest| match rest {
                [7, 8, 9] => fake_child(&format!("echo made 7 1 1&exit /b {EXIT_RECYCLE}"), Stdio::piped()),
                [8, 9] => fake_child("echo made 8 1 1&echo made 9 1 1", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, _, _| lock(&done).push(n),
            |_, _| panic!("memory recycling is not a compiler failure"),
        )
        .unwrap();
        assert_eq!(recycled, 1);
        assert_eq!(*lock(&done), [7, 8, 9]);
    }

    #[test]
    fn startup_failure_preserves_another_workers_completion() {
        // Hold the failed start until its peer has reported the only key in its chunk.
        let keys: Vec<_> = (0..=MIN_BATCH).collect();
        let (confirmed, received) = std::sync::mpsc::channel();
        let received = Mutex::new(received);
        let error = run_batches(
            &keys,
            2,
            |chunk| {
                if chunk[0] == 0 {
                    assert_eq!(lock(&received).recv_timeout(Duration::from_secs(5)).unwrap(), MIN_BATCH);
                    anyhow::bail!("worker unavailable")
                }
                fake_child(&format!("echo made {MIN_BATCH} 1 1"), Stdio::piped())
            },
            |n, _, _| confirmed.send(n).unwrap(),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("worker unavailable"));
    }

    #[test]
    fn select_pipelines_skips_current_bad_and_retries_on_again_or_new_fingerprint() {
        let hex_key = |c: char| c.to_string().repeat(32);
        let (k_done, k_bad_current, k_bad_old, k_legacy_bad, k_fresh) = (
            hex_key('0'),
            hex_key('1'),
            hex_key('2'),
            hex_key('3'),
            hex_key('4'),
        );
        let records = [
            k_done.clone(),
            k_bad_current.clone(),
            k_bad_old.clone(),
            k_legacy_bad.clone(),
            k_fresh.clone(),
        ].map(|key| known::RecordedPipeline { key, offset: 0, shader_order: [0; 2] });
        let done = HashSet::from([k_done.as_str()]);
        let early = HashSet::from([k_bad_current.as_str(), k_fresh.as_str()]);
        let current_entry = known::format_bad_entry(&k_bad_current, "1111111111111111", "exit code: 0xc0000005");
        assert_eq!(current_entry.split(' ').next(), Some(k_bad_current.as_str()));
        let old_entry = known::format_bad_entry(&k_bad_old, "0000000000000000", "hung for 180 s");
        let bad_text = format!(
            "# comment\n\
             {current_entry}\n\
             {old_entry}\n\
             {k_legacy_bad} legacy crash\n"
        );
        let bad = known::parse_bad_keys(&bad_text, "1111111111111111");
        assert_eq!(bad, HashSet::from([k_bad_current.clone(), k_legacy_bad]));

        // Early non-done/non-bad first (k_fresh = 4), then stale-fingerprint k_bad_old (2).
        assert_eq!(select_pipelines(&records, &done, &bad, &early, false, false, None), vec![4, 2]);
        // --again retries done and bad pipelines (early indices 1, 4 first, then 0, 2, 3).
        assert_eq!(select_pipelines(&records, &done, &bad, &early, true, false, None), vec![1, 4, 0, 2, 3]);
        assert_eq!(select_pipelines(&records, &done, &bad, &early, true, true, None), vec![1, 4]);
        // Simulating VICTORY_WARM_BAD=0 clears bad while still honoring done.
        assert_eq!(
            select_pipelines(&records, &done, &HashSet::new(), &early, false, false, None),
            vec![1, 4, 2, 3]
        );
    }

    #[test]
    fn groups_shader_variants_after_previously_used_pipelines() {
        let records = [("a", [2, 2]), ("b", [1, 9]), ("c", [2, 1]), ("d", [1, 9])]
            .map(|(key, shader_order)| known::RecordedPipeline { key: key.into(), offset: 0, shader_order });
        assert_eq!(
            select_pipelines(
                &records,
                &HashSet::new(),
                &HashSet::new(),
                &HashSet::from(["a"]),
                false,
                false,
                None,
            ),
            [0, 1, 3, 2]
        );
    }
}
