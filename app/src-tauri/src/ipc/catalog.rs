use std::{collections::HashMap, fs::read_to_string, sync::Arc};

use tauri::{AppHandle, Manager, State};

use vox_core::config::get_preset_colors;
use vox_core::core::{error::VoxIpcError, state::AppState};
use vox_core::persistence::models::{
        get_all_model_parameters, list_favorite_models as list_db_favorite_models,
        toggle_model_favorite as toggle_db_model_favorite,
    };
use vox_core::services::{
        health::{self as health_svc, ProviderConfigPayload},
        llm::{
            catalog::{self as llm_catalog, CapabilityCacheRead, LlmModelInfo, ModelProbeResult},
            LlmRuntimeTarget,
        },
        tts::{factory::caps_for_id, ProviderCaps, VoiceProfile},
    };
use vox_core::setup::{
        manifest::{ModelGroup, VoxManifest},
        remote_server,
    };


/// Categorized catalog of available local and cloud AI models.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelCatalog {
    pub llm: Vec<ModelGroup>,
    pub stt: Vec<ModelGroup>,
    pub tts: Vec<ModelGroup>,
    pub vad: Vec<ModelGroup>,
    pub auxiliary: Vec<ModelGroup>,
    pub model_groups: Vec<ModelGroup>,
    pub model_parameters: HashMap<String, serde_json::Value>,
    pub voices: Vec<VoiceProfile>,
    pub preset_colors: Vec<String>,
    pub active_voice_name: Option<String>,
}

/// Query the model manifest catalog filtered into distinct model categories.
#[tauri::command]
pub async fn get_model_catalog<R: tauri::Runtime>(
    app: AppHandle<R>,
) -> Result<ModelCatalog, VoxIpcError> {
    let state: State<'_, Arc<AppState>> = app.state();
    let manifest_opt = {
        let guard = state.manifest.read().await;
        guard.clone()
    };

    let manifest = if let Some(m) = manifest_opt {
        m
    } else {
        let manifest_path = state.paths.models.join("models_manifest.json");
        if manifest_path.exists() {
            let p = manifest_path.clone();
            let content = tokio::task::spawn_blocking(move || read_to_string(&p))
                .await
                .map_err(|e| VoxIpcError::Internal(e.to_string()))?
                .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
            serde_json::from_str::<VoxManifest>(&content)
                .map_err(|e| VoxIpcError::Internal(e.to_string()))?
        } else {
            return Err(VoxIpcError::NotFound("Manifest not available".to_string()));
        }
    };

    let groups = manifest.model_groups;

    let llm = groups
        .iter()
        .filter(|g| g.category == "llm")
        .cloned()
        .collect();
    let stt = groups
        .iter()
        .filter(|g| g.category == "stt")
        .cloned()
        .collect();
    let has_google_adc = vox_core::services::health::has_google_adc();
    let tts = groups
        .iter()
        .filter(|g| g.category == "tts")
        .map(|g| {
            let mut group = g.clone();
            if group.id == "google_tts" {
                group.is_configured = Some(has_google_adc);
            }
            group
        })
        .collect();
    let vad = groups
        .iter()
        .filter(|g| g.category == "vad")
        .cloned()
        .collect();
    let auxiliary = groups
        .iter()
        .filter(|g| {
            g.subcategory.as_deref() == Some("auxiliary")
                || matches!(
                    g.category.as_str(),
                    "translit" | "embedding" | "nli" | "classifier"
                )
        })
        .cloned()
        .collect();

    let active_voice_name = state
        .settings
        .read()
        .ok()
        .map(|s| s.tts.active_voice_id.clone());

    let model_parameters = if let Ok(conn) = state.db.connect() {
        get_all_model_parameters(&conn).await.unwrap_or_default()
    } else {
        HashMap::new()
    };

    Ok(ModelCatalog {
        llm,
        stt,
        tts,
        vad,
        auxiliary,
        model_groups: groups,
        model_parameters,
        voices: Vec::new(),
        preset_colors: get_preset_colors(),
        active_voice_name,
    })
}

#[tauri::command]
pub fn get_provider_caps(provider_id: String) -> Result<ProviderCaps, VoxIpcError> {
    caps_for_id(&provider_id).map_err(VoxIpcError::InvalidArgument)
}

/// Unified health-check command across LLM, STT, and TTS engine providers.
#[tauri::command]
pub async fn check_provider_health(
    state: State<'_, Arc<AppState>>,
    kind: String,
    provider: Option<ProviderConfigPayload>,
) -> Result<health_svc::ProviderHealthCheckResult, VoxIpcError> {
    let started = std::time::Instant::now();
    let payload_variant = match &provider {
        None => "active",
        Some(ProviderConfigPayload::Llm(_)) => "llm-explicit",
        Some(ProviderConfigPayload::Stt(_)) => "stt-explicit",
        Some(ProviderConfigPayload::Tts(_)) => "tts-explicit",
    };
    match health_svc::check_health(&state, &kind, provider).await {
        Ok(res) => {
            log::info!(
                "[Catalog::Health] kind={} provider={} healthy={} elapsed_ms={}",
                kind,
                payload_variant,
                res.healthy,
                started.elapsed().as_millis()
            );
            Ok(res)
        }
        Err(e) => {
            log::warn!(
                "[Catalog::Health] kind={} provider={} failed elapsed_ms={}: {}",
                kind,
                payload_variant,
                started.elapsed().as_millis(),
                e
            );
            Err(VoxIpcError::Engine(e))
        }
    }
}

/// Dedicated probe and model discovery for an arbitrary or unsaved provider target.
#[tauri::command]
pub async fn probe_provider_target(
    state: State<'_, Arc<AppState>>,
    kind: String,
    provider_id: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
) -> Result<health_svc::ProbeProviderTargetResult, VoxIpcError> {
    let started = std::time::Instant::now();
    match health_svc::probe_target(
        &state,
        &kind,
        provider_id.clone(),
        base_url.clone(),
        api_key,
        model,
    )
    .await
    {
        Ok(res) => {
            log::info!(
                "[Catalog::ProbeTarget] kind={} provider={:?} url={:?} healthy={} models={} elapsed_ms={}",
                kind,
                provider_id,
                base_url,
                res.healthy,
                res.models.len(),
                started.elapsed().as_millis()
            );
            Ok(res)
        }
        Err(e) => {
            log::warn!(
                "[Catalog::ProbeTarget] kind={} provider={:?} failed elapsed_ms={}: {}",
                kind,
                provider_id,
                started.elapsed().as_millis(),
                e
            );
            Err(VoxIpcError::Engine(e))
        }
    }
}

/// List available LLM models for embedded GGUFs or OpenAI-compatible remote servers.
#[tauri::command]
pub async fn list_llm_models(
    state: State<'_, Arc<AppState>>,
    provider: Option<LlmRuntimeTarget>,
) -> Result<Vec<LlmModelInfo>, VoxIpcError> {
    let started = std::time::Instant::now();
    let provider_kind = match &provider {
        None => "active".to_string(),
        Some(target) => format!("explicit:{}", target.kind_label()),
    };
    match llm_catalog::list_models(&state, provider).await {
        Ok(models) => {
            log::info!(
                "[Catalog::Models] provider={} count={} elapsed_ms={}",
                provider_kind,
                models.len(),
                started.elapsed().as_millis()
            );
            Ok(models)
        }
        Err(e) => {
            log::warn!(
                "[Catalog::Models] provider={} failed elapsed_ms={}: {}",
                provider_kind,
                started.elapsed().as_millis(),
                e
            );
            Err(VoxIpcError::Engine(e))
        }
    }
}

/// Probe capabilities for an LLM model and return capabilities, ceiling token cap, and cached map.
#[tauri::command]
pub async fn probe_model_capabilities(
    state: State<'_, Arc<AppState>>,
    provider: Option<LlmRuntimeTarget>,
    model_id: Option<String>,
    target_cap: Option<u32>,
) -> Result<ModelProbeResult, VoxIpcError> {
    let started = std::time::Instant::now();
    match llm_catalog::probe_capabilities(&state, provider, model_id.clone(), target_cap).await {
        Ok(res) => {
            log::info!(
                "[Catalog::Probe] model={} target_cap={:?} elapsed_ms={}",
                model_id.as_deref().unwrap_or("<active>"),
                target_cap,
                started.elapsed().as_millis()
            );
            Ok(res)
        }
        Err(e) => {
            log::warn!(
                "[Catalog::Probe] model={} failed elapsed_ms={}: {}",
                model_id.as_deref().unwrap_or("<active>"),
                started.elapsed().as_millis(),
                e
            );
            Err(VoxIpcError::Engine(e))
        }
    }
}

/// Read the on-disk capability cache without probing any endpoint.
/// Mounting a settings surface must never trigger a live probe as a side effect.
#[tauri::command]
pub async fn get_model_capabilities_cache(
    state: State<'_, Arc<AppState>>,
) -> Result<CapabilityCacheRead, VoxIpcError> {
    llm_catalog::read_capabilities_cache(&state.paths)
        .await
        .map_err(VoxIpcError::Engine)
}

/// Execute remote server bootstrap script over SSH and stream progress events.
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
    let resource_dir = app
        .path()
        .resource_dir()
        .map_err(|e| VoxIpcError::Network(e.to_string()))?;
    remote_server::start_remote_setup(
        Arc::clone(&state.event_sink),
        state.runtime_handle.clone(),
        remote_server::RemoteSetupConfig {
            connection_string,
            ssh_port,
            identity_key_path,
            remote_path,
            server_port,
        },
        resource_dir,
    )
    .map_err(VoxIpcError::Network)
}

/// Lists all favorited LLM model IDs from the persistent database.
#[tauri::command]
pub async fn list_favorite_models(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<String>, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    list_db_favorite_models(&conn)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))
}

/// Atomically toggles favorite state for an LLM model ID. Returns true if favorited.
#[tauri::command]
pub async fn toggle_model_favorite(
    model_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, VoxIpcError> {
    let model_id = model_id.trim();
    if model_id.is_empty() {
        return Err(VoxIpcError::InvalidArgument(
            "model_id cannot be empty".to_string(),
        ));
    }
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    let is_fav = toggle_db_model_favorite(&conn, model_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    log::info!(
        "[Catalog::IPC] Model favorite toggled: id={}, is_favorite={}",
        model_id,
        is_fav
    );
    Ok(is_fav)
}
