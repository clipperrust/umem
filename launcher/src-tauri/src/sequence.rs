//! Automatic tester sequences: the cases of a `"sequence": true` group of
//! `tests.json` (the stability steps), one after another, each stopped after
//! a set number of minutes. A step the timer ends survived; one whose engine
//! exits with an error crashed. The results go into one table
//! (`runs/stability-<time>.txt`) with each step's folder, for the tester to
//! send with the reports.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use crate::session::{Launcher, Outcome};
use crate::test_runs::{self, TestRun};

/// What happened to one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StepResult {
    /// Still running when its time was up.
    Survived,
    /// The engine exited with an error.
    Crashed,
    /// The game was quit before its time was up.
    EndedEarly,
    /// The tester stopped the sequence.
    Stopped,
    /// The step could not start.
    NotStarted,
}

impl StepResult {
    fn text(self) -> &'static str {
        match self {
            Self::Survived => "survived",
            Self::Crashed => "CRASHED",
            Self::EndedEarly => "ended early",
            Self::Stopped => "stopped",
            Self::NotStarted => "did not start",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    pub id: String,
    pub title: String,
    pub result: StepResult,
    pub minutes: f64,
    pub checkpoint: Option<String>,
    pub folder: Option<String>,
    pub detail: Option<String>,
}

/// The sequence as the window shows it.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub steps: usize,
    /// The step running now (0-based), `steps` when done.
    pub current: usize,
    pub minutes: u32,
    pub rows: Vec<Row>,
    pub done: bool,
    pub summary: Option<PathBuf>,
}

/// The steps of the automatic group.
pub(crate) fn steps() -> Result<Vec<TestRun>> {
    let steps: Vec<TestRun> =
        test_runs::catalog()?.into_iter().filter(|g| g.sequence).flat_map(|g| g.cases).collect();
    ensure!(!steps.is_empty(), "The tester suite has no automatic steps.");
    Ok(steps)
}

/// Starts the sequence: every step for `minutes` minutes.
pub(crate) fn start(launcher: &Arc<Launcher>, minutes: u32) -> Result<()> {
    ensure!((1..=240).contains(&minutes), "Choose between 1 and 240 minutes per step.");
    let steps = steps()?;
    launcher.begin_sequence(Status { steps: steps.len(), minutes, ..Status::default() })?;
    let launcher = Arc::clone(launcher);
    std::thread::Builder::new()
        .name("umemvi-sequence".into())
        .spawn(move || work(&launcher, steps, minutes))
        .context("Could not start the automatic tests")?;
    Ok(())
}

fn work(launcher: &Arc<Launcher>, steps: Vec<TestRun>, minutes: u32) {
    let limit = Duration::from_secs(u64::from(minutes) * 60);
    let mut aborted = false;
    for (index, step) in steps.into_iter().enumerate() {
        launcher.update_sequence(|s| s.current = index);
        let row = if aborted {
            None
        } else {
            Some(run_step(launcher, step, limit))
        };
        let Some(row) = row else { break };
        aborted = matches!(row.result, StepResult::Stopped | StepResult::NotStarted);
        launcher.update_sequence(|s| s.rows.push(row));
    }
    let status = launcher.update_sequence(|s| {
        s.current = s.steps;
        s.clone()
    });
    let summary = write_summary(&launcher.runs_folder(), &status);
    launcher.update_sequence(|s| {
        s.summary = summary.ok();
        s.done = true;
    });
}

fn run_step(launcher: &Arc<Launcher>, step: TestRun, limit: Duration) -> Row {
    let (id, title) = (step.id.clone(), step.title.clone());
    let row = |result, minutes, checkpoint, folder: Option<PathBuf>, detail| Row {
        id: id.clone(),
        title: title.clone(),
        result,
        minutes,
        checkpoint,
        folder: folder.and_then(|f| f.file_name().map(|n| n.to_string_lossy().into_owned())),
        detail,
    };
    if let Err(error) = launcher.start_test(step) {
        return row(StepResult::NotStarted, 0.0, None, None, Some(format!("{error:#}")));
    }
    let started = Instant::now();
    let mut timed_out = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Some(run) = launcher.run_state() else {
            return row(StepResult::NotStarted, 0.0, None, None, Some("The session vanished.".into()));
        };
        if let Some(outcome) = run.outcome {
            let minutes = started.elapsed().as_secs_f64() / 60.0;
            let result = classify(outcome, timed_out);
            let detail = matches!(outcome, Outcome::Failed).then(|| run.stage.clone());
            return row(result, minutes, run.checkpoint, Some(run.folder), detail);
        }
        if !timed_out && started.elapsed() >= limit {
            timed_out = true;
            launcher.stop();
        }
    }
}

/// A step's result from its session's outcome and whether the timer ended it.
pub(crate) fn classify(outcome: Outcome, timed_out: bool) -> StepResult {
    match (outcome, timed_out) {
        (Outcome::Failed, _) => StepResult::Crashed,
        (Outcome::Stopped, true) => StepResult::Survived,
        (Outcome::Stopped, false) => StepResult::Stopped,
        // The engine exited cleanly after the timer asked it to stop.
        (Outcome::Complete, true) => StepResult::Survived,
        (Outcome::Complete, false) => StepResult::EndedEarly,
    }
}

/// The results table, as text.
pub(crate) fn table(status: &Status) -> String {
    let mut out = format!(
        "umemVI automatic stability steps, {} minutes each\n\n| Step | Result | Minutes | Last checkpoint | Session folder |\n|---|---|---|---|---|\n",
        status.minutes
    );
    for row in &status.rows {
        let _ = writeln!(
            out,
            "| {} | {} | {:.1} | {} | {} |",
            row.title,
            row.result.text(),
            row.minutes,
            row.checkpoint.as_deref().unwrap_or("-"),
            row.folder.as_deref().unwrap_or("-"),
        );
    }
    if status.rows.len() < status.steps {
        let _ = writeln!(out, "\n{} of {} steps not run.", status.steps - status.rows.len(), status.steps);
    }
    for row in status.rows.iter().filter(|r| r.detail.is_some()) {
        let _ = writeln!(out, "\n{}: {}", row.title, row.detail.as_deref().unwrap_or_default());
    }
    let first_crash = status.rows.iter().find(|r| r.result == StepResult::Crashed);
    let _ = writeln!(
        out,
        "\n{}\nSend this file and the session folders above (Save report on each, or zip the runs folder).",
        match first_crash {
            Some(r) => format!("First crash: {}. The switches it adds over the step before are the ones to look at.", r.title),
            None => "No step crashed.".into(),
        }
    );
    out
}

fn write_summary(runs: &Path, status: &Status) -> Result<PathBuf> {
    std::fs::create_dir_all(runs)?;
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let path = runs.join(format!("stability-{unix}.txt"));
    std::fs::write(&path, table(status)).context("Could not write the results table")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_map_to_results() {
        assert_eq!(classify(Outcome::Stopped, true), StepResult::Survived);
        assert_eq!(classify(Outcome::Complete, true), StepResult::Survived);
        assert_eq!(classify(Outcome::Failed, true), StepResult::Crashed);
        assert_eq!(classify(Outcome::Failed, false), StepResult::Crashed);
        assert_eq!(classify(Outcome::Stopped, false), StepResult::Stopped);
        assert_eq!(classify(Outcome::Complete, false), StepResult::EndedEarly);
    }

    #[test]
    fn the_automatic_group_is_the_stability_steps() {
        let steps = steps().unwrap();
        assert!(steps.len() >= 5);
        assert!(steps[0].safe, "the first step is the safe preset");
        assert!(steps.iter().all(|s| s.id.starts_with("stability-")));
    }

    #[test]
    fn the_table_names_the_first_crash() {
        let row = |title: &str, result| Row {
            id: title.into(),
            title: title.into(),
            result,
            minutes: 12.5,
            checkpoint: Some("first world frame".into()),
            folder: Some("guided-x".into()),
            detail: None,
        };
        let status = Status {
            steps: 3,
            current: 3,
            minutes: 30,
            rows: vec![row("Safe", StepResult::Survived), row("Eight threads", StepResult::Crashed)],
            done: true,
            summary: None,
        };
        let text = table(&status);
        assert!(text.contains("| Eight threads | CRASHED | 12.5 | first world frame | guided-x |"));
        assert!(text.contains("First crash: Eight threads"));
        assert!(text.contains("1 of 3 steps not run."));
    }
}
