use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::options::Options;
use crate::session::Action;

#[derive(Deserialize, Serialize)]
pub(crate) struct TestGroup {
    title: String,
    cases: Vec<TestRun>,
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
            panel: saved.panel,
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
            assert_eq!(options.hardware_ray_tracing, run.id == "rt-hardware");
            assert_eq!(options.keyboard_mouse, run.id != "controller-check");
        }
        let baseline = find("02-baseline").unwrap().options(&saved).unwrap();
        assert!(baseline.low_memory && !baseline.fast_frames && !baseline.batch_list_recycle);
        assert_eq!(
            report_name(Path::new("runs/guided-03h-heap-spans-off-abc123")).as_deref(),
            Some("03h-heap-spans-off.txt")
        );
    }

    #[test]
    fn comparison_presets_set_the_requested_engine_switches() {
        let saved = Options::default();
        for (id, key, expected) in [
            ("03c-gpu-waits", "VICTORY_PRECISE_BARRIERS", "1"),
            ("03f-readonly-optimize", "VICTORY_GPU_RO_SKIP", "1"),
            ("04e-fsr-frame-generation", "VICTORY_FRAMEGEN", "fsr"),
            ("04f-dlss-check", "VICTORY_FRAMEGEN", "dlss"),
            ("05a-wait-reference", "VICTORY_LATE_WAIT", "0"),
            ("05b-umem-learn", "VICTORY_UMEM", "shadow"),
            ("05c-umem-apply", "VICTORY_UMEM", "place"),
            ("05f-share-async", "VICTORY_UMEM_ASYNC", "1"),
            ("10-graphics-effects", "VICTORY_LIMIT_PIPELINE_STALLS", "1"),
            ("rt-hardware", "VICTORY_HOST_RT", "1"),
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
}
