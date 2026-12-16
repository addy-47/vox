use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::memory::ResolveRevisionsRequest;
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    persistence::{IngestionStatsRecord, ObservationRecord, PersonalMemoryRecord},
    services::memory::personal::{ConsolidateOutcome, MemoryRevisionView},
};

#[tauri::command]
pub async fn get_personal_memory(
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<PersonalMemoryRecord, VoxIpcError> {
    vox_core::commands::memory::get_personal_memory(project_id, state.inner()).await
}

#[tauri::command]
pub async fn save_personal_memory(
    content: String,
    expected_version: u64,
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<PersonalMemoryRecord, VoxIpcError> {
    vox_core::commands::memory::save_personal_memory(
        content,
        expected_version,
        project_id,
        state.inner(),
    )
    .await
}

#[tauri::command]
pub async fn consolidate_personal_memory(
    comments: Option<Vec<String>>,
    project_id: Option<String>,
    forced: Option<bool>,
    state: State<'_, Arc<AppState>>,
) -> Result<ConsolidateOutcome, VoxIpcError> {
    vox_core::commands::memory::consolidate_personal_memory(
        comments,
        project_id,
        forced,
        state.inner(),
    )
    .await
}

#[tauri::command]
pub async fn get_personal_memory_versions(
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PersonalMemoryRecord>, VoxIpcError> {
    vox_core::commands::memory::get_personal_memory_versions(project_id, state.inner()).await
}

#[tauri::command]
pub async fn set_active_personal_memory_version(
    version: i64,
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<PersonalMemoryRecord, VoxIpcError> {
    vox_core::commands::memory::set_active_personal_memory_version(
        version,
        project_id,
        state.inner(),
    )
    .await
}

#[tauri::command]
pub async fn get_observations(
    project_id: Option<String>,
    status: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
    observation_type: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ObservationRecord>, VoxIpcError> {
    vox_core::commands::memory::get_observations(
        project_id,
        status,
        limit,
        offset,
        observation_type,
        state.inner(),
    )
    .await
}

#[tauri::command]
pub async fn get_ingestion_stats(
    state: State<'_, Arc<AppState>>,
) -> Result<IngestionStatsRecord, VoxIpcError> {
    vox_core::commands::memory::get_ingestion_stats(state.inner()).await
}

#[tauri::command]
pub async fn get_memory_revisions(
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<MemoryRevisionView>, VoxIpcError> {
    vox_core::commands::memory::get_memory_revisions(project_id, state.inner()).await
}

#[tauri::command]
pub async fn resolve_memory_revisions(
    request: ResolveRevisionsRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<PersonalMemoryRecord, VoxIpcError> {
    vox_core::commands::memory::resolve_memory_revisions(request, state.inner()).await
}

#[tauri::command]
pub async fn regenerate_personal_memory(
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<PersonalMemoryRecord, VoxIpcError> {
    vox_core::commands::memory::regenerate_personal_memory(project_id, state.inner()).await
}
