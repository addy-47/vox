use std::sync::Arc;


use crate::core::{error::VoxIpcError, state::AppState};
use crate::setup::{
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
pub async fn check_updates(
    scope: Option<String>,
    state: &Arc<AppState>,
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
pub async fn fetch_manifest(state: &Arc<AppState>) -> Result<VoxManifest, VoxIpcError> {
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
pub async fn get_runtime_report(
    state: &Arc<AppState>,
) -> Result<RuntimeReport, VoxIpcError> {
    let manifest_guard = state.manifest.read().await;
    // `RwLockReadGuard` derefs to `Option<VoxManifest>`; `as_ref()` on the guard
    // borrows that inner `Option` as `Option<&VoxManifest>`. The plain
    // `.as_deref()` form does not compile here — it would require `VoxManifest:
    // Deref`, which it is not.
    Ok(verify_runtime(manifest_guard.as_ref(), &state.paths))
}

/// Return whether the first-run onboarding setup wizard has completed.
pub async fn get_onboarding_status(state: &Arc<AppState>) -> Result<bool, VoxIpcError> {
    let settings = state
        .settings
        .read()
        .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
    Ok(settings.system.setup_completed)
}

/// Unified model manager command handling downloads, cancellations, presence checks, and deletion.
pub async fn manage_models(
    state: &Arc<AppState>,
    payload: ManageModelsPayload,
) -> Result<ManageModelsResult, VoxIpcError> {
    match payload.action.to_lowercase().as_str() {
        "exists" | "check" => {
            let exists = manager_ops::check_model_exists(state, payload.model_id)
                .await
                .map_err(VoxIpcError::Internal)?;
            Ok(ManageModelsResult::Status(exists))
        }
        "download" | "download_optional" => {
            manager_ops::download_single_model(state, payload.model_id)
                .await
                .map_err(VoxIpcError::Engine)?;
            Ok(ManageModelsResult::Done)
        }
        "start_setup" | "setup" => {
            manager_ops::start_batch_setup(Arc::clone(state), payload.selected_ids)
                .await
                .map_err(VoxIpcError::Engine)?;
            Ok(ManageModelsResult::Done)
        }
        "cancel" | "cancel_setup" => {
            state.model_manager.cancel();
            Ok(ManageModelsResult::Done)
        }
        "delete" => {
            manager_ops::delete_model_group(state, payload.model_id)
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

