//! Windows samples taken independently of rendering, including before the first frame.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use victory_hle::modules::xmem::{process_memory, system_performance};
use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows_sys::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW};
use windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;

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
        let mut physical_kib = 0;
        // SAFETY: the API writes one u64 to our output.
        if unsafe { GetPhysicallyInstalledSystemMemory(&mut physical_kib) } != 0 {
            tracing::info!(
                "memory test hardware: installed_physical_mib={}",
                physical_kib >> 10
            );
        }
        if !sample(start, Some("startup")) {
            tracing::warn!(
                "Windows memory test could not query the initial process or system counters"
            );
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        match thread::Builder::new()
            .name("victory-memory-test".into())
            .spawn(move || {
                let mut paging = Paging::open();
                if paging.is_none() {
                    tracing::warn!("Windows system paging counters are unavailable");
                }
                loop {
                    thread::park_timeout(Duration::from_secs(1));
                    let stopping = worker_stop.load(Relaxed);
                    sample(start, stopping.then_some("shutdown"));
                    if let Some(paging) = &mut paging {
                        paging.sample(start);
                    }
                    if stopping {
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

/// Local system counters. The worker alone owns the PDH query.
struct Paging {
    query: PDH_HQUERY,
    reads: PDH_HCOUNTER,
    pages_in: PDH_HCOUNTER,
    pages_out: PDH_HCOUNTER,
    collected: Instant,
}

impl Paging {
    fn open() -> Option<Self> {
        let mut query = std::ptr::null_mut();
        // SAFETY: a null data source selects the live system and the output is writable.
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |name: &str| {
            let path: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let mut counter = std::ptr::null_mut();
            // SAFETY: a live query, NUL-terminated path, and writable output.
            let status = unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) };
            if status == 0 {
                counter
            } else {
                std::ptr::null_mut()
            }
        };
        let mut paging = Self {
            query,
            reads: add(r"\Memory\Page Reads/sec"),
            pages_in: add(r"\Memory\Pages Input/sec"),
            pages_out: add(r"\Memory\Pages Output/sec"),
            collected: Instant::now(),
        };
        // SAFETY: prime the live query before reading rates in the worker loop.
        if (paging.reads.is_null() && paging.pages_in.is_null() && paging.pages_out.is_null())
            || unsafe { PdhCollectQueryData(paging.query) } != 0
        {
            return None;
        }
        paging.collected = Instant::now();
        Some(paging)
    }

    fn sample(&mut self, start: Instant) {
        // Shutdown can wake the sampler early. Keep rate samples at least
        // one second apart even when the final process sample is immediate.
        if self.collected.elapsed() < Duration::from_secs(1) {
            return;
        }
        // SAFETY: this worker alone owns the query and its counters.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return;
        }
        self.collected = Instant::now();
        let reads = counter_value(self.reads);
        let pages_in = counter_value(self.pages_in);
        let pages_out = counter_value(self.pages_out);
        if reads.is_some() || pages_in.is_some() || pages_out.is_some() {
            let format_rate = |value: Option<f64>| {
                value.map_or_else(|| "unavailable".into(), |rate| format!("{rate:.2}"))
            };
            tracing::info!(
                "memory test paging: elapsed_ms={} frames={} page_reads_per_sec={} pages_in_per_sec={} pages_out_per_sec={}",
                start.elapsed().as_millis(),
                victory_hle::frames_begun(),
                format_rate(reads),
                format_rate(pages_in),
                format_rate(pages_out)
            );
        }
    }
}

impl Drop for Paging {
    fn drop(&mut self) {
        // SAFETY: the query owns its counter handles and is closed once.
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn counter_value(counter: PDH_HCOUNTER) -> Option<f64> {
    if counter.is_null() {
        return None;
    }
    let mut value = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: PDH_FMT_DOUBLE selects doubleValue and the output is writable.
    let result = unsafe {
        PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut value)
    };
    if result != 0 || !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
        return None;
    }
    // SAFETY: successful PDH_FMT_DOUBLE formatting initialized doubleValue.
    let rate = unsafe { value.Anonymous.doubleValue };
    (rate.is_finite() && rate >= 0.0).then_some(rate)
}

#[derive(Default)]
struct PageFiles {
    count: usize,
    allocated_pages: usize,
    used_pages: usize,
}

fn record_page_files(stage: &str, page_bytes: usize) {
    unsafe extern "system" fn collect(
        context: *mut std::ffi::c_void,
        info: *mut ENUM_PAGE_FILE_INFORMATION,
        _filename: windows_sys::core::PCWSTR,
    ) -> windows_sys::core::BOOL {
        // SAFETY: EnumPageFiles provides a valid record and forwards the
        // pointer to our live totals. The callback runs synchronously.
        let (totals, info) = unsafe { (&mut *context.cast::<PageFiles>(), &*info) };
        totals.count += 1;
        totals.allocated_pages = totals.allocated_pages.saturating_add(info.TotalSize);
        totals.used_pages = totals.used_pages.saturating_add(info.TotalInUse);
        1
    }

    let mut totals = PageFiles::default();
    // SAFETY: the callback and totals remain valid through enumeration.
    if unsafe { K32EnumPageFilesW(Some(collect), (&raw mut totals).cast()) } == 0 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(stage, %error, "Windows page-file totals unavailable");
        return;
    }
    let mib = |pages: usize| pages.saturating_mul(page_bytes) >> 20;
    tracing::info!(
        "memory test page files: stage={stage} count={} allocated_mib={} used_mib={}",
        totals.count,
        mib(totals.allocated_pages),
        mib(totals.used_pages)
    );
}

fn sample(start: Instant, page_file_stage: Option<&str>) -> bool {
    let (Some(process), Some(system)) = (process_memory(), system_performance()) else {
        return false;
    };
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
    if let Some(stage) = page_file_stage {
        record_page_files(stage, system.PageSize);
    }
    true
}
