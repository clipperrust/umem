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
    installing: bool,
    message: String,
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
        installing: false,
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
