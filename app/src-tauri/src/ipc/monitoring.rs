use std::sync::Arc;

use tauri::State;
use vox_core::{
    core::{
        error::VoxIpcError,
        state::{AppState, AppWindow},
    },
    monitoring::{MemoryProfileLogEvent, ProfilerSnapshot, RuntimeSnapshot},
};

#[tauri::command]
pub fn get_runtime_snapshot(state: State<'_, Arc<AppState>>) -> Option<RuntimeSnapshot> {
    vox_core::commands::monitoring::get_runtime_snapshot(state.inner())
}

#[tauri::command]
pub async fn record_memory_profile_event(event: MemoryProfileLogEvent) -> Result<(), VoxIpcError> {
    vox_core::commands::monitoring::record_memory_profile_event(event).await
}

#[tauri::command]
pub async fn get_profiler_snapshot<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<ProfilerSnapshot, VoxIpcError> {
    use tauri::Manager;

    let has_main = app.get_webview_window(AppWindow::Main.as_str()).is_some();
    let has_halo = app.get_webview_window(AppWindow::Halo.as_str()).is_some();
    let has_wizard = app.get_webview_window(AppWindow::Wizard.as_str()).is_some();

    vox_core::commands::monitoring::get_profiler_snapshot(has_main, has_halo, has_wizard).await
}
