use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::{Either, select};
use reqwest::header::ACCEPT;
use semver::Version;
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::oneshot;

use super::{DownloadProgress, UpdateStatus, build_tag_is_valid, take_install_receipt};
use crate::session::Launcher;

const RELEASES: &str = "https://api.github.com/repos/clipperrust/umem/releases";
const DOWNLOADS: &str = "https://github.com/clipperrust/umem/releases/download";
const INSTALLER: &str = "umemVI-Windows-x64-setup.exe";
const SETTINGS_ERROR: &str = "umemVI could not open your automatic update setting.";
const VERIFY_ERROR: &str = "The update could not be verified. Try again or open Downloads.";

#[derive(Clone, Copy)]
enum Phase {
    Ready,
    Checking,
    Deferred,
    Downloading(DownloadProgress),
    Cancelling,
    Cancelled,
    Verifying,
    Installing,
    Current,
    Error(&'static str),
}

impl Phase {
    fn message(self, automatic: bool) -> String {
        match self {
            Self::Ready if !automatic => "Automatic updates are off.",
            Self::Ready => "Automatic updates are on.",
            Self::Checking => "Checking for updates…",
            Self::Deferred => {
                "An update is available. The download starts after your current session."
            }
            Self::Downloading(progress) => return progress.message(),
            Self::Cancelling => "Cancelling the update download…",
            Self::Cancelled => {
                "Update download cancelled. You can play or check for updates again."
            }
            Self::Verifying => "Verifying the signed update…",
            Self::Installing => "Installing the update. umemVI will reopen when it finishes.",
            Self::Current => "umemVI is up to date.",
            Self::Error(message) => message,
        }
        .into()
    }
}

struct Updates {
    preference: PathBuf,
    installed_by_updater: bool,
    progress: Mutex<Progress>,
    request: tokio::sync::Mutex<()>,
}

struct Progress {
    automatic: bool,
    phase: Phase,
    cancel: Option<oneshot::Sender<()>>,
    target: Option<(Version, String)>,
    checked_at: Option<u64>,
}

impl Progress {
    fn new(automatic: bool, phase: Phase) -> Self {
        Self {
            automatic,
            phase,
            cancel: None,
            target: None,
            checked_at: None,
        }
    }

    fn start_download(&mut self) -> oneshot::Receiver<()> {
        let (cancel, cancelled) = oneshot::channel();
        self.phase = Phase::Downloading(DownloadProgress::default());
        self.cancel = Some(cancel);
        cancelled
    }

    fn cancel_download(&mut self) -> Result<(), &'static str> {
        if !matches!(self.phase, Phase::Downloading(_)) {
            return Err("There is no update download in progress.");
        }
        let cancel = self
            .cancel
            .take()
            .ok_or("The update is no longer downloading.")?;
        self.phase = Phase::Cancelling;
        let _ = cancel.send(());
        Ok(())
    }

    fn retry_download(&mut self) -> bool {
        let Phase::Downloading(progress) = &mut self.phase else {
            return false;
        };
        if progress.retrying {
            return false;
        }
        // Each attempt downloads a fresh installer and verifies it in full.
        *progress = DownloadProgress { retrying: true, ..DownloadProgress::default() };
        true
    }

    fn download_finished(&mut self) {
        if matches!(self.phase, Phase::Downloading(_)) {
            self.phase = Phase::Verifying;
        }
    }
}

pub(super) fn status(app: &AppHandle) -> Option<UpdateStatus> {
    let updates = app.try_state::<Updates>()?;
    let progress = updates.progress.lock().unwrap();
    let automatic = progress.automatic;
    let phase = progress.phase;
    let download = match phase {
        Phase::Downloading(progress) => Some(progress),
        _ => None,
    };
    let blocking_launch = matches!(
        phase,
        Phase::Downloading(_) | Phase::Cancelling | Phase::Verifying | Phase::Installing
    );
    Some(UpdateStatus {
        version: app.package_info().version.to_string(),
        enabled: true,
        automatic,
        busy: blocking_launch || matches!(phase, Phase::Checking),
        blocking_launch,
        download,
        cancellable: download.is_some(),
        failed: matches!(phase, Phase::Error(_)),
        message: phase.message(automatic),
        target_version: progress
            .target
            .as_ref()
            .map(|(version, _)| version.to_string()),
        checked_at: progress.checked_at,
        installed_by_updater: updates.installed_by_updater,
    })
}

pub(super) fn target_tag(app: &AppHandle) -> Option<String> {
    let updates = app.try_state::<Updates>()?;
    updates
        .progress
        .lock()
        .unwrap()
        .target
        .as_ref()
        .map(|(_, tag)| tag.clone())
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
    let installed_by_updater = std::env::current_exe().is_ok_and(|launcher| {
        take_install_receipt(
            &launcher.with_file_name("umemvi-update-receipt.txt"),
            &app.package_info().version.to_string(),
        )
    });
    app.manage(Updates {
        preference,
        installed_by_updater,
        progress: Mutex::new(Progress::new(automatic, phase)),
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
    let mut progress = updates.progress.lock().unwrap();
    progress.automatic = enabled;
    progress.phase = Phase::Ready;
    progress.target = None;
    Ok(())
}

pub(super) fn cancel_download(app: &AppHandle) -> Result<(), String> {
    let updates = app
        .try_state::<Updates>()
        .ok_or("There is no update download in progress.")?;
    updates
        .progress
        .lock()
        .unwrap()
        .cancel_download()
        .map_err(str::to_owned)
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
        progress.target = None;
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
        .filter(|release| !release.draft && build_tag_is_valid(&release.tag_name))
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
        .user_agent("umemVI")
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
    let candidate = update_candidate(releases, &app.package_info().version);
    {
        let mut progress = updates.progress.lock().unwrap();
        progress.checked_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|when| when.as_secs());
        progress.target.clone_from(&candidate);
    }
    let Some((version, tag)) = candidate else {
        return Ok(Phase::Current);
    };
    let launcher = app.state::<Arc<Launcher>>();
    let Some(_reservation) = launcher.reserve_update() else {
        return Ok(Phase::Deferred);
    };
    let cancelled = updates.progress.lock().unwrap().start_download();
    let download = async {
        loop {
            let attempt = download_update(app, updates, &client, &tag, &version).await;
            if !attempt.as_ref().err().is_some_and(PackageError::retryable)
                || !updates.progress.lock().unwrap().retry_download()
            {
                break attempt.map_err(|error| error.message());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };
    let package = match select(cancelled, std::pin::pin!(download)).await {
        Either::Left(_) => None,
        Either::Right((result, _)) => Some(result),
    };
    let (update, installer) = {
        let mut progress = updates.progress.lock().unwrap();
        progress.cancel = None;
        // A cancel can arrive during the final poll while the updater verifies
        // the signature. Honor it before handing the installer to Windows.
        let Some(package) = package.filter(|_| !matches!(progress.phase, Phase::Cancelling)) else {
            return Ok(Phase::Cancelled);
        };
        let package = package?;
        progress.phase = Phase::Installing;
        package
    };
    update.install(installer).map_err(|_| "Windows could not start the verified installer. Open Downloads to install it manually.")?;
    Ok(Phase::Installing)
}

enum PackageError {
    Signature(reqwest::Error),
    Installer(tauri_plugin_updater::Error),
    InvalidSignature,
    Verify,
}

impl PackageError {
    fn retryable(&self) -> bool {
        let error = match self {
            Self::Signature(error) | Self::Installer(tauri_plugin_updater::Error::Reqwest(error)) => error,
            _ => return false,
        };
        error.is_timeout() || error.is_connect() || error.is_body() || error.is_decode()
    }

    fn message(&self) -> &'static str {
        match self {
            Self::Signature(error) if error.is_timeout() => {
                "Downloading the update signature timed out. Open Downloads to install the update manually."
            }
            Self::Signature(_) => {
                "The update signature could not be downloaded. Try again or open Downloads."
            }
            Self::Installer(tauri_plugin_updater::Error::Reqwest(error)) if error.is_timeout() => {
                "Downloading the installer timed out. Open Downloads to install the update manually."
            }
            Self::Installer(tauri_plugin_updater::Error::Reqwest(_) | tauri_plugin_updater::Error::Network(_)) => {
                "GitHub could not send the installer. Try again or open Downloads."
            }
            Self::InvalidSignature => "The update signature is invalid.",
            _ => VERIFY_ERROR,
        }
    }
}

async fn download_update(
    app: &AppHandle,
    updates: &Updates,
    client: &reqwest::Client,
    tag: &str,
    version: &Version,
) -> Result<(Update, Vec<u8>), PackageError> {
    let release = format!("{DOWNLOADS}/{tag}");
    let signature = client
        .get(format!("{release}/launcher-update-{version}.sig"))
        .send()
        .await
        .map_err(PackageError::Signature)?
        .error_for_status()
        .map_err(PackageError::Signature)?;
    if signature.content_length().is_some_and(|len| len > 8192) {
        return Err(PackageError::InvalidSignature);
    }
    let signature = signature.text().await.map_err(PackageError::Signature)?;
    if signature.len() > 8192 {
        return Err(PackageError::InvalidSignature);
    }
    // The builder requires an endpoint even though the candidate is selected above.
    let updater = app
        .updater_builder()
        .endpoints(vec![RELEASES.parse().map_err(|_| PackageError::Verify)?])
        .map_err(|_| PackageError::Verify)?
        .configure_client(|client| {
            client
                .https_only(true)
                .connect_timeout(Duration::from_secs(12))
                .read_timeout(Duration::from_secs(30))
        })
        .build()
        .map_err(|_| PackageError::Verify)?;
    // The updater requires the installer signature to cover the selected version.
    let mut update = updater
        .restore_update(serde_json::json!({
            "version": version.to_string(),
            "url": format!("{release}/{INSTALLER}"),
            "signature": signature.trim(),
        }))
        .map_err(|_| PackageError::Verify)?
        .ok_or(PackageError::Verify)?;
    update.timeout = Some(Duration::from_secs(900));
    let installer = update
        .download(
            |bytes, total| {
                if let Phase::Downloading(progress) = &mut updates.progress.lock().unwrap().phase {
                    progress.add(bytes, total);
                }
            },
            || updates.progress.lock().unwrap().download_finished(),
        )
        .await
        .map_err(PackageError::Installer)?;
    Ok((update, installer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_download_signals_the_waiter_and_cannot_be_overwritten_by_completion() {
        let mut progress = Progress::new(true, Phase::Checking);
        let mut cancelled = progress.start_download();
        assert!(progress.cancel_download().is_ok());
        assert!(cancelled.try_recv().is_ok());
        progress.download_finished();
        assert!(matches!(progress.phase, Phase::Cancelling));
        assert!(progress.cancel_download().is_err());
        assert!(progress.automatic);
    }

    #[test]
    fn verifying_a_download_disables_cancellation() {
        let mut progress = Progress::new(true, Phase::Checking);
        let mut cancelled = progress.start_download();
        progress.download_finished();
        assert!(matches!(progress.phase, Phase::Verifying));
        assert!(!progress.retry_download());
        assert!(progress.cancel_download().is_err());
        assert!(matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn retry_restarts_progress_once_and_keeps_cancellation() {
        let mut progress = Progress::new(true, Phase::Checking);
        let mut cancelled = progress.start_download();
        if let Phase::Downloading(download) = &mut progress.phase {
            download.add(4_000_000, Some(59_000_000));
        }
        assert!(progress.retry_download());
        let Phase::Downloading(download) = progress.phase else {
            panic!("retry left the download phase");
        };
        assert_eq!(download.received, 0);
        assert_eq!(download.total, None);
        assert_eq!(download.message(), "Retrying the update download…");
        assert!(!progress.retry_download());
        assert!(progress.cancel_download().is_ok());
        assert!(cancelled.try_recv().is_ok());
        assert!(!progress.retry_download());
    }

    fn build(version: &str, id: u64) -> Release {
        Release {
            tag_name: format!("windows-build-{id}-1"),
            draft: false,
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
    fn finds_regular_releases_and_legacy_prereleases_during_the_transition() {
        let signed = |patch, prerelease| {
            serde_json::from_value::<Release>(serde_json::json!({
                "tag_name": format!("windows-build-{patch}-1"),
                "draft": false,
                "prerelease": prerelease,
                "assets": [
                    {"name": INSTALLER, "state": "uploaded"},
                    {"name": format!("launcher-update-0.3.{patch}.sig"), "state": "uploaded"}
                ]
            }))
            .unwrap()
        };
        let current = Version::new(0, 3, 44);
        assert_eq!(
            update_candidate(vec![signed(45, true), signed(46, false)], &current),
            Some((Version::new(0, 3, 46), "windows-build-46-1".into()))
        );
        assert_eq!(
            update_candidate(vec![signed(45, true)], &current),
            Some((Version::new(0, 3, 45), "windows-build-45-1".into()))
        );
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
