//! Launch-time graphics presets. Saved custom settings are kept separately.

use serde::{Deserialize, Serialize};

use crate::options::Options;

const GIB: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlayProfile {
    #[default]
    Custom,
    Automatic,
    LowMemory,
    Balanced,
    SeriesX,
}

impl PlayProfile {
    fn label(self) -> &'static str {
        match self {
            Self::Custom => "Custom settings",
            Self::Automatic => "Automatic (recommended)",
            Self::LowMemory => "Low memory · Series S",
            Self::Balanced => "Balanced · Series S",
            Self::SeriesX => "Higher detail · Series X at 1080p",
        }
    }
}

#[derive(Default)]
pub(crate) struct Hardware {
    ram_bytes: Option<u64>,
    logical_cpus: Option<usize>,
    adapters: Vec<Adapter>,
}

struct Adapter {
    index: u32,
    name: String,
    dedicated_bytes: u64,
    vendor: u32,
}

impl Hardware {
    fn adapter(&self, requested: &str) -> Option<&Adapter> {
        let requested = requested.trim();
        if requested.is_empty() {
            // On hybrid PCs the game can select another device after checking
            // driver capabilities. Use a fallback unless a GPU was specified.
            return match self.adapters.as_slice() {
                [only] => Some(only),
                _ => None,
            };
        }
        if let Ok(index) = requested.parse::<u32>() {
            return self.adapters.iter().find(|gpu| gpu.index == index);
        }
        let name = requested.to_lowercase();
        self.adapters
            .iter()
            .find(|gpu| gpu.name.to_lowercase().contains(&name))
    }

    fn recommendation(&self, requested: &str) -> PlayProfile {
        let (Some(ram), Some(gpu)) = (self.ram_bytes, self.adapter(requested)) else {
            return PlayProfile::LowMemory;
        };
        if ram >= 32 * GIB
            && gpu.dedicated_bytes >= 12 * GIB
            && self.logical_cpus.is_some_and(|count| count >= 8)
            && matches!(gpu.vendor, 0x1002 | 0x10de)
        {
            PlayProfile::SeriesX
        } else if ram >= 24 * GIB && gpu.dedicated_bytes >= 8 * GIB {
            PlayProfile::Balanced
        } else {
            PlayProfile::LowMemory
        }
    }

    fn description(&self, requested: &str) -> String {
        if !cfg!(windows) && self.ram_bytes.is_none() && self.adapters.is_empty() {
            return "Automatic checks RAM, graphics memory and CPU on Windows.".into();
        }
        let mut parts = Vec::new();
        if let Some(ram) = self.ram_bytes {
            parts.push(format!("{:.0} GB RAM", ram as f64 / GIB as f64));
        }
        if let Some(cpu) = self.logical_cpus {
            parts.push(format!("{cpu} logical CPUs"));
        }
        parts.push(match self.adapter(requested) {
            Some(gpu) => format!(
                "{} ({:.1} GB dedicated)",
                gpu.name,
                gpu.dedicated_bytes as f64 / GIB as f64
            ),
            None if self.adapters.len() > 1 && requested.trim().is_empty() => {
                "Multiple GPUs detected".into()
            }
            None => "Graphics memory unavailable".into(),
        });
        parts.join(" · ")
    }
}

#[cfg(windows)]
fn detect() -> Hardware {
    use windows::Win32::Graphics::Dxgi::*;
    use windows_sys::Win32::System::SystemInformation::{
        GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };

    let mut installed_kib = 0;
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: both output buffers are live and match the required Win32 types.
    let ram_bytes = unsafe {
        if GetPhysicallyInstalledSystemMemory(&mut installed_kib) != 0 && installed_kib != 0 {
            installed_kib.checked_mul(1024)
        } else {
            (GlobalMemoryStatusEx(&mut status) != 0 && status.ullTotalPhys != 0)
                .then_some(status.ullTotalPhys)
        }
    };
    let adapters = (|| -> windows::core::Result<Vec<Adapter>> {
        let mut adapters = Vec::new();
        // SAFETY: DXGI creates the factory and returns live adapter references
        // and their descriptors by value. No D3D12 device is created.
        unsafe {
            let factory = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?;
            for index in 0.. {
                let adapter = match factory.EnumAdapters1(index) {
                    Ok(adapter) => adapter,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error),
                };
                let desc = adapter.GetDesc1()?;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
                    || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8c)
                {
                    continue;
                }
                let count = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                adapters.push(Adapter {
                    index,
                    name: String::from_utf16_lossy(&desc.Description[..count])
                        .trim()
                        .to_owned(),
                    dedicated_bytes: desc.DedicatedVideoMemory as u64,
                    vendor: desc.VendorId,
                });
            }
        }
        Ok(adapters)
    })()
    .unwrap_or_default();
    Hardware {
        ram_bytes,
        logical_cpus: std::thread::available_parallelism()
            .ok()
            .map(|count| count.get()),
        adapters,
    }
}

#[cfg(not(windows))]
fn detect() -> Hardware {
    Hardware::default()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProfileSummary {
    pub(crate) selected: PlayProfile,
    pub(crate) label: &'static str,
    pub(crate) description: &'static str,
    pub(crate) hardware: Option<String>,
    pub(crate) low_memory: bool,
}

struct Resolved {
    selected: PlayProfile,
    effective: PlayProfile,
    hardware: Option<String>,
}

impl Resolved {
    fn choose(saved: &Options, hardware: Option<&Hardware>) -> Self {
        let selected = saved.play_profile;
        let effective = if selected == PlayProfile::Automatic {
            hardware.map_or(PlayProfile::LowMemory, |pc| {
                pc.recommendation(&saved.adapter)
            })
        } else {
            selected
        };
        Self {
            selected,
            effective,
            hardware: hardware.map(|pc| pc.description(&saved.adapter)),
        }
    }

    fn apply(&self, saved: &Options) -> Options {
        if self.effective == PlayProfile::Custom {
            return saved.clone();
        }
        let series_x = self.effective == PlayProfile::SeriesX;
        Options {
            console: if series_x { "series-x" } else { "series-s" }.into(),
            output: if series_x { "1920x1080" } else { "" }.into(),
            low_memory: self.effective == PlayProfile::LowMemory,
            fast_frames: false,
            adapter: saved.adapter.clone(),
            keyboard_mouse: saved.keyboard_mouse,
            invert_mouse: saved.invert_mouse,
            mouse_sensitivity: saved.mouse_sensitivity.clone(),
            prompt_style: saved.prompt_style.clone(),
            vehicle_camera: saved.vehicle_camera.clone(),
            ads_sensitivity: saved.ads_sensitivity.clone(),
            left_click_melee: saved.left_click_melee,
            flight_mouse: saved.flight_mouse,
            dualsense_haptics: saved.dualsense_haptics,
            dualsense_triggers: saved.dualsense_triggers.clone(),
            dualsense_light_bar: saved.dualsense_light_bar.clone(),
            dualsense_touchpad: saved.dualsense_touchpad.clone(),
            dualsense_trigger_strength: saved.dualsense_trigger_strength.clone(),
            skip_intro: saved.skip_intro,
            panel: saved.panel,
            performance_overlay: saved.performance_overlay.clone(),
            borderless_mode: saved.borderless_mode.clone(),
            no_tearing: saved.no_tearing,
            stretch_picture: saved.stretch_picture,
            frame_rate: saved.frame_rate.clone(),
            performance: saved.performance.clone(),
            engine_build: saved.engine_build.clone(),
            debug: saved.debug,
            ..Options::default()
        }
    }

    fn summary(self, low_memory: bool) -> ProfileSummary {
        let description = match self.effective {
            PlayProfile::Custom => "Uses the options you saved in Engine settings.",
            PlayProfile::LowMemory => "Uses Series S and a smaller memory budget.",
            PlayProfile::Balanced => "Uses Series S with the standard memory budget.",
            PlayProfile::SeriesX => "Uses Series X at 1080p.",
            PlayProfile::Automatic => {
                unreachable!("automatic always resolves to a playable preset")
            }
        };
        ProfileSummary {
            selected: self.selected,
            label: self.effective.label(),
            description,
            hardware: self.hardware,
            low_memory,
        }
    }
}

pub(crate) fn probe(selected: PlayProfile) -> Option<Hardware> {
    (selected == PlayProfile::Automatic).then(detect)
}

pub(crate) fn resolve(saved: &Options, hardware: Option<&Hardware>) -> (Options, ProfileSummary) {
    let hardware = hardware.filter(|_| saved.play_profile == PlayProfile::Automatic);
    let profile = Resolved::choose(saved, hardware);
    let options = profile.apply(saved);
    let summary = profile.summary(options.low_memory);
    (options, summary)
}

/// The extra switch that keeps Series X on a PC too small for it.
const ALLOW_SERIES_X: &str = "VICTORY_ALLOW_SERIES_X";

/// Hardware for the Series X handoff, whenever settings can request it.
pub(crate) fn probe_series_x(saved: &Options) -> Option<Hardware> {
    (saved.console == "series-x" || saved.play_profile == PlayProfile::SeriesX).then(detect)
}

/// Series X settings on a PC with under 24 GB of RAM or a card
/// with under 10 GB: played as Series S at the title's own output, without
/// the Series X PC upscaling and its frame generation. Series X there fills the card and the RAM as
/// the world streams in (1-2 fps, then the driver removes the device:
/// reports of an RTX 4060 Laptop, 16 GB). `VICTORY_ALLOW_SERIES_X=1` in the
/// extra switches keeps it. None: nothing changed (unknown hardware too).
pub(crate) fn fit_series_x(saved: &Options, hardware: &Hardware) -> Option<(Options, String)> {
    if saved.console != "series-x"
        || saved.overrides().is_ok_and(|switches| switches.get(ALLOW_SERIES_X).is_some_and(|value| value == "1"))
    {
        return None;
    }
    let ram = hardware.ram_bytes.filter(|&bytes| bytes < 24 * GIB);
    let gpu = hardware.adapter(&saved.adapter).or_else(|| {
        // With no selection, the largest adapter can rule out a guaranteed
        // VRAM shortfall. It must never hide a known system RAM shortfall.
        if saved.adapter.trim().is_empty() {
            hardware.adapters.iter().max_by_key(|gpu| gpu.dedicated_bytes)
        } else {
            None
        }
    }).filter(|gpu| gpu.dedicated_bytes < 10 * GIB);
    if ram.is_none() && gpu.is_none() {
        return None;
    }
    let mut options = saved.clone();
    options.console = "series-s".into();
    options.low_memory = true;
    options.output.clear();
    options.fsr.clear();
    // Frame generation goes with the Series X PC upscaling here (`Options::validate`).
    options.frame_generation.clear();
    options.fsr_frame_generation = false;
    let details = [
        ram.map(|ram| format!("{:.0} GB of RAM", ram as f64 / GIB as f64)),
        gpu.map(|gpu| format!("{} with {:.1} GB of dedicated memory", gpu.name, gpu.dedicated_bytes as f64 / GIB as f64)),
    ].into_iter().flatten().collect::<Vec<_>>().join(" and ");
    let note = format!(
        "Detected {details}. This session uses Series S at the game's own resolution with Low memory enabled. \
         Add {ALLOW_SERIES_X}=1 to Extra switches to keep Series X."
    );
    Some((options, note))
}

pub(crate) fn summary(saved: &Options) -> ProfileSummary {
    resolve(saved, probe(saved.play_profile).as_ref()).1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc(ram: u64, vram: u64, cpus: usize) -> Hardware {
        Hardware {
            ram_bytes: Some(ram * GIB),
            logical_cpus: Some(cpus),
            adapters: vec![Adapter {
                index: 0,
                name: "NVIDIA RTX".into(),
                vendor: 0x10de,
                dedicated_bytes: vram * GIB,
            }],
        }
    }

    #[test]
    fn hardware_thresholds_choose_conservative_play_settings() {
        assert_eq!(
            Hardware::default().recommendation(""),
            PlayProfile::LowMemory
        );
        for (ram, vram, cpus, expected) in [
            (16, 8, 12, PlayProfile::LowMemory),
            (32, 6, 12, PlayProfile::LowMemory),
            (24, 8, 8, PlayProfile::Balanced),
            (32, 12, 6, PlayProfile::Balanced),
            (32, 12, 8, PlayProfile::SeriesX),
        ] {
            assert_eq!(pc(ram, vram, cpus).recommendation(""), expected);
        }
    }

    #[test]
    fn custom_series_x_plays_as_series_s_on_a_small_pc() {
        let saved = Options {
            console: "series-x".into(),
            output: "3840x2160".into(),
            fsr: "quality".into(),
            frame_generation: "dlss".into(),
            ..Options::default()
        };
        let (fitted, note) = fit_series_x(&saved, &pc(16, 8, 16)).unwrap();
        assert_eq!(fitted.console, "series-s");
        assert!(fitted.output.is_empty() && fitted.fsr.is_empty());
        assert!(fitted.frame_generation.is_empty());
        assert!(fitted.low_memory);
        fitted.validate().unwrap();
        assert!(note.contains("Series S"));
        assert!(fit_series_x(&saved, &pc(32, 12, 16)).is_none());
        assert!(fit_series_x(&saved, &pc(32, 8, 16)).is_some());
        assert!(fit_series_x(&saved, &Hardware::default()).is_none());
        let kept = Options { more: "VICTORY_ALLOW_SERIES_X = 1".into(), ..saved.clone() };
        assert!(fit_series_x(&kept, &pc(16, 8, 16)).is_none());
        let series_s = Options { console: "series-s".into(), output: String::new(), fsr: String::new(), ..saved };
        assert!(fit_series_x(&series_s, &pc(16, 8, 16)).is_none());
    }

    #[test]
    fn a_known_memory_limit_is_enough_to_fit_series_x() {
        let saved = Options { console: "series-x".into(), ..Options::default() };
        let mut hybrid = pc(16, 8, 16);
        hybrid.adapters.push(Adapter {
            index: 1,
            name: "Integrated".into(),
            dedicated_bytes: 0,
            vendor: 0x8086,
        });
        assert!(hybrid.adapter("").is_none());
        assert!(fit_series_x(&saved, &hybrid).is_some());
        hybrid.ram_bytes = None;
        assert!(fit_series_x(&saved, &hybrid).is_some());
        hybrid.adapters[0].dedicated_bytes = 12 * GIB;
        assert!(fit_series_x(&saved, &hybrid).is_none());
        hybrid.ram_bytes = Some(16 * GIB);
        hybrid.adapters.clear();
        assert!(fit_series_x(&saved, &hybrid).is_some());
    }

    #[test]
    fn multiple_adapters_need_a_match_to_promote_the_profile() {
        let mut hardware = pc(32, 12, 16);
        hardware.adapters.push(Adapter {
            index: 2,
            name: "Integrated".into(),
            vendor: 0x8086,
            dedicated_bytes: 0,
        });
        assert_eq!(hardware.recommendation(""), PlayProfile::LowMemory);
        assert_eq!(hardware.recommendation("nvidia"), PlayProfile::SeriesX);
        assert_eq!(hardware.recommendation("0"), PlayProfile::SeriesX);
        assert_eq!(hardware.recommendation("2"), PlayProfile::LowMemory);
        assert_eq!(hardware.recommendation("unknown"), PlayProfile::LowMemory);
    }

    #[test]
    fn a_preset_applies_for_the_launch_and_preserves_controls_and_custom_settings() {
        let saved = Options {
            play_profile: PlayProfile::Automatic,
            console: "series-x".into(),
            fsr: "quality".into(),
            upscaler: "fsr".into(),
            frame_generation: "fsr".into(),
            hardware_ray_tracing: true,
            upload_feed_live: true,
            keyboard_mouse: true,
            borderless_mode: "exact".into(),
            no_tearing: true,
            stretch_picture: true,
            frame_rate: "40".into(),
            adapter: "0".into(),
            more: "VICTORY_HOST_RT=1".into(),
            ..Options::default()
        };
        let low = Resolved::choose(&saved, Some(&pc(16, 8, 12))).apply(&saved);
        assert_eq!(low.console, "series-s");
        assert!(low.low_memory);
        assert!(low.for_safe_retry().low_memory);
        assert!(low.keyboard_mouse);
        assert_eq!(low.borderless_mode, "exact");
        assert!(low.no_tearing && low.stretch_picture);
        assert_eq!(low.frame_rate, "40");
        assert_eq!(low.adapter, "0");
        assert!(!low.upload_feed_live && !low.hardware_ray_tracing);
        assert!(low.fsr.is_empty() && low.frame_generation.is_empty() && low.more.is_empty());
        let high = Resolved::choose(&saved, Some(&pc(32, 12, 12))).apply(&saved);
        assert_eq!(
            (high.console.as_str(), high.output.as_str()),
            ("series-x", "1920x1080")
        );
        high.validate().unwrap();
        assert!(saved.hardware_ray_tracing && saved.upload_feed_live);
        assert_eq!(saved.frame_generation, "fsr");
    }
}
