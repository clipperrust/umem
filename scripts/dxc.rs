//! Locate DXC for the build scripts.

use std::path::{Path, PathBuf};

pub fn dxc() -> PathBuf {
    let named = std::env::var_os("DXC").filter(|d| !d.is_empty());
    if let Some(named) = &named
        && Path::new(named).file_name() != Some(named.as_os_str())
    {
        return named.into();
    }
    #[cfg(windows)]
    if named.is_none() {
        let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
            .into_iter()
            .flatten()
            .flatten()
            .map(|version| version.path().join("x64").join("dxc.exe"))
            .filter(|exe| exe.is_file())
            .collect();
        found.sort_by_key(|p| {
            p.ancestors()
                .nth(2)
                .and_then(Path::file_name)
                .into_iter()
                .flat_map(|v| {
                    v.to_string_lossy()
                        .split('.')
                        .filter_map(|n| n.parse::<u32>().ok())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        });
        if let Some(newest) = found.pop() {
            return newest;
        }
    }
    let name = PathBuf::from(named.unwrap_or_else(|| "dxc".into()));
    let Some(path) = std::env::var_os("PATH") else { return name; };
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(&name);
        if executable(&candidate) {
            return std::path::absolute(&candidate).unwrap_or(candidate);
        }
        #[cfg(windows)]
        if name.extension().is_none() {
            let extensions = std::env::var("PATHEXT").ok().filter(|v| !v.is_empty())
                .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
            for extension in extensions.split(';').filter_map(|v| v.strip_prefix('.')) {
                let path = candidate.with_extension(extension);
                if executable(&path) {
                    return std::path::absolute(&path).unwrap_or(path);
                }
            }
        }
    }
    name
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false; };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    metadata.is_file()
}
