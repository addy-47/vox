use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::pipeline::ContinueSessionResult;
use vox_core::{
    core::{
        error::VoxIpcError,
        events::{SessionTimelineResult, TaskDto, UserQuestionAnswer},
        state::AppState,
    },
    persistence::sessions::SessionRow,
};

#[tauri::command]
pub async fn launch_engine(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::launch_engine(state.inner()).await
}

#[tauri::command]
pub async fn stop_engine(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::stop_engine(state.inner()).await
}

#[tauri::command]
pub async fn start_session(
    session_id: Option<i64>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::start_session(session_id, state.inner()).await
}

#[tauri::command]
pub async fn end_session(
    state: State<'_, Arc<AppState>>,
    force: Option<bool>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::end_session(state.inner(), force).await
}

#[tauri::command]
pub async fn get_active_tasks_count(
    state: State<'_, Arc<AppState>>,
    session_id: Option<i64>,
) -> Result<usize, VoxIpcError> {
    vox_core::commands::pipeline::get_active_tasks_count(state.inner(), session_id).await
}

#[tauri::command]
pub async fn list_tasks(
    state: State<'_, Arc<AppState>>,
    session_id: Option<i64>,
) -> Result<Vec<TaskDto>, VoxIpcError> {
    vox_core::commands::pipeline::list_tasks(state.inner(), session_id).await
}

#[tauri::command]
pub async fn stop_turn(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::stop_turn(state.inner()).await
}

#[tauri::command]
pub async fn pause_session(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::pause_session(state.inner()).await
}

#[tauri::command]
pub async fn resume_session(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::resume_session(state.inner()).await
}

#[tauri::command]
pub async fn ptt_start(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::ptt_start(state.inner()).await
}

#[tauri::command]
pub async fn ptt_stop(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::ptt_stop(state.inner()).await
}

#[tauri::command]
pub async fn ptt_cancel(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::ptt_cancel(state.inner()).await
}

#[tauri::command]
pub async fn submit_text_input(
    query: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::submit_text_input(query, state.inner()).await
}

#[tauri::command]
pub async fn set_playback_muted(
    muted: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::set_playback_muted(muted, state.inner()).await
}

#[tauri::command]
pub async fn set_mic_muted(
    muted: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::set_mic_muted(muted, state.inner()).await
}

#[tauri::command]
pub async fn set_session_private_mode(
    enabled: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::set_session_private_mode(enabled, state.inner()).await
}

#[tauri::command]
pub async fn create_session(
    _project_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<SessionRow>, VoxIpcError> {
    vox_core::commands::pipeline::create_session(_project_id, state.inner()).await
}

#[tauri::command]
pub async fn continue_session(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<ContinueSessionResult, VoxIpcError> {
    vox_core::commands::pipeline::continue_session(session_id, state.inner()).await
}

#[tauri::command]
pub async fn submit_user_answer(
    session_id: i64,
    turn_id: u32,
    call_id: String,
    answers: Vec<UserQuestionAnswer>,
    skipped: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::pipeline::submit_user_answer(
        session_id,
        turn_id,
        call_id,
        answers,
        skipped,
        state.inner(),
    )
    .await
}

#[tauri::command]
pub async fn get_session_timeline(
    session_id: i64,
    state: State<'_, Arc<AppState>>,
) -> Result<SessionTimelineResult, VoxIpcError> {
    vox_core::commands::pipeline::get_session_timeline(session_id, state.inner()).await
}

#[tauri::command]
pub async fn get_task_log_tail(
    task_id: String,
    lines: Option<u32>,
    state: State<'_, Arc<AppState>>,
) -> Result<String, VoxIpcError> {
    vox_core::commands::pipeline::get_task_log_tail(task_id, lines, state.inner()).await
}
