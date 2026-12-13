//! `victory`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

#[cfg(windows)]
mod alloc_hook;
#[cfg(windows)]
mod allocators;
mod caller_map;
mod census;
mod host_name;
#[cfg(windows)]
mod hooks;
#[cfg(windows)]
mod native_hooks;
mod inspect;
#[cfg(windows)]
mod memory_test;
mod mods;
mod pipelines;
#[cfg(all(windows, feature = "diagnostics"))]
mod replay;
mod run;
mod safe;
mod shader;
#[cfg(windows)]
mod subrender;
mod textures;
mod translate;
mod umem_sim;
#[cfg(windows)]
mod warm;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "victory",
    version,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the configured
    /// game and test-title directories.
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// Map graphics caller samples onto the exact title executable used in a run.
    MapCallers {
        /// The original title executable used by the tester.
        executable: PathBuf,
        /// A saved VIctory report or a session folder.
        report: PathBuf,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found and show why paths were skipped.
        #[arg(short, long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    ///
    /// VICTORY_HOST_WAVE overrides the host wave width, including with --warm.
    /// VICTORY_HOST_MAX_WAVE is a compatibility alias. When both values are
    /// valid, VICTORY_HOST_WAVE takes precedence. Zero means unknown width.
    /// For ordinary translation, VICTORY_HOST_RDNA=1 selects RDNA float settings.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`VICTORY_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Select a 16-digit shader hash and print its runtime translation interface.
        #[arg(long, conflicts_with = "warm", value_parser = parse_shader_hash)]
        hash: Option<u64>,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// Warm the run's shader cache: a file of shader hashes (the 16
        /// hex digits a run's log names a shader by, anywhere in a line);
        /// the containers with those hashes are translated into the
        /// cache and nothing else is done. Set `VICTORY_HOST_WAVE` and
        /// `VICTORY_VIEW_LIMIT` to what the run's log says of the host.
        #[arg(long)]
        warm: Option<PathBuf>,
    },
    /// Translate every shader found (as `translate` finds them) into the
    /// shader cache, so that no run has to: a few minutes, once per version
    /// of the translator. Use --refresh to audit entries from earlier builds.
    /// In diagnostics builds, VICTORY_LOG=debug shows skipped paths.
    Shaders {
        paths: Vec<PathBuf>,
        /// Worker threads (default: every logical core).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// Also write every shader that does not translate to this file,
        /// one line each: hash, where it was found, why.
        #[arg(long)]
        list: Option<PathBuf>,
        /// The GPU to translate for: `auto` (this PC's, the default),
        /// `nvidia` (Turing and later) or `amd` (RDNA 1 to 4). Any PC can
        /// fill the cache for either; run once per GPU a cache is for.
        /// Choose NVIDIA or AMD explicitly outside Windows. A
        /// run's log says which profile its translations match. Use the
        /// same `VICTORY_*` switches as the runs (`scripts\play.ps1
        /// -Prepare` does): some of them are part of the translation.
        #[arg(long, default_value = "auto")]
        gpu: String,
        /// Translate again and compare cached entries from older builds of the same version.
        #[arg(long)]
        refresh: bool,
    },
    /// Unpack the BCPack chunks of the title's texture files (`*.ttpf`
    /// under the paths, default the game folder) into the BCPack cache,
    /// which runs read with `VICTORY_BCPACK_CACHE=1` instead of unpacking
    /// them on the CPU while streaming: once per copy, about 10 GB, goes on
    /// where it stopped.
    Textures {
        paths: Vec<PathBuf>,
        /// Worker threads (default: every logical core).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
    },
    /// Model title memory placement on a Windows GPU without executing the title.
    UmemSim(umem_sim::Options),
    /// Pass the pipelines earlier runs drew with from one PC to another (no
    /// code of the game in the file): `export <file>` writes them, `import
    /// <file>` finds their shaders in this PC's copy of the game and adds
    /// them, so that Prepare (`warm --used`) makes them before the first run.
    /// Close the game first.
    Pipelines {
        #[command(subcommand)]
        what: PipelinesCommand,
    },
    /// Make the host pipelines of every pipeline the title ever created
    /// (runs with `VICTORY_PIPELINE_BOOK=1` write them down), so that the
    /// driver's cache on disk has them before a run needs one: once per change
    /// of the translator or the driver. Goes on where it was stopped.
    ///
    /// Pipelines that crash or hang the compiler are listed in `warm-bad.txt`
    /// with the current fingerprint and retried automatically after a driver
    /// or translator change. Set `VICTORY_WARM_BAD=0` to ignore `warm-bad.txt`
    /// for this invocation.
    #[cfg(windows)]
    Warm {
        /// Processes at once (default: based on CPU cores and available memory).
        #[arg(long, value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// At most this many pipelines.
        #[arg(long)]
        limit: Option<usize>,
        /// Retry pipelines already made or listed in `warm-bad.txt` too.
        #[arg(long)]
        again: bool,
        /// Only the pipelines earlier runs drew with.
        #[arg(long)]
        used: bool,
        /// (What the processes it starts are given.)
        #[arg(long, hide = true)]
        these: Option<String>,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory).
        /// Without it: the one chosen in the settings menu (F10), else Series X.
        #[arg(long, value_enum)]
        console: Option<Console>,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Run a captured frame's GPU work again (diagnostics builds; see
    /// docs/replay.md).
    #[cfg(all(windows, feature = "diagnostics"))]
    Replay(replay::Replay),
    /// Inspect a recorded frame's metadata without opening a GPU.
    #[cfg(feature = "diagnostics")]
    CaptureInfo {
        /// A capture folder, or a session folder containing captures.
        folder: PathBuf,
        /// Check recorded vertex views and direct indexed draw bounds.
        #[arg(long)]
        geometry: bool,
    },
    /// Show the resolved configuration and check it.
    Config,
    /// Set NVIDIA's shader heap for the game to 2048 MiB (or `--mb 1024`),
    /// which prevents 0x887A0005 device-removed crashes. Needs an
    /// administrator prompt. Exit code 0 set, 1 failed, 2 needs
    /// administrator rights, 3 nothing to do (no NVIDIA driver).
    #[cfg(windows)]
    #[command(name = "nv-profile", alias = "nvprofile")]
    NvProfile {
        /// The heap's size: 1024 or 2048 MiB (2048 if left out).
        #[arg(long, value_name = "MB", value_parser = heap_mb)]
        mb: Option<u32>,
        /// Remove the "VIctory" driver profile instead.
        #[arg(long, conflicts_with_all = ["mb", "exes"])]
        remove: bool,
        /// Only say whether the heap still needs raising (exit code 2), with
        /// no administrator rights needed.
        #[arg(long, conflicts_with_all = ["mb", "exes", "remove"])]
        check: bool,
        /// Another program's file name to give the same heap (the game's own
        /// executable, for example).
        #[arg(long = "exe", value_name = "EXE")]
        exes: Vec<String>,
    },
}

/// `nv-profile --mb`: one of the sizes the engine offers.
#[cfg(windows)]
fn heap_mb(value: &str) -> Result<u32, String> {
    let sizes = victory_hle::nvprofile::SIZES_MB;
    value
        .parse()
        .ok()
        .filter(|mb| sizes.contains(mb))
        .ok_or_else(|| format!("{} or {}", sizes[0], sizes[1]))
}

#[derive(Subcommand)]
enum PipelinesCommand {
    /// Write the list of pipelines drawn with (every recorded one with --all).
    Export {
        file: PathBuf,
        #[arg(long)]
        all: bool,
    },
    /// Add a list's pipelines whose shaders this copy of the game has
    /// (paths: the game's folder by default).
    Import { file: PathBuf, paths: Vec<PathBuf> },
    /// Recreate recorded graphics states for a mesh and pixel shader pair.
    /// On a diagnostics build, VICTORY_D3D12_DEBUG=1 adds debug layer messages.
    #[cfg(windows)]
    ProbeMesh {
        #[arg(value_parser = parse_shader_hash)]
        mesh: u64,
        #[arg(value_parser = parse_shader_hash)]
        pixel: u64,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

fn parse_shader_hash(value: &str) -> Result<u64, String> {
    if value.len() != 16 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected the 16 hexadecimal digits from the session log".into());
    }
    u64::from_str_radix(value, 16).map_err(|e| e.to_string())
}

fn parse_jobs(value: &str) -> Result<usize, &'static str> {
    value
        .parse::<NonZeroUsize>()
        .map(NonZeroUsize::get)
        .map_err(|_| "expected a worker count of 1 or more")
}

fn preparation_workers(proposed: usize) -> usize {
    let cap = std::env::var("VICTORY_PREPARE_WORKERS").ok();
    victory_core::workers::capped(proposed, cap.as_deref())
}

fn main() -> Result<()> {
    // Before any thread: it sets switches.
    let safe = safe::apply();
    let mut cli = Cli::try_parse();
    let (low_memory, fitted) = match cli.as_mut() {
        Ok(Cli { command: Command::Run { console, execute: true, .. } }) => {
            let low_memory = safe::auto_low_memory();
            if cfg!(windows) && std::env::var_os("VICTORY_D3D12_DRED").is_none() {
                // SAFETY: no startup code has spawned a thread yet.
                unsafe { std::env::set_var("VICTORY_D3D12_DRED", "light") };
            }
            (low_memory, safe::fit_series_x(console))
        }
        _ => (None, None),
    };
    victory_core::checkpoint::start();
    victory_core::logging::init("info");
    safe::report(safe.as_deref());
    if let Some(mib) = low_memory {
        tracing::info!(installed_mib = mib, "low memory: on for a PC with under 24 GB of RAM (VICTORY_LOW_MEMORY=0 keeps it off)");
    }
    if let Some(mib) = fitted {
        tracing::warn!(installed_mib = mib, "console profile changed: Series X requested on a low-memory PC, using Series S at game resolution (VICTORY_ALLOW_SERIES_X=1 overrides this)");
    }
    // The audio recorder `run` starts for `VICTORY_AUDIO_CAPTURE`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if victory_hle::modules::audio::capture::child() {
        return Ok(());
    }
    let cli = cli.unwrap_or_else(|error| error.exit());
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::MapCallers { executable, report } => caller_map::run(&executable, &report),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            hash,
            list,
            jobs,
            warm,
        } => {
            // `VICTORY_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            if let Some(n) = std::env::var("VICTORY_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_view_heap_limit(n);
            }
            let wave = translate::host_wave::select(
                std::env::var_os("VICTORY_HOST_WAVE").as_deref(),
                std::env::var_os("VICTORY_HOST_MAX_WAVE").as_deref(),
                |message| eprintln!("{message}"),
            );
            if let Some(file) = warm {
                return translate::warm(paths, &file, jobs, wave);
            }
            translate::run(paths, validate, pipelines, list || hash.is_some(), jobs, wave, hash)
        }
        Command::Shaders { paths, jobs, list, gpu, refresh } => translate::precompile(paths, jobs, list, &gpu, refresh),
        Command::Textures { paths, jobs } => textures::run(paths, jobs),
        Command::UmemSim(options) => umem_sim::run(options),
        #[cfg(windows)]
        Command::NvProfile { mb, remove, check, exes } => {
            std::process::exit(victory_hle::nvprofile::command(mb, remove, check, &exes))
        }
        Command::Pipelines { what: PipelinesCommand::Export { file, all } } => pipelines::export(&file, all),
        Command::Pipelines { what: PipelinesCommand::Import { file, paths } } => pipelines::import(&file, paths),
        #[cfg(windows)]
        Command::Pipelines { what: PipelinesCommand::ProbeMesh { mesh, pixel } } => warm::probe_mesh(mesh, pixel),
        #[cfg(windows)]
        Command::Warm { jobs, limit, again, used, these } => warm::run(jobs, limit, again, used, these),
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            title_args,
        } => {
            victory_hle::runtime::set_title_args(title_args);
            #[cfg(windows)]
            if execute {
                // The in-game menu shows the shader heap the driver has.
                victory_hle::settings::shader_heap_is(victory_hle::nvprofile::read_mb().ok());
            }
            if execute {
                // Before anything that can pull a mod in (see `host_name::apply`).
                let host = host_name::apply();
                mods::load_all(host);
            }
            run::run(&exe, unimplemented, strict, execute, console)
        }
        #[cfg(all(windows, feature = "diagnostics"))]
        Command::Replay(options) => replay::run(options),
        #[cfg(feature = "diagnostics")]
        Command::CaptureInfo { folder, geometry } => {
            let summary = if geometry {
                victory_hle::replay::geometry_summary(&folder)?
            } else {
                victory_hle::replay::summary(&folder)?
            };
            print!("{summary}");
            Ok(())
        }
        Command::Config => show_config(),
    }
}

fn show_config() -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let status = |p: &Option<PathBuf>| match p {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!(
        "config file : {}",
        cfg.source
            .as_ref()
            .map_or("(none)".into(), |p| p.display().to_string())
    );
    println!("game_dir    : {}", status(&cfg.game_dir));
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    for t in &cfg.test_titles {
        println!("test_title  : {}", status(&Some(t.clone())));
    }
    check_policy(
        cfg.game_dir
            .iter()
            .chain(&cfg.test_titles)
            .chain([&cfg.cache_dir, &cfg.data_dir]),
    )
}

/// Each path that breaks the repository rule, on stderr; an error (so a
/// non-zero exit) when there is one, as the commands that use them stop.
fn check_policy<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Result<()> {
    let mut violations = 0;
    for p in paths {
        if let Err(e) = victory_core::ensure_outside_repo(p) {
            eprintln!("POLICY VIOLATION: {e}");
            violations += 1;
        }
    }
    anyhow::ensure!(violations == 0, "{violations} policy violation(s)");
    Ok(())
}

/// Paths given on the command line, or the configured game + test titles.
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let cfg = victory_core::Config::load()?;
    let all: Vec<PathBuf> = cfg.game_dir.into_iter().chain(cfg.test_titles).collect();
    anyhow::ensure!(
        !all.is_empty(),
        "no paths given and none configured (see victory.example.toml)"
    );
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn nv_profile_takes_the_menus_arguments_and_the_old_name() {
        use clap::Parser;
        for args in [
            &["victory", "nv-profile"][..],
            &["victory", "nvprofile"],
            &["victory", "nv-profile", "--mb", "2048", "--exe", "game.exe"],
            &["victory", "nv-profile", "--remove"],
            &["victory", "nv-profile", "--check"],
        ] {
            assert!(Cli::try_parse_from(args).is_ok(), "{args:?}");
        }
        assert!(Cli::try_parse_from(["victory", "nv-profile", "--mb", "777"]).is_err());
        assert!(Cli::try_parse_from(["victory", "nv-profile", "--remove", "--mb", "1024"]).is_err());
        assert!(Cli::try_parse_from(["victory", "nv-profile", "--check", "--mb", "1024"]).is_err());
    }

    #[test]
    fn config_check_fails_on_a_path_inside_the_repo() {
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().to_path_buf();
        let inside = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("cache");
        assert!(check_policy([&outside]).is_ok());
        let err = check_policy([&outside, &inside, &inside]).unwrap_err();
        assert_eq!(err.to_string(), "2 policy violation(s)");
    }
}
