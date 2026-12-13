use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::options::Options;
use crate::session::Action;

#[derive(Deserialize, Serialize)]
pub(crate) struct TestGroup {
    title: String,
    /// Run one after another by the automatic tests (`crate::sequence`).
    #[serde(default)]
    pub sequence: bool,
    pub cases: Vec<TestRun>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct TestRun {
    pub id: String,
    pub title: String,
    instructions: String,
    #[serde(default = "play_test")]
    pub action: Action,
    #[serde(default)]
    pub safe: bool,
    #[serde(default, skip_serializing)]
    settings: Map<String, Value>,
    /// Engine switches set after everything else, the safe preset too: a
    /// string sets one, `null` removes it (the engine's own default).
    #[serde(default, skip_serializing)]
    environment: Map<String, Value>,
}

fn play_test() -> Action {
    Action::MemoryTest
}

pub(crate) fn catalog() -> Result<Vec<TestGroup>> {
    serde_json::from_str(include_str!("../../tests.json"))
        .context("Could not read the tester suite")
}

pub(crate) fn find(id: &str) -> Result<TestRun> {
    catalog()?
        .into_iter()
        .flat_map(|group| group.cases)
        .find(|test| test.id == id)
        .context("Choose a test from the tester suite.")
}

impl TestRun {
    pub(crate) fn options(&self, saved: &Options) -> Result<Options> {
        let baseline = Options {
            low_memory: true,
            fast_frames: false,
            batch_list_recycle: false,
            cache_heap_bindings: false,
            keyboard_mouse: saved.keyboard_mouse,
            invert_mouse: saved.invert_mouse,
            mouse_sensitivity: saved.mouse_sensitivity.clone(),
            prompt_style: saved.prompt_style.clone(),
            vehicle_camera: saved.vehicle_camera.clone(),
            ads_sensitivity: saved.ads_sensitivity.clone(),
            left_click_melee: saved.left_click_melee,
            flight_mouse: saved.flight_mouse,
            dualsense_triggers: saved.dualsense_triggers.clone(),
            dualsense_light_bar: saved.dualsense_light_bar.clone(),
            dualsense_touchpad: saved.dualsense_touchpad.clone(),
            dualsense_trigger_strength: saved.dualsense_trigger_strength.clone(),
            preparation_workers: saved.preparation_workers.clone(),
            panel: saved.panel,
            performance_overlay: saved.performance_overlay.clone(),
            borderless_mode: saved.borderless_mode.clone(),
            // Each test applies its changes on top of the shared launch defaults.
            performance: "safe".into(),
            ..Options::default()
        };
        let mut values = serde_json::to_value(baseline)?;
        let options = values.as_object_mut().context("Invalid tester baseline")?;
        for (key, value) in &self.settings {
            ensure!(options.contains_key(key), "Unknown test setting {key}");
            options.insert(key.clone(), value.clone());
        }
        let mut options: Options = serde_json::from_value(values)?;
        if options.upscaler == "dlss" {
            options.dlss_dir.clone_from(&saved.dlss_dir);
        } else if options.upscaler == "fsr" {
            options.fsr_dir.clone_from(&saved.fsr_dir);
        }
        options.validate()?;
        Ok(options)
    }
}

impl TestRun {
    /// Applies [`TestRun::environment`] to `environment`.
    pub(crate) fn apply_environment(&self, environment: &mut crate::options::Environment) -> Result<()> {
        for (key, value) in &self.environment {
            ensure!(
                key.starts_with("VICTORY_") && key != "VICTORY_GAME_DIR" && key != "VICTORY_NO_CONSOLE",
                "{}: test switch {key} is not an engine switch",
                self.id
            );
            match value {
                Value::Null => {
                    environment.remove(key);
                }
                Value::String(v) => {
                    environment.insert(key.clone(), v.clone());
                }
                _ => anyhow::bail!("{}: test switch {key} must be a string or null", self.id),
            }
        }
        Ok(())
    }
}

pub(crate) fn report_name(folder: &Path) -> Option<String> {
    let name = folder.file_name()?.to_str()?.strip_prefix("guided-")?;
    let (id, _) = name.rsplit_once('-')?;
    let test = find(id).ok()?;
    Some(format!("{}.txt", test.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn full_preparation_uses_the_test_2_graphics_configuration() {
        let saved = Options {
            performance: "all".into(),
            preparation_workers: "2".into(),
            gpu: "amd".into(),
            prompt_style: "playstation".into(),
            borderless_mode: "exact".into(),
            ..Options::default()
        };
        let base = Path::new(".");
        let prepare = find("02-prepare-all").unwrap();
        let baseline = find("02-baseline").unwrap();
        assert!(matches!(prepare.action, Action::PrepareAll));
        let prep_options = prepare.options(&saved).unwrap();
        let base_options = baseline.options(&saved).unwrap();
        let mut prep_env = prep_options.environment(prepare.action, prepare.safe, base).unwrap();
        let mut base_env = base_options.environment(baseline.action, baseline.safe, base).unwrap();
        prepare.apply_environment(&mut prep_env).unwrap();
        baseline.apply_environment(&mut base_env).unwrap();

        assert_eq!(prep_env.remove("VICTORY_PREPARE_WORKERS").as_deref(), Some("2"));
        assert_eq!(base_env["VICTORY_PROMPTS"], "playstation");
        assert_eq!(base_env["VICTORY_BORDERLESS"], "1");
        assert_eq!(base_env["VICTORY_BORDERLESS_EXACT"], "1");
        for key in ["VICTORY_MEMORY_TEST", "VICTORY_FRAME_SAMPLES", "VICTORY_MEMORY_MAP"] {
            base_env.remove(key);
        }
        assert_eq!(prep_env, base_env);
    }

    #[test]
    fn every_test_builds_valid_isolated_options() {
        let saved = Options {
            hardware_ray_tracing: true,
            keyboard_mouse: true,
            more: "VICTORY_NO_MODS=0".into(),
            ..Options::default()
        };
        let mut ids = HashSet::new();
        for run in catalog().unwrap().into_iter().flat_map(|group| group.cases) {
            assert!(ids.insert(run.id.clone()), "duplicate test {}", run.id);
            assert!(
                run.id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            );
            let options = run
                .options(&saved)
                .unwrap_or_else(|e| panic!("{}: {e}", run.id));
            let env = options
                .environment(run.action, run.safe, Path::new("."))
                .unwrap();
            assert_ne!(env.get("VICTORY_NO_MODS").map(String::as_str), Some("0"));
            assert_eq!(
                options.hardware_ray_tracing,
                matches!(run.id.as_str(), "rt-hardware" | "rt-sparse" | "stability-6-hardware-rt")
            );
            assert_eq!(options.keyboard_mouse, run.id != "controller-check");
        }
        let baseline = find("02-baseline").unwrap().options(&saved).unwrap();
        assert!(baseline.low_memory && !baseline.fast_frames && !baseline.batch_list_recycle);
        let native = find("native-callers").unwrap();
        let native_env = native.options(&saved).unwrap()
            .environment(native.action, native.safe, Path::new(".")).unwrap();
        for (key, value) in [
            ("VICTORY_THIN", "1"),
            ("VICTORY_NATIVE", "observe"),
            ("VICTORY_GPU_PASS_TIMING", "1"),
            ("VICTORY_NATIVE_GPU_SAMPLE", "1"),
        ] {
            assert_eq!(native_env.get(key).map(String::as_str), Some(value), "{key}");
        }
        let counter = find("pc-counter-clear").unwrap();
        let counter_env = counter.options(&saved).unwrap()
            .environment(counter.action, counter.safe, Path::new(".")).unwrap();
        assert_eq!(counter_env.get("VICTORY_PC_MESHLET_CLEAR").map(String::as_str), Some("1"));
        assert_eq!(
            report_name(Path::new("runs/guided-03c-gpu-waits-abc123")).as_deref(),
            Some("03c-gpu-waits.txt")
        );
    }

    #[test]
    fn stability_steps_bring_back_one_group_at_a_time_over_the_safe_preset() {
        let saved = Options::default();
        let env = |id: &str| {
            let test = find(id).unwrap();
            let mut env = test
                .options(&saved)
                .unwrap()
                .environment(test.action, test.safe, Path::new("."))
                .unwrap();
            test.apply_environment(&mut env).unwrap();
            env
        };
        let get = |e: &crate::options::Environment, k: &str| e.get(k).cloned();
        let safe = env("stability-1-safe");
        assert_eq!(get(&safe, "VICTORY_SUBRENDER_WORKERS").as_deref(), Some("5"));
        assert_eq!(get(&safe, "VICTORY_TITLE_HOOKS").as_deref(), Some("0"));
        assert_eq!(get(&safe, "VICTORY_INPUT_HOOKS").as_deref(), Some("0"));
        let threads = env("stability-2-threads");
        assert_eq!(get(&threads, "VICTORY_SUBRENDER_WORKERS"), None);
        assert_eq!(get(&threads, "VICTORY_TITLE_HOOKS").as_deref(), Some("0"));
        let hooks = env("stability-3-title-hooks");
        assert_eq!(get(&hooks, "VICTORY_TITLE_HOOKS"), None);
        assert_eq!(get(&hooks, "VICTORY_FINALS"), None);
        assert_eq!(get(&hooks, "VICTORY_INPUT_HOOKS").as_deref(), Some("0"));
        let input = env("stability-4-input");
        assert_eq!(get(&input, "VICTORY_INPUT_HOOKS"), None);
        // Mods stay out of every tester run.
        assert_eq!(get(&input, "VICTORY_NO_MODS").as_deref(), Some("1"));
        assert_eq!(get(&env("stability-6-hardware-rt"), "VICTORY_HOST_RT").as_deref(), Some("1"));
    }

    #[test]
    fn a_test_switch_must_be_an_engine_switch() {
        let mut test = find("stability-2-threads").unwrap();
        test.environment.insert("PATH".into(), Value::String("x".into()));
        assert!(test.apply_environment(&mut Default::default()).is_err());
    }

    #[test]
    fn comparison_presets_set_the_requested_engine_switches() {
        let saved = Options::default();
        for (id, key, expected) in [
            ("03c-gpu-waits", "VICTORY_PRECISE_BARRIERS", "1"),
            ("03f-readonly-optimize", "VICTORY_GPU_RO_SKIP", "1"),
            ("04e-fsr-frame-generation", "VICTORY_FRAMEGEN", "fsr"),
            ("04f-dlss-frame-generation", "VICTORY_FRAMEGEN", "dlss"),
            ("05a-wait-reference", "VICTORY_LATE_WAIT", "0"),
            ("05b-umem-learn", "VICTORY_UMEM", "shadow"),
            ("05c-umem-apply", "VICTORY_UMEM", "place"),
            ("05f-share-async", "VICTORY_UMEM_ASYNC", "1"),
            ("21-upload-feed-live", "VICTORY_UPLOAD_FEED", "1"),
            ("streaming-route", "VICTORY_PIPELINE_PRESSURE", "1"),
            ("streaming-route", "VICTORY_COMPILE_RAM_GUARD", "1"),
            ("less-cpu-work", "VICTORY_SEND_AS_PREPARED", "1"),
            ("less-gpu-work", "VICTORY_MESH_EXACT", "1"),
            ("rt-hardware", "VICTORY_RT_FAST_TRACE", "1"),
            ("streaming-route", "VICTORY_PIPELINE_RESERVE_WORKER", "1"),
            ("streaming-route", "VICTORY_PIPELINE_SAVE_ON_EXIT", "1"),
            ("streaming-route", "VICTORY_FRAME_SAMPLES", "1"),
            ("10-graphics-effects", "VICTORY_LIMIT_PIPELINE_STALLS", "1"),
            ("rt-hardware", "VICTORY_HOST_RT", "1"),
            ("rt-sparse", "VICTORY_RT_SPARSE", "1"),
        ] {
            let test = find(id).unwrap();
            let env = test
                .options(&saved)
                .unwrap()
                .environment(test.action, test.safe, Path::new("."))
                .unwrap();
            assert_eq!(env.get(key).map(String::as_str), Some(expected), "{id}");
        }
    }

    #[test]
    fn numbered_tests_use_the_same_series_s_settings_with_only_their_switches_added() {
        let saved = Options {
            play_profile: crate::play_profiles::PlayProfile::Automatic,
            console: "series-x".into(),
            hardware_ray_tracing: true,
            ..Options::default()
        };
        let environment = |id: &str| {
            let test = find(id).unwrap();
            let options = test.options(&saved).unwrap();
            assert_eq!(options.console, "series-s");
            assert_eq!(options.play_profile, crate::play_profiles::PlayProfile::Custom);
            assert!(options.low_memory);
            options.environment(test.action, test.safe, Path::new(".")).unwrap()
        };
        assert_eq!(environment("01-startup")["VICTORY_LOW_MEMORY"], "1");
        let baseline = environment("02-baseline");
        for key in ["VICTORY_SEND_AS_PREPARED", "VICTORY_MESH_EXACT", "VICTORY_PIPELINE_SAVE_ON_EXIT", "VICTORY_DRIVER_CACHE_TRIM"] {
            assert_eq!(baseline[key], "1");
        }
        for (id, switches) in [
            (
                "less-cpu-work",
                &[
                    "VICTORY_SEND_AS_PREPARED",
                    "VICTORY_CACHE_ROOT_CONSTANTS",
                    "VICTORY_RECORD_REFRESH_SPANS",
                    "VICTORY_LEAN_INDIRECT_BUDGET",
                    "VICTORY_CARD_COMPARE_RUNS",
                ][..],
            ),
            ("less-gpu-work", &["VICTORY_WAVE_KEEP_SKIPS", "VICTORY_MESH_EXACT", "VICTORY_NVIDIA_DYNAMIC_USER_DATA"][..]),
        ] {
            let mut candidate = environment(id);
            for switch in switches {
                assert_eq!(candidate.get(*switch).map(String::as_str), Some("1"), "{id} {switch}");
                if !baseline.contains_key(*switch) {
                    candidate.remove(*switch);
                }
            }
            if id == "less-cpu-work" {
                // Its two launcher options.
                candidate.retain(|k, _| baseline.contains_key(k));
            }
            assert_eq!(baseline, candidate, "{id} changed other settings");
        }
        let streaming = environment("streaming-route");
        for switch in [
            "VICTORY_PIPELINE_RESERVE_WORKER",
            "VICTORY_PIPELINE_SAVE_ON_EXIT",
            "VICTORY_CULL_FIRST",
            "VICTORY_DRIVER_CACHE_TRIM",
            "VICTORY_COMPILE_RAM_GUARD",
        ] {
            assert_eq!(streaming.get(switch).map(String::as_str), Some("1"), "{switch}");
        }
        assert_eq!(streaming["VICTORY_DSTORAGE_IO"], "auto");
    }

    #[test]
    fn the_tester_list_stays_short() {
        let groups = catalog().unwrap();
        let shown: usize = groups.iter().filter(|g| !g.title.starts_with("Only if")).map(|g| g.cases.len()).sum();
        assert!(shown <= 20, "{shown} tests outside the developer's group");
    }

}
