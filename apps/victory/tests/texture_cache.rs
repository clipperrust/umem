use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn prepare(folder: &Path, input: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_victory"))
        .args(["textures", "--jobs", "1"])
        .arg(input)
        .env("VICTORY_CACHE_DIR", folder.join("cache"))
        .env_remove("VICTORY_CONFIG")
        .env_remove("VICTORY_AUDIO_CAPTURE")
        .output()
        .unwrap()
}

fn texture(entries: &[u64]) -> Vec<u8> {
    let mut bytes = b"RDS5".to_vec();
    bytes.extend((entries.len() as u32).to_le_bytes());
    bytes.extend(512u64.to_le_bytes());
    for entry in entries {
        bytes.extend(entry.to_le_bytes());
    }
    bytes.resize(512, 0);
    bytes
}

#[test]
fn prepare_reports_truncated_indices_and_failed_chunks() {
    let temp = tempfile::tempdir().unwrap();
    let inputs = temp.path().join("textures");
    fs::create_dir(&inputs).unwrap();
    let good = inputs.join("plain.ttpf");
    fs::write(&good, texture(&[0, 1, 2])).unwrap();
    assert!(prepare(temp.path(), &good).status.success());

    let mut truncated = texture(&[]);
    truncated[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(inputs.join("truncated.ttpf"), truncated).unwrap();
    fs::write(
        inputs.join("bad-chunk.ttpf"),
        texture(&[0, (1 << 26) | 1, 2]),
    )
    .unwrap();

    let output = prepare(temp.path(), &inputs);
    assert!(!output.status.success());
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(out.contains("texture index is truncated"), "{out}");
    assert!(
        err.contains("1 file(s) skipped, 1 chunk(s) failed"),
        "{err}"
    );
}
