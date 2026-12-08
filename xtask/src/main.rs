//! Repository maintenance. Run with `cargo xtask <command>`.

mod policy;
#[cfg(test)]
mod switches;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use victory_core::run_logs;

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Enforce the asset policy: the repository holds only small text files
    /// we wrote. Checks tracked and untracked-but-not-ignored files.
    Policy {
        /// Check only what is staged for commit (used by the pre-commit hook).
        #[arg(long)]
        staged: bool,
    },
    /// Point git at .githooks/ so every commit runs the policy check.
    InstallHooks,
    /// Summarize a VIctory run log and optionally compare it with a second run.
    CompareRuns {
        /// A session folder containing log.txt, or the path to a log file.
        baseline: PathBuf,
        /// A second session folder or log file, such as a memory placement run.
        candidate: Option<PathBuf>,
        /// Drop this many initial frame-report windows from each run's timing.
        #[arg(long, default_value_t = 0)]
        skip_windows: usize,
    },
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Cmd::Policy { staged } => policy::run(&root, staged),
        Cmd::CompareRuns {
            baseline,
            candidate,
            skip_windows,
        } => {
            print!(
                "{}",
                run_logs::report(&baseline, candidate.as_deref(), skip_windows)?
            );
            Ok(())
        }
        Cmd::InstallHooks => {
            let status = Command::new("git")
                .args(["config", "core.hooksPath", ".githooks"])
                .current_dir(&root)
                .status()
                .context("running git")?;
            anyhow::ensure!(
                status.success(),
                "git config failed (is this a git repository?)"
            );
            println!("hooks installed: commits now run `cargo xtask policy --staged`");
            Ok(())
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .into()
}
