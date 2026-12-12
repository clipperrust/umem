use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

#[cfg(windows)]
#[path = "windows_updates.rs"]
mod windows;

const DOWNLOADS_PAGE: &str = "https://github.com/clipperrust/umem/releases";

#[cfg(windows)]
pub(crate) use windows::setup;

#[derive(Serialize)]
pub(crate) struct UpdateStatus {
    version: String,
    enabled: bool,
    automatic: bool,
    busy: bool,
    blocking_launch: bool,
    download: Option<DownloadProgress>,
    cancellable: bool,
    failed: bool,
    message: String,
    target_version: Option<String>,
    checked_at: Option<u64>,
    installed_by_updater: bool,
}

#[cfg(any(windows, test))]
fn take_install_receipt(path: &std::path::Path, version: &str) -> bool {
    use std::io::Read as _;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut contents = String::new();
    let matches = file.take(65).read_to_string(&mut contents).is_ok()
        && contents.len() <= 64
        && contents.trim() == version;
    // Consume stale receipts as well, so they cannot match a later launch.
    let _ = std::fs::remove_file(path);
    matches
}

fn build_tag_is_valid(tag: &str) -> bool {
    tag.starts_with("windows-build-")
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
}

#[derive(Clone, Copy, Default, Serialize)]
struct DownloadProgress {
    received: u64,
    total: Option<u64>,
    #[serde(skip)]
    retrying: bool,
}

#[cfg(any(windows, test))]
impl DownloadProgress {
    fn add(&mut self, bytes: usize, total: Option<u64>) {
        self.received = self.received.saturating_add(bytes as u64);
        self.total = total
            .or(self.total)
            .filter(|&total| total != 0 && total >= self.received);
    }

    fn message(self) -> String {
        if self.received == 0 {
            return if self.retrying {
                "Retrying the update download…"
            } else {
                "Connecting to the update server…"
            }
            .into();
        }
        let received = self.received as f64 / 1_000_000.0;
        if let Some(total) = self.total {
            format!(
                "Downloading update… {received:.1} of {:.1} MB",
                total as f64 / 1_000_000.0
            )
        } else {
            format!("Downloading update… {received:.1} MB downloaded")
        }
    }
}

#[tauri::command]
pub(crate) fn update_status(app: AppHandle) -> UpdateStatus {
    #[cfg(windows)]
    if let Some(status) = windows::status(&app) {
        return status;
    }
    UpdateStatus {
        version: app.package_info().version.to_string(),
        enabled: false,
        automatic: false,
        busy: false,
        blocking_launch: false,
        download: None,
        cancellable: false,
        failed: false,
        target_version: None,
        checked_at: None,
        installed_by_updater: false,
        message: if cfg!(windows) {
            "This build was packaged without automatic updates. Install a build with an updater signature once to enable them."
        } else {
            "Automatic updates are available in the Windows launcher."
        }.into(),
    }
}

#[tauri::command]
pub(crate) fn open_downloads(app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url(DOWNLOADS_PAGE, None::<&str>)
        .map_err(|error| format!("Could not open the downloads page. {error}"))
}

#[tauri::command]
pub(crate) fn open_update_release_notes(app: AppHandle) -> Result<(), String> {
    #[cfg(windows)]
    let target = windows::target_tag(&app);
    #[cfg(not(windows))]
    let target: Option<String> = None;
    let tag = target
        .as_deref()
        .or(option_env!("VICTORY_LAUNCHER_RELEASE_TAG"));
    let url = tag.filter(|tag| build_tag_is_valid(tag)).map_or_else(
        || format!("{DOWNLOADS_PAGE}/latest"),
        |tag| format!("{DOWNLOADS_PAGE}/tag/{tag}"),
    );
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| format!("Could not open the release notes. {error}"))
}

#[tauri::command]
pub(crate) fn set_automatic_updates(app: AppHandle, enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    return windows::set_automatic(&app, enabled);
    #[cfg(not(windows))]
    {
        let _ = (app, enabled);
        Err("Automatic updates are available in signed Windows releases.".into())
    }
}

#[tauri::command]
pub(crate) async fn check_for_update(app: AppHandle) {
    #[cfg(windows)]
    windows::check(&app, false).await;
    #[cfg(not(windows))]
    let _ = app;
}

#[tauri::command]
pub(crate) fn cancel_update_download(app: AppHandle) -> Result<(), String> {
    #[cfg(windows)]
    return windows::cancel_download(&app);
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("There is no update download in progress.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_installer_receipt_confirms_an_update_once() {
        let directory = tempfile::tempdir().unwrap();
        let receipt = directory.path().join("umemvi-update-receipt.txt");
        assert!(!take_install_receipt(&receipt, "0.3.48"));
        std::fs::write(&receipt, "0.3.47").unwrap();
        assert!(!take_install_receipt(&receipt, "0.3.48"));
        assert!(!receipt.exists());
        std::fs::write(&receipt, "0.3.48").unwrap();
        assert!(take_install_receipt(&receipt, "0.3.48"));
        assert!(!take_install_receipt(&receipt, "0.3.48"));
    }

    #[test]
    fn update_progress_counts_chunks_and_handles_unknown_or_invalid_totals() {
        let mut progress = DownloadProgress::default();
        assert_eq!(progress.message(), "Connecting to the update server…");
        progress.add(1_500_000, None);
        assert_eq!(progress.message(), "Downloading update… 1.5 MB downloaded");
        progress.add(500_000, Some(4_000_000));
        progress.add(1_000_000, None);
        assert_eq!(progress.message(), "Downloading update… 3.0 of 4.0 MB");
        progress.add(2_000_000, Some(4_000_000));
        assert_eq!(progress.total, None);
        assert_eq!(progress.received, 5_000_000);
    }
}
