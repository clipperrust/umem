//! Compile inline-DXR replacements for the runtime and the Windows installer.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

#[path = "../../scripts/dxc.rs"]
mod compiler;
use compiler::dxc;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../scripts/dxc.rs");
    replacements();
}

/// A replacement's stage names and dxc's target profiles.
const STAGES: [(&str, &str); 4] = [
    ("compute", "cs_6_6"),
    ("pixel", "ps_6_6"),
    ("vertex", "vs_6_6"),
    ("mesh", "ms_6_6"),
];

/// The target profile of a file named `<16 hex>.<stage>` (without its
/// extension); `None` for any other name.
fn profile(name: &str) -> Option<&'static str> {
    let (hash, stage) = name.split_once('.')?;
    if hash.len() != 16
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    STAGES.iter().find(|(s, _)| *s == stage).map(|(_, p)| *p)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The newest include under `dir`, by modification time.
fn newest_include(dir: &Path, newest: &mut Option<SystemTime>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            newest_include(&path, newest);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("hlsli" | "h")
        ) {
            *newest = (*newest).max(modified(&path));
        }
    }
}

/// One file compiled; written beside the output and renamed, so a reader
/// never sees half a file, and on failure the old output stays.
fn compile(dxc: &Path, from: &Path, to: &Path, profile: &str, optimization: &str) -> Result<(), String> {
    let part = to.with_extension(format!("dxil.{}.part", std::process::id()));
    let run = Command::new(dxc)
        .args([
            "-nologo",
            "-T",
            profile,
            "-E",
            "main",
            "-HV",
            "2021",
            optimization,
            "-Qstrip_reflect",
        ])
        .arg(from)
        .arg("-Fo")
        .arg(&part)
        .output()
        .map_err(|e| {
            format!(
                "dxc ({}) did not start: {e}; name the compiler in DXC",
                dxc.display()
            )
        })?;
    if !run.status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "{}:\n{}",
            from.display(),
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
}

fn replacements() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let shaders = repo.join("shaders");
    let sources = shaders.join("replace");
    let out = repo.join("target").join("shader-replace");
    println!("cargo:rerun-if-changed={}", shaders.display());
    println!("cargo:rerun-if-changed={}", out.display());
    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-env-changed=PATH");
    println!("cargo:rerun-if-env-changed=PATHEXT");
    println!("cargo:rerun-if-env-changed=VICTORY_REQUIRE_RT_SHADERS");
    let required = std::env::var_os("VICTORY_REQUIRE_RT_SHADERS").is_some_and(|v| v == "1");
    let entries =
        std::fs::read_dir(&sources).unwrap_or_else(|e| panic!("{}: {e}", sources.display()));
    let mut files: Vec<PathBuf> = entries
        .map(|entry| {
            entry
                .expect("read replacement shader directory entry")
                .path()
        })
        .collect();
    files.sort();
    assert!(
        !required
            || files
                .iter()
                .any(|p| p.extension().is_some_and(|e| e == "hlsl")),
        "no RT replacement shader sources in {}",
        sources.display()
    );
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    let mut include = modified(&Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs"));
    newest_include(&shaders, &mut include);
    let compiler = dxc();
    if compiler.is_file() {
        println!("cargo:rerun-if-changed={}", compiler.display());
    }
    include = include.max(modified(&compiler));
    if let Err(e) = Command::new(&compiler).arg("-help").output() {
        if e.kind() == std::io::ErrorKind::NotFound && !required {
            println!(
                "cargo:warning=DXC unavailable ({}). Skipping RT replacement compilation.",
                compiler.display()
            );
            return;
        }
        panic!("cannot start DXC ({}): {e}", compiler.display());
    }
    // PATH or DXC may select a different compiler whose timestamp is older
    // than the existing outputs. Track its identity as well as the inputs.
    let identity = out.join(".dxc-identity");
    let real = std::fs::canonicalize(&compiler).unwrap_or_else(|_| compiler.clone());
    let current = format!("{compiler:?}\n{real:?}\n{:?}", modified(&compiler));
    let changed_compiler = std::fs::read_to_string(&identity).as_deref().ok() != Some(current.as_str());
    let mut failed: Vec<String> = Vec::new();
    for path in &files {
        let (Some(name), Some(kind)) = (
            path.file_stem().and_then(|s| s.to_str()),
            path.extension().and_then(|e| e.to_str()),
        ) else {
            continue;
        };
        if !matches!(kind, "hlsl" | "views" | "interface") {
            continue;
        }
        let Some(profile) = profile(name) else {
            failed.push(format!(
                "{}: not named <16 hex digits>.<compute|pixel|vertex|mesh>.{kind}",
                path.display()
            ));
            continue;
        };
        let from = modified(path);
        if kind != "hlsl" {
            let to = out.join(format!("{name}.{kind}"));
            if modified(&to) < from
                && let Err(e) = std::fs::copy(path, &to)
            {
                failed.push(format!("{}: {e}", to.display()));
            }
            continue;
        }
        let od = out.join("nvidia-od");
        let variants = [(&out, "-O3")].into_iter().chain(
            (name == "191ecaed66eea3b1.compute").then_some((&od, "-Od")),
        );
        for (folder, optimization) in variants {
            let to = folder.join(format!("{name}.dxil"));
            if !changed_compiler && modified(&to).is_some_and(|made| Some(made) >= from && Some(made) >= include) {
                continue;
            }
            if let Err(e) = std::fs::create_dir_all(folder) {
                failed.push(format!("{}: {e}", folder.display()));
            } else if let Err(e) = compile(&compiler, path, &to, profile, optimization) {
                failed.push(e);
            }
        }
    }
    assert!(
        failed.is_empty(),
        "replacement shaders:\n{}",
        failed.join("\n")
    );
    if changed_compiler {
        std::fs::write(&identity, current).expect("record the replacement shader compiler");
    }
}
