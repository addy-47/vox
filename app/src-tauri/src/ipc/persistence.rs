use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::persistence::CompactionIpcResult;
use vox_core::{
    core::{
        error::VoxIpcError,
        events::{ArtifactDocument, SessionArtifactSummary},
        state::AppState,
    },
    persistence::sessions::{HistorySearchHit, SessionRow, TurnRow},
};

#[tauri::command]
pub async fn get_transcript_history(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<String>, VoxIpcError> {
    vox_core::commands::persistence::get_transcript_history(state.inner()).await
}

#[tauri::command]
pub async fn get_sessions(
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SessionRow>, VoxIpcError> {
    vox_core::commands::persistence::get_sessions(project_id, state.inner()).await
}

#[tauri::command]
pub async fn get_turns(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<TurnRow>, VoxIpcError> {
    vox_core::commands::persistence::get_turns(session_id, state.inner()).await
}

#[tauri::command]
pub async fn search_history(
    query: String,
    project_id: Option<String>,
    limit: Option<u32>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<HistorySearchHit>, VoxIpcError> {
    vox_core::commands::persistence::search_history(query, project_id, limit, state.inner()).await
}

#[tauri::command]
pub async fn update_session(
    session_id: i64,
    title: Option<String>,
    is_pinned: Option<bool>,
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::persistence::update_session(
        session_id,
        title,
        is_pinned,
        project_id,
        state.inner(),
    )
    .await
}

#[tauri::command]
pub async fn delete_session(
    session_id: i64,
    hard: Option<bool>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::persistence::delete_session(session_id, hard, state.inner()).await
}

#[tauri::command]
pub async fn compact_session(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<CompactionIpcResult, VoxIpcError> {
    vox_core::commands::persistence::compact_session(session_id, state.inner()).await
}

#[tauri::command]
pub async fn read_artifact(
    session_id: i64,
    filename: String,
    state: State<'_, Arc<AppState>>,
) -> Result<ArtifactDocument, VoxIpcError> {
    vox_core::commands::persistence::read_artifact(session_id, filename, state.inner()).await
}

#[tauri::command]
pub async fn list_session_artifacts(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SessionArtifactSummary>, VoxIpcError> {
    vox_core::commands::persistence::list_session_artifacts(session_id, state.inner()).await
}
