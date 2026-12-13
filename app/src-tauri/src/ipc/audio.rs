use vox_core::core::error::VoxIpcError;



pub use vox_core::commands::audio::AudioDevice;

#[tauri::command]
pub async fn list_audio_devices(kind: Option<String>) -> Result<Vec<AudioDevice>, VoxIpcError> {
    vox_core::commands::audio::list_audio_devices(kind).await
}

