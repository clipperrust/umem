use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::process::ManagedChild;

pub const GAME_EXE: &str = "game_scarlett_master.exe";
const SHADERS: &str = "shaders.rpf";
const PRESETS: &str = include_str!("../../../scripts/play-presets.json");
const SETTINGS_FILE: &str = "launcher-game.json";
const PATH_VARIABLES: &[&str] = &[
    "VICTORY_CONFIG",
    "VICTORY_GAME_DIR",
    "VICTORY_CACHE_DIR",
    "VICTORY_DATA_DIR",
    "VICTORY_FIDELITYFX_DIR",
    "VICTORY_DLSS_DIR",
];

type Environment = BTreeMap<String, String>;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Play,
    Prepare,
    Test,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Prepare => "prepare",
            Self::Test => "test",
        }
    }

    fn steps(self, game: &Path) -> Vec<(&'static str, Vec<OsString>)> {
        match self {
            Self::Play | Self::Test => vec![(
                "Game process running",
                vec![
                    "run".into(),
                    game.join(GAME_EXE).into(),
                    "--console".into(),
                    "series-s".into(),
                    "--execute".into(),
                ],
            )],
            Self::Prepare => vec![
                (
                    "Translating shaders",
                    vec!["shaders".into(), "--gpu".into(), "auto".into(), game.into()],
                ),
                (
                    "Preparing saved pipelines",
                    vec!["warm".into(), "--used".into()],
                ),
            ],
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum Outcome {
    Complete,
    Stopped,
    Failed,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunStatus {
    action: Action,
    stage: String,
    outcome: Option<Outcome>,
}

struct Run {
    status: RunStatus,
    folder: PathBuf,
    stop: Arc<AtomicBool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    game_folder: Option<PathBuf>,
    game_ready: bool,
    shaders_ready: bool,
    engine_ready: bool,
    windows: bool,
    run: Option<RunStatus>,
}

#[derive(Default)]
struct State {
    game: Option<PathBuf>,
    run: Option<Run>,
}

pub struct Launcher {
    base: PathBuf,
    state: Mutex<State>,
}

impl Launcher {
    pub fn new(base: PathBuf) -> Self {
        let game = read_game(&base);
        Self {
            base,
            state: Mutex::new(State { game, run: None }),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.state.lock().unwrap();
        let game_folder = state.game.clone();
        Snapshot {
            game_ready: game_folder
                .as_ref()
                .is_some_and(|folder| folder.join(GAME_EXE).is_file()),
            shaders_ready: game_folder
                .as_ref()
                .is_some_and(|folder| folder.join(SHADERS).is_file()),
            engine_ready: engine(&self.base).is_some(),
            windows: cfg!(windows),
            game_folder,
            run: state.run.as_ref().map(|run| run.status.clone()),
        }
    }

    pub fn game_folder(&self) -> Option<PathBuf> {
        self.state.lock().unwrap().game.clone()
    }

    pub fn save_game(&self, folder: PathBuf) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            !is_running(&state),
            "Wait for the current session to finish."
        );
        validate_game(&folder)?;
        let save = || -> Result<()> {
            fs::create_dir_all(&self.base)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.base)?;
            serde_json::to_writer(&mut file, &folder)?;
            file.persist(self.base.join(SETTINGS_FILE))?;
            Ok(())
        };
        save().context("Could not remember your game folder")?;
        state.game = Some(folder);
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        is_running(&self.state.lock().unwrap())
    }

    pub fn start(self: &Arc<Self>, action: Action, safe_mode: bool) -> Result<()> {
        ensure!(cfg!(windows), "Playing requires a Windows 10 or 11 PC.");
        let mut state = self.state.lock().unwrap();
        ensure!(
            !is_running(&state),
            "Wait for the current session to finish."
        );
        let game = state
            .game
            .clone()
            .context("Choose your game folder first.")?;
        validate_game(&game)?;
        if matches!(action, Action::Prepare) {
            ensure!(
                game.join(SHADERS).is_file(),
                "Shader preparation needs shaders.rpf in your game folder."
            );
        }
        let engine = engine(&self.base).context(
            "The VIctory engine is missing. Reinstall VIctory Launcher using the setup file.",
        )?;
        let environment = preset(action, safe_mode)?;
        let runs = self.base.join("runs");
        victory_core::ensure_outside_repo(&runs)?;
        fs::create_dir_all(&runs).context("Could not create your logs folder")?;
        let folder = tempfile::Builder::new()
            .prefix(&format!("{}-", action.name()))
            .tempdir_in(&runs)
            .context("Could not create a folder for this session")?
            .keep();
        let stop = Arc::new(AtomicBool::new(false));
        let run = Run {
            folder: folder.clone(),
            stop: Arc::clone(&stop),
            status: RunStatus {
                action,
                stage: "Starting…".into(),
                outcome: None,
            },
        };
        let launcher = Arc::clone(self);
        // Keep the lock until the worker is registered, even if it finishes immediately.
        std::thread::Builder::new()
            .name("victory-session".into())
            .spawn(move || launcher.work(action, &engine, &game, &folder, &environment, &stop))
            .context("Could not start the session worker")?;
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

    fn work(
        &self,
        action: Action,
        engine: &Engine,
        game: &Path,
        folder: &Path,
        environment: &Environment,
        stop: &AtomicBool,
    ) {
        let started = Instant::now();
        let report = folder.join("session.txt");
        let _ = fs::write(
            &report,
            format!(
                "VIctory Launcher {}\nAction: {}\nConsole profile: Series S\nSafe mode: {}\n",
                env!("CARGO_PKG_VERSION"),
                action.name(),
                environment.contains_key("VICTORY_UNDER_WIDE"),
            ),
        );
        let (outcome, detail) =
            match self.run_steps(action, engine, game, folder, environment, stop) {
                Ok(outcome) => (outcome, None),
                Err(error) => (Outcome::Failed, Some(format!("{error:#}"))),
            };
        let stage = match outcome {
            Outcome::Complete => match action {
                Action::Play => "Game closed",
                Action::Prepare => "Shaders are ready",
                Action::Test => "Test run finished",
            }
            .into(),
            Outcome::Stopped => "Session stopped".into(),
            Outcome::Failed => detail.expect("failures have a description"),
        };
        if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(report) {
            let _ = writeln!(
                log,
                "Result: {stage}\nDuration: {} seconds",
                started.elapsed().as_secs()
            );
        }
        if let Some(run) = self.state.lock().unwrap().run.as_mut() {
            run.status.stage = stage;
            run.status.outcome = Some(outcome);
        }
    }

    fn run_steps(
        &self,
        action: Action,
        engine: &Engine,
        game: &Path,
        folder: &Path,
        environment: &Environment,
        stop: &AtomicBool,
    ) -> Result<Outcome> {
        let mut output =
            File::create(folder.join("output.txt")).context("Could not open output.txt")?;
        let log = File::create(folder.join("log.txt")).context("Could not open log.txt")?;
        for (stage, arguments) in action.steps(game) {
            if stop.load(Ordering::Relaxed) {
                return Ok(Outcome::Stopped);
            }
            writeln!(output, "\n{stage}")?;
            let mut command = Command::new(&engine.executable);
            command
                .args(&arguments)
                .current_dir(&engine.working_directory)
                .envs(environment)
                .env("VICTORY_GAME_DIR", game)
                .stdin(Stdio::null())
                .stdout(Stdio::from(output.try_clone()?))
                .stderr(Stdio::from(log.try_clone()?));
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

fn is_running(state: &State) -> bool {
    state
        .run
        .as_ref()
        .is_some_and(|run| run.status.outcome.is_none())
}

fn validate_game(folder: &Path) -> Result<()> {
    ensure!(
        folder.join(GAME_EXE).is_file(),
        "Choose the folder that contains {GAME_EXE}."
    );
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

struct Engine {
    executable: PathBuf,
    working_directory: PathBuf,
}

fn engine(base: &Path) -> Option<Engine> {
    let launcher = std::env::current_exe().ok()?;
    let bundled = launcher.with_file_name("victory.exe");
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

#[derive(Deserialize)]
struct Presets {
    default: Environment,
    diagnostics: Environment,
    safe: Environment,
    fast: Environment,
    memory: Environment,
    memory_diagnostics: Environment,
    census: Environment,
}

fn preset(action: Action, safe_mode: bool) -> Result<Environment> {
    let presets: Presets =
        serde_json::from_str(PRESETS).context("Could not load the launcher settings")?;
    let mut environment = presets.default;
    environment.extend(presets.diagnostics);
    environment.extend(if safe_mode {
        presets.safe
    } else {
        presets.fast
    });
    environment.insert("VICTORY_RESIDENCY".into(), "1".into());
    environment.insert("VICTORY_LOG".into(), "info".into());
    if matches!(action, Action::Test) {
        environment.extend(presets.memory);
        environment.extend(presets.memory_diagnostics);
        // The caller census requires VICTORY_THIN, which safe mode leaves off.
        if !safe_mode {
            environment.extend(presets.census);
        }
    }
    Ok(environment)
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
        assert!(launcher.save_game(directory.path().into()).is_err());
        launcher.save_game(first.clone()).unwrap();
        assert_eq!(Launcher::new(base.clone()).game_folder(), Some(first));
        launcher.save_game(second.clone()).unwrap();
        assert_eq!(Launcher::new(base).game_folder(), Some(second));
    }

    #[test]
    fn launches_the_engine_with_the_game_as_one_argument() {
        let game = Path::new("My game & files");
        let steps = Action::Play.steps(game);
        assert_eq!(steps[0].1[1], game.join(GAME_EXE).into_os_string());
        assert_eq!(steps[0].1[3], "series-s");
        assert_eq!(Action::Prepare.steps(game)[1].1, ["warm", "--used"]);
    }

    #[test]
    fn picks_matching_shader_and_game_presets() {
        let play = preset(Action::Play, false).unwrap();
        assert_eq!(play, preset(Action::Prepare, false).unwrap());
        let test = preset(Action::Test, false).unwrap();
        assert_eq!(test["VICTORY_CALLERS"], "256");
        assert_eq!(test["VICTORY_UMEM"], "shadow");
        let safe = preset(Action::Play, true).unwrap();
        assert_eq!(safe["VICTORY_LAND_ECHO"], "0");
        assert!(!safe.contains_key("VICTORY_THIN"));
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
