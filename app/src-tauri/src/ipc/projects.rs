use std::sync::Arc;

use tauri::State;
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    persistence::projects::ProjectRow,
};

#[tauri::command]
pub async fn get_projects(state: State<'_, Arc<AppState>>) -> Result<Vec<ProjectRow>, VoxIpcError> {
    vox_core::commands::projects::get_projects(state.inner()).await
}

#[tauri::command]
pub async fn create_project(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<ProjectRow, VoxIpcError> {
    vox_core::commands::projects::create_project(state.inner(), name).await
}

#[tauri::command]
pub async fn rename_project(
    state: State<'_, Arc<AppState>>,
    project_id: String,
    new_name: String,
) -> Result<(), VoxIpcError> {
    vox_core::commands::projects::rename_project(state.inner(), project_id, new_name).await
}

#[tauri::command]
pub async fn delete_project(
    state: State<'_, Arc<AppState>>,
    project_id: String,
) -> Result<(), VoxIpcError> {
    vox_core::commands::projects::delete_project(state.inner(), project_id).await
}
