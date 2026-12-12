use std::sync::Arc;

use tauri::{AppHandle, State};

use vox_core::core::{
        error::VoxIpcError,
        events::{ArtifactDocument, IpcEvent, SessionArtifactSummary},
        state::AppState,
    };
use vox_core::persistence::{
        artifacts::{fetch_artifact_by_id, fetch_session_artifacts},
        sessions::{
            delete_session as delete_session_row, fetch_sessions, fetch_turns,
            search_history as db_search_history, update_session_metadata,
        },
    };
use vox_core::utils::paths;

pub use vox_core::persistence::sessions::{HistorySearchHit, SessionRow, TurnRow};
pub use crate::{ipc::pipeline::ContinueSessionResult};

/// Retrieves the cached dictation transcript history (tray ephemeral buffer).
#[tauri::command]
pub async fn get_transcript_history(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<String>, VoxIpcError> {
    let file_path = paths::dictation_history_file();
    if !file_path.exists() {
        return Ok(Vec::new());
    }

    let content = match tokio::fs::read_to_string(&file_path).await {
        Ok(c) => c,
        Err(e) => {
            log::warn!(
                "[Ipc::History] Failed to read dictation history cache: {}",
                e
            );
            return Ok(Vec::new());
        }
    };

    let history: Vec<String> = content
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                val.get("text")
                    .and_then(|t| t.as_str())
                    .map(ToString::to_string)
            } else {
                None
            }
        })
        .collect();

    *state.pipeline.transcript_history.lock() = history.iter().cloned().collect();

    Ok(history)
}

/// Returns sessions optionally filtered by project, ordered by pinned first then newest.
#[tauri::command]
pub async fn get_sessions(
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SessionRow>, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    fetch_sessions(&conn, project_id.as_deref())
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))
}

/// Returns all turns for a given session, oldest first.
#[tauri::command]
pub async fn get_turns(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<TurnRow>, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    fetch_turns(&conn, session_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))
}

/// Searches conversation sessions and turns directly via Turso SQL.
#[tauri::command]
pub async fn search_history(
    query: String,
    project_id: Option<String>,
    limit: Option<u32>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<HistorySearchHit>, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    db_search_history(&conn, &query, project_id.as_deref(), limit.unwrap_or(20))
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))
}

/// Updates session metadata fields (title, is_pinned, and/or project_id).
#[tauri::command]
pub async fn update_session<R: tauri::Runtime>(
    _app: AppHandle<R>,
    session_id: i64,
    title: Option<String>,
    is_pinned: Option<bool>,
    project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    if title.is_none() && is_pinned.is_none() && project_id.is_none() {
        return Ok(());
    }
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    update_session_metadata(
        &conn,
        session_id,
        title.as_deref(),
        is_pinned,
        project_id.as_deref(),
    )
    .await
    .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    if let Err(e) = state.event_sink.emit(IpcEvent::SessionsChanged) {
        log::warn!("[IPC::History] Failed to emit SessionsChanged: {}", e);
    }

    Ok(())
}

/// Deletes a session. If hard is true, executes permanent purge; otherwise soft delete.
#[tauri::command]
pub async fn delete_session<R: tauri::Runtime>(
    _app: AppHandle<R>,
    session_id: i64,
    hard: Option<bool>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    let conn = state
        .db
        .connect_with_foreign_keys()
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    delete_session_row(&conn, session_id, hard.unwrap_or(false))
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    if let Err(e) = state.event_sink.emit(IpcEvent::SessionsChanged) {
        log::warn!("[IPC::History] Failed to emit SessionsChanged: {}", e);
    }

    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CompactionIpcResult {
    pub session_id: i64,
    pub status: String,
    pub facts_enqueued: u32,
    pub error: Option<String>,
}

/// Triggers manual compaction for a session, directly awaiting execution and returning the final status.
#[tauri::command]
pub async fn compact_session<R: tauri::Runtime>(
    _app: AppHandle<R>,
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<CompactionIpcResult, VoxIpcError> {
    match vox_core::services::memory::compaction::coordinator::CompactionCoordinator::run_compaction_slice(
        &state,
        session_id,
        "manual",
        None,
    )
    .await
    {
        Ok(Some(summary)) => Ok(CompactionIpcResult {
            session_id,
            status: "compacted".to_string(),
            facts_enqueued: summary.facts_enqueued,
            error: None,
        }),
        Ok(None) => Ok(CompactionIpcResult {
            session_id,
            status: "no_op".to_string(),
            facts_enqueued: 0,
            error: None,
        }),
        Err(e) => {
            let err_msg = e.to_string();
            log::error!(
                "[IPC::compact_session] Compaction failed for session {}: {}",
                session_id,
                err_msg
            );
            Ok(CompactionIpcResult {
                session_id,
                status: "failed".to_string(),
                facts_enqueued: 0,
                error: Some(err_msg),
            })
        }
    }
}

/// Loads a durable artifact with its full Markdown body on demand.
#[tauri::command]
pub async fn read_artifact(
    artifact_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<ArtifactDocument, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    let summary = fetch_artifact_by_id(&conn, &artifact_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?
        .ok_or_else(|| VoxIpcError::NotFound(format!("Artifact {} not found", artifact_id)))?;

    let path = paths::brain_artifacts_dir(summary.session_id).join(&summary.filename);
    let _guard = state.file_locks.read_lock(&path).await;
    let content = tokio::fs::read_to_string(&path).await?;

    Ok(ArtifactDocument { summary, content })
}

/// Lists the durable artifacts belonging to a session.
#[tauri::command]
pub async fn list_session_artifacts(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SessionArtifactSummary>, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    fetch_session_artifacts(&conn, session_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))
}
