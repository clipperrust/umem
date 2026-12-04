use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::ACCEPT;
use semver::Version;
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

use super::UpdateStatus;
use crate::session::Launcher;

const RELEASES: &str = "https://api.github.com/repos/clipperrust/umem/releases";
const DOWNLOADS: &str = "https://github.com/clipperrust/umem/releases/download";
const INSTALLER: &str = "VIctory-Windows-x64-setup.exe";
const SETTINGS_ERROR: &str = "VIctory could not open your automatic update setting.";

#[derive(Clone, Copy)]
enum Phase {
    Ready,
    Checking,
    Deferred,
    Downloading,
    Installing,
    Current,
    Error(&'static str),
}

struct Updates {
    preference: PathBuf,
    progress: Mutex<Progress>,
    request: tokio::sync::Mutex<()>,
}

struct Progress {
    automatic: bool,
    phase: Phase,
}

pub(super) fn status(app: &AppHandle) -> Option<UpdateStatus> {
    let updates = app.try_state::<Updates>()?;
    let Progress { automatic, phase } = *updates.progress.lock().unwrap();
    let message = match phase {
        Phase::Ready if !automatic => "Automatic updates are off.",
        Phase::Ready => "Automatic updates are on.",
        Phase::Checking => "Checking for updates…",
        Phase::Deferred => "An update is ready. It will install after your current session.",
        Phase::Downloading => "Downloading a launcher and engine update…",
        Phase::Installing => "Installing the update. VIctory will reopen when it finishes.",
        Phase::Current => "VIctory is up to date.",
        Phase::Error(message) => message,
    };
    Some(UpdateStatus {
        version: app.package_info().version.to_string(),
        enabled: true,
        automatic,
        busy: matches!(
            phase,
            Phase::Checking | Phase::Downloading | Phase::Installing
        ),
        installing: matches!(phase, Phase::Downloading | Phase::Installing),
        message: message.into(),
    })
}

pub(crate) fn setup(app: &AppHandle, preference: PathBuf) -> tauri::Result<()> {
    if !app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config["pubkey"].as_str())
        .is_some_and(|key| !key.is_empty())
    {
        return Ok(());
    }
    app.plugin(tauri_plugin_updater::Builder::new().build())?;
    let (automatic, phase) = match preference.try_exists() {
        Ok(disabled) => (!disabled, Phase::Ready),
        Err(_) => (false, Phase::Error(SETTINGS_ERROR)),
    };
    app.manage(Updates {
        preference,
        progress: Mutex::new(Progress { automatic, phase }),
        request: tokio::sync::Mutex::new(()),
    });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        let mut next_check = tokio::time::Instant::now();
        loop {
            let deferred = matches!(
                app.state::<Updates>().progress.lock().unwrap().phase,
                Phase::Deferred
            );
            let due = tokio::time::Instant::now() >= next_check;
            if (deferred || due) && !app.state::<Arc<Launcher>>().is_running() {
                check(&app, true).await;
                next_check = tokio::time::Instant::now() + Duration::from_secs(3600);
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
    Ok(())
}

pub(super) fn set_automatic(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let updates = app
        .try_state::<Updates>()
        .ok_or("Use a signed Windows installer to receive updates.")?;
    let _request = updates
        .request
        .try_lock()
        .map_err(|_| "Wait for the current update check to finish.")?;
    let path = &updates.preference;
    if enabled {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(SETTINGS_ERROR.into()),
        }
    } else {
        fs::create_dir_all(path.parent().expect("preference has an app data directory"))
            .and_then(|()| fs::File::create(path))
            .map_err(|_| SETTINGS_ERROR)?;
    }
    *updates.progress.lock().unwrap() = Progress {
        automatic: enabled,
        phase: Phase::Ready,
    };
    Ok(())
}

pub(super) async fn check(app: &AppHandle, automatic: bool) {
    let Some(updates) = app.try_state::<Updates>() else {
        return;
    };
    let Ok(_request) = updates.request.try_lock() else {
        return;
    };
    {
        let mut progress = updates.progress.lock().unwrap();
        if automatic && !progress.automatic && !matches!(progress.phase, Phase::Deferred) {
            return;
        }
        progress.phase = Phase::Checking;
    }
    let phase = match check_and_install(app, &updates).await {
        Ok(phase) => phase,
        Err(message) => Phase::Error(message),
    };
    updates.progress.lock().unwrap().phase = phase;
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
}

fn update_candidate(releases: Vec<Release>, current: &Version) -> Option<(Version, String)> {
    releases
        .into_iter()
        .filter(|release| {
            !release.draft
                && release.prerelease
                && release.tag_name.starts_with("windows-build-")
                && release
                    .tag_name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
        })
        .filter_map(|release| {
            if !release
                .assets
                .iter()
                .any(|asset| asset.name == INSTALLER && asset.state == "uploaded")
            {
                return None;
            }
            let version = release
                .assets
                .iter()
                .filter(|asset| asset.state == "uploaded")
                .filter_map(|asset| {
                    let name = asset
                        .name
                        .strip_prefix("launcher-update-")?
                        .strip_suffix(".sig")?;
                    Version::parse(name).ok()
                })
                .filter(|version| version > current)
                .max()?;
            Some((version, release.tag_name))
        })
        .max()
}

async fn check_and_install(app: &AppHandle, updates: &Updates) -> Result<Phase, &'static str> {
    let network_error = "Could not reach GitHub for updates. Try again later.";
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("VIctory Launcher")
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| network_error)?;
    let response = client
        .get(format!("{RELEASES}?per_page=100"))
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|_| network_error)?;
    match response.status().as_u16() {
        404 => return Err("The public update repository is unavailable."),
        403 | 429 => {
            return Err("GitHub limited the update check. Try again later.");
        }
        _ => {}
    }
    let releases = response
        .error_for_status()
        .map_err(|_| network_error)?
        .json()
        .await
        .map_err(|_| network_error)?;
    let Some((version, tag)) = update_candidate(releases, &app.package_info().version) else {
        return Ok(Phase::Current);
    };
    let launcher = app.state::<Arc<Launcher>>();
    let Some(_reservation) = launcher.reserve_update() else {
        return Ok(Phase::Deferred);
    };
    updates.progress.lock().unwrap().phase = Phase::Downloading;
    let release = format!("{DOWNLOADS}/{tag}");
    let signature = client
        .get(format!("{release}/launcher-update-{version}.sig"))
        .send()
        .await
        .map_err(|_| network_error)?
        .error_for_status()
        .map_err(|_| network_error)?;
    if signature.content_length().is_some_and(|len| len > 8192) {
        return Err("The update signature is invalid.");
    }
    let signature = signature.text().await.map_err(|_| network_error)?;
    if signature.len() > 8192 {
        return Err("The update signature is invalid.");
    }
    let updater_error = "The update could not be verified or installed. Try again later.";
    // The builder requires an endpoint even though the candidate is selected above.
    let updater = app
        .updater_builder()
        .endpoints(vec![RELEASES.parse().map_err(|_| updater_error)?])
        .map_err(|_| updater_error)?
        .configure_client(|client| client.https_only(true))
        .build()
        .map_err(|_| updater_error)?;
    // The updater requires the installer signature to cover the selected version.
    let mut update = updater
        .restore_update(serde_json::json!({
            "version": version.to_string(),
            "url": format!("{release}/{INSTALLER}"),
            "signature": signature.trim(),
        }))
        .map_err(|_| updater_error)?
        .ok_or(updater_error)?;
    update.timeout = Some(Duration::from_secs(900));
    let installer = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|_| updater_error)?;
    updates.progress.lock().unwrap().phase = Phase::Installing;
    update.install(installer).map_err(|_| updater_error)?;
    Ok(Phase::Installing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(version: &str, id: u64) -> Release {
        Release {
            tag_name: format!("windows-build-{id}-1"),
            draft: false,
            prerelease: true,
            assets: vec![
                Asset {
                    name: INSTALLER.into(),
                    state: "uploaded".into(),
                },
                Asset {
                    name: format!("launcher-update-{version}.sig"),
                    state: "uploaded".into(),
                },
            ],
        }
    }

    #[test]
    fn picks_the_newest_signed_release_by_version() {
        let current = Version::new(0, 3, 8);
        let mut draft = build("0.3.100", 100);
        draft.draft = true;
        let mut unsigned = build("0.3.99", 99);
        unsigned.assets.pop();
        let releases = vec![build("0.3.9", 30), draft, unsigned, build("0.3.10", 10)];
        assert_eq!(
            update_candidate(releases, &current),
            Some((Version::new(0, 3, 10), "windows-build-10-1".into()))
        );
    }

    #[test]
    fn ignores_downgrades_and_incomplete_releases() {
        let current = Version::new(0, 3, 10);
        let mut pending = build("0.3.11", 11);
        pending.assets[0].state = "starter".into();
        let releases = vec![build("0.3.9", 9), build("0.3.10", 10), pending];
        assert!(update_candidate(releases, &current).is_none());
    }

    #[test]
    fn only_uses_tags_that_fit_the_public_download_url() {
        let current = Version::new(0, 3, 10);
        let mut invalid = build("0.3.12", 12);
        invalid.tag_name = "windows-build-12/other".into();
        let mut manual = build("0.3.11", 11);
        manual.tag_name = "windows-build-manual-0.3.11".into();
        assert_eq!(
            update_candidate(vec![invalid, manual], &current),
            Some((Version::new(0, 3, 11), "windows-build-manual-0.3.11".into()))
        );
    }
}
