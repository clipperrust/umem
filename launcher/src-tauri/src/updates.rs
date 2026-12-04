use serde::Serialize;
use tauri::AppHandle;

#[cfg(windows)]
#[path = "windows_updates.rs"]
mod windows;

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
        message: "Automatic updates are available in signed Windows releases.".into(),
    }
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
