use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::settings::{
    BootState, ResetSettingsResult, RestartStatusDto, SettingUpdateResult,
};
use vox_core::{
    config::SettingsContract,
    core::{error::VoxIpcError, state::AppState},
};

#[tauri::command]
pub async fn get_restart_status(
    state: State<'_, Arc<AppState>>,
) -> Result<RestartStatusDto, VoxIpcError> {
    vox_core::commands::settings::get_restart_status(state.inner()).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, Arc<AppState>>) -> Result<BootState, VoxIpcError> {
    vox_core::commands::settings::get_settings(state.inner()).await
}

#[tauri::command]
pub async fn get_settings_contract() -> Result<SettingsContract, VoxIpcError> {
    vox_core::commands::settings::get_settings_contract().await
}

#[tauri::command]
pub async fn update_setting(
    state: State<'_, Arc<AppState>>,
    domain: String,
    key: String,
    value: serde_json::Value,
) -> Result<SettingUpdateResult, VoxIpcError> {
    vox_core::commands::settings::update_setting(state.inner(), domain, key, value).await
}

#[tauri::command]
pub async fn set_appearance(
    state: State<'_, Arc<AppState>>,
    theme: Option<String>,
    preset: Option<String>,
    dark_accent: Option<String>,
    light_accent: Option<String>,
    dark_bg: Option<String>,
    light_bg: Option<String>,
) -> Result<SettingUpdateResult, VoxIpcError> {
    vox_core::commands::settings::set_appearance(
        state.inner(),
        theme,
        preset,
        dark_accent,
        light_accent,
        dark_bg,
        light_bg,
    )
    .await
}

#[tauri::command]
pub async fn apply_settings_patch(
    state: State<'_, Arc<AppState>>,
    patch: serde_json::Value,
) -> Result<SettingUpdateResult, VoxIpcError> {
    vox_core::commands::settings::apply_settings_patch(state.inner(), patch).await
}

#[tauri::command]
pub async fn reset_settings(
    state: State<'_, Arc<AppState>>,
) -> Result<ResetSettingsResult, VoxIpcError> {
    vox_core::commands::settings::reset_settings(state.inner()).await
}
