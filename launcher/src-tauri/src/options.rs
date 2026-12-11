use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::play_profiles::PlayProfile;
use crate::session::Action;

pub type Environment = BTreeMap<String, String>;
const PRESETS: &str = include_str!("../../../scripts/play-presets.json");

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub play_profile: PlayProfile,
    pub console: String,
    pub gpu: String,
    pub affinity: String,
    pub memory_plan: String,
    pub low_memory: bool,
    pub wait_for_gpu: bool,
    pub async_sharing: bool,
    pub inline_gpu_readback: bool,
    pub adaptive_sweep: bool,
    pub limit_pipeline_stalls: bool,
    pub pipeline_pressure: bool,
    pub keep_drawn_pipelines: bool,
    pub stream_geometry: bool,
    pub direct_readback: bool,
    pub batch_list_recycle: bool,
    pub cache_heap_bindings: bool,
    pub ready_pipelines: String,
    pub storage_workers: String,
    /// "safe" (the default), "all" or "off" ([`Presets::performance_safe`]).
    pub performance: String,
    pub preparation_workers: String,
    pub umem_large_buffers: bool,
    pub umem_residency: bool,
    pub umem_prefetch: bool,
    pub umem_ownership: bool,
    pub upload_feed_check: bool,
    pub upload_feed_live: bool,
    pub gpu_read_only: String,
    pub fsr: String,
    pub upscaler: String,
    pub fsr_frame_generation: bool,
    pub frame_generation: String,
    pub dlss_fg_multiplier: String,
    pub gpu_only_indirect_budget: bool,
    pub fsr_dir: String,
    pub dlss_dir: String,
    pub adapter: String,
    pub output: String,
    pub ray_tracing: bool,
    pub hardware_ray_tracing: bool,
    pub sparse_ray_tracing: bool,
    pub renderer: bool,
    pub precise_barriers: bool,
    pub textures: bool,
    pub residency_priority: bool,
    pub audio_lock: bool,
    pub wave64: bool,
    pub memory: bool,
    pub census: bool,
    pub gpu_pass_timing: bool,
    pub alloc_hook: bool,
    pub debug: bool,
    pub panel: bool,
    pub rtx_residency: bool,
    pub fast_frames: bool,
    pub keyboard_mouse: bool,
    pub invert_mouse: bool,
    pub dualsense_haptics: bool,
    pub dualsense_touchpad: String,
    pub dualsense_trigger_strength: String,
    pub borderless_mode: String,
    pub skip_intro: bool,
    pub mouse_sensitivity: String,
    pub more: String,
}

#[cfg(test)]
#[test]
fn larp_controls_preserve_old_defaults_and_emit_selected_switches() {
    let old: Options = serde_json::from_str("{}").unwrap();
    assert!(old.residency_priority);
    assert!(!old.audio_lock);
    assert_eq!(old.dualsense_touchpad, "auto");
    assert_eq!(old.dualsense_trigger_strength, "strong");
    let options = Options {
        residency_priority: false,
        audio_lock: true,
        dualsense_touchpad: "split".into(),
        dualsense_trigger_strength: "weak".into(),
        borderless_mode: "exact".into(),
        ..old
    };
    let env = options.environment(Action::Play, false, Path::new(".")).unwrap();
    for (key, value) in [
        ("VICTORY_RESIDENCY_PRIORITY", "0"),
        ("VICTORY_AUDIO_LOCK", "1"),
        ("VICTORY_DS_TOUCHPAD", "split"),
        ("VICTORY_DS_TRIGGER_STRENGTH", "weak"),
        ("VICTORY_BORDERLESS", "1"),
        ("VICTORY_BORDERLESS_EXACT", "1"),
    ] {
        assert_eq!(env.get(key).map(String::as_str), Some(value));
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            play_profile: PlayProfile::Custom,
            console: "series-s".into(),
            gpu: "auto".into(),
            affinity: String::new(),
            memory_plan: String::new(),
            low_memory: false,
            wait_for_gpu: false,
            async_sharing: false,
            inline_gpu_readback: false,
            adaptive_sweep: false,
            limit_pipeline_stalls: false,
            pipeline_pressure: false,
            keep_drawn_pipelines: false,
            stream_geometry: false,
            direct_readback: false,
            batch_list_recycle: true,
            cache_heap_bindings: true,
            ready_pipelines: String::new(),
            storage_workers: String::new(),
            performance: "safe".into(),
            preparation_workers: String::new(),
            umem_large_buffers: false,
            umem_residency: false,
            umem_prefetch: false,
            umem_ownership: false,
            upload_feed_check: false,
            upload_feed_live: false,
            gpu_read_only: "off".into(),
            fsr: String::new(),
            upscaler: String::new(),
            fsr_frame_generation: false,
            frame_generation: String::new(),
            dlss_fg_multiplier: "2".into(),
            gpu_only_indirect_budget: false,
            fsr_dir: String::new(),
            dlss_dir: String::new(),
            adapter: String::new(),
            output: String::new(),
            ray_tracing: false,
            hardware_ray_tracing: false,
            sparse_ray_tracing: false,
            renderer: false,
            precise_barriers: false,
            textures: false,
            residency_priority: true,
            audio_lock: false,
            wave64: false,
            memory: false,
            census: false,
            gpu_pass_timing: false,
            alloc_hook: false,
            debug: false,
            panel: false,
            rtx_residency: false,
            fast_frames: true,
            keyboard_mouse: false,
            invert_mouse: false,
            dualsense_haptics: false,
            dualsense_touchpad: "auto".into(),
            dualsense_trigger_strength: "strong".into(),
            borderless_mode: String::new(),
            skip_intro: false,
            mouse_sensitivity: String::new(),
            more: String::new(),
        }
    }
}

#[derive(Deserialize)]
struct Presets {
    default: Environment,
    diagnostics: Environment,
    safe: Environment,
    fast: Environment,
    memory: Environment,
    memory_diagnostics: Environment,
    census: Environment,
    rtx_residency: Environment,
    /// The changes with no known risk to what is drawn, on by default.
    performance_safe: Environment,
    /// Also the experimental ones (Performance: Everything).
    performance_all: Environment,
}

impl Options {
    pub fn for_safe_retry(&self) -> Self {
        Self {
            low_memory: self.low_memory,
            keyboard_mouse: self.keyboard_mouse,
            invert_mouse: self.invert_mouse,
            skip_intro: self.skip_intro,
            debug: self.debug,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<()> {
        for (name, value, allowed) in [
            (
                "Console profile",
                &self.console,
                &["series-s", "series-x"][..],
            ),
            ("Shader target", &self.gpu, &["auto", "nvidia", "amd"]),
            (
                "Game threads",
                &self.affinity,
                &["", "title", "free", "spread"],
            ),
            (
                "Unified memory",
                &self.memory_plan,
                &["", "off", "shadow", "place"],
            ),
            (
                "Read-only GPU memory",
                &self.gpu_read_only,
                &["off", "verify", "optimize"],
            ),
            (
                "PC upscaling",
                &self.fsr,
                &["", "quality", "balanced", "performance"],
            ),
            ("Starting upscaler", &self.upscaler, &["", "fsr", "dlss"]),
            ("Frame generation", &self.frame_generation, &["", "fsr", "dlss"]),
            ("DLSS frame multiplier", &self.dlss_fg_multiplier, &["2", "3", "4", "5", "6"]),
            ("Game streaming workers", &self.storage_workers, &["", "2", "4", "8"]),
            ("Performance", &self.performance, &["off", "safe", "all"]),
            ("Identical pipeline reuse", &self.ready_pipelines, &["", "measure", "reuse"]),
            ("Graphics preparation workers", &self.preparation_workers, &["", "1", "2", "4"]),
            ("PlayStation touchpad", &self.dualsense_touchpad, &["auto", "map", "split", "off"]),
            ("DualSense adaptive trigger strength", &self.dualsense_trigger_strength, &["strong", "medium", "weak", "off"]),
            ("Borderless display", &self.borderless_mode, &["", "exact", "composed"]),
        ] {
            ensure!(allowed.contains(&value.as_str()), "Invalid {name} option.");
        }
        ensure!(
            self.fsr.is_empty() || self.console == "series-x",
            "Select Series X to use PC upscaling."
        );
        ensure!(
            [
                "",
                "1280x720",
                "1664x936",
                "1920x1080",
                "2560x1440",
                "3840x2160"
            ]
            .contains(&self.output.as_str()),
            "Invalid render resolution."
        );
        ensure!(
            self.output.is_empty() || self.console == "series-x",
            "A custom output resolution requires Series X."
        );
        ensure!(
            self.fsr.is_empty() || matches!(self.output.as_str(), "" | "1920x1080" | "2560x1440" | "3840x2160"),
            "PC upscaling supports 1080p, 1440p, or 4K output."
        );
        ensure!(
            self.mouse_sensitivity.is_empty()
                || self
                    .mouse_sensitivity
                    .parse::<f32>()
                    .is_ok_and(|value| value.is_finite() && value > 0.0),
            "Mouse sensitivity must be greater than zero."
        );
        ensure!(self.frame_generation_mode().is_empty() || !self.fsr.is_empty(),
            "Select a PC upscaling quality mode to use the frame generation options.");
        self.overrides()?;
        Ok(())
    }

    fn overrides(&self) -> Result<Environment> {
        let mut result = Environment::new();
        for (index, line) in self.more.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let error = || {
                format!(
                    "Extra switches line {} must use VICTORY_NAME=value.",
                    index + 1
                )
            };
            let (key, value) = line.split_once('=').with_context(error)?;
            let key = key.trim();
            let suffix = key.strip_prefix("VICTORY_").with_context(error)?;
            ensure!(
                !suffix.is_empty()
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    && !value.contains('\0'),
                "{}",
                error()
            );
            ensure!(
                !matches!(
                    key,
                    "VICTORY_GAME_DIR"
                        | "VICTORY_NO_CONSOLE"
                        | "VICTORY_RELAUNCHED_FROM"
                        | "VICTORY_FSR_4K"
                        | "VICTORY_GPU_RO_CHECK"
                        | "VICTORY_GPU_RO_SKIP"
                ),
                "Use the launcher controls for {key}."
            );
            result.insert(key.to_string(), value.trim().to_string());
        }
        Ok(result)
    }

    pub fn environment(&self, action: Action, safe_mode: bool, base: &Path) -> Result<Environment> {
        if safe_mode {
            self.for_safe_retry().build_environment(action, true, base)
        } else {
            self.build_environment(action, false, base)
        }
    }

    fn build_environment(&self, action: Action, safe_mode: bool, base: &Path) -> Result<Environment> {
        self.validate()?;
        let presets: Presets =
            serde_json::from_str(PRESETS).context("Could not load the launcher presets")?;
        let mut environment = if safe_mode { presets.safe } else { presets.default };
        environment.extend(presets.diagnostics);
        if !safe_mode {
            environment.extend(presets.fast);
            // Every action, Prepare too: some change how shaders translate,
            // and the shader cache is keyed on them.
            if self.performance != "off" {
                environment.extend(presets.performance_safe);
            }
            if self.performance == "all" {
                environment.extend(presets.performance_all);
            }
        }
        environment.insert("VICTORY_RESIDENCY".into(), "1".into());
        if self.rtx_residency {
            environment.extend(presets.rtx_residency);
            if std::env::var_os("VICTORY_CACHE_DIR").is_none_or(|path| path.is_empty()) {
                environment.insert(
                    "VICTORY_CACHE_DIR".into(),
                    base.join("cache-pareto").to_string_lossy().into_owned(),
                );
            }
        }

        if !safe_mode && (self.memory || action.diagnostics()) {
            environment.extend(presets.memory);
            environment.extend(presets.memory_diagnostics);
        }
        if !safe_mode && (self.census || action.diagnostics()) {
            environment.extend(presets.census);
        }
        if self.gpu_pass_timing && matches!(action, Action::Play | Action::MemoryTest | Action::Test) {
            environment.insert("VICTORY_GPU_PASS_TIMING".into(), "1".into());
        }
        if matches!(action, Action::Play | Action::MemoryTest | Action::Test) {
            if self.upload_feed_check {
                environment.insert("VICTORY_UPLOAD_FEED_CHECK".into(), "1".into());
            }
            if self.upload_feed_live {
                environment.insert("VICTORY_UPLOAD_FEED".into(), "1".into());
            }
            if self.pipeline_pressure {
                environment.insert("VICTORY_PIPELINE_PRESSURE".into(), "1".into());
            }
            if !safe_mode {
                for (enabled, switch) in [
                    (self.keep_drawn_pipelines, "VICTORY_KEEP_DRAWN_PIPELINES"),
                    (self.stream_geometry, "VICTORY_STREAM_GEOMETRY"),
                    (self.direct_readback, "VICTORY_DIRECT_READBACK"),
                ] {
                    if enabled {
                        environment.insert(switch.into(), "1".into());
                    }
                }
            }
        }
        for (enabled, switch, value) in [
            (self.ray_tracing && !self.hardware_ray_tracing, "VICTORY_BVH_BUILDER", "1"),
            (self.hardware_ray_tracing, "VICTORY_HOST_RT", "1"),
            (self.hardware_ray_tracing && self.sparse_ray_tracing, "VICTORY_RT_SPARSE", "1"),
            (self.precise_barriers, "VICTORY_PRECISE_BARRIERS", "1"),
            (self.textures, "VICTORY_BCPACK_CACHE", "1"),
            (!self.residency_priority || safe_mode, "VICTORY_RESIDENCY_PRIORITY", "0"),
            (self.audio_lock, "VICTORY_AUDIO_LOCK", "1"),
            (!self.borderless_mode.is_empty(), "VICTORY_BORDERLESS", "1"),
            (self.borderless_mode == "exact", "VICTORY_BORDERLESS_EXACT", "1"),
            (self.borderless_mode == "composed", "VICTORY_BORDERLESS_COMPOSED", "1"),
            (self.wave64, "VICTORY_WAVE_WIDE", "safe"),
            (self.alloc_hook, "VICTORY_ALLOC_HOOK", "1"),
            (self.panel, "VICTORY_PANEL", "1"),
            (self.fast_frames && !safe_mode, "VICTORY_FRAME_INTERVAL_MS", "16.667"),
            (self.keyboard_mouse, "VICTORY_CONTROLS", "mnk"),
            (self.invert_mouse, "VICTORY_MOUSE_INVERT_Y", "1"),
            (self.dualsense_haptics, "VICTORY_HAPTICS", "1"),
            (self.skip_intro, "VICTORY_SKIP_BINK", "intro"),
            (self.wait_for_gpu && !safe_mode, "VICTORY_LATE_WAIT", "0"),
            (self.async_sharing && !self.wait_for_gpu && !safe_mode, "VICTORY_UMEM_ASYNC", "1"),
            (self.inline_gpu_readback && self.wait_for_gpu, "VICTORY_CARD_INLINE_READBACK", "1"),
            (self.adaptive_sweep && !self.wait_for_gpu, "VICTORY_ADAPTIVE_SWEEP", "1"),
            (self.limit_pipeline_stalls, "VICTORY_LIMIT_PIPELINE_STALLS", "1"),
            (self.batch_list_recycle && !safe_mode, "VICTORY_BATCH_LIST_RECYCLE", "1"),
            (self.cache_heap_bindings && !safe_mode, "VICTORY_CACHE_HEAP_BINDINGS", "1"),
            (self.umem_large_buffers, "VICTORY_UMEM_LARGE_BUFFERS", "1"),
            (self.umem_residency, "VICTORY_UMEM_RESIDENCY", "1"),
            (self.umem_prefetch, "VICTORY_UMEM_PREFETCH", "1"),
            (self.umem_ownership, "VICTORY_UMEM_OWNERSHIP", "1"),
            (self.gpu_only_indirect_budget, "VICTORY_INDIRECT_GPU_ONLY_BUDGET", "1"),
        ] {
            if enabled {
                environment.insert(switch.into(), value.into());
            }
        }
        if !safe_mode && (self.renderer || action.memory_comparison().is_some()) {
            for name in ["CONSTANTS", "DESCRIPTORS", "CBV", "GUARD", "JOURNAL"] {
                environment.insert(format!("VICTORY_PORT_{name}"), "1".into());
            }
        }
        for (key, value) in [
            ("VICTORY_AFFINITY", self.affinity.as_str()),
            ("VICTORY_UMEM", self.memory_plan.as_str()),
            ("VICTORY_FSR_4K", self.fsr.as_str()),
            (
                "VICTORY_UPSCALER",
                if self.fsr.is_empty() {
                    ""
                } else {
                    self.upscaler.as_str()
                },
            ),
            ("VICTORY_FIDELITYFX_DIR", self.fsr_dir.trim()),
            ("VICTORY_DLSS_DIR", self.dlss_dir.trim()),
            ("VICTORY_D3D12_ADAPTER", self.adapter.trim()),
            ("VICTORY_OUTPUT", self.output.as_str()),
            ("VICTORY_DSTORAGE_WORKERS", self.storage_workers.as_str()),
            ("VICTORY_READY_PIPELINES", self.ready_pipelines.as_str()),
            ("VICTORY_MOUSE_SENS", self.mouse_sensitivity.as_str()),
            ("VICTORY_DS_TOUCHPAD", self.dualsense_touchpad.as_str()),
            ("VICTORY_DS_TRIGGER_STRENGTH", self.dualsense_trigger_strength.as_str()),
            ("VICTORY_LOG", if self.debug { "debug" } else { "info" }),
        ] {
            if !value.is_empty() {
                environment.insert(key.into(), value.into());
            }
        }
        if matches!(action, Action::Prepare) && !self.preparation_workers.is_empty() {
            environment.insert("VICTORY_PREPARE_WORKERS".into(), self.preparation_workers.clone());
        }
        environment.extend(self.overrides()?);
        let frame_generation = self.frame_generation_mode();
        if !frame_generation.is_empty() {
            environment.entry("VICTORY_FRAMEGEN".into()).or_insert_with(|| frame_generation.into());
        }
        if environment.get("VICTORY_FRAMEGEN").is_some_and(|mode| mode == "dlss") {
            environment.entry("VICTORY_DLSS_FG_MULTIPLIER".into()).or_insert_with(|| self.dlss_fg_multiplier.clone());
        }
        for (mode, key) in [
            ("verify", "VICTORY_GPU_RO_CHECK"),
            ("optimize", "VICTORY_GPU_RO_SKIP"),
        ] {
            let enabled = !safe_mode && self.gpu_read_only == mode;
            environment.insert(key.into(), u8::from(enabled).to_string());
        }
        if safe_mode || self.low_memory {
            environment.insert(
                "VICTORY_LOW_MEMORY".into(),
                u8::from(self.low_memory).to_string(),
            );
        }
        if action.memory_recording() {
            environment.insert("VICTORY_MEMORY_TEST".into(), "1".into());
            environment.insert("VICTORY_FRAME_SAMPLES".into(), "1".into());
            environment
                .entry("VICTORY_MEMORY_MAP".into())
                .or_insert_with(|| "3".into());
            if self.alloc_hook {
                environment
                    .entry("VICTORY_ALLOC_LIFETIMES".into())
                    .or_insert_with(|| "1".into());
            }
        }
        if !safe_mode && let Some(mode) = action.memory_comparison() {
            environment.insert("VICTORY_UMEM".into(), mode.into());
        }
        Ok(environment)
    }

    pub fn check_upscaling(&self) -> Result<()> {
        if !self.fsr.is_empty() && !self.fsr_dir.trim().is_empty() {
            let folder = PathBuf::from(self.fsr_dir.trim());
            ensure!(
                folder.join("amd_fidelityfx_upscaler_dx12.dll").is_file(),
                "Choose the AMD FidelityFX folder containing amd_fidelityfx_upscaler_dx12.dll."
            );
        }
        if !self.fsr.is_empty() && !self.dlss_dir.trim().is_empty() {
            let folder = PathBuf::from(self.dlss_dir.trim());
            for file in [
                "sl.interposer.dll",
                "sl.common.dll",
                "sl.dlss.dll",
                "nvngx_dlss.dll",
            ] {
                ensure!(
                    folder.join(file).is_file(),
                    "The DLSS folder is missing {file}."
                );
            }
        }
        Ok(())
    }

    fn frame_generation_mode(&self) -> &str {
        if self.frame_generation.is_empty() && self.fsr_frame_generation {
            "fsr"
        } else {
            &self.frame_generation
        }
    }
}

#[cfg(test)]
mod performance_tests {
    use super::*;

    fn environment(performance: &str, action: Action, safe: bool) -> Environment {
        let options = Options { performance: performance.into(), ..Options::default() };
        options.environment(action, safe, Path::new(".")).unwrap()
    }

    #[test]
    fn performance_is_safe_by_default_and_everything_adds_the_experimental_set() {
        assert_eq!(Options::default().performance, "safe");
        let safe = environment("safe", Action::Play, false);
        assert_eq!(safe.get("VICTORY_COMPILE_RAM_GUARD").map(String::as_str), Some("1"));
        assert!(!safe.contains_key("VICTORY_MESH_EXACT"));
        let all = environment("all", Action::Play, false);
        assert_eq!(all.get("VICTORY_MESH_EXACT").map(String::as_str), Some("1"));
        assert_eq!(all.get("VICTORY_COMPILE_RAM_GUARD").map(String::as_str), Some("1"));
        // Unified memory: learns on the first run, places from the next.
        assert_eq!(all.get("VICTORY_UMEM").map(String::as_str), Some("place"));
        assert_eq!(all.get("VICTORY_GPU_WRITES").map(String::as_str), Some("learn"));
        assert!(!safe.contains_key("VICTORY_UMEM_ASYNC"));
        // The Unified memory setting, when chosen, wins over the preset.
        let chosen = Options { performance: "all".into(), memory_plan: "off".into(), ..Options::default() };
        assert_eq!(chosen.environment(Action::Play, false, Path::new(".")).unwrap()["VICTORY_UMEM"], "off");
        // Prepare translates shaders as the play will.
        assert_eq!(environment("all", Action::Prepare, false).get("VICTORY_MESH_EXACT").map(String::as_str), Some("1"));
        let off = environment("off", Action::Play, false);
        assert!(!off.contains_key("VICTORY_COMPILE_RAM_GUARD") && !off.contains_key("VICTORY_MESH_EXACT"));
        // Safer settings leave all of it out.
        assert!(!environment("all", Action::Play, true).contains_key("VICTORY_MESH_EXACT"));
        let bad = Options { performance: "turbo".into(), ..Options::default() };
        assert!(bad.validate().is_err());
    }
}
