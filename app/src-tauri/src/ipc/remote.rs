use std::{collections::HashMap, sync::Arc};

use tauri::State;
pub use vox_core::commands::remote::{PairNewDeviceDto, PairedDeviceDto};
use vox_core::{
    core::{error::VoxIpcError, state::AppState},
    services::remote::{control::CommandClass, session::RemoteStateDto},
};

#[tauri::command]
pub async fn pair_new_device(
    state: State<'_, Arc<AppState>>,
) -> Result<PairNewDeviceDto, VoxIpcError> {
    vox_core::commands::remote::pair_new_device(state.inner()).await
}

#[tauri::command]
pub async fn approve_pairing(
    decision: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::remote::approve_pairing(decision, state.inner()).await
}

#[tauri::command]
pub async fn pair_device(
    address: String,
    token: String,
    public_key: String,
    device_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::remote::pair_device(address, token, public_key, device_id, state.inner())
        .await
}

#[tauri::command]
pub async fn connect_host(
    device_id: String,
    address: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::remote::connect_host(device_id, address, state.inner()).await
}

#[tauri::command]
pub async fn disconnect_host(state: State<'_, Arc<AppState>>) -> Result<(), VoxIpcError> {
    vox_core::commands::remote::disconnect_host(state.inner()).await
}

#[tauri::command]
pub async fn disconnect_device(
    _device_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::remote::disconnect_device(_device_id, state.inner()).await
}

#[tauri::command]
pub async fn revoke_device(
    device_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), VoxIpcError> {
    vox_core::commands::remote::revoke_device(device_id, state.inner()).await
}

#[tauri::command]
pub async fn list_paired_devices(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PairedDeviceDto>, VoxIpcError> {
    vox_core::commands::remote::list_paired_devices(state.inner()).await
}

#[tauri::command]
pub async fn get_link_state(
    state: State<'_, Arc<AppState>>,
) -> Result<RemoteStateDto, VoxIpcError> {
    vox_core::commands::remote::get_link_state(state.inner()).await
}

#[tauri::command]
pub async fn get_command_routing() -> Result<HashMap<String, CommandClass>, VoxIpcError> {
    vox_core::commands::remote::get_command_routing().await
}
