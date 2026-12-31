use std::sync::Arc;

use crate::core::{error::VoxIpcError, state::AppState};
use crate::monitoring::{
    collect_profiler_snapshot, persist_memory_profile_event, MemoryProfileLogEvent,
    ProfilerSnapshot, RuntimeSnapshot,
};

/// Get the most recent runtime snapshot.
/// Throttled pull-based IPC for frontend monitoring.
pub fn get_runtime_snapshot(state: &Arc<AppState>) -> Option<RuntimeSnapshot> {
    state.monitoring.record_snapshot_query();
    state.monitoring.get_latest()
}

/// Fetch an immediate, on-demand high-accuracy memory snapshot of the Vox process tree.
/// Window-existence flags are supplied by the caller: the shell wrapper
/// reads real webview existence, the core gateway passes the AppState
/// visibility atomics (diagnostic approximation on the remote path only).
pub async fn get_profiler_snapshot(
    has_main: bool,
    has_halo: bool,
    has_wizard: bool,
) -> Result<ProfilerSnapshot, VoxIpcError> {
    tokio::task::spawn_blocking(move || collect_profiler_snapshot(has_main, has_halo, has_wizard))
        .await
        .map_err(|e| {
            VoxIpcError::Internal(format!("Failed to collect memory profiler snapshot: {e}"))
        })
}

/// Record a structured frontend memory profile event to tracing and persisted JSONL log.
pub async fn record_memory_profile_event(event: MemoryProfileLogEvent) -> Result<(), VoxIpcError> {
    tokio::task::spawn_blocking(move || persist_memory_profile_event(&event))
        .await
        .map_err(|e| VoxIpcError::Internal(format!("Failed to record memory profile event: {e}")))?
        .map_err(VoxIpcError::Internal)?;
    Ok(())
}
