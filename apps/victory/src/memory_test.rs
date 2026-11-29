//! Windows samples taken independently of rendering, including before the first frame.

use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::ProcessStatus::{
    K32GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub(crate) struct Sampler {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Sampler {
    pub(crate) fn start() -> Option<Self> {
        if std::env::var_os("VICTORY_MEMORY_TEST").as_deref() != Some("1".as_ref()) {
            return None;
        }
        let start = Instant::now();
        if !sample(start) {
            tracing::warn!(
                "Windows memory test could not query the initial process or system counters"
            );
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        match thread::Builder::new()
            .name("victory-memory-test".into())
            .spawn(move || {
                loop {
                    thread::park_timeout(Duration::from_secs(1));
                    sample(start);
                    if worker_stop.load(Relaxed) {
                        break;
                    }
                }
            }) {
            Ok(thread) => Some(Self {
                stop,
                thread: Some(thread),
            }),
            Err(error) => {
                tracing::warn!(%error, "could not start the Windows memory sampler");
                None
            }
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn sample(start: Instant) -> bool {
    let mut process = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let mut system = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: both calls write to local, correctly sized structures.
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut process).cast(), process.cb) != 0
            && K32GetPerformanceInfo(&mut system, system.cb) != 0
    };
    if !ok {
        return false;
    }
    let mib = |bytes: usize| bytes >> 20;
    let pages = |count: usize| mib(count.saturating_mul(system.PageSize));
    let frames = victory_hle::frames_begun();
    tracing::info!(
        "memory test sample: elapsed_ms={} frames={} private_mib={} peak_private_mib={} working_mib={} peak_working_mib={} physical_total_mib={} physical_free_mib={} commit_mib={} commit_limit_mib={} commit_free_mib={} faults_total={}",
        start.elapsed().as_millis(),
        frames,
        mib(process.PrivateUsage),
        mib(process.PeakPagefileUsage),
        mib(process.WorkingSetSize),
        mib(process.PeakWorkingSetSize),
        pages(system.PhysicalTotal),
        pages(system.PhysicalAvailable),
        pages(system.CommitTotal),
        pages(system.CommitLimit),
        pages(system.CommitLimit.saturating_sub(system.CommitTotal)),
        process.PageFaultCount,
    );
    true
}
