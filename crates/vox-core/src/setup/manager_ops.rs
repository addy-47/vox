use std::{
    fs::{metadata, read_dir, read_to_string, remove_dir, remove_dir_all, remove_file, write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    core::state::AppState,
    setup::{
        manifest::{ModelEntry, VerifiedMarker, VoxManifest},
        model_manager::ModelManager,
    },
};

pub async fn ensure_manifest_loaded(state: &AppState) -> Result<(), String> {
    {
        let m = state.manifest.read().await;
        if m.is_some() {
            return Ok(());
        }
    }

    let manifest_path = state.paths.models.join("models_manifest.json");

    if manifest_path.exists() {
        let p = manifest_path.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            read_to_string(&p)
                .ok()
                .and_then(|c| serde_json::from_str::<VoxManifest>(&c).ok())
        })
        .await
        .unwrap_or(None);

        if let Some(manifest) = loaded {
            let mut m = state.manifest.write().await;
            *m = Some(manifest);
            return Ok(());
        }
    }

    let manifest = VoxManifest::fetch()
        .await
        .map_err(|e| format!("Manifest not loaded and failed to fetch: {}", e))?;

    let p = manifest_path.clone();
    let m_clone = manifest.clone();
    tokio::task::spawn_blocking(move || {
        if let Ok(serialized) = serde_json::to_string_pretty(&m_clone) {
            if let Err(e) = write(&p, serialized) {
                log::warn!("[Setup] Failed to write manifest to disk: {}", e);
            }
        }
    });

    let mut m = state.manifest.write().await;
    *m = Some(manifest);
    Ok(())
}

pub fn resolve_model_dest_path(file: &ModelEntry, models_dir: &Path) -> PathBuf {
    if file.archive_type.is_some() {
        let p_str = file.path.as_str();
        if let Some(stripped) = p_str.strip_suffix(".tar.gz") {
            models_dir.join(stripped)
        } else if let Some(stripped) = p_str
            .strip_suffix(".zip")
            .or_else(|| p_str.strip_suffix(".tgz"))
        {
            models_dir.join(stripped)
        } else {
            models_dir.join(&file.path)
        }
    } else {
        models_dir.join(&file.path)
    }
}

pub fn is_model_file_present(file: &ModelEntry, models_dir: &Path) -> bool {
    let dest_path = resolve_model_dest_path(file, models_dir);
    let verified_path = models_dir.join(&file.path).with_extension("verified");
    let is_archive = file.archive_type.is_some();

    if verified_path.exists() {
        if let Ok(marker) = VerifiedMarker::load(&verified_path) {
            if marker.sha256 == file.sha256
                && dest_path.exists()
                && (is_archive || marker.expected_size == file.size_bytes)
            {
                return true;
            }
        }
    }

    if dest_path.exists() {
        let size_matches = is_archive
            || metadata(&dest_path)
                .map(|m| m.len() == file.size_bytes)
                .unwrap_or(false);
        if size_matches {
            let marker = VerifiedMarker {
                model_id: Some(file.id.clone()),
                sha256: file.sha256.clone(),
                verified_at: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64,
                expected_size: file.size_bytes,
            };
            if let Err(e) = marker.save(&verified_path) {
                log::warn!("[Setup] Failed to save verification marker: {}", e);
            }
            return true;
        }
    }

    false
}

pub fn delete_model_file(file: &ModelEntry, models_dir: &Path) {
    let dest_path = resolve_model_dest_path(file, models_dir);
    let verified_path = models_dir.join(&file.path).with_extension("verified");

    if verified_path.exists() {
        if let Err(e) = remove_file(&verified_path) {
            log::warn!(
                "[Setup] Failed to remove verified marker {:?}: {}",
                verified_path,
                e
            );
        }
    }

    if dest_path.exists() {
        if dest_path.is_dir() {
            if let Err(e) = remove_dir_all(&dest_path) {
                log::warn!(
                    "[Setup] Failed to remove model directory {:?}: {}",
                    dest_path,
                    e
                );
            }
        } else if let Err(e) = remove_file(&dest_path) {
            log::warn!("[Setup] Failed to remove model file {:?}: {}", dest_path, e);
        }
    }

    if let Some(parent) = dest_path.parent() {
        if parent.exists() && parent != models_dir {
            if let Ok(entries) = read_dir(parent) {
                if entries.count() == 0 {
                    if let Err(e) = remove_dir(parent) {
                        log::warn!(
                            "[Setup] Failed to remove empty parent directory {:?}: {}",
                            parent,
                            e
                        );
                    }
                }
            }
        }
    }
}

pub async fn execute_model_setup_task(
    manager: Arc<ModelManager>,
    target_models: Vec<ModelEntry>,
    base_url: String,
    models_dir: PathBuf,
    state: Arc<AppState>,
) {
    let total_count = target_models.len();
    if total_count == 0 {
        log::warn!("[SETUP] No models selected for setup.");
        *state.setup_running.lock().await = false;
        return;
    }

    let mut failures: Vec<String> = Vec::new();
    for (idx, model) in target_models.iter().enumerate() {
        log::info!(
            "[SETUP] [{}/{}] Setting up model: {}",
            idx + 1,
            total_count,
            model.id
        );
        if let Err(e) = manager.setup_model(model, &base_url, &models_dir).await {
            log::error!("[SETUP] Failed to setup model {}: {}", model.id, e);
            failures.push(format!("{}: {}", model.id, e));
        }
    }

    if failures.is_empty() {
        log::info!("[SETUP] All requested models downloaded and verified successfully.");
    } else {
        log::warn!(
            "[SETUP] Batch download finished with {} failure(s): {:?}",
            failures.len(),
            failures
        );
    }
    *state.setup_running.lock().await = false;
}

pub async fn check_model_exists(
    state: &AppState,
    model_id: Option<String>,
) -> Result<bool, String> {
    let id = model_id.ok_or("model_id required for exists action")?;
    ensure_manifest_loaded(state).await?;
    let manifest_guard = state.manifest.read().await;
    let manifest = manifest_guard.as_ref().ok_or("Manifest not loaded")?;

    let group = manifest.model_groups.iter().find(|g| g.id == id);
    let Some(group) = group else {
        return Ok(false);
    };

    if id == "edge_tts" || group.files.is_empty() {
        return Ok(true);
    }

    let models_dir = state.paths.models.clone();
    let exists = group
        .files
        .iter()
        .all(|f| is_model_file_present(f, &models_dir));
    Ok(exists)
}

pub async fn download_single_model(
    state: &AppState,
    model_id: Option<String>,
) -> Result<(), String> {
    let id = model_id.ok_or("model_id required for download action")?;
    {
        let mut setup_lock = state.setup_running.lock().await;
        if *setup_lock {
            return Err("Model download or setup is already in progress".to_string());
        }
        *setup_lock = true;
    }

    let (target_models, manager) = {
        let manifest_guard = state.manifest.read().await;
        let manifest = match manifest_guard.as_ref() {
            Some(m) => m,
            None => {
                *state.setup_running.lock().await = false;
                return Err("Manifest not loaded".to_string());
            }
        };

        let group = match manifest.model_groups.iter().find(|g| g.id == id) {
            Some(g) => g,
            None => {
                *state.setup_running.lock().await = false;
                return Err(format!("Model group {} not found in manifest", id));
            }
        };

        (group.files.clone(), state.model_manager.clone())
    };

    let setup_running = Arc::clone(&state.setup_running);
    let models_dir = state.paths.models.clone();
    state.runtime_handle.clone().spawn(async move {
        let base_url = "https://huggingface.co/addyo07/vox-models/resolve/main";

        for model in target_models {
            if let Err(e) = manager.setup_model(&model, base_url, &models_dir).await {
                log::error!("[SETUP] Failed to setup optional model {}: {}", model.id, e);
                *setup_running.lock().await = false;
                return;
            }
        }
        *setup_running.lock().await = false;
    });

    Ok(())
}

/// Silently ensures a manifest model group is present on disk without blocking
/// startup or audio callbacks. When `smart_turn` finishes downloading, hot-loads
/// the detector into the running VAD actor if one is active.
pub fn spawn_ensure_model_present(state: Arc<AppState>, group_id: &'static str) {
    let models_dir = state.paths.models.clone();
    let handle = state.runtime_handle.clone();
    let manifest = VoxManifest::bundled();
    let Some(group) = manifest.model_groups.into_iter().find(|g| g.id == group_id) else {
        log::warn!("[Setup] Auto-download skipped: group '{}' not in manifest", group_id);
        return;
    };
    let missing: Vec<ModelEntry> = group
        .files
        .into_iter()
        .filter(|file| !is_model_file_present(file, &models_dir))
        .collect();
    if missing.is_empty() {
        return;
    }

    handle.spawn(async move {
        let base_url = "https://huggingface.co/addyo07/vox-models/resolve/main";
        let manager = ModelManager::with_emitter(None, None, state.runtime_handle.clone());
        for entry in &missing {
            log::info!(
                "[Setup] Auto-downloading missing model {} ({})",
                entry.id,
                entry.path
            );
            if let Err(e) = manager.setup_model(entry, base_url, &models_dir).await {
                log::warn!(
                    "[Setup] Auto-download failed for {} (graceful fallback remains active): {}",
                    entry.id,
                    e
                );
                return;
            }
        }
        if group_id == "smart_turn" {
            let model_path = models_dir
                .join(crate::services::vad::MODEL_DIR_VAD)
                .join(crate::services::vad::MODEL_FILE_SMART_TURN);
            let guard = state.engine.lock().await;
            if let Some(ref engine) = *guard {
                if let Err(e) = engine.vad_tx.send(
                    crate::services::vad::VadCommand::ReloadTurnDetector { model_path },
                ) {
                    log::warn!(
                        "[Setup] Failed to notify VAD actor to reload smart-turn-v3: {}",
                        e
                    );
                }
            }
        }
    });
}

pub async fn start_batch_setup(
    state: Arc<AppState>,
    selected_ids: Option<Vec<String>>,
) -> Result<(), String> {
    let manifest = {
        let guard = state.manifest.read().await;
        guard.as_ref().ok_or("Manifest not fetched")?.clone()
    };

    {
        let mut is_running = state.setup_running.lock().await;
        if *is_running {
            log::warn!("[SETUP] Model setup already in progress. Ignoring duplicate request.");
            return Ok(());
        }
        *is_running = true;
    }

    let target_models: Vec<_> = if let Some(ids) = selected_ids {
        manifest
            .model_groups
            .into_iter()
            .filter(|g| ids.contains(&g.id) || g.files.iter().any(|f| f.required))
            .flat_map(|g| g.files)
            .collect()
    } else {
        manifest
            .model_groups
            .into_iter()
            .filter(|g| g.files.iter().any(|f| f.required))
            .flat_map(|g| g.files)
            .collect()
    };

    let manager = state.model_manager.clone();
    let models_dir = state.paths.models.clone();
    let base_url = "https://huggingface.co/addyo07/vox-models/resolve/main".to_string();

    state.runtime_handle.clone().spawn(execute_model_setup_task(
        manager,
        target_models,
        base_url,
        models_dir,
        state,
    ));

    Ok(())
}

pub async fn delete_model_group(state: &AppState, model_id: Option<String>) -> Result<(), String> {
    let id = model_id.ok_or("model_id required for delete action")?;
    ensure_manifest_loaded(state).await?;
    let manifest_guard = state.manifest.read().await;
    let manifest = manifest_guard.as_ref().ok_or("Manifest not loaded")?;

    let group = manifest
        .model_groups
        .iter()
        .find(|g| g.id == id)
        .ok_or_else(|| format!("Model group {} not found in manifest", id))?;

    let models_dir = state.paths.models.clone();
    for file in &group.files {
        delete_model_file(file, &models_dir);
    }

    log::info!("[Settings] Deleted model group: {} successfully", id);
    Ok(())
}
