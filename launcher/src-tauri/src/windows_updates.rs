use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue};
use semver::Version;
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;
use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredFree, CredReadW, CredWriteW,
};

use super::UpdateStatus;
use crate::session::Launcher;

const CREDENTIAL_NAME: &str = "VIctory Launcher / clipperrust/umem update access";
const RELEASES: &str = "https://api.github.com/repos/clipperrust/umem/releases";
const INSTALLER: &str = "VIctory-Windows-x64-setup.exe";
const NO_ACCESS: &str = "Add update access to receive automatic updates.";
const CREDENTIAL_ERROR: &str = "Windows could not access your saved update token.";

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
    progress: Mutex<Progress>,
    request: tokio::sync::Mutex<()>,
}

struct Progress {
    has_access: bool,
    phase: Phase,
}

pub(super) fn status(app: &AppHandle) -> Option<UpdateStatus> {
    let updates = app.try_state::<Updates>()?;
    let Progress { has_access, phase } = *updates.progress.lock().unwrap();
    let message = match phase {
        Phase::Ready if !has_access => NO_ACCESS,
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
        has_access,
        busy: matches!(
            phase,
            Phase::Checking | Phase::Downloading | Phase::Installing
        ),
        installing: matches!(phase, Phase::Downloading | Phase::Installing),
        message: message.into(),
    })
}

pub(crate) fn setup(app: &AppHandle) -> tauri::Result<()> {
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
    let (has_access, phase) = match read_token() {
        Ok(token) => (token.is_some(), Phase::Ready),
        Err(message) => (false, Phase::Error(message)),
    };
    app.manage(Updates {
        progress: Mutex::new(Progress { has_access, phase }),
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
                check(&app).await;
                next_check = tokio::time::Instant::now() + Duration::from_secs(3600);
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
    Ok(())
}

pub(super) fn save_access(app: &AppHandle, token: Option<String>) -> Result<(), String> {
    let updates = app
        .try_state::<Updates>()
        .ok_or("Use a signed Windows installer to receive updates.")?;
    let _request = updates
        .request
        .try_lock()
        .map_err(|_| "Wait for the current update check to finish.")?;
    let mut target = credential_target();
    if let Some(token) = token.as_deref() {
        let token = token.trim();
        if token.is_empty()
            || token.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err("Enter a valid GitHub update token.".into());
        }
        let mut bytes = token.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlob: bytes.as_mut_ptr(),
            CredentialBlobSize: bytes.len() as u32,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // The target and credential bytes remain valid for the duration of the call.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(CREDENTIAL_ERROR.into());
        }
    } else {
        // The target is NUL-terminated. Deleting an absent credential is harmless.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0
            && !credential_missing()
        {
            return Err(CREDENTIAL_ERROR.into());
        }
    }
    *updates.progress.lock().unwrap() = Progress {
        has_access: token.is_some(),
        phase: Phase::Ready,
    };
    Ok(())
}

fn credential_target() -> Vec<u16> {
    CREDENTIAL_NAME.encode_utf16().chain([0]).collect()
}

fn credential_missing() -> bool {
    std::io::Error::last_os_error().raw_os_error() == Some(ERROR_NOT_FOUND as i32)
}

fn read_token() -> Result<Option<String>, &'static str> {
    let target = credential_target();
    let mut credential = std::ptr::null_mut();
    // On success CredReadW allocates the credential and its blob, which we free after copying.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
        return if credential_missing() {
            Ok(None)
        } else {
            Err(CREDENTIAL_ERROR)
        };
    }
    let token = unsafe {
        let entry = &*credential;
        let token = if entry.CredentialBlobSize == 0 || entry.CredentialBlob.is_null() {
            Ok(None)
        } else {
            let bytes =
                std::slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize);
            std::str::from_utf8(bytes).map(|token| Some(token.to_owned()))
        };
        CredFree(credential.cast());
        token
    };
    token.map_err(|_| CREDENTIAL_ERROR)
}

pub(super) async fn check(app: &AppHandle) {
    let Some(updates) = app.try_state::<Updates>() else {
        return;
    };
    let Ok(_request) = updates.request.try_lock() else {
        return;
    };
    {
        let mut progress = updates.progress.lock().unwrap();
        if !progress.has_access {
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
    id: u64,
    name: String,
    state: String,
}

fn update_candidate(releases: Vec<Release>, current: &Version) -> Option<(Version, u64, u64)> {
    releases
        .into_iter()
        .filter(|release| {
            !release.draft && release.prerelease && release.tag_name.starts_with("windows-build-")
        })
        .filter_map(|release| {
            let installer = release
                .assets
                .iter()
                .find(|asset| asset.name == INSTALLER && asset.state == "uploaded")?;
            release
                .assets
                .iter()
                .filter(|asset| asset.state == "uploaded")
                .filter_map(|asset| {
                    let version = Version::parse(
                        asset
                            .name
                            .strip_prefix("launcher-update-")?
                            .strip_suffix(".sig")?,
                    )
                    .ok()?;
                    (&version > current).then_some((version, installer.id, asset.id))
                })
                .max()
        })
        .max()
}

async fn check_and_install(app: &AppHandle, updates: &Updates) -> Result<Phase, &'static str> {
    let Some(token) = read_token()? else {
        updates.progress.lock().unwrap().has_access = false;
        return Ok(Phase::Ready);
    };
    let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "Replace the saved update token.")?;
    authorization.set_sensitive(true);

    // Reqwest removes Authorization on cross-origin redirects to GitHub's asset storage.
    let network_error = "Could not reach GitHub for updates. Try again later.";
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("VIctory Launcher")
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| network_error)?;
    let response = client
        .get(format!("{RELEASES}?per_page=100"))
        .header(AUTHORIZATION, authorization.clone())
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|_| network_error)?;
    match response.status().as_u16() {
        401 | 404 => {
            return Err(
                "GitHub could not authorize this update token. Replace it with one that can read the release repository.",
            );
        }
        403 | 429 => {
            return Err("GitHub denied the update check. Verify update access or try again later.");
        }
        _ => {}
    }
    let releases = response
        .error_for_status()
        .map_err(|_| network_error)?
        .json()
        .await
        .map_err(|_| network_error)?;
    let Some((version, installer, signature)) =
        update_candidate(releases, &app.package_info().version)
    else {
        return Ok(Phase::Current);
    };
    let launcher = app.state::<Arc<Launcher>>();
    let Some(_reservation) = launcher.reserve_update() else {
        return Ok(Phase::Deferred);
    };
    updates.progress.lock().unwrap().phase = Phase::Downloading;
    let signature = client
        .get(format!("{RELEASES}/assets/{signature}"))
        .header(AUTHORIZATION, authorization.clone())
        .header(ACCEPT, "application/octet-stream")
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
        .header(AUTHORIZATION, authorization)
        .map_err(|_| updater_error)?
        .configure_client(|client| client.https_only(true))
        .build()
        .map_err(|_| updater_error)?;
    // Both URLs are constructed from GitHub asset IDs. restore_update also requires the
    // installer signature to cover the version selected from the signature's filename.
    let mut update = updater
        .restore_update(serde_json::json!({
            "version": version.to_string(),
            "url": format!("{RELEASES}/assets/{installer}"),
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
                    id,
                    name: INSTALLER.into(),
                    state: "uploaded".into(),
                },
                Asset {
                    id: id + 1,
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
            Some((Version::new(0, 3, 10), 10, 11))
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
}
