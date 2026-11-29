#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod process;
mod session;

use std::path::PathBuf;
use std::sync::Arc;

use session::{Action, GAME_EXE, Launcher, Snapshot};
use tauri::{AppHandle, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type LauncherState<'a> = State<'a, Arc<Launcher>>;

fn message(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[tauri::command]
fn status(launcher: LauncherState<'_>) -> Snapshot {
    launcher.snapshot()
}

#[tauri::command]
async fn choose_game(window: WebviewWindow, launcher: LauncherState<'_>) -> Result<(), String> {
    let previous = launcher.game_folder();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let app = window.app_handle();
        let mut picker = app
            .dialog()
            .file()
            .set_title(format!("Choose the folder containing {GAME_EXE}"))
            .set_parent(&window);
        if let Some(folder) = previous.filter(|folder| folder.is_dir()) {
            picker = picker.set_directory(folder);
        }
        picker.blocking_pick_folder()
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(folder) = selected {
        launcher
            .save_game(folder.into_path().map_err(|error| error.to_string())?)
            .map_err(message)?;
    }
    Ok(())
}

#[tauri::command]
fn start_action(
    launcher: LauncherState<'_>,
    action: Action,
    safe_mode: bool,
) -> Result<(), String> {
    launcher.inner().start(action, safe_mode).map_err(message)
}

#[tauri::command]
fn stop_action(launcher: LauncherState<'_>) {
    launcher.stop();
}

#[tauri::command]
fn recent_log(launcher: LauncherState<'_>) -> Result<String, String> {
    launcher.recent_log().map_err(message)
}

#[tauri::command]
fn open_logs(app: AppHandle, launcher: LauncherState<'_>, latest: bool) -> Result<(), String> {
    let folder = launcher.log_folder(latest);
    victory_core::ensure_outside_repo(&folder).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("Could not open your logs folder. {error}"))?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|error| format!("Could not open your logs folder. {error}"))
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let base = match std::env::var_os("LOCALAPPDATA") {
                Some(path) => PathBuf::from(path).join("VIctory"),
                None => app.path().app_local_data_dir()?,
            };
            app.manage(Arc::new(Launcher::new(base)));
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.state::<Arc<Launcher>>().is_running()
            {
                api.prevent_close();
                let _ = window.minimize();
            }
        })
        .invoke_handler(tauri::generate_handler![
            status,
            choose_game,
            start_action,
            stop_action,
            recent_log,
            open_logs
        ])
        .run(tauri::generate_context!())
        .expect("could not open VIctory Launcher");
}
