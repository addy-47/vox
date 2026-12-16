use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::notifications::DebugTransientOutcome;
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    persistence::notifications::{NotificationFilter, NotificationRecord},
    services::notifications::PermissionStatus,
};

#[tauri::command]
pub async fn notification_permission_state(
    state: State<'_, Arc<AppState>>,
) -> Result<PermissionStatus, VoxIpcError> {
    vox_core::commands::notifications::notification_permission_state(state.inner())
}

#[tauri::command]
pub async fn request_notification_permission(
    state: State<'_, Arc<AppState>>,
) -> Result<PermissionStatus, VoxIpcError> {
    vox_core::commands::notifications::request_notification_permission(state.inner())
}

#[tauri::command]
pub async fn debug_fire_transient(
    state: State<'_, Arc<AppState>>,
    severity: Option<String>,
) -> Result<DebugTransientOutcome, VoxIpcError> {
    vox_core::commands::notifications::debug_fire_transient(state.inner(), severity)
}

#[tauri::command]
pub async fn get_notifications(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<NotificationRecord>, VoxIpcError> {
    vox_core::commands::notifications::get_notifications(state.inner()).await
}

#[tauri::command]
pub async fn mark_notifications_read(
    filter: Option<NotificationFilter>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::notifications::mark_notifications_read(filter, state.inner()).await
}

#[tauri::command]
pub async fn dismiss_notifications(
    filter: Option<NotificationFilter>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::notifications::dismiss_notifications(filter, state.inner()).await
}

#[tauri::command]
pub async fn execute_notification_action(
    id: String,
    _action: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::notifications::execute_notification_action(id, _action, state.inner()).await
}
