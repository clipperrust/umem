//! The card's own sensors for the performance panel: temperature, clocks,
//! power, fan, load, what limits the clock, the PCIe link and its traffic.
//! NVIDIA's cards only, through NVML (`nvml.dll`, installed with the
//! driver), loaded when the panel first asks and never otherwise; other
//! cards and a missing library give none.
//!
//! [`read`] is slow by the frame's measure (the PCIe counters sample for
//! 20 ms) and is called from the panel's own thread, never a game thread.

use std::ffi::c_void;
use std::sync::OnceLock;

/// One reading. A figure the card does not give is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub name: String,
    pub temperature_c: Option<u32>,
    /// Graphics clock now and at most, MHz.
    pub clock_mhz: Option<u32>,
    pub clock_max_mhz: Option<u32>,
    pub memory_clock_mhz: Option<u32>,
    /// Watts drawn and the limit.
    pub power_w: Option<f32>,
    pub power_limit_w: Option<f32>,
    pub fan_percent: Option<u32>,
    /// The card's and its memory controller's load, percent.
    pub load_percent: Option<u32>,
    pub memory_load_percent: Option<u32>,
    /// Memory used and in all, bytes.
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    /// The performance state (0 the fastest).
    pub pstate: Option<u32>,
    /// What holds the clock down now ([`limit_text`]).
    pub limits: Option<u64>,
    /// The PCIe link: generation, lanes, and at most.
    pub pcie: Option<(u32, u32)>,
    pub pcie_max: Option<(u32, u32)>,
    /// PCIe traffic to and from the card, MB/s.
    pub pcie_rx_mb: Option<f32>,
    pub pcie_tx_mb: Option<f32>,
}

/// The reasons the clock is held down, as NVML gives them, said shortly:
/// the most telling first; "none" when nothing holds it.
pub(crate) fn limit_text(reasons: u64) -> &'static str {
    const IDLE: u64 = 0x1;
    const POWER_CAP: u64 = 0x4;
    const HW_SLOWDOWN: u64 = 0x8;
    const SYNC_BOOST: u64 = 0x10;
    const SW_THERMAL: u64 = 0x20;
    const HW_THERMAL: u64 = 0x40;
    const POWER_BRAKE: u64 = 0x80;
    if reasons & (HW_THERMAL | SW_THERMAL) != 0 {
        "HEAT"
    } else if reasons & (HW_SLOWDOWN | POWER_BRAKE) != 0 {
        "HW SLOWDOWN"
    } else if reasons & POWER_CAP != 0 {
        "POWER LIMIT"
    } else if reasons & SYNC_BOOST != 0 {
        "sync boost"
    } else if reasons & IDLE != 0 {
        "idle"
    } else {
        "none"
    }
}

type Device = *mut c_void;

/// NVML's functions this reads.
struct Nvml {
    device: Device,
    temperature: unsafe extern "C" fn(Device, u32, *mut u32) -> i32,
    clock: unsafe extern "C" fn(Device, u32, *mut u32) -> i32,
    max_clock: unsafe extern "C" fn(Device, u32, *mut u32) -> i32,
    power: unsafe extern "C" fn(Device, *mut u32) -> i32,
    power_limit: unsafe extern "C" fn(Device, *mut u32) -> i32,
    fan: unsafe extern "C" fn(Device, *mut u32) -> i32,
    utilization: unsafe extern "C" fn(Device, *mut [u32; 2]) -> i32,
    memory: unsafe extern "C" fn(Device, *mut [u64; 3]) -> i32,
    pstate: unsafe extern "C" fn(Device, *mut u32) -> i32,
    limits: unsafe extern "C" fn(Device, *mut u64) -> i32,
    link_gen: unsafe extern "C" fn(Device, *mut u32) -> i32,
    link_width: unsafe extern "C" fn(Device, *mut u32) -> i32,
    max_link_gen: unsafe extern "C" fn(Device, *mut u32) -> i32,
    max_link_width: unsafe extern "C" fn(Device, *mut u32) -> i32,
    throughput: unsafe extern "C" fn(Device, u32, *mut u32) -> i32,
    name: String,
}

// SAFETY: NVML's calls are thread-safe and the handle is process-wide.
unsafe impl Send for Nvml {}
// SAFETY: as above.
unsafe impl Sync for Nvml {}

fn nvml() -> Option<&'static Nvml> {
    static NVML: OnceLock<Option<Nvml>> = OnceLock::new();
    NVML.get_or_init(load).as_ref()
}

fn load() -> Option<Nvml> {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: loading the driver's own library by name; system paths only.
    let lib = ["nvml.dll", "C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll"]
        .iter()
        .map(|p| unsafe { LoadLibraryW(wide(p).as_ptr()) })
        .find(|h| !h.is_null())?;
    macro_rules! get {
        ($name:literal) => {
            sym(lib, concat!($name, "\0"))?
        };
    }
    let init: unsafe extern "C" fn() -> i32 = get!("nvmlInit_v2");
    let count: unsafe extern "C" fn(*mut u32) -> i32 = get!("nvmlDeviceGetCount_v2");
    let by_index: unsafe extern "C" fn(u32, *mut Device) -> i32 = get!("nvmlDeviceGetHandleByIndex_v2");
    let name_of: unsafe extern "C" fn(Device, *mut u8, u32) -> i32 = get!("nvmlDeviceGetName");
    // SAFETY: NVML's documented start; then plain queries into locals.
    unsafe {
        if init() != 0 {
            return None;
        }
        let mut n = 0;
        if count(&mut n) != 0 || n == 0 {
            return None;
        }
        // The card the layer draws with when it is named, else the first.
        let wanted = crate::host::host().and_then(|h| h.adapter_identity()).map(|a| a.0);
        let mut chosen: Option<(Device, String)> = None;
        for i in 0..n {
            let mut device: Device = std::ptr::null_mut();
            if by_index(i, &mut device) != 0 {
                continue;
            }
            let mut name = [0u8; 96];
            name_of(device, name.as_mut_ptr(), name.len() as u32);
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let name = String::from_utf8_lossy(&name[..end]).into_owned();
            let matches = wanted.as_deref().is_some_and(|w| w.contains(name.trim_start_matches("NVIDIA ")));
            if chosen.is_none() || matches {
                chosen = Some((device, name));
            }
            if matches {
                break;
            }
        }
        let (device, name) = chosen?;
        Some(Nvml {
            device,
            temperature: get!("nvmlDeviceGetTemperature"),
            clock: get!("nvmlDeviceGetClockInfo"),
            max_clock: get!("nvmlDeviceGetMaxClockInfo"),
            power: get!("nvmlDeviceGetPowerUsage"),
            power_limit: get!("nvmlDeviceGetEnforcedPowerLimit"),
            fan: get!("nvmlDeviceGetFanSpeed"),
            utilization: get!("nvmlDeviceGetUtilizationRates"),
            memory: get!("nvmlDeviceGetMemoryInfo"),
            pstate: get!("nvmlDeviceGetPerformanceState"),
            limits: get!("nvmlDeviceGetCurrentClocksThrottleReasons"),
            link_gen: get!("nvmlDeviceGetCurrPcieLinkGeneration"),
            link_width: get!("nvmlDeviceGetCurrPcieLinkWidth"),
            max_link_gen: get!("nvmlDeviceGetMaxPcieLinkGeneration"),
            max_link_width: get!("nvmlDeviceGetMaxPcieLinkWidth"),
            throughput: get!("nvmlDeviceGetPcieThroughput"),
            name,
        })
    }
}

/// The function `name` (NUL-ended) of `lib`, as the function type `F`.
fn sym<F: Copy>(lib: windows_sys::Win32::Foundation::HMODULE, name: &str) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: a symbol of a loaded library; the caller names it by the type
    // NVML gives it, a function pointer as large as the address.
    unsafe {
        let f = windows_sys::Win32::System::LibraryLoader::GetProcAddress(lib, name.as_ptr())?;
        Some(std::mem::transmute_copy(&f))
    }
}

/// Reads the card's sensors now, if it has NVML (an NVIDIA card).
pub(crate) fn read() -> Option<Reading> {
    let n = nvml()?;
    let d = n.device;
    // SAFETY: NVML's queries on its own handle, each into a local of the
    // type it writes.
    unsafe {
        let one = |f: unsafe extern "C" fn(Device, *mut u32) -> i32| {
            let mut v = 0;
            (f(d, &mut v) == 0).then_some(v)
        };
        let kind = |f: unsafe extern "C" fn(Device, u32, *mut u32) -> i32, k: u32| {
            let mut v = 0;
            (f(d, k, &mut v) == 0).then_some(v)
        };
        let mut use_ = [0u32; 2];
        let utilization = ((n.utilization)(d, &mut use_) == 0).then_some(use_);
        let mut mem = [0u64; 3];
        let memory = ((n.memory)(d, &mut mem) == 0).then_some(mem);
        let mut why = 0u64;
        let limits = ((n.limits)(d, &mut why) == 0).then_some(why);
        let link = one(n.link_gen).zip(one(n.link_width));
        let link_max = one(n.max_link_gen).zip(one(n.max_link_width));
        // KB/s, over a 20 ms sample each.
        let traffic = |k| kind(n.throughput, k).map(|kb| kb as f32 / 1024.0);
        Some(Reading {
            name: n.name.clone(),
            temperature_c: kind(n.temperature, 0),
            clock_mhz: kind(n.clock, 0),
            clock_max_mhz: kind(n.max_clock, 0),
            memory_clock_mhz: kind(n.clock, 2),
            power_w: one(n.power).map(|mw| mw as f32 / 1000.0),
            power_limit_w: one(n.power_limit).map(|mw| mw as f32 / 1000.0),
            fan_percent: one(n.fan),
            load_percent: utilization.map(|u| u[0]),
            memory_load_percent: utilization.map(|u| u[1]),
            memory_total: memory.map(|m| m[0]),
            memory_used: memory.map(|m| m[2]),
            pstate: one(n.pstate),
            limits,
            pcie: link,
            pcie_max: link_max,
            pcie_rx_mb: traffic(1),
            pcie_tx_mb: traffic(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_limit_says_the_most_telling_reason() {
        assert_eq!(limit_text(0), "none");
        assert_eq!(limit_text(0x1), "idle");
        assert_eq!(limit_text(0x4), "POWER LIMIT");
        assert_eq!(limit_text(0x4 | 0x40), "HEAT");
    }

    #[test]
    fn no_nvidia_card_reads_as_none() {
        // Under Wine there is no NVML; on an NVIDIA PC this reads the card.
        if let Some(r) = read() {
            assert!(!r.name.is_empty());
        }
    }
}
