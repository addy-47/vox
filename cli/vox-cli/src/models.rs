//! `vox models list|pull`: Client `HeadlessTextAgent` boot (C0 ruling
//! (b)) via the shared CLI boot helper, domain dispatch via
//! `CommandGateway` directly.

use std::{sync::Arc, time::Duration};

use serde_json::json;
use vox_core::{commands::gateway::CommandGateway, core::state::AppState};

use crate::{boot::with_client_state, ports::CliEventSink};

/// Pull completion bound: model archives run to multiple GB on slow
/// links; the poll gives up loudly past this instead of hanging forever.
const PULL_TIMEOUT_SECS: u64 = 900;
const PULL_POLL_INTERVAL_SECS: u64 = 1;

pub fn list() -> i32 {
    with_client_state(
        "vox models",
        Arc::new(CliEventSink::new(false)),
        |handle, state, paths| {
        let payload = match handle.block_on(CommandGateway::dispatch(
            state,
            "get_model_catalog",
            &json!({}),
        )) {
            Ok(payload) => payload,
            Err(e) => {
                anstream::eprintln!("vox models: get_model_catalog failed: {e}");
                return 1;
            }
        };
        let groups = payload
            .get("model_groups")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for group in &groups {
            let id = group.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            let name = group.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let category = group.get("category").and_then(|v| v.as_str()).unwrap_or("");
            let installed = group_is_installed(group, &paths.models);
            let state_label = if installed { "installed" } else { "missing" };
            anstream::println!("{id:<28} {name:<24} {category:<10} {state_label}");
        }
        0
    })
}

pub fn pull(model_id: &str) -> i32 {
    with_client_state(
        "vox models",
        Arc::new(CliEventSink::new(false)),
        |handle, state, _paths| {
        if model_exists(handle, state, model_id) {
            anstream::println!("vox models: {model_id} already installed");
            return 0;
        }
        let download_args = json!({
            "payload": { "action": "download", "model_id": model_id }
        });
        if let Err(e) = handle.block_on(CommandGateway::dispatch(
            state,
            "manage_models",
            &download_args,
        )) {
            anstream::eprintln!("vox models: download dispatch for {model_id} failed: {e}");
            return 1;
        }
        anstream::eprintln!("vox models: downloading {model_id} (progress on stderr)...");
        let setup_running = Arc::clone(&state.setup_running);
        let mut waited_secs = 0u64;
        loop {
            if model_exists(handle, state, model_id) {
                anstream::println!("vox models: {model_id} installed");
                return 0;
            }
            // Fail fast: the download task already ended (flag cleared by
            // manager_ops on completion/failure) yet nothing installed —
            // polling to the total bound would only hide the failure.
            let running = handle.block_on(async { *setup_running.lock().await });
            if !running {
                anstream::eprintln!(
                    "vox models: download for {model_id} ended without installing; see diagnostics logs"
                );
                return 1;
            }
            if waited_secs >= PULL_TIMEOUT_SECS {
                anstream::eprintln!(
                    "vox models: timed out after {PULL_TIMEOUT_SECS}s waiting for {model_id}"
                );
                return 1;
            }
            std::thread::sleep(Duration::from_secs(PULL_POLL_INTERVAL_SECS));
            waited_secs += PULL_POLL_INTERVAL_SECS;
        }
    })
}

fn group_is_installed(group: &serde_json::Value, models_dir: &std::path::Path) -> bool {
    let Some(files) = group.get("files").and_then(|v| v.as_array()) else {
        return false;
    };
    if files.is_empty() {
        return true;
    }
    files.iter().all(|file| {
        file.get("path")
            .and_then(|v| v.as_str())
            .map(|rel| models_dir.join(rel).exists())
            .unwrap_or(false)
    })
}

fn model_exists(handle: &tokio::runtime::Handle, state: &Arc<AppState>, model_id: &str) -> bool {
    let args = json!({
        "payload": { "action": "exists", "model_id": model_id }
    });
    handle
        .block_on(CommandGateway::dispatch(state, "manage_models", &args))
        .map(|value| value.as_bool().unwrap_or(false))
        .unwrap_or(false)
}
