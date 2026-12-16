use std::sync::Arc;

use tauri::State;
pub use vox_core::commands::voices::VoiceEntryDto;
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    services::tts::{
        preview::VoicePreviewResult,
        voice::{UnifiedVoiceDto, VoiceScopeDto},
    },
};

#[tauri::command]
pub async fn list_voices(
    provider: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<UnifiedVoiceDto>, VoxIpcError> {
    vox_core::commands::voices::list_voices(provider, state.inner()).await
}

#[tauri::command]
pub async fn get_voice_scope(engine: Option<String>) -> Result<VoiceScopeDto, VoxIpcError> {
    vox_core::commands::voices::get_voice_scope(engine).await
}

#[tauri::command]
pub async fn sync_remote_voices(state: State<'_, Arc<AppState>>) -> Result<usize, VoxIpcError> {
    vox_core::commands::voices::sync_remote_voices(state.inner()).await
}

#[tauri::command]
pub async fn synthesize_voice_preview(
    voice_id: String,
    prompt: Option<String>,
    engine: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<VoicePreviewResult, VoxIpcError> {
    vox_core::commands::voices::synthesize_voice_preview(voice_id, prompt, engine, state.inner())
        .await
}

#[tauri::command]
pub async fn toggle_voice_favorite(
    voice_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, VoxIpcError> {
    vox_core::commands::voices::toggle_voice_favorite(voice_id, state.inner()).await
}

#[tauri::command]
pub async fn record_voice_used(
    voice_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::voices::record_voice_used(voice_id, state.inner()).await
}

#[tauri::command]
pub async fn set_active_voice(
    voice_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::voices::set_active_voice(voice_id, state.inner()).await
}

#[tauri::command]
pub async fn add_voice_from_file(
    name: String,
    file_path: String,
    state: State<'_, Arc<AppState>>,
) -> Result<UnifiedVoiceDto, VoxIpcError> {
    vox_core::commands::voices::add_voice_from_file(name, file_path, state.inner()).await
}

#[tauri::command]
pub async fn add_voice_from_recording(
    name: String,
    pcm_f32: Vec<f32>,
    sample_rate: u32,
    state: State<'_, Arc<AppState>>,
) -> Result<UnifiedVoiceDto, VoxIpcError> {
    vox_core::commands::voices::add_voice_from_recording(name, pcm_f32, sample_rate, state.inner())
        .await
}

#[tauri::command]
pub async fn delete_voice(id: String, state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::voices::delete_voice(id, state.inner()).await
}

#[tauri::command]
pub async fn rename_voice(
    id: String,
    name: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::voices::rename_voice(id, name, state.inner()).await
}

#[tauri::command]
pub async fn start_backend_recording() -> Result<(), VoxIpcError> {
    vox_core::commands::voices::start_backend_recording().await
}

#[tauri::command]
pub async fn stop_backend_recording() -> Result<(Vec<f32>, u32), VoxIpcError> {
    vox_core::commands::voices::stop_backend_recording().await
}
