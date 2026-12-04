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
    has_access: bool,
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
        has_access: false,
        busy: false,
        installing: false,
        message: "Automatic updates are available in signed Windows releases.".into(),
    }
}

#[tauri::command]
pub(crate) fn save_update_access(app: AppHandle, token: Option<String>) -> Result<(), String> {
    #[cfg(windows)]
    return windows::save_access(&app, token);
    #[cfg(not(windows))]
    {
        let _ = (app, token);
        Err("Update access is available in signed Windows releases.".into())
    }
}

#[tauri::command]
pub(crate) async fn check_for_update(app: AppHandle) {
    #[cfg(windows)]
    windows::check(&app).await;
    #[cfg(not(windows))]
    let _ = app;
}
