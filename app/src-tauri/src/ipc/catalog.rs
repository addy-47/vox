use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::catalog::ModelCatalog;
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    services::{
        health::{self as health_svc, ProviderConfigPayload},
        llm::{
            catalog::{CapabilityCacheRead, LlmModelInfo, ModelProbeResult},
            LlmRuntimeTarget,
        },
        tts::ProviderCaps,
    },
};

#[tauri::command]
pub async fn get_model_catalog(
    state: State<'_, Arc<AppState>>,
) -> Result<ModelCatalog, VoxIpcError> {
    vox_core::commands::catalog::get_model_catalog(state.inner()).await
}

#[tauri::command]
pub async fn get_provider_caps(provider_id: String) -> Result<ProviderCaps, VoxIpcError> {
    vox_core::commands::catalog::get_provider_caps(provider_id)
}

#[tauri::command]
pub async fn check_provider_health(
    state: State<'_, Arc<AppState>>,
    kind: String,
    provider: Option<ProviderConfigPayload>,
) -> Result<health_svc::ProviderHealthCheckResult, VoxIpcError> {
    vox_core::commands::catalog::check_provider_health(state.inner(), kind, provider).await
}

#[tauri::command]
pub async fn probe_provider_target(
    state: State<'_, Arc<AppState>>,
    kind: String,
    provider_id: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
) -> Result<health_svc::ProbeProviderTargetResult, VoxIpcError> {
    vox_core::commands::catalog::probe_provider_target(
        state.inner(),
        kind,
        provider_id,
        base_url,
        api_key,
        model,
    )
    .await
}

#[tauri::command]
pub async fn list_llm_models(
    state: State<'_, Arc<AppState>>,
    provider: Option<LlmRuntimeTarget>,
) -> Result<Vec<LlmModelInfo>, VoxIpcError> {
    vox_core::commands::catalog::list_llm_models(state.inner(), provider).await
}

#[tauri::command]
pub async fn probe_model_capabilities(
    state: State<'_, Arc<AppState>>,
    provider: Option<LlmRuntimeTarget>,
    model_id: Option<String>,
    target_cap: Option<u32>,
) -> Result<ModelProbeResult, VoxIpcError> {
    vox_core::commands::catalog::probe_model_capabilities(
        state.inner(),
        provider,
        model_id,
        target_cap,
    )
    .await
}

#[tauri::command]
pub async fn get_model_capabilities_cache(
    state: State<'_, Arc<AppState>>,
) -> Result<CapabilityCacheRead, VoxIpcError> {
    vox_core::commands::catalog::get_model_capabilities_cache(state.inner()).await
}

#[tauri::command]
pub async fn list_favorite_models(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<String>, VoxIpcError> {
    vox_core::commands::catalog::list_favorite_models(state.inner()).await
}

#[tauri::command]
pub async fn toggle_model_favorite(
    model_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, VoxIpcError> {
    vox_core::commands::catalog::toggle_model_favorite(model_id, state.inner()).await
}

#[tauri::command]
pub async fn setup_remote_server<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppState>>,
    connection_string: String,
    ssh_port: Option<u16>,
    identity_key_path: Option<String>,
    remote_path: String,
    server_port: u16,
) -> Result<(), VoxIpcError> {
    use tauri::Manager;

    let resource_dir = app
        .path()
        .resource_dir()
        .map_err(|e| VoxIpcError::Network(e.to_string()))?;

    vox_core::commands::catalog::setup_remote_server(
        resource_dir,
        state.inner(),
        connection_string,
        ssh_port,
        identity_key_path,
        remote_path,
        server_port,
    )
    .await
}
