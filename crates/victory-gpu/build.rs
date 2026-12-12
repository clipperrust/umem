//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything.

use std::path::{Path, PathBuf};

#[path = "../../scripts/dxc.rs"]
mod compiler;

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    native_compute(&here);
    let crates = here.join("..");
    let root = crates.join("..");
    let sources = root.join("shaders/replace");
    println!("cargo:rerun-if-changed={}", sources.display());
    let mut programs = std::fs::read_dir(sources).expect("replacement shader sources")
        .map(|e| e.expect("replacement directory entry").file_name().to_string_lossy().into_owned())
        .filter_map(|s| s.strip_suffix(".compute.hlsl").map(str::to_owned)).collect::<Vec<_>>();
    programs.sort();
    println!("cargo:rustc-env=VICTORY_RT_PROGRAMS={}", programs.join(" "));
    // The translator, what it is built from, and the form entries are kept in.
    let mut all = vec![
        crates.join("victory-shader/Cargo.toml"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("victory-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={}", hash.finalize().to_hex());
}

fn native_compute(here: &Path) {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let source = here.join("src/native/meshlet_clear.hlsl");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=../../scripts/dxc.rs");
    for var in ["DXC", "PATH", "PATHEXT"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    let dxc = compiler::dxc();
    if dxc.is_file() {
        println!("cargo:rerun-if-changed={}", dxc.display());
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    for entry in ["init_counter", "clear_offsets"] {
        let file = out.join(format!("{entry}.dxil"));
        match std::process::Command::new(&dxc)
            .args(["-nologo", "-T", "cs_6_0", "-E", entry, "-O3", "-WX", "-Fo"])
            .arg(&file)
            .arg(&source)
            .output()
        {
            Ok(run) if run.status.success() => {}
            Ok(run) => panic!("DXC failed for {entry}: {}", String::from_utf8_lossy(&run.stderr)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Leave the runtime's existing Windows compiler path available.
                std::fs::write(&file, []).expect("write native shader placeholder");
            }
            Err(error) => panic!("cannot run {}: {error}", dxc.display()),
        }
    }
}
