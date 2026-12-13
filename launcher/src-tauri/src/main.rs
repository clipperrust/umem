#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod nvidia;
mod options;
mod play_profiles;
mod process;
mod sequence;
mod session;
mod test_runs;
mod updates;

use std::path::PathBuf;
use std::sync::Arc;

use options::Options;
use play_profiles::{PlayProfile, ProfileSummary};
use session::{Action, Launcher, Snapshot};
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
        let title = if cfg!(windows) {
            "Choose your game folder"
        } else {
            "Choose a folder for the launcher preview"
        };
        let mut picker = app.dialog().file().set_title(title).set_parent(&window);
        if let Some(folder) = previous.filter(|folder| folder.is_dir()) {
            picker = picker.set_directory(folder);
        }
        picker.blocking_pick_folder()
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(folder) = selected {
        launcher
            .save_game(
                folder.into_path().map_err(|error| error.to_string())?,
                cfg!(windows),
            )
            .map_err(message)?;
    }
    Ok(())
}

#[tauri::command]
async fn start_action(
    launcher: LauncherState<'_>,
    action: Action,
    safe_mode: bool,
) -> Result<(), String> {
    let launcher = Arc::clone(launcher.inner());
    tauri::async_runtime::spawn_blocking(move || launcher.start(action, safe_mode, None))
        .await
        .map_err(|error| error.to_string())?
        .map_err(message)
}

#[tauri::command]
fn tester_suite() -> Result<Vec<test_runs::TestGroup>, String> {
    test_runs::catalog().map_err(message)
}

#[tauri::command]
fn start_tester_run(launcher: LauncherState<'_>, id: String) -> Result<(), String> {
    let test = test_runs::find(&id).map_err(message)?;
    launcher.inner().start_test(test).map_err(message)
}

/// Runs the stability steps one after another, each for `minutes`.
#[tauri::command]
fn start_stability_tests(launcher: LauncherState<'_>, minutes: u32) -> Result<(), String> {
    sequence::start(launcher.inner(), minutes).map_err(message)
}

#[tauri::command]
fn load_options(launcher: LauncherState<'_>) -> Options {
    launcher.options()
}

#[tauri::command]
fn default_options() -> Options {
    Options::default()
}

#[tauri::command]
fn save_options(launcher: LauncherState<'_>, options: Options) -> Result<(), String> {
    launcher.save_options(options).map_err(message)
}

#[tauri::command]
fn save_quick_options(
    launcher: LauncherState<'_>,
    low_memory: bool,
    keyboard_mouse: bool,
    borderless_mode: String,
) -> Result<(), String> {
    launcher.save_quick_options(low_memory, keyboard_mouse, borderless_mode).map_err(message)
}

#[tauri::command]
async fn play_profile_info(launcher: LauncherState<'_>) -> Result<ProfileSummary, String> {
    let options = launcher.options();
    tauri::async_runtime::spawn_blocking(move || play_profiles::summary(&options))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn save_play_profile(launcher: LauncherState<'_>, profile: PlayProfile) -> Result<(), String> {
    launcher.save_play_profile(profile).map_err(message)
}

#[tauri::command]
async fn save_problem_report(
    window: WebviewWindow,
    launcher: LauncherState<'_>,
) -> Result<Option<PathBuf>, String> {
    let folder = launcher.report_folder().map_err(message)?;
    let file_name = test_runs::report_name(&folder).unwrap_or_else(|| "umemVI-report.txt".into());
    tauri::async_runtime::spawn_blocking(move || {
        let Some(destination) = window
            .app_handle()
            .dialog()
            .file()
            .set_parent(&window)
            .set_title("Save an umemVI report to share")
            .add_filter("Text report", &["txt"])
            .set_file_name(file_name)
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = destination.into_path().map_err(|error| error.to_string())?;
        session::save_report(&folder, &path).map_err(message)?;
        Ok(Some(path))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn compare_play_reports(
    window: WebviewWindow,
) -> Result<Option<victory_core::run_logs::PlayComparison>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let pick = |title| {
            window
                .app_handle()
                .dialog()
                .file()
                .set_title(title)
                .set_parent(&window)
                .add_filter("umemVI text report", &["txt"])
                .blocking_pick_file()
                .map(|file| file.into_path().map_err(|error| error.to_string()))
                .transpose()
        };
        let Some(baseline) = pick("Choose the baseline report")? else {
            return Ok(None);
        };
        let Some(candidate) = pick("Choose the report to compare")? else {
            return Ok(None);
        };
        victory_core::run_logs::compare_play_reports(&baseline, &candidate)
            .map(Some)
            .map_err(message)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Help → Fix NVIDIA crashes ([`nvidia`]).
#[tauri::command]
async fn fix_nvidia_crashes() -> Result<String, String> {
    let engine = session::engine_executable().ok_or("The engine (victory.exe) was not found beside the launcher.")?;
    tauri::async_runtime::spawn_blocking(move || nvidia::fix(&engine))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn choose_upscaler_folder(
    window: WebviewWindow,
    dlss: bool,
) -> Result<Option<PathBuf>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let title = if dlss {
            "Choose the NVIDIA Streamline folder"
        } else {
            "Choose the AMD FidelityFX folder"
        };
        window
            .app_handle()
            .dialog()
            .file()
            .set_title(title)
            .set_parent(&window)
            .blocking_pick_folder()
            .map(|file| file.into_path().map_err(|error| error.to_string()))
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn transfer_pipeline_list(
    window: WebviewWindow,
    launcher: LauncherState<'_>,
    import: bool,
) -> Result<(), String> {
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let picker = window
            .app_handle()
            .dialog()
            .file()
            .set_parent(&window)
            .add_filter("Pipeline lists", &["txt"]);
        if import {
            picker
                .set_title("Import a pipeline list")
                .blocking_pick_file()
        } else {
            picker
                .set_title("Export a pipeline list")
                .set_file_name("umemVI-pipelines.txt")
                .blocking_save_file()
        }
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(file) = selected {
        let file = file.into_path().map_err(|error| error.to_string())?;
        let action = if import {
            Action::PipelineImport
        } else {
            Action::PipelineExport
        };
        launcher
            .inner()
            .start(action, false, Some(file))
            .map_err(message)?;
    }
    Ok(())
}

#[tauri::command]
async fn compare_gpu_waits(window: WebviewWindow, launcher: LauncherState<'_>) -> Result<(), String> {
    let selected = tauri::async_runtime::spawn_blocking(move || {
        window
            .app_handle()
            .dialog()
            .file()
            .set_parent(&window)
            .set_title("Choose the saved frame capture folder")
            .blocking_pick_folder()
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(folder) = selected {
        let folder = folder.into_path().map_err(|error| error.to_string())?;
        launcher
            .inner()
            .start(Action::BarrierReplay, false, Some(folder))
            .map_err(message)?;
    }
    Ok(())
}

#[tauri::command]
async fn clear_engine_cache(launcher: LauncherState<'_>) -> Result<usize, String> {
    #[cfg(windows)]
    {
        let launcher = Arc::clone(launcher.inner());
        tauri::async_runtime::spawn_blocking(move || launcher.clear_engine_cache())
            .await
            .map_err(|error| error.to_string())?
            .map_err(message)
    }
    #[cfg(not(windows))]
    {
        let _ = launcher;
        Err("Cache clearing is available in the Windows launcher.".into())
    }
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
            #[cfg(windows)]
            let update_preference = base.join("automatic-updates-disabled");
            app.manage(Arc::new(Launcher::new(base)));
            #[cfg(windows)]
            updates::setup(app.handle(), update_preference)?;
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
            start_stability_tests,
            choose_game,
            load_options,
            default_options,
            save_options,
            save_quick_options,
            save_play_profile,
            play_profile_info,
            save_problem_report,
            compare_play_reports,
            choose_upscaler_folder,
            fix_nvidia_crashes,
            transfer_pipeline_list,
            compare_gpu_waits,
            start_action,
            tester_suite,
            start_tester_run,
            stop_action,
            clear_engine_cache,
            recent_log,
            open_logs,
            updates::update_status,
            updates::open_downloads,
            updates::open_update_release_notes,
            updates::cancel_update_download,
            updates::set_automatic_updates,
            updates::check_for_update
        ])
        .run(tauri::generate_context!())
        .expect("could not open umemVI");
}
