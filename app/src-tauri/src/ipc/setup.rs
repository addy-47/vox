use std::sync::{atomic::Ordering, Arc};

use tauri::{AppHandle, Manager, State};

use vox_core::core::{error::VoxIpcError, state::AppState};
use vox_core::setup::{
        manager_ops,
        manifest::VoxManifest,
        runtime_check::{verify_runtime, RuntimeReport},
        update_check::{check_app_updates, check_model_updates, ModelUpdateReport, UpdateReport},
    };


#[derive(Debug, serde::Serialize)]
pub struct UnifiedUpdateReport {
    pub app: Option<UpdateReport>,
    pub models: Option<ModelUpdateReport>,
}

#[derive(Debug, serde::Deserialize)]
pub struct ManageModelsPayload {
    pub action: String,
    pub model_id: Option<String>,
    pub selected_ids: Option<Vec<String>>,
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub enum ManageModelsResult {
    Status(bool),
    Done,
}

/// Check for available Vox application updates, model updates, or both.
#[tauri::command]
pub async fn check_updates(
    scope: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<UnifiedUpdateReport, VoxIpcError> {
    let s = scope.unwrap_or_else(|| "all".to_string()).to_lowercase();
    let check_app = s == "all" || s == "app";
    let check_models = s == "all" || s == "models";

    let app = if check_app {
        Some(check_app_updates(&state.paths).await.map_err(|e| {
            log::error!("[IPC] App update check failed: {}", e);
            VoxIpcError::Network(e.to_string())
        })?)
    } else {
        None
    };

    let models = if check_models {
        Some(check_model_updates(&state.paths).await.map_err(|e| {
            log::error!("[IPC] Model update check failed: {}", e);
            VoxIpcError::Network(e.to_string())
        })?)
    } else {
        None
    };

    Ok(UnifiedUpdateReport { app, models })
}

/// Fetch the remote models manifest or return cached instance.
#[tauri::command]
pub async fn fetch_manifest(state: State<'_, Arc<AppState>>) -> Result<VoxManifest, VoxIpcError> {
    {
        let m = state.manifest.read().await;
        if let Some(ref manifest) = *m {
            return Ok(manifest.clone());
        }
    }

    let manifest = VoxManifest::fetch().await.map_err(|e| {
        log::error!("[IPC] Manifest fetch failed: {}", e);
        VoxIpcError::Network(e.to_string())
    })?;

    {
        let mut m = state.manifest.write().await;
        *m = Some(manifest.clone());
    }
    Ok(manifest)
}

/// Verify runtime system hardware and model readiness against the manifest.
#[tauri::command]
pub async fn get_runtime_report(
    state: State<'_, Arc<AppState>>,
) -> Result<RuntimeReport, VoxIpcError> {
    let manifest_guard = state.manifest.read().await;
    // `RwLockReadGuard` derefs to `Option<VoxManifest>`; `as_ref()` on the guard
    // borrows that inner `Option` as `Option<&VoxManifest>`. The plain
    // `.as_deref()` form does not compile here — it would require `VoxManifest:
    // Deref`, which it is not.
    Ok(verify_runtime(manifest_guard.as_ref(), &state.paths))
}

/// Return whether the first-run onboarding setup wizard has completed.
#[tauri::command]
pub async fn get_onboarding_status(state: State<'_, Arc<AppState>>) -> Result<bool, VoxIpcError> {
    let settings = state
        .settings
        .read()
        .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
    Ok(settings.system.setup_completed)
}

/// Mark onboarding setup as completed, persist configuration, and focus main window.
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
        settings
            .save(&state.paths)
            .map_err(|e| VoxIpcError::Internal(format!("Failed to save settings: {}", e)))?;
    }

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
pub async fn manage_models<R: tauri::Runtime + 'static>(
    _app: AppHandle<R>,
    state: State<'_, Arc<AppState>>,
    payload: ManageModelsPayload,
) -> Result<ManageModelsResult, VoxIpcError> {
    match payload.action.to_lowercase().as_str() {
        "exists" | "check" => {
            let exists = manager_ops::check_model_exists(&state, payload.model_id)
                .await
                .map_err(VoxIpcError::Internal)?;
            Ok(ManageModelsResult::Status(exists))
        }
        "download" | "download_optional" => {
            manager_ops::download_single_model(&state, payload.model_id)
                .await
                .map_err(VoxIpcError::Engine)?;
            Ok(ManageModelsResult::Done)
        }
        "start_setup" | "setup" => {
            manager_ops::start_batch_setup(state.inner().clone(), payload.selected_ids)
                .await
                .map_err(VoxIpcError::Engine)?;
            Ok(ManageModelsResult::Done)
        }
        "cancel" | "cancel_setup" => {
            state.model_manager.cancel();
            Ok(ManageModelsResult::Done)
        }
        "delete" => {
            manager_ops::delete_model_group(&state, payload.model_id)
                .await
                .map_err(VoxIpcError::Internal)?;
            Ok(ManageModelsResult::Done)
        }
        _ => Err(VoxIpcError::InvalidArgument(format!(
            "Unknown manage_models action: {}",
            payload.action
        ))),
    }
}

/// Bring the setup wizard window into foreground focus.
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
