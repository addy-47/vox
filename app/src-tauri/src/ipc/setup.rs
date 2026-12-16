use std::sync::{atomic::Ordering, Arc};

use tauri::{AppHandle, Manager, State};
pub use vox_core::commands::setup::{ManageModelsPayload, ManageModelsResult, UnifiedUpdateReport};
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    setup::{manifest::VoxManifest, runtime_check::RuntimeReport},
};

#[tauri::command]
pub async fn complete_setup_wizard(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    {
        let mut settings = state
            .settings
            .write()
            .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
        settings.system.setup_completed = true;
    }
    state
        .scrubbed_settings_snapshot()
        .save(&state.paths)
        .map_err(|e| VoxIpcError::Internal(format!("Failed to save settings: {}", e)))?;

    let app_clone = app.clone();
    state.runtime_handle.clone().spawn(async move {
        // `main` is constructed lazily (it is no longer declared in
        // tauri.conf.json), so completing setup is what brings it into
        // existence. `ensure_main_window` builds it at `/` when absent and
        // unminimise/show/focus when already present.
        match crate::window_main::ensure_main_window(&app_clone) {
            Ok(main_win) => {
                if let Err(e) = main_win.eval("window.location.replace('/')") {
                    log::warn!("[Setup] Failed to eval replace on main window: {}", e);
                }
                if let Err(e) = main_win.set_focus() {
                    log::warn!("[Setup] Failed to focus main window: {}", e);
                }
            }
            Err(e) => log::error!("[Setup] Failed to create main window: {}", e),
        }

        // Destroy the wizard webview once the main window is live. Previously
        // this command only ever touched `main`, so a 900x650 "Setup Complete"
        // window stayed on screen (reading on a first run as "the app failed to
        // launch") and its WebKit allocation — reported as `wizard_webview_ram_mb`
        // by get_profiler_snapshot — was never returned. A short delay lets the
        // wizard webview flush before teardown; `destroy()` (not `close()`)
        // releases the webview process rather than only hiding the surface.
        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
        if let Some(wizard_win) = app_clone.get_webview_window("wizard") {
            if let Err(e) = wizard_win.destroy() {
                log::warn!("[Setup] Failed to destroy wizard window: {}", e);
            } else {
                log::info!("[Setup] Wizard webview destroyed; its RAM is returned to the OS.");
            }
        }
    });

    Ok(())
}

/// Unified model manager command handling downloads, cancellations, presence checks, and deletion.
#[tauri::command]
pub async fn reveal_wizard<R: tauri::Runtime>(app: AppHandle<R>) -> Result<(), VoxIpcError> {
    if let Some(wizard_win) = app.get_webview_window("wizard") {
        if let Err(e) = wizard_win.show() {
            log::warn!("[Setup] Failed to show wizard window: {}", e);
        }
        if let Some(state) = app.try_state::<Arc<AppState>>() {
            state.wizard_visible.store(true, Ordering::Relaxed);
        }
        if let Err(e) = wizard_win.set_focus() {
            log::warn!("[Setup] Failed to focus wizard window: {}", e);
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn check_updates(
    scope: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<UnifiedUpdateReport, VoxIpcError> {
    vox_core::commands::setup::check_updates(scope, state.inner()).await
}

#[tauri::command]
pub async fn fetch_manifest(state: State<'_, Arc<AppState>>) -> Result<VoxManifest, VoxIpcError> {
    vox_core::commands::setup::fetch_manifest(state.inner()).await
}

#[tauri::command]
pub async fn get_runtime_report(
    state: State<'_, Arc<AppState>>,
) -> Result<RuntimeReport, VoxIpcError> {
    vox_core::commands::setup::get_runtime_report(state.inner()).await
}

#[tauri::command]
pub async fn get_onboarding_status(state: State<'_, Arc<AppState>>) -> Result<bool, VoxIpcError> {
    vox_core::commands::setup::get_onboarding_status(state.inner()).await
}

#[tauri::command]
pub async fn manage_models(
    state: State<'_, Arc<AppState>>,
    payload: ManageModelsPayload,
) -> Result<ManageModelsResult, VoxIpcError> {
    vox_core::commands::setup::manage_models(state.inner(), payload).await
}
