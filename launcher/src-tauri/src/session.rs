use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::options::{Environment, Options};
use crate::play_profiles::{self, PlayProfile, ProfileSummary};
use crate::process::ManagedChild;
use crate::test_runs::TestRun;

pub const GAME_EXE: &str = "game_scarlett_master.exe";
const SHADERS: &str = "shaders.rpf";
const SETTINGS_FILE: &str = "launcher-game.json";
const PATH_VARIABLES: &[&str] = &[
    "VICTORY_CONFIG",
    "VICTORY_GAME_DIR",
    "VICTORY_CACHE_DIR",
    "VICTORY_DATA_DIR",
    "VICTORY_FIDELITYFX_DIR",
    "VICTORY_DLSS_DIR",
];

const OPTIONS_FILE: &str = "launcher-options.json";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Play,
    RenderingCheck,
    Prepare,
    PrepareAll,
    Test,
    MemoryTest,
    MemoryLearn,
    MemoryApply,
    PipelineImport,
    PipelineExport,
    BarrierReplay,
}

type Steps = Vec<(&'static str, Vec<OsString>)>;

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::RenderingCheck => "rendering-check",
            Self::Prepare => "prepare",
            Self::PrepareAll => "prepare-all",
            Self::Test => "test",
            Self::MemoryTest => "memory-test",
            Self::MemoryLearn => "memory-learn",
            Self::MemoryApply => "memory-apply",
            Self::PipelineImport => "pipeline-import",
            Self::PipelineExport => "pipeline-export",
            Self::BarrierReplay => "barrier-replay",
        }
    }

    pub fn diagnostics(self) -> bool {
        matches!(self, Self::Test | Self::MemoryLearn | Self::MemoryApply)
    }

    pub fn memory_recording(self) -> bool {
        matches!(
            self,
            Self::MemoryTest | Self::Test | Self::MemoryLearn | Self::MemoryApply
        )
    }

    pub fn memory_comparison(self) -> Option<&'static str> {
        match self {
            Self::MemoryLearn => Some("shadow"),
            Self::MemoryApply => Some("place"),
            _ => None,
        }
    }

    pub fn prepares_graphics(self) -> bool {
        matches!(self, Self::Prepare | Self::PrepareAll)
    }

    pub(crate) fn plays_game(self) -> bool {
        matches!(self, Self::Play | Self::RenderingCheck) || self.memory_recording()
    }

    fn needs_shader_archive(self) -> bool {
        self.prepares_graphics() || self.plays_game()
    }

    fn steps(
        self,
        game: Option<&Path>,
        options: &Options,
        file: Option<PathBuf>,
        environment: &Environment,
    ) -> Result<Steps> {
        match self {
            Self::Play | Self::RenderingCheck | Self::Test | Self::MemoryTest | Self::MemoryLearn | Self::MemoryApply => {
                let game = game.context("Choose your game folder first.")?;
                options.check_upscaling()?;
                Ok(vec![(
                    "Game process running",
                    vec![
                        "run".into(),
                        game.join(GAME_EXE).into(),
                        "--console".into(),
                        options.console.as_str().into(),
                        "--execute".into(),
                    ],
                )])
            }
            Self::Prepare | Self::PrepareAll => {
                let game = game.context("Choose your game folder first.")?;
                let all = matches!(self, Self::PrepareAll);
                // Pipeline compilation runs on the GPU that will use the cache.
                let gpu = if all { "auto" } else { options.gpu.as_str() };
                let mut steps = Vec::new();
                if environment
                    .get("VICTORY_BCPACK_CACHE")
                    .is_some_and(|value| value == "1")
                {
                    steps.push((
                        "Preparing the texture cache",
                        vec!["textures".into(), game.into()],
                    ));
                }
                steps.push((
                    "Translating shaders",
                    vec![
                        "shaders".into(),
                        "--gpu".into(),
                        gpu.into(),
                        game.into(),
                    ],
                ));
                if all {
                    steps.push(("Preparing all recorded pipelines", vec!["warm".into()]));
                } else if gpu == "auto" {
                    steps.push((
                        "Preparing saved pipelines",
                        vec!["warm".into(), "--used".into()],
                    ));
                }
                Ok(steps)
            }
            Self::PipelineImport | Self::PipelineExport => {
                let file = file.context("Choose a pipeline list file.")?;
                let args = if matches!(self, Self::PipelineImport) {
                    let game = game.context("Choose your game folder first.")?;
                    vec![
                        "pipelines".into(),
                        "import".into(),
                        file.into(),
                        game.into(),
                    ]
                } else {
                    victory_core::ensure_outside_repo(&file)?;
                    vec!["pipelines".into(), "export".into(), file.into()]
                };
                Ok(vec![("Processing the pipeline list", args)])
            }
            Self::BarrierReplay => {
                let capture = file.context("Choose a frame capture folder.")?;
                ensure!(
                    capture.join("frame.bin").is_file(),
                    "Choose the capture folder that contains frame.bin."
                );
                victory_core::ensure_outside_repo(&capture)?;
                Ok(vec![(
                    "Comparing GPU waits",
                    vec![
                        "replay".into(),
                        capture.into(),
                        "--timing".into(),
                        "detailed".into(),
                        "--loops".into(),
                        "9".into(),
                        "--compare".into(),
                        "--legacy-compute-barriers".into(),
                    ],
                )])
            }
        }
    }

    fn complete(self) -> &'static str {
        match self {
            Self::Play => "Game closed",
            Self::RenderingCheck => "Rendering check finished",
            Self::Prepare => "Shaders are ready",
            Self::PrepareAll => "Full graphics preparation finished",
            Self::Test => "Test run finished",
            Self::MemoryTest => "Memory test finished. Share the session folder.",
            Self::MemoryLearn => "Learning run finished. Start the apply run from the same save.",
            Self::MemoryApply => "Memory plan comparison finished",
            Self::PipelineImport => {
                "Pipeline list imported. Use Prepare shaders with this PC’s GPU."
            }
            Self::PipelineExport => "Pipeline list exported",
            Self::BarrierReplay => {
                "GPU wait comparison finished. Save the report to share the timings and picture comparison."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Complete,
    Stopped,
    Failed,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunStatus {
    action: Action,
    test_title: Option<String>,
    stage: String,
    checkpoint: Option<String>,
    outcome: Option<Outcome>,
    preparation: Option<PreparationProgress>,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PreparationProgress {
    unit: &'static str,
    completed: Option<u64>,
    total: Option<u64>,
}

fn preparation_progress(stage: &str, output: &str) -> Option<PreparationProgress> {
    let unit = match stage {
        "Translating shaders" => "shaders",
        "Preparing saved pipelines" | "Preparing all recorded pipelines" => "pipelines",
        _ => return None,
    };
    for line in output.lines().rev() {
        if unit == "shaders"
            && let Some((count, _)) = line.split_once(" shaders in the cache,")
            && let Ok(completed) = count.parse()
        {
            return Some(PreparationProgress { unit, completed: Some(completed), total: None });
        }
        if unit == "pipelines" {
            if let Some((done, rest)) = line.split_once(" of ")
                && let Some((total, _)) = rest.split_once(", ")
                && let (Ok(completed), Ok(total)) = (done.parse(), total.parse())
                && completed <= total
            {
                return Some(PreparationProgress { unit, completed: Some(completed), total: Some(total) });
            }
            if let Some((_, rest)) = line.split_once(" bad; ")
                && let Some((total, _)) = rest.split_once(" to make, ")
                && let Ok(total) = total.parse()
            {
                return Some(PreparationProgress { unit, completed: Some(0), total: Some(total) });
            }
        }
    }
    Some(PreparationProgress { unit, completed: None, total: None })
}

fn preparation_issues(output: &str) -> Option<(u64, u64)> {
    output.lines().rev().find_map(|line| {
        let (created, rest) = line.split_once(" created, ")?;
        let (refused, rest) = rest.split_once(" refused, ")?;
        let (interrupted, _) = rest.split_once(" crashed or timed out in ")?;
        let _ = created.parse::<u64>().ok()?;
        let (refused, interrupted) = (refused.parse().ok()?, interrupted.parse().ok()?);
        (refused != 0 || interrupted != 0).then_some((refused, interrupted))
    })
}

struct Run {
    status: RunStatus,
    folder: PathBuf,
    stop: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum LauncherMode {
    #[default]
    Simple,
    Advanced,
}

impl LauncherMode {
    fn from_launcher_path(path: &Path) -> Self {
        let selection = fs::read_to_string(path.with_file_name("launcher-mode.txt"));
        match selection.as_deref().map(str::trim) {
            Ok("advanced") => Self::Advanced,
            _ => Self::Simple,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    launcher_mode: LauncherMode,
    game_folder: Option<PathBuf>,
    game_ready: bool,
    shaders_ready: bool,
    engine_ready: bool,
    windows: bool,
    run: Option<RunStatus>,
    sequence: Option<crate::sequence::Status>,
    comparison_ready: bool,
    guided_comparison_ready: bool,
    play_profile: PlayProfile,
    low_memory: bool,
    keyboard_mouse: bool,
    borderless_mode: String,
    report_ready: bool,
}

#[derive(Default)]
struct State {
    game: Option<PathBuf>,
    run: Option<Run>,
    #[cfg(windows)]
    updating: bool,
    options: Options,
    comparison: Option<MemoryComparison>,
    latest_report: Option<PathBuf>,
    /// The automatic tester sequence (`crate::sequence`), while it runs and
    /// after, until another starts.
    sequence: Option<crate::sequence::Status>,
}

/// What the automatic sequence reads of the current session.
pub(crate) struct RunView {
    pub outcome: Option<Outcome>,
    pub checkpoint: Option<String>,
    pub stage: String,
    pub folder: PathBuf,
}

struct MemoryComparison {
    options: Options,
    profile: Option<ProfileSummary>,
    safe_mode: bool,
    guided: bool,
}

pub struct Launcher {
    base: PathBuf,
    launcher_mode: LauncherMode,
    state: Mutex<State>,
}

impl Launcher {
    pub fn new(base: PathBuf) -> Self {
        let game = read_game(&base);
        Self {
            state: Mutex::new(State {
                game,
                options: read_options(&base),
                latest_report: latest_report(&base.join("runs")),
                ..State::default()
            }),
            base,
            launcher_mode: std::env::current_exe()
                .ok()
                .map(|path| LauncherMode::from_launcher_path(&path))
                .unwrap_or_default(),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.state.lock().unwrap();
        let game_folder = state.game.clone();
        let preparation_folder = state.run.as_ref()
            .filter(|run| run.status.action.prepares_graphics() && run.status.outcome.is_none())
            .map(|run| run.folder.clone());
        let mut snapshot = Snapshot {
            launcher_mode: self.launcher_mode,
            game_ready: game_folder
                .as_ref()
                .is_some_and(|folder| folder.join(GAME_EXE).is_file()),
            shaders_ready: game_folder
                .as_ref()
                .is_some_and(|folder| folder.join(SHADERS).is_file()),
            engine_ready: engine(&self.base, false).is_some(),
            windows: cfg!(windows),
            game_folder,
            comparison_ready: state.comparison.is_some(),
            guided_comparison_ready: state.comparison.as_ref().is_some_and(|run| run.guided),
            play_profile: state.options.play_profile,
            low_memory: state.options.low_memory,
            keyboard_mouse: state.options.keyboard_mouse,
            borderless_mode: state.options.borderless_mode.clone(),
            report_ready: !is_running(&state) && state.latest_report.is_some(),
            run: state.run.as_ref().map(|run| run.status.clone()),
            sequence: state.sequence.clone(),
        };
        drop(state);
        if let Some(folder) = preparation_folder
            && let Some(run) = &mut snapshot.run
        {
            let output = read_tail(&folder.join("output.txt")).unwrap_or_default();
            run.preparation = preparation_progress(&run.stage, &output);
        }
        snapshot
    }

    /// Starts an automatic sequence's bookkeeping; refused while anything runs.
    pub(crate) fn begin_sequence(&self, status: crate::sequence::Status) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        ensure!(!is_running(&state), "Wait for the current session to finish.");
        ensure!(
            state.sequence.as_ref().is_none_or(|s| s.done),
            "The automatic tests are already running."
        );
        state.sequence = Some(status);
        Ok(())
    }

    /// Changes the sequence's status; returns what `f` returns.
    pub(crate) fn update_sequence<R>(&self, f: impl FnOnce(&mut crate::sequence::Status) -> R) -> R {
        let mut state = self.state.lock().unwrap();
        f(state.sequence.get_or_insert_with(Default::default))
    }

    /// The current session, as the sequence needs it.
    pub(crate) fn run_state(&self) -> Option<RunView> {
        let state = self.state.lock().unwrap();
        state.run.as_ref().map(|run| RunView {
            outcome: run.status.outcome,
            checkpoint: run.status.checkpoint.clone(),
            stage: run.status.stage.clone(),
            folder: run.folder.clone(),
        })
    }

    pub(crate) fn runs_folder(&self) -> PathBuf {
        self.base.join("runs")
    }

    pub fn game_folder(&self) -> Option<PathBuf> {
        self.state.lock().unwrap().game.clone()
    }

    pub fn save_game(&self, folder: PathBuf, require_game_files: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            !is_running(&state),
            "Wait for the current session to finish."
        );
        if require_game_files {
            validate_game(&folder)?;
        } else {
            ensure!(folder.is_dir(), "Choose an existing folder.");
        }
        self.save(SETTINGS_FILE, &folder)
            .context("Could not remember your game folder")?;
        state.game = Some(folder);
        state.comparison = None;
        Ok(())
    }

    pub fn options(&self) -> Options {
        self.state.lock().unwrap().options.clone()
    }

    pub fn save_options(&self, mut options: Options) -> Result<()> {
        self.update_options(|saved| {
            options.play_profile = saved.play_profile;
            options
        })
    }

    pub fn save_quick_options(&self, low_memory: bool, keyboard_mouse: bool, borderless_mode: String) -> Result<()> {
        self.update_options(|mut options| {
            if options.play_profile == PlayProfile::Custom {
                options.low_memory = low_memory;
            }
            options.keyboard_mouse = keyboard_mouse;
            options.borderless_mode = borderless_mode;
            options
        })
    }

    #[cfg(windows)]
    pub(crate) fn clear_engine_cache(&self) -> Result<usize> {
        let _maintenance = self.reserve_update().context("Close the game and wait for any update first.")?;
        let config = victory_core::Config::load_from(&self.base)?;
        let options = self.options();
        let environment = options.environment(Action::Play, false, &self.base)?;
        let roots = [
            self.base.join(&config.cache_dir),
            self.base.join("cache-pareto"),
            environment.get("VICTORY_CACHE_DIR").map_or_else(
                || self.base.join(&config.cache_dir),
                |path| self.base.join(path),
            ),
        ];
        let protected = [
            Some(self.base.join(&config.data_dir)),
            Some(self.base.clone()),
            config.source,
            environment.get("VICTORY_DATA_DIR").map(|path| self.base.join(path)),
            self.game_folder().map(|path| self.base.join(path)),
            config.game_dir.map(|path| self.base.join(path)),
        ];
        clear_cache_dirs(&roots, protected.into_iter().flatten())
    }

    pub(crate) fn save_play_profile(&self, profile: PlayProfile) -> Result<()> {
        self.update_options(|mut options| {
            options.play_profile = profile;
            options
        })
    }

    fn update_options(&self, update: impl FnOnce(Options) -> Options) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            !is_running(&state),
            "Wait for the current session to finish."
        );
        let options = update(state.options.clone());
        options.validate()?;
        self.save(OPTIONS_FILE, &options)
            .context("Could not save launcher options")?;
        state.options = options;
        Ok(())
    }

    fn save(&self, name: &str, value: &impl Serialize) -> Result<()> {
        fs::create_dir_all(&self.base)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.base)?;
        serde_json::to_writer(&mut file, value)?;
        file.persist(self.base.join(name))?;
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        is_running(&self.state.lock().unwrap())
    }

    #[cfg(windows)]
    pub(crate) fn reserve_update(&self) -> Option<UpdateReservation<'_>> {
        let mut state = self.state.lock().unwrap();
        if is_running(&state) || state.updating {
            return None;
        }
        state.updating = true;
        Some(UpdateReservation(self))
    }

    pub fn start(
        self: &Arc<Self>,
        action: Action,
        safe_mode: bool,
        file: Option<PathBuf>,
    ) -> Result<()> {
        self.start_session(action, safe_mode, file, None)
    }

    pub(crate) fn start_test(self: &Arc<Self>, test: TestRun) -> Result<()> {
        self.start_session(test.action, test.safe, None, Some(test))
    }

    fn start_session(
        self: &Arc<Self>,
        action: Action,
        safe_mode: bool,
        file: Option<PathBuf>,
        test: Option<TestRun>,
    ) -> Result<()> {
        ensure!(cfg!(windows), "Playing requires a Windows 10 or 11 PC.");
        // Query DXGI off the UI thread and outside the session lock used by
        // status polling. Guided comparisons use their own settings.
        let use_profile = test.is_none() && action.needs_shader_archive() && !matches!(action, Action::MemoryApply);
        let (hardware, series_x_hardware) = if use_profile && !safe_mode {
            let saved = self.state.lock().unwrap().options.clone();
            let hardware = play_profiles::probe(saved.play_profile);
            let series_x_hardware = if hardware.is_none() {
                play_profiles::probe_series_x(&saved)
            } else {
                None
            };
            (hardware, series_x_hardware)
        } else {
            (None, None)
        };
        // NVIDIA's shader heap, before the game first starts in this launcher
        // run (`crate::nvidia`): one Windows prompt where it is still small.
        let heap_note = match engine(&self.base, false) {
            Some(engine) if action.plays_game() => {
                crate::nvidia::before_play(&engine.executable)
            }
            _ => None,
        };
        let mut state = self.state.lock().unwrap();
        #[cfg(windows)]
        ensure!(!state.updating, "Wait for the launcher update to finish.");
        ensure!(
            !is_running(&state),
            "Wait for the current session to finish."
        );
        let game = if matches!(action, Action::BarrierReplay) {
            None
        } else {
            let game = state.game.clone().context("Choose your game folder first.")?;
            validate_game(&game)?;
            if action.needs_shader_archive() {
                validate_shader_archive(&game)?;
            }
            Some(game)
        };
        let engine = engine(&self.base, false).context(
            "The VIctory engine is missing. Reinstall umemVI using the setup file.",
        )?;
        let (options, safe_mode, profile) = if matches!(action, Action::MemoryApply) {
            let learned = state
                .comparison
                .as_ref()
                .filter(|learned| learned.guided == test.is_some())
                .context("Finish the matching memory learning run first.")?;
            (learned.options.clone(), learned.safe_mode, learned.profile.clone())
        } else if let Some(test) = &test {
            (test.options(&state.options)?, safe_mode, None)
        } else if use_profile && state.options.play_profile != PlayProfile::Custom {
            let (options, profile) = play_profiles::resolve(&state.options, hardware.as_ref());
            (options, safe_mode, Some(profile))
        } else {
            (state.options.clone(), safe_mode, None)
        };
        let fitted = series_x_hardware.as_ref().or(hardware.as_ref())
            .and_then(|pc| play_profiles::fit_series_x(&options, pc));
        let (options, fit_note) = match fitted {
            Some((options, note)) => (options, Some(note)),
            None => (options, None),
        };
        // The diagnostics build for tester runs, recordings and when asked;
        // the optimized one otherwise, or when the diagnostics one is missing.
        let diagnostics = options.engine_build == "diagnostics"
            || test.is_some()
            || action.diagnostics()
            || action.memory_recording();
        let engine = if matches!(action, Action::RenderingCheck) {
            self::engine(&self.base, true).context("Check rendering needs victory-diag.exe beside umemVI.")?
        } else if diagnostics {
            self::engine(&self.base, true).unwrap_or(engine)
        } else {
            engine
        };
        let mut environment = options.environment(action, safe_mode, &self.base)?;
        // A tester run's own switches, last: over the safe preset too.
        if let Some(test) = &test {
            test.apply_environment(&mut environment)?;
        }
        if fit_note.is_some() {
            // Extra switches must not restore the upscaler for this Series S run.
            for key in ["VICTORY_FSR_4K", "VICTORY_OUTPUT", "VICTORY_FRAMEGEN", "VICTORY_FSR_FRAMEGEN"] {
                environment.remove(key);
            }
            environment.insert("VICTORY_LOW_MEMORY".into(), "1".into());
        }
        let options = if safe_mode { options.for_safe_retry() } else { options };
        let steps = action.steps(game.as_deref(), &options, file, &environment)?;
        let runs = self.base.join("runs");
        victory_core::ensure_outside_repo(&runs)?;
        fs::create_dir_all(&runs).context("Could not create your logs folder")?;
        let prefix = test.as_ref().map_or_else(
            || format!("{}-", action.name()),
            |test| format!("guided-{}-", test.id),
        );
        let folder = tempfile::Builder::new()
            .prefix(&prefix)
            .tempdir_in(&runs)
            .context("Could not create a folder for this session")?
            .keep();
        if let Some(note) = &fit_note {
            // In the saved report beside the session's other notes.
            let _ = fs::write(folder.join("console-profile.txt"), format!("{note}\n"));
        }
        if let Some(note) = heap_note {
            // Read with the session's other files when its report is saved.
            let _ = fs::write(folder.join("nvidia-shader-heap.txt"), note + "\n");
        }
        let stop = Arc::new(AtomicBool::new(false));
        let run = Run {
            folder: folder.clone(),
            stop: Arc::clone(&stop),
            status: RunStatus {
                action,
                test_title: test.as_ref().map(|test| test.title.clone()),
                stage: "Starting…".into(),
                checkpoint: None,
                outcome: None,
                preparation: None,
            },
        };
        let launcher = Arc::clone(self);
        // Keep the lock until the worker is registered, even if it finishes immediately.
        std::thread::Builder::new()
            .name("umemvi-session".into())
            .spawn(move || {
                launcher.work(Session {
                    action,
                    test,
                    engine,
                    game,
                    folder,
                    options,
                    profile,
                    environment,
                    safe_mode,
                    steps,
                    stop,
                })
            })
            .context("Could not start the session worker")?;
        if matches!(action, Action::MemoryLearn) {
            state.comparison = None;
        }
        state.run = Some(run);
        Ok(())
    }

    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(run) = state
            .run
            .as_mut()
            .filter(|run| run.status.outcome.is_none())
        {
            run.stop.store(true, Ordering::Relaxed);
            run.status.stage = "Stopping…".into();
        }
    }

    pub fn log_folder(&self, latest: bool) -> PathBuf {
        if latest && let Some(run) = &self.state.lock().unwrap().run {
            return run.folder.clone();
        }
        self.base.join("runs")
    }

    pub fn recent_log(&self) -> Result<String> {
        let folder = self.log_folder(true);
        let mut sections = Vec::new();
        for (name, label) in [("log.txt", "Engine log"), ("output.txt", "Process output")] {
            let excerpt = read_tail(&folder.join(name)).context("Could not read the latest log")?;
            if !excerpt.trim().is_empty() {
                sections.push(format!("{label}\n{excerpt}"));
            }
        }
        Ok(sections.join("\n\n"))
    }

    pub fn report_folder(&self) -> Result<PathBuf> {
        let state = self.state.lock().unwrap();
        ensure!(!is_running(&state), "Quit the game before saving a report.");
        state.latest_report.clone().context("Play once to create a report.")
    }

    fn work(&self, session: Session) {
        let Session {
            action,
            test,
            engine,
            game,
            folder,
            options,
            profile,
            environment,
            safe_mode,
            steps,
            stop,
        } = session;
        let started = Instant::now();
        let report = folder.join("session.txt");
        let mut header = format!(
            "umemVI {}\nAction: {}\nConsole profile: {}\nSafe mode: {}\n",
            option_env!("VICTORY_LAUNCHER_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            action.name(),
            options.console,
            safe_mode,
        );
        if let Some(test) = &test {
            use std::fmt::Write as _;
            let _ = writeln!(header, "Tester run: {} ({})", test.title, test.id);
        }
        if let Some(profile) = &profile {
            use std::fmt::Write as _;
            let _ = writeln!(header, "Play preset: {}", profile.label);
            if let Some(hardware) = &profile.hardware {
                let _ = writeln!(header, "Preset selected by Automatic from: {hardware}");
            }
        }
        if let Ok(note) = fs::read_to_string(folder.join("console-profile.txt")) {
            header.push_str("Console profile changed: ");
            header.push_str(&note);
        }
        let standard_keys = [
            "VICTORY_BORDERLESS",
            "VICTORY_BORDERLESS_EXACT",
            "VICTORY_BORDERLESS_COMPOSED",
            "VICTORY_PAGER_BUDGET_MB",
            "VICTORY_FRAME_SAMPLES",
            "VICTORY_VRAM_PRESSURE_TRIM",
            "VICTORY_RAM_PRESSURE_TRIM",
            "VICTORY_SHADER_CACHE_MAX_MB",
            "VICTORY_D3D12_DEBUG",
            "VICTORY_D3D12_DRED",
            "VICTORY_HANG_DUMP",
            "VICTORY_SEND_AS_PREPARED",
            "VICTORY_MESH_EXACT",
            "VICTORY_UMEM",
            "VICTORY_LOW_MEMORY",
            "VICTORY_LATE_WAIT",
            "VICTORY_CARD_INLINE_READBACK",
            "VICTORY_ADAPTIVE_SWEEP",
            "VICTORY_LIMIT_PIPELINE_STALLS",
            "VICTORY_PIPELINE_PRESSURE",
            "VICTORY_PIPELINE_RESERVE_WORKER",
            "VICTORY_PIPELINE_SAVE_ON_EXIT",
            "VICTORY_PIPELINE_WAIT_MS",
            "VICTORY_BATCH_LIST_RECYCLE",
            "VICTORY_CACHE_HEAP_BINDINGS",
            "VICTORY_READY_PIPELINES",
            "VICTORY_GPU_PASS_TIMING",
            "VICTORY_DSTORAGE_WORKERS",
            "VICTORY_DSTORAGE_REUSE_SCRATCH",
            "VICTORY_PREPARE_WORKERS",
            "VICTORY_PORT_CONSTANTS",
            "VICTORY_UMEM_LARGE_BUFFERS",
            "VICTORY_UMEM_RESIDENCY",
            "VICTORY_UMEM_PREFETCH",
            "VICTORY_UMEM_OWNERSHIP",
            "VICTORY_UPLOAD_FEED_CHECK",
            "VICTORY_UPLOAD_FEED",
            "VICTORY_UPLOAD_FEED_ARENAS",
            "VICTORY_INDIRECT_GPU_ONLY_BUDGET",
            "VICTORY_LEAN_INDIRECT_BUDGET",
            "VICTORY_FRAMEGEN",
            "VICTORY_DLSS_FG_MULTIPLIER",
            "VICTORY_BVH_BUILDER",
            "VICTORY_HOST_RT",
            "VICTORY_RT_SPARSE",
            "VICTORY_SHADER_REPLACE",
            "VICTORY_HAPTICS",
            "VICTORY_PRECISE_BARRIERS",
        ];
        for (key, value) in &environment {
            if test.is_some() || standard_keys.contains(&key.as_str()) {
                use std::fmt::Write as _;
                let _ = writeln!(header, "{key}={value}");
            }
        }
        let _ = fs::write(&report, header);
        let (outcome, detail) =
            match self.run_steps(&engine, game.as_deref(), &folder, &environment, steps, &stop) {
                Ok(outcome) => (outcome, None),
                Err(error) => (Outcome::Failed, Some(format!("{error:#}"))),
            };
        let stage = match outcome {
            Outcome::Complete if action.prepares_graphics() => {
                let output = read_tail(&folder.join("output.txt")).unwrap_or_default();
                match preparation_issues(&output) {
                    Some((refused, interrupted)) => format!(
                        "{}. {refused} pipelines were refused and {interrupted} crashed or timed out. Save the report for details.",
                        action.complete()
                    ),
                    None => action.complete().into(),
                }
            }
            Outcome::Complete => action.complete().into(),
            Outcome::Stopped => "Session stopped".into(),
            Outcome::Failed => detail.expect("failures have a description"),
        };
        let checkpoint = if action.plays_game() {
            File::open(folder.join("log.txt"))
                .ok()
                .and_then(|file| last_startup_checkpoint(BufReader::new(file)))
        } else {
            None
        };
        if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(report) {
            if let Some(checkpoint) = &checkpoint {
                let _ = writeln!(log, "Last startup checkpoint: {checkpoint}");
            }
            let _ = writeln!(
                log,
                "Result: {stage}\nDuration: {} seconds",
                started.elapsed().as_secs()
            );
        }
        let mut state = self.state.lock().unwrap();
        if matches!((action, outcome), (Action::MemoryLearn, Outcome::Complete)) {
            state.comparison = Some(MemoryComparison {
                options,
                profile,
                safe_mode,
                guided: test.is_some(),
            });
        }
        if let Some(run) = state.run.as_mut() {
            run.status.stage = stage;
            run.status.checkpoint = checkpoint;
            run.status.outcome = Some(outcome);
        }
        if folder.join("session.txt").is_file() {
            state.latest_report = Some(folder);
        }
    }

    fn run_steps(
        &self,
        engine: &Engine,
        game: Option<&Path>,
        folder: &Path,
        environment: &Environment,
        steps: Steps,
        stop: &AtomicBool,
    ) -> Result<Outcome> {
        let mut output =
            File::create(folder.join("output.txt")).context("Could not open output.txt")?;
        let log = File::create(folder.join("log.txt")).context("Could not open log.txt")?;
        for (stage, arguments) in steps {
            if stop.load(Ordering::Relaxed) {
                return Ok(Outcome::Stopped);
            }
            writeln!(output, "\n{stage}")?;
            let mut command = Command::new(&engine.executable);
            command
                .args(&arguments)
                .current_dir(&engine.working_directory)
                .envs(environment)
                .env("NO_COLOR", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::from(output.try_clone()?))
                .stderr(Stdio::from(log.try_clone()?));
            if let Some(game) = game {
                command.env("VICTORY_GAME_DIR", game);
            }
            for (name, _) in std::env::vars_os() {
                if let Some(name) = name.to_str() {
                    let name = name.to_ascii_uppercase();
                    if name.starts_with("VICTORY_")
                        && !PATH_VARIABLES.contains(&name.as_str())
                        && !environment.contains_key(&name)
                    {
                        command.env_remove(name);
                    }
                }
            }
            command.env("VICTORY_NO_CONSOLE", "1");
            let mut child =
                ManagedChild::spawn(&mut command).context("Could not launch the VIctory engine")?;
            {
                let mut state = self.state.lock().unwrap();
                if let Some(run) = state.run.as_mut()
                    && !stop.load(Ordering::Relaxed)
                {
                    run.status.stage = stage.into();
                }
            }
            loop {
                if let Some(status) = child
                    .try_wait()
                    .context("Could not check the engine process")?
                {
                    if status.code() == Some(78) {
                        bail!("The selected GPU does not meet the renderer's DirectX 12 requirements. Open the session log to see which capability is missing.");
                    }
                    if !status.success() {
                        bail!(
                            "The engine exited with {status}. Open the session logs for details."
                        );
                    }
                    break;
                }
                if stop.load(Ordering::Relaxed) {
                    child.stop().context("Could not stop the engine process")?;
                    return Ok(Outcome::Stopped);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Ok(Outcome::Complete)
    }
}

#[cfg(windows)]
pub(crate) struct UpdateReservation<'a>(&'a Launcher);

#[cfg(windows)]
impl Drop for UpdateReservation<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().updating = false;
    }
}

fn is_running(state: &State) -> bool {
    state
        .run
        .as_ref()
        .is_some_and(|run| run.status.outcome.is_none())
}

/// Removes only derived engine cache directories, even in a shared custom root.
#[cfg(any(windows, test))]
fn clear_cache_dirs(roots: &[PathBuf], protected: impl IntoIterator<Item = PathBuf>) -> Result<usize> {
    const DERIVED: &[&str] = &["shaders", "pipelines", "bcpack", "images", "umem"];
    let normalize = |path: &Path| {
        #[cfg(windows)]
        { PathBuf::from(path.to_string_lossy().to_lowercase()) }
        #[cfg(not(windows))]
        { path.to_owned() }
    };
    let mut protected_paths = Vec::new();
    for path in protected {
        match fs::canonicalize(&path) {
            Ok(path) => protected_paths.push(normalize(&path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("Checking {}", path.display())),
        }
    }
    let mut targets = std::collections::BTreeSet::new();
    for root in roots {
        for name in DERIVED {
            let candidate = root.join(name);
            let metadata = match fs::symlink_metadata(&candidate) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error).with_context(|| format!("Checking {}", candidate.display())),
            };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(metadata.file_attributes() & 0x400 == 0, "Cache folder is a reparse point: {}", candidate.display());
            }
            ensure!(metadata.file_type().is_dir(), "Expected a cache directory at {}", candidate.display());
            let target = fs::canonicalize(&candidate)?;
            victory_core::ensure_outside_repo(&target)?;
            let normalized = normalize(&target);
            ensure!(!protected_paths.iter().any(|path| path.starts_with(&normalized)),
                "This cache folder contains game files, settings or saves: {}", candidate.display());
            targets.insert(target);
        }
    }
    let mut cleared = 0;
    for target in &targets {
        if targets.iter().any(|other| other != target && target.starts_with(other)) {
            continue;
        }
        fs::remove_dir_all(target).with_context(|| format!("Clearing {}", target.display()))?;
        cleared += 1;
    }
    Ok(cleared)
}

fn validate_game(folder: &Path) -> Result<()> {
    ensure!(
        folder.join(GAME_EXE).is_file(),
        "That folder doesn't contain your game. Open the folder where you copied your game files and select it. Look for {GAME_EXE} inside."
    );
    Ok(())
}

fn validate_shader_archive(folder: &Path) -> Result<()> {
    ensure!(
        folder.join(SHADERS).metadata().is_ok_and(|file| file.is_file() && file.len() > 0),
        "Your game folder needs a complete {SHADERS} file. Check that the external drive is connected and finish copying the game files."
    );
    Ok(())
}

fn latest_report(runs: &Path) -> Option<PathBuf> {
    fs::read_dir(runs).ok()?.filter_map(|entry| {
        let entry = entry.ok()?;
        if !entry.file_type().ok()?.is_dir() {
            return None;
        }
        let path = entry.path();
        let metadata = path.join("session.txt").metadata().ok()?;
        metadata.is_file().then_some((metadata.modified().ok()?, path))
    }).max().map(|(_, path)| path)
}

/// Export the full text logs without loading large sessions into memory.
pub fn save_report(folder: &Path, destination: &Path) -> Result<()> {
    victory_core::ensure_outside_repo(destination)?;
    let parent = destination.parent().context("Choose a folder for the report.")?;
    let mut report = tempfile::NamedTempFile::new_in(parent).context("Could not create the report file")?;
    writeln!(report, "umemVI problem report")?;
    for (name, label) in [
        ("session.txt", "Session"),
        ("log.txt", "Game log"),
        ("output.txt", "Game output"),
    ] {
        let mut input = match File::open(folder.join(name)) {
            Ok(input) => input,
            Err(error) if error.kind() == io::ErrorKind::NotFound && name != "session.txt" => continue,
            Err(error) => return Err(error).with_context(|| format!("Could not read {label}")),
        };
        writeln!(report, "\n--- {label} ---")?;
        io::copy(&mut input, &mut report)?;
        writeln!(report)?;
    }
    report.persist(destination).context("Could not save the report")?;
    Ok(())
}

fn read_game(base: &Path) -> Option<PathBuf> {
    let saved = fs::read(base.join(SETTINGS_FILE))
        .ok()
        .and_then(|content| serde_json::from_slice(&content).ok());
    saved
        .or_else(|| {
            std::env::var_os("VICTORY_GAME_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            let legacy = fs::read_to_string(base.join("game-dir.txt")).ok()?;
            let path = legacy.trim_matches('\u{feff}').lines().next()?.trim();
            (!path.is_empty()).then(|| PathBuf::from(path))
        })
}

/// The diagnostics build's name beside the launcher (`build.mjs`).
const DIAGNOSTICS_ENGINE: &str = "victory-diag.exe";

struct Engine {
    executable: PathBuf,
    working_directory: PathBuf,
}

/// The engine's executable, if the launcher finds one.
pub(crate) fn engine_executable() -> Option<PathBuf> {
    engine(Path::new("."), false).map(|engine| engine.executable)
}

/// The engine beside the launcher: the optimized build (`victory.exe`), or
/// with `diagnostics` the diagnostics build (`victory-diag.exe`) if there
/// is one. A development build finds the workspace's diagnostics build.
fn engine(base: &Path, diagnostics: bool) -> Option<Engine> {
    let launcher = std::env::current_exe().ok()?;
    let bundled = launcher.with_file_name(if diagnostics { DIAGNOSTICS_ENGINE } else { "victory.exe" });
    if cfg!(windows) && bundled.is_file() {
        return Some(Engine {
            executable: bundled,
            working_directory: base.into(),
        });
    }
    if cfg!(all(windows, debug_assertions)) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for folder in ["target/x86_64-pc-windows-msvc/diag", "target/diag"] {
            let executable = root.join(folder).join("victory.exe");
            if executable.is_file() {
                return Some(Engine {
                    executable,
                    working_directory: root,
                });
            }
        }
    }
    None
}

struct Session {
    action: Action,
    test: Option<TestRun>,
    engine: Engine,
    game: Option<PathBuf>,
    folder: PathBuf,
    options: Options,
    profile: Option<ProfileSummary>,
    environment: Environment,
    safe_mode: bool,
    steps: Steps,
    stop: Arc<AtomicBool>,
}

fn read_options(base: &Path) -> Options {
    match fs::read(base.join(OPTIONS_FILE)) {
        Ok(data) => serde_json::from_slice(&data).unwrap_or_default(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Options {
            play_profile: PlayProfile::Automatic,
            ..Options::default()
        },
        Err(_) => Options::default(),
    }
}

fn last_startup_checkpoint(log: impl BufRead) -> Option<String> {
    let mut last = None;
    let mut highest = 0;
    for line in log.split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        let Some((_, message)) = line.split_once("victory_core::checkpoint: checkpoint ") else {
            continue;
        };
        let Some((number, name)) = message.split_once("/6: ") else {
            continue;
        };
        let Ok(number) = number.parse::<u8>() else {
            continue;
        };
        let name = name.split(" checkpoint=").next().unwrap_or_default().trim();
        if number > highest && number <= 6 && !name.is_empty() {
            highest = number;
            last = Some(format!("{name} ({number}/6)"));
            if number == 6 {
                break;
            }
        }
    }
    last
}

fn read_tail(path: &Path) -> io::Result<String> {
    const LIMIT: u64 = 12 * 1024;
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    let start = file.metadata()?.len().saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes)?;
    if start > 0
        && let Some(newline) = bytes.iter().position(|byte| *byte == b'\n')
    {
        return Ok(String::from_utf8_lossy(&bytes[newline + 1..]).into_owned());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_clear_checks_every_target_before_removing_derived_data() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        let pipelines = cache.join("pipelines");
        let shaders = cache.join("shaders");
        let saves = shaders.join("saves");
        for path in [&pipelines, &saves] { fs::create_dir_all(path).unwrap(); }
        fs::write(cache.join("keep.txt"), b"keep").unwrap();
        assert!(clear_cache_dirs(std::slice::from_ref(&cache), [saves]).is_err());
        assert!(pipelines.is_dir());
        assert_eq!(clear_cache_dirs(std::slice::from_ref(&cache), []).unwrap(), 2);
        assert!(cache.join("keep.txt").is_file());
    }

    #[test]
    fn preparation_progress_tracks_the_active_stage() {
        let output = "25000 shaders in the cache, 80 s\n25985 shaders in the cache, 0 do not translate, 81 s\n";
        assert_eq!(
            preparation_progress("Translating shaders", output),
            Some(PreparationProgress { unit: "shaders", completed: Some(25_985), total: None }),
        );
        assert_eq!(
            preparation_progress("Preparing saved pipelines", output),
            Some(PreparationProgress { unit: "pipelines", completed: None, total: None }),
        );
        let totals = "88580 pipelines known, 1456 made before (e559503e2590cad7), 0 bad; 87124 to make, 4 processes\n";
        assert_eq!(
            preparation_progress("Preparing all recorded pipelines", totals),
            Some(PreparationProgress { unit: "pipelines", completed: Some(0), total: Some(87_124) }),
        );
        assert_eq!(
            preparation_progress("Preparing all recorded pipelines", "500 of 87124, 49 s\n600 of 500, 52 s\n"),
            Some(PreparationProgress { unit: "pipelines", completed: Some(500), total: Some(87_124) }),
        );
        assert_eq!(preparation_progress("Game process running", totals), None);
    }

    #[test]
    fn preparation_summary_flags_refusals_on_a_successful_process_exit() {
        let output = "87000 of 87124, 7319 s\n74768 created, 12356 refused, 0 crashed or timed out in 7327.9 s\n";
        assert_eq!(preparation_issues(output), Some((12_356, 0)));
        assert_eq!(preparation_issues("2 created, 0 refused, 1 crashed or timed out in 1 s"), Some((0, 1)));
        assert_eq!(preparation_issues("2 created, 0 refused, 0 crashed or timed out in 1 s"), None);
    }

    #[test]
    fn startup_checkpoint_keeps_the_highest_engine_milestone() {
        let log = b"INFO victory_core::checkpoint: checkpoint 3/6: device made checkpoint=\"device made\" seconds=2.0\n\
            INFO victory_core::checkpoint: checkpoint 2/6: hooks placed checkpoint=\"hooks placed\" seconds=1.0\n\
            INFO other_module: checkpoint 6/6: unrelated\n";
        assert_eq!(last_startup_checkpoint(log.as_slice()).as_deref(), Some("device made (3/6)"));
        assert_eq!(last_startup_checkpoint(&b"old engine log\n"[..]), None);
    }

    #[test]
    fn gpu_pass_timing_is_opt_in_for_play_and_off_in_safe_retry() {
        let base = Path::new(".");
        let options: Options = serde_json::from_str(r#"{"gpuPassTiming":true}"#).unwrap();
        let key = "VICTORY_GPU_PASS_TIMING";
        for action in [Action::Play, Action::MemoryTest, Action::Test] {
            assert_eq!(options.environment(action, false, base).unwrap()[key], "1");
            assert!(!options.environment(action, true, base).unwrap().contains_key(key));
            assert!(!Options::default().environment(action, false, base).unwrap().contains_key(key));
        }
        assert!(!options.environment(Action::Prepare, false, base).unwrap().contains_key(key));
    }

    #[test]
    fn upload_feed_modes_are_opt_in_for_play_and_off_in_safe_retry() {
        let base = Path::new(".");
        for (json, key) in [
            (r#"{"uploadFeedCheck":true}"#, "VICTORY_UPLOAD_FEED_CHECK"),
            (r#"{"uploadFeedLive":true}"#, "VICTORY_UPLOAD_FEED"),
            (r#"{"pipelinePressure":true}"#, "VICTORY_PIPELINE_PRESSURE"),
        ] {
            // Without the performance presets (which turn some of them on).
            let options: Options =
                serde_json::from_str(&json.replace('{', r#"{"performance":"off","#)).unwrap();
            let plain = Options { performance: "off".into(), ..Options::default() };
            for action in [Action::Play, Action::MemoryTest, Action::Test] {
                assert_eq!(options.environment(action, false, base).unwrap()[key], "1");
                assert!(!options.environment(action, true, base).unwrap().contains_key(key));
                assert!(!plain.environment(action, false, base).unwrap().contains_key(key));
            }
            assert!(!options.environment(Action::Prepare, false, base).unwrap().contains_key(key));
        }
    }

    #[test]
    fn reference_tuning_is_opt_in_and_kept_out_of_safe_retry() {
        let base = Path::new(".");
        let options: Options = serde_json::from_str(
            r#"{
            "batchListRecycle": true,
            "cacheHeapBindings": true,
            "readyPipelines": "measure",
            "storageWorkers": "4",
            "preparationWorkers": "2"
        }"#,
        ).unwrap();
        let normal = options.environment(Action::Play, false, base).unwrap();
        assert_eq!(normal["VICTORY_BATCH_LIST_RECYCLE"], "1");
        assert_eq!(normal["VICTORY_CACHE_HEAP_BINDINGS"], "1");
        assert_eq!(normal["VICTORY_READY_PIPELINES"], "measure");
        assert_eq!(normal["VICTORY_DSTORAGE_WORKERS"], "4");
        assert!(!normal.contains_key("VICTORY_PREPARE_WORKERS"));
        let prep = options.environment(Action::Prepare, false, base).unwrap();
        assert_eq!(prep["VICTORY_PREPARE_WORKERS"], "2");
        let safe = options.environment(Action::Play, true, base).unwrap();
        let defaults = Options::default().environment(Action::Prepare, false, base).unwrap();
        for key in [
            "VICTORY_BATCH_LIST_RECYCLE",
            "VICTORY_CACHE_HEAP_BINDINGS",
            "VICTORY_READY_PIPELINES",
            "VICTORY_DSTORAGE_WORKERS",
            "VICTORY_PREPARE_WORKERS",
        ] {
            assert!(!safe.contains_key(key), "safe retry passed {key}");
            let on_by_default = matches!(key, "VICTORY_BATCH_LIST_RECYCLE" | "VICTORY_CACHE_HEAP_BINDINGS");
            assert_eq!(defaults.contains_key(key), on_by_default, "default for {key}");
        }
    }

    #[test]
    fn async_sharing_needs_overlap_and_stays_out_of_safe_retry() {
        let base = Path::new(".");
        let on: Options = serde_json::from_str(r#"{ "asyncSharing": true }"#).unwrap();
        assert_eq!(on.environment(Action::Play, false, base).unwrap()["VICTORY_UMEM_ASYNC"], "1");
        assert!(!on.environment(Action::Play, true, base).unwrap().contains_key("VICTORY_UMEM_ASYNC"));
        let waiting: Options = serde_json::from_str(r#"{ "asyncSharing": true, "waitForGpu": true }"#).unwrap();
        assert!(!waiting.environment(Action::Play, false, base).unwrap().contains_key("VICTORY_UMEM_ASYNC"));
        assert!(!Options::default().environment(Action::Play, false, base).unwrap().contains_key("VICTORY_UMEM_ASYNC"));
    }

    #[test]
    fn reads_the_installer_choice_from_beside_the_launcher() {
        let directory = tempfile::tempdir().unwrap();
        let launcher = directory.path().join("umemVI.exe");
        let marker = directory.path().join("launcher-mode.txt");
        assert_eq!(LauncherMode::from_launcher_path(&launcher), LauncherMode::Simple);
        for (contents, mode, serialized) in [
            ("advanced", LauncherMode::Advanced, "advanced"),
            ("simple", LauncherMode::Simple, "simple"),
            ("invalid", LauncherMode::Simple, "simple"),
        ] {
            fs::write(&marker, contents).unwrap();
            let installed = LauncherMode::from_launcher_path(&launcher);
            assert_eq!(installed, mode);
            assert_eq!(serde_json::to_value(installed).unwrap(), serialized);
        }
    }

    #[test]
    fn quick_settings_remember_choices_without_replacing_advanced_settings() {
        let directory = tempfile::tempdir().unwrap();
        let launcher = Launcher::new(directory.path().into());
        launcher.save_play_profile(PlayProfile::Custom).unwrap();
        launcher.save_options(Options {
            console: "series-x".into(),
            renderer: true,
            ..Options::default()
        }).unwrap();
        launcher.save_quick_options(true, true, "exact".into()).unwrap();
        let reopened = Launcher::new(directory.path().into());
        let status = reopened.snapshot();
        assert!(status.low_memory && status.keyboard_mouse);
        assert_eq!(status.borderless_mode, "exact");
        assert_eq!(reopened.options().console, "series-x");
        assert!(reopened.options().renderer);
    }

    #[test]
    fn play_profile_persists_without_overwriting_custom_settings() {
        let directory = tempfile::tempdir().unwrap();
        let launcher = Launcher::new(directory.path().into());
        assert_eq!(launcher.snapshot().play_profile, PlayProfile::Automatic);
        launcher.save_play_profile(PlayProfile::Automatic).unwrap();
        launcher.save_options(Options { console: "series-x".into(), renderer: true, ..Options::default() }).unwrap();
        launcher.save_quick_options(true, true, "windowed".into()).unwrap();
        let reopened = Launcher::new(directory.path().into());
        assert_eq!(reopened.snapshot().play_profile, PlayProfile::Automatic);
        let options = reopened.options();
        assert!(!options.low_memory && options.keyboard_mouse && options.renderer);
        let env = options.environment(Action::Play, false, directory.path()).unwrap();
        assert_eq!(env["VICTORY_BORDERLESS"], "0");
        assert_eq!(options.console, "series-x");
        reopened.save_play_profile(PlayProfile::Custom).unwrap();
        assert!(reopened.options().renderer);
    }

    #[test]
    fn saves_previous_session_as_one_report_after_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("runs/test-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("session.txt"), "Result: Game closed").unwrap();
        fs::write(folder.join("log.txt"), "memory test sample: frames=10\n").unwrap();
        fs::write(folder.join("other.txt"), "unrelated").unwrap();
        let launcher = Launcher::new(directory.path().into());
        assert!(launcher.snapshot().report_ready);
        assert_eq!(launcher.report_folder().unwrap(), folder);
        let report = directory.path().join("umemVI-report.txt");
        save_report(&folder, &report).unwrap();
        let text = fs::read_to_string(report).unwrap();
        assert!(text.contains("Result: Game closed"));
        assert!(text.contains("memory test sample: frames=10"));
        assert!(!text.contains("unrelated"));
    }

    #[test]
    fn game_choice_is_validated_and_remembered() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path().join("settings");
        let first = directory.path().join("Tester’s game & files");
        let second = directory.path().join("Another game");
        for path in [&first, &second] {
            fs::create_dir(path).unwrap();
            File::create(path.join(GAME_EXE)).unwrap();
        }
        let launcher = Launcher::new(base.clone());
        assert!(launcher.save_game(directory.path().into(), true).is_err());
        launcher.save_game(first.clone(), true).unwrap();
        assert_eq!(Launcher::new(base.clone()).game_folder(), Some(first));
        launcher.save_game(second.clone(), true).unwrap();
        assert_eq!(Launcher::new(base).game_folder(), Some(second));
    }

    #[test]
    fn preview_can_remember_a_folder_without_game_files() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path().join("settings");
        Launcher::new(base.clone())
            .save_game(directory.path().into(), false)
            .unwrap();
        let launcher = Launcher::new(base);
        assert_eq!(launcher.game_folder().as_deref(), Some(directory.path()));
        assert!(!launcher.snapshot().game_ready);
    }

    #[test]
    fn launches_the_engine_with_the_game_as_one_argument() {
        let game = Path::new("My game & files");
        let options = Options::default();
        let environment = options.environment(Action::Play, false, game).unwrap();
        let steps = Action::Play
            .steps(Some(game), &options, None, &environment)
            .unwrap();
        assert_eq!(steps[0].1[1], game.join(GAME_EXE).into_os_string());
        assert_eq!(steps[0].1[3], "series-s");
        assert_eq!(
            Action::Prepare
                .steps(Some(game), &options, None, &environment)
                .unwrap()[1]
                .1,
            ["warm", "--used"]
        );
    }

    #[test]
    fn full_preparation_uses_this_pc_and_attempts_all_recorded_pipelines() {
        let game = Path::new("My game & files");
        let options = Options {
            gpu: "amd".into(),
            preparation_workers: "2".into(),
            ..Options::default()
        };
        let action = Action::PrepareAll;
        let environment = options.environment(action, false, game).unwrap();
        let steps = action.steps(Some(game), &options, None, &environment).unwrap();

        assert_eq!(environment["VICTORY_PREPARE_WORKERS"], "2");
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].1, ["shaders", "--gpu", "auto", "My game & files"]);
        assert_eq!(steps[1].1, ["warm"]);
        assert!(action.needs_shader_archive());
        assert!(!action.plays_game());
    }

    #[test]
    fn picks_matching_shader_and_game_presets() {
        let options = Options::default();
        let base = Path::new(".");
        let mut play = options.environment(Action::Play, false, base).unwrap();
        assert_eq!(play.remove("VICTORY_FRAME_SAMPLES").as_deref(), Some("1"));
        assert_eq!(play["VICTORY_INDIRECT_GPU_ONLY_BUDGET"], "1");
        assert_eq!(play["VICTORY_LEAN_INDIRECT_BUDGET"], "1");
        assert_eq!(
            play,
            options.environment(Action::Prepare, false, base).unwrap()
        );
        let test = options.environment(Action::Test, false, base).unwrap();
        assert_eq!(test["VICTORY_CALLERS"], "256");
        assert_eq!(test["VICTORY_UMEM"], "shadow");
        let safe = options.environment(Action::Play, true, base).unwrap();
        assert_eq!(safe["VICTORY_LAND_ECHO"], "0");
        assert!(!safe.contains_key("VICTORY_INDIRECT_GPU_ONLY_BUDGET"));
        assert!(!safe.contains_key("VICTORY_THIN"));
    }

    #[test]
    fn memory_recording_preserves_the_play_profile() {
        let base = Path::new(".");
        let options = Options::default();
        let play = options.environment(Action::Play, false, base).unwrap();
        let mut recorded = options
            .environment(Action::MemoryTest, false, base)
            .unwrap();
        for key in [
            "VICTORY_MEMORY_TEST",
            "VICTORY_MEMORY_MAP",
        ] {
            assert!(recorded.remove(key).is_some());
        }
        assert_eq!(play, recorded);

        let options = Options {
            alloc_hook: true,
            ..options
        };
        let recorded = options
            .environment(Action::MemoryTest, false, base)
            .unwrap();
        assert_eq!(recorded["VICTORY_ALLOC_HOOK"], "1");
        assert_eq!(recorded["VICTORY_ALLOC_LIFETIMES"], "1");
    }

    #[test]
    fn rendering_check_preserves_the_play_settings_and_enables_directx_diagnostics() {
        let options = Options::default();
        let base = Path::new(".");
        let play = options.environment(Action::Play, false, base).unwrap();
        let mut check = options.environment(Action::RenderingCheck, false, base).unwrap();
        assert_eq!(check.remove("VICTORY_D3D12_DEBUG").as_deref(), Some("1"));
        assert_eq!(check, play);
        assert!(!play.contains_key("VICTORY_MEMORY_MAP"));
        assert!(Action::RenderingCheck.plays_game());
    }

    #[test]
    fn gpu_read_only_modes_are_exclusive_and_safe_mode_disables_both() {
        let base = Path::new(".");
        let mut options = Options::default();
        for (mode, safe, check, skip) in [
            ("off", false, "0", "0"),
            ("verify", false, "1", "0"),
            ("optimize", false, "0", "1"),
            ("optimize", true, "0", "0"),
        ] {
            options.gpu_read_only = mode.into();
            let env = options.environment(Action::Play, safe, base).unwrap();
            assert_eq!(env["VICTORY_GPU_RO_CHECK"], check);
            assert_eq!(env["VICTORY_GPU_RO_SKIP"], skip);
        }
    }

    #[test]
    fn hardware_rt_is_opt_in_and_safe_retry_restores_the_default() {
        let base = Path::new(".");
        let environment = |o: &Options, safe| o.environment(Action::Play, safe, base).unwrap();
        let mut options = Options { sparse_ray_tracing: true, ..Options::default() };
        assert!(!environment(&options, false).contains_key("VICTORY_HOST_RT"));
        assert!(!environment(&options, false).contains_key("VICTORY_RT_SPARSE"));
        options.ray_tracing = true;
        assert_eq!(environment(&options, false)["VICTORY_BVH_BUILDER"], "1");
        options.hardware_ray_tracing = true;
        let hardware = environment(&options, false);
        assert_eq!(hardware["VICTORY_HOST_RT"], "1");
        assert_eq!(hardware["VICTORY_RT_SPARSE"], "1");
        assert_ne!(hardware.get("VICTORY_BVH_BUILDER").map(String::as_str), Some("1"));
        assert!(!environment(&options, true).contains_key("VICTORY_HOST_RT"));
        assert!(!environment(&options, true).contains_key("VICTORY_RT_SPARSE"));
    }

    #[test]
    fn low_memory_is_opt_in_and_safe_mode_keeps_the_selected_memory_budget() {
        let base = Path::new(".");
        let mut options = Options::default();
        let baseline = options.environment(Action::MemoryTest, false, base).unwrap();
        assert!(!baseline.contains_key("VICTORY_LOW_MEMORY"));
        options.low_memory = true;
        let candidate = options.environment(Action::MemoryTest, false, base).unwrap();
        assert_eq!(candidate["VICTORY_LOW_MEMORY"], "1");
        let safe = options.environment(Action::MemoryTest, true, base).unwrap();
        assert_eq!(safe["VICTORY_LOW_MEMORY"], "1");
    }

    #[test]
    fn precise_barriers_persist_and_safe_mode_disables_them() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path();
        let key = "VICTORY_PRECISE_BARRIERS";
        let old: Options = serde_json::from_str(r#"{"renderer":true}"#).unwrap();
        let baseline = old.environment(Action::Play, false, base).unwrap();
        assert!(!baseline.contains_key(key));

        let enabled: Options = serde_json::from_str(r#"{"preciseBarriers":true}"#).unwrap();
        Launcher::new(base.into()).save_options(enabled).unwrap();
        let mut saved = Launcher::new(base.into()).options();
        assert_eq!(serde_json::to_value(&saved).unwrap()["preciseBarriers"], true);
        for action in [Action::Play, Action::Test, Action::MemoryTest] {
            assert_eq!(saved.environment(action, false, base).unwrap()[key], "1");
            let safe = saved.environment(action, true, base).unwrap();
            assert!(!safe.contains_key(key));
        }

        saved.more = format!("{key}=1\nVICTORY_AB=10, {key}");
        let safe = saved.environment(Action::Play, true, base).unwrap();
        assert!(!safe.contains_key(key));
        assert!(!safe.contains_key("VICTORY_AB"));
    }

    #[test]
    fn small_gpu_readbacks_require_wait_for_gpu_in_the_launcher() {
        let base = Path::new(".");
        let key = "VICTORY_CARD_INLINE_READBACK";
        let mut options: Options = serde_json::from_str(r#"{"inlineGpuReadback":true}"#).unwrap();
        assert!(!options.environment(Action::Test, false, base).unwrap().contains_key(key));
        options.wait_for_gpu = true;
        let enabled = options.environment(Action::Test, false, base).unwrap();
        assert_eq!(enabled[key], "1");
        assert_eq!(enabled["VICTORY_LATE_WAIT"], "0");
        assert!(!options.environment(Action::Test, true, base).unwrap().contains_key(key));
    }

    #[test]
    fn frame_pacing_options_are_opt_in_and_safe_retry_restores_the_baseline() {
        let base = Path::new(".");
        let cleanup = "VICTORY_ADAPTIVE_SWEEP";
        let compiling = "VICTORY_LIMIT_PIPELINE_STALLS";
        let defaults = Options::default().environment(Action::MemoryTest, false, base).unwrap();
        assert!(!defaults.contains_key(cleanup));
        assert!(!defaults.contains_key(compiling));

        let mut options: Options = serde_json::from_str(
            r#"{"adaptiveSweep":true,"limitPipelineStalls":true}"#,
        ).unwrap();
        let saved = serde_json::to_value(&options).unwrap();
        assert_eq!(saved["adaptiveSweep"], true);
        assert_eq!(saved["limitPipelineStalls"], true);
        let enabled = options.environment(Action::MemoryTest, false, base).unwrap();
        assert_eq!(enabled[cleanup], "1");
        assert_eq!(enabled[compiling], "1");
        let safe = options.environment(Action::Play, true, base).unwrap();
        assert!(!safe.contains_key(cleanup));
        assert!(!safe.contains_key(compiling));

        options.wait_for_gpu = true;
        let synchronous = options.environment(Action::MemoryTest, false, base).unwrap();
        assert!(!synchronous.contains_key(cleanup));
        assert_eq!(synchronous[compiling], "1");
    }

    #[test]
    fn barrier_replay_uses_the_capture_without_a_game_folder() {
        let capture = tempfile::tempdir().unwrap();
        let options = Options::default();
        let environment = Environment::new();
        let steps = || {
            Action::BarrierReplay.steps(None, &options, Some(capture.path().into()), &environment)
        };
        assert!(steps().is_err());
        fs::write(capture.path().join("frame.bin"), []).unwrap();
        let steps = steps().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(
            steps[0].1,
            [
                OsString::from("replay"),
                capture.path().into(),
                "--timing".into(),
                "detailed".into(),
                "--loops".into(),
                "9".into(),
                "--compare".into(),
                "--legacy-compute-barriers".into(),
            ]
        );
    }

    #[test]
    fn umem_controls_persist_and_work_in_recorded_runs() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path();
        let old: Options = serde_json::from_str(r#"{"lowMemory":true}"#).unwrap();
        let defaults = old.environment(Action::MemoryTest, false, base).unwrap();
        let switches = [
            "VICTORY_UMEM_LARGE_BUFFERS",
            "VICTORY_UMEM_RESIDENCY",
            "VICTORY_UMEM_PREFETCH",
            "VICTORY_UMEM_OWNERSHIP",
        ];
        assert!(switches.iter().all(|key| !defaults.contains_key(*key)));
        assert!(!defaults.contains_key("VICTORY_LATE_WAIT"));
        let options = Options {
            memory_plan: "place".into(),
            wait_for_gpu: true,
            umem_large_buffers: true,
            umem_residency: true,
            umem_prefetch: true,
            umem_ownership: true,
            ..old
        };
        Launcher::new(base.into()).save_options(options).unwrap();
        let options = Launcher::new(base.into()).options();
        let test = options.environment(Action::MemoryTest, false, base).unwrap();
        for key in switches {
            assert_eq!(test[key], "1");
        }
        assert_eq!(test["VICTORY_LOW_MEMORY"], "1");
        assert_eq!(test["VICTORY_UMEM"], "place");
        assert_eq!(test["VICTORY_LATE_WAIT"], "0");
        let safe = options.environment(Action::Play, true, base).unwrap();
        assert!(switches.iter().all(|key| !safe.contains_key(*key)));
        assert_eq!(safe["VICTORY_LATE_WAIT"], "0");

        let legacy = Options {
            more: "VICTORY_UMEM_PREFETCH=1\nVICTORY_LATE_WAIT=0".into(),
            ..Options::default()
        };
        let play = legacy.environment(Action::Play, false, base).unwrap();
        assert_eq!(play["VICTORY_UMEM_PREFETCH"], "1");
        assert_eq!(play["VICTORY_LATE_WAIT"], "0");
        let safe = legacy.environment(Action::Play, true, base).unwrap();
        assert!(!safe.contains_key("VICTORY_UMEM_PREFETCH"));
    }

    #[test]
    fn safer_play_ignores_experiments_and_missing_custom_upscalers() {
        let folder = tempfile::tempdir().unwrap();
        let base = folder.path();
        let options = Options {
            console: "series-x".into(),
            fsr: "quality".into(),
            fsr_dir: base.join("missing-fsr").display().to_string(),
            renderer: true,
            low_memory: true,
            keyboard_mouse: true,
            dualsense_haptics: true,
            more: "VICTORY_DSTORAGE_BACKFILL=1\nVICTORY_REMAP_SPANS=1\nVICTORY_AB=10,VICTORY_PRECISE_BARRIERS".into(),
            ..Options::default()
        };
        let ordinary = options.environment(Action::Play, false, base).unwrap();
        assert_eq!(ordinary["VICTORY_HAPTICS"], "1");
        assert!(Action::Play.steps(Some(base), &options, None, &ordinary).is_err());
        let safer = options.environment(Action::Play, true, base).unwrap();
        let steps = Action::Play.steps(Some(base), &options.for_safe_retry(), None, &safer).unwrap();
        assert_eq!(steps[0].1[3], "series-s");
        for key in [
            "VICTORY_FSR_4K", "VICTORY_FIDELITYFX_DIR", "VICTORY_DSTORAGE_BACKFILL",
            "VICTORY_REMAP_SPANS", "VICTORY_AB", "VICTORY_PORT_CONSTANTS",
        ] {
            assert!(!safer.contains_key(key), "{key}");
        }
        assert_eq!(safer["VICTORY_LATE_WAIT"], "0");
        assert_eq!(safer["VICTORY_HAPTICS"], "0");
        assert_eq!(safer["VICTORY_RELAY"], "0");
        assert_eq!(safer["VICTORY_INDEX_HEAP_SPANS"], "0");
        assert_eq!(safer["VICTORY_LOW_MEMORY"], "1");
        assert_eq!(safer["VICTORY_CONTROLS"], "mnk");
    }

    #[test]
    fn shader_archive_preflight_rejects_missing_and_empty_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(SHADERS);
        assert!(validate_shader_archive(folder.path()).is_err());
        File::create(&path).unwrap();
        assert!(validate_shader_archive(folder.path()).is_err());
        fs::write(path, b"RPF").unwrap();
        assert!(validate_shader_archive(folder.path()).is_ok());
    }

    #[test]
    fn upscaling_keeps_a_supported_lower_output_and_selected_provider() {
        let mut options = Options {
            console: "series-x".into(),
            fsr: "quality".into(),
            upscaler: "dlss".into(),
            output: "2560x1440".into(),
            ..Options::default()
        };
        let env = options.environment(Action::Play, false, Path::new(".")).unwrap();
        assert_eq!(env["VICTORY_FSR_4K"], "quality");
        assert_eq!(env["VICTORY_UPSCALER"], "dlss");
        assert_eq!(env["VICTORY_OUTPUT"], "2560x1440");
        options.output = "1280x720".into();
        assert!(options.validate().is_err());
    }

    #[test]
    fn frame_generation_requires_pc_upscaling_and_stays_off_in_safe_mode() {
        let mut options = Options {
            console: "series-x".into(),
            fsr_frame_generation: true,
            ..Options::default()
        };
        assert!(options.validate().is_err());
        options.fsr = "quality".into();
        let base = Path::new(".");
        let enabled = options.environment(Action::Play, false, base).unwrap();
        assert_eq!(enabled["VICTORY_FRAMEGEN"], "fsr");
        let safe = options.environment(Action::Play, true, base).unwrap();
        assert!(!safe.contains_key("VICTORY_FRAMEGEN"));
        let mut options: Options = serde_json::from_str(r#"{"frameGeneration":"dlss","console":"series-x"}"#).unwrap();
        assert!(options.validate().is_err());
        options.fsr = "quality".into();
        let dlss = options.environment(Action::MemoryTest, false, base).unwrap();
        assert_eq!(dlss["VICTORY_FRAMEGEN"], "dlss");
        assert_eq!(dlss["VICTORY_DLSS_FG_MULTIPLIER"], "2");
        options.dlss_fg_multiplier = "4".into();
        assert_eq!(options.environment(Action::MemoryTest, false, base).unwrap()["VICTORY_DLSS_FG_MULTIPLIER"], "4");
        let safe = options.environment(Action::MemoryTest, true, base).unwrap();
        assert!(!safe.contains_key("VICTORY_FRAMEGEN"));
        assert!(!safe.contains_key("VICTORY_DLSS_FG_MULTIPLIER"));
        options.frame_generation = "fsr".into();
        let fsr = options.environment(Action::MemoryTest, false, base).unwrap();
        assert_eq!(fsr["VICTORY_FRAMEGEN"], "fsr");
        assert!(!fsr.contains_key("VICTORY_DLSS_FG_MULTIPLIER"));
    }

    #[test]
    fn gpu_only_indirect_budget_defaults_to_recommended_performance() {
        let base = Path::new(".");
        let key = "VICTORY_INDIRECT_GPU_ONLY_BUDGET";
        let defaults = Options::default().environment(Action::MemoryTest, false, base).unwrap();
        assert_eq!(defaults[key], "1");
        let off: Options = serde_json::from_str(r#"{"performance":"off"}"#).unwrap();
        assert!(!off.environment(Action::Play, false, base).unwrap().contains_key(key));
        let options = Options { gpu_only_indirect_budget: true, ..off };
        assert_eq!(options.environment(Action::MemoryTest, false, base).unwrap()[key], "1");
        assert!(!options.environment(Action::Play, true, base).unwrap().contains_key(key));
    }

    #[test]
    fn advanced_options_persist_and_drive_shader_preparation() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path();
        let options = Options {
            gpu: "nvidia".into(),
            wave64: true,
            textures: true,
            keyboard_mouse: true,
            ..Options::default()
        };
        Launcher::new(base.into()).save_options(options).unwrap();
        let options = Launcher::new(base.into()).options();
        let environment = options.environment(Action::Prepare, false, base).unwrap();
        let steps = Action::Prepare
            .steps(Some(base), &options, None, &environment)
            .unwrap();
        assert_eq!(environment["VICTORY_WAVE_WIDE"], "safe");
        assert_eq!(environment["VICTORY_CONTROLS"], "mnk");
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].1[0], "textures");
        assert_eq!(steps[1].1[2], "nvidia");
    }

    #[test]
    fn comparison_applies_the_learned_mode_and_rejects_invalid_options() {
        let options = Options {
            more: "VICTORY_UMEM=off\nVICTORY_RESIDENCY_LIMITED=1".into(),
            ..Options::default()
        };
        let base = Path::new(".");
        let learn = options
            .environment(Action::MemoryLearn, false, base)
            .unwrap();
        let apply = options
            .environment(Action::MemoryApply, false, base)
            .unwrap();
        assert_eq!(learn["VICTORY_UMEM"], "shadow");
        assert_eq!(apply["VICTORY_UMEM"], "place");
        assert_eq!(apply["VICTORY_PORT_CONSTANTS"], "1");
        assert_eq!(apply["VICTORY_RESIDENCY_LIMITED"], "1");
        assert!(
            Options {
                fsr: "quality".into(),
                ..Options::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Options {
                more: "VICTORY_GAME_DIR=x".into(),
                ..Options::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn log_preview_skips_partial_lines() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("log.txt");
        let first_line = "x".repeat(13 * 1024);
        fs::write(&path, format!("{first_line}\nlast line\n")).unwrap();
        assert_eq!(read_tail(&path).unwrap(), "last line\n");
    }
}
