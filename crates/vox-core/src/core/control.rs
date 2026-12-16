use std::{path::PathBuf, sync::Arc};

#[cfg(any(unix, windows))]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc::UnboundedSender, Notify};

use crate::{
    commands::gateway::CommandGateway,
    core::{error::VoxIpcError, events::HotkeyAction, state::AppState},
};

/// Camel-to-snake renames inside nested `provider` configs.
/// ProviderConfigPayload is untagged and LlmRuntimeTarget /
/// SttProviderConfig / TtsProviderConfig are internally tagged flat
/// structs, so fields sit at the provider object's top level. Union
/// traced from those serde shapes (Llm Server/Cloud/Unresolved, Stt
/// Embedded/Cloud, Tts variants).
const PROVIDER_RENAMES: &[(&str, &str)] = &[
    ("baseUrl", "base_url"),
    ("providerName", "provider_name"),
    ("providerId", "provider_id"),
    ("apiKey", "api_key"),
    ("modelType", "model_type"),
    ("sampleRate", "sample_rate"),
    ("interimResults", "interim_results"),
    ("voiceId", "voice_id"),
    ("remotePath", "remote_path"),
    ("guidanceScale", "guidance_scale"),
    ("regionOrEndpoint", "region_or_endpoint"),
    ("resourceId", "resource_id"),
    ("projectOverride", "project_override"),
];

/// One newline-terminated JSON request on the control socket (RULE-CLI-05).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ControlRequest {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub args: serde_json::Value,
}

/// One newline-terminated JSON response on the control socket (RULE-CLI-05).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ControlResponse {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ControlError>,
}

/// Wire error shape: `{"code": "...", "message": "..."}`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ControlError {
    pub code: String,
    pub message: String,
}

impl ControlError {
    /// Maps a domain IPC error onto its wire code (the variant name).
    pub fn from_ipc_error(error: &VoxIpcError) -> Self {
        Self {
            code: error_code(error).to_string(),
            message: error.to_string(),
        }
    }
}

impl ControlResponse {
    pub fn ok(id: impl Into<String>, payload: serde_json::Value) -> Self {
        Self {
            id: id.into(),
            ok: true,
            payload: Some(payload),
            error: None,
        }
    }

    pub fn error(id: impl Into<String>, error: ControlError) -> Self {
        Self {
            id: id.into(),
            ok: false,
            payload: None,
            error: Some(error),
        }
    }
}

/// Binds the control endpoint and serves JSON-line requests until aborted.
///
/// Transport-local commands (`hotkey`, `shutdown`, reserved
/// `subscribe_events`) are handled here; every other command delegates to
/// `CommandGateway::dispatch` with per-command arg translation.
#[cfg(unix)]
pub async fn run_control_server(
    socket_path: PathBuf,
    state: Arc<AppState>,
    hotkey_tx: Option<UnboundedSender<HotkeyAction>>,
    shutdown_signal: Arc<Notify>,
) {
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
    let listener = match tokio::net::UnixListener::bind(&socket_path) {
        Ok(listener) => listener,
        Err(e) => {
            log::error!(
                "[Control] Failed to bind control socket at {:?}: {}",
                socket_path,
                e
            );
            return;
        }
    };
    log::info!("[Control] Control server listening at {:?}", socket_path);
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let (reader, writer) = stream.into_split();
                tokio::spawn(handle_connection(
                    reader,
                    writer,
                    Arc::clone(&state),
                    hotkey_tx.clone(),
                    Arc::clone(&shutdown_signal),
                ));
            }
            Err(e) => {
                log::warn!("[Control] Accept failed: {}", e);
            }
        }
    }
}

/// Windows named-pipe arm (RULE-ARCH-08A scoped name). Compile-checked
/// only on this host; functional proof is a future Windows gate.
#[cfg(windows)]
pub async fn run_control_server(
    socket_path: PathBuf,
    state: Arc<AppState>,
    hotkey_tx: Option<UnboundedSender<HotkeyAction>>,
    shutdown_signal: Arc<Notify>,
) {
    let pipe_name = crate::utils::paths::windows_pipe_name("ctl", Some(&socket_path));
    loop {
        let server = match tokio::net::windows::named_pipe::ServerOptions::new()
            .access_inbound(true)
            .access_outbound(true)
            .create(&pipe_name)
        {
            Ok(server) => server,
            Err(e) => {
                log::error!("[Control] Failed to create named pipe {}: {}", pipe_name, e);
                return;
            }
        };
        if let Err(e) = server.connect().await {
            log::warn!("[Control] Named pipe connect failed: {}", e);
            continue;
        }
        let (reader, writer) = tokio::io::split(server);
        tokio::spawn(handle_connection(
            reader,
            writer,
            Arc::clone(&state),
            hotkey_tx.clone(),
            Arc::clone(&shutdown_signal),
        ));
    }
}

/// Platforms without a Unix socket or Windows named pipe have no control
/// transport yet; the spawn is a no-op there.
#[cfg(not(any(unix, windows)))]
pub async fn run_control_server(
    _socket_path: PathBuf,
    _state: Arc<AppState>,
    _hotkey_tx: Option<UnboundedSender<HotkeyAction>>,
    _shutdown_signal: Arc<Notify>,
) {
}

#[cfg(any(unix, windows))]
async fn handle_connection<R, W>(
    reader: R,
    mut writer: W,
    state: Arc<AppState>,
    hotkey_tx: Option<UnboundedSender<HotkeyAction>>,
    shutdown_signal: Arc<Notify>,
) where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let (response, shutdown_requested) = dispatch_line(&line, &state, &hotkey_tx).await;
        let encoded = match serde_json::to_string(&response) {
            Ok(encoded) => encoded,
            Err(e) => {
                log::warn!("[Control] Failed to serialize response: {}", e);
                continue;
            }
        };
        if writer
            .write_all(format!("{encoded}\n").as_bytes())
            .await
            .is_err()
        {
            break;
        }
        if shutdown_requested {
            shutdown_signal.notify_one();
        }
    }
}

async fn dispatch_line(
    line: &str,
    state: &Arc<AppState>,
    hotkey_tx: &Option<UnboundedSender<HotkeyAction>>,
) -> (ControlResponse, bool) {
    let request: ControlRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(e) => {
            return (
                ControlResponse::error(
                    String::new(),
                    ControlError::from_ipc_error(&VoxIpcError::from(e)),
                ),
                false,
            );
        }
    };
    match request.command.as_str() {
        "hotkey" => (hotkey_response(&request, hotkey_tx), false),
        "shutdown" => (
            ControlResponse::ok(request.id.clone(), serde_json::json!({ "status": "ok" })),
            true,
        ),
        "subscribe_events" => (
            ControlResponse::error(
                request.id.clone(),
                ControlError::from_ipc_error(&VoxIpcError::InvalidState(
                    "subscribe_events is reserved for a future release".to_string(),
                )),
            ),
            false,
        ),
        _ => (domain_response(state, &request).await, false),
    }
}

fn hotkey_response(
    request: &ControlRequest,
    hotkey_tx: &Option<UnboundedSender<HotkeyAction>>,
) -> ControlResponse {
    let action_raw = request.args.get("action").and_then(|v| v.as_str());
    let action = match action_raw {
        Some("press") => Some(HotkeyAction::Press),
        Some("release") => Some(HotkeyAction::Release),
        Some("toggle") => Some(HotkeyAction::Toggle),
        _ => None,
    };
    let Some(action) = action else {
        return ControlResponse::error(
            request.id.clone(),
            ControlError::from_ipc_error(&VoxIpcError::InvalidArgument(format!(
                "unknown or missing hotkey action: {}",
                action_raw.unwrap_or("<missing>")
            ))),
        );
    };
    // Ack even with no listener armed (dictation disabled): the press is
    // accepted by the host; delivery is best-effort into the live channel.
    if let Some(tx) = hotkey_tx {
        if let Err(e) = tx.send(action) {
            log::warn!("[Control] Failed to dispatch hotkey action: {}", e);
        }
    }
    ControlResponse::ok(request.id.clone(), serde_json::json!({ "status": "ok" }))
}

async fn domain_response(state: &Arc<AppState>, request: &ControlRequest) -> ControlResponse {
    let args = translate_args(&request.command, &request.args);
    match CommandGateway::dispatch(state, &request.command, &args).await {
        Ok(payload) => ControlResponse::ok(request.id.clone(), payload),
        Err(e) => ControlResponse::error(request.id.clone(), ControlError::from_ipc_error(&e)),
    }
}

/// Per-command camelCase-to-gateway arg translation (RULE-CLI-05).
///
/// Derived from traced `gateway.rs` arg reads: most arms read snake_case
/// keys and translate; the camelCase-reading arms (`submit_user_answer`,
/// `get_session_timeline`, `read_artifact`, `list_session_artifacts`,
/// `get_task_log_tail`) intentionally have no entry and pass through
/// unchanged. No blanket rename: it would break the camel arms. Nested
/// payloads translate one level only (`manage_models.payload`,
/// `resolve_memory_revisions.request`, notification `filter`, provider
/// configs); deeper struct fields keep the gateway's own serde shape.
fn translate_args(command: &str, args: &serde_json::Value) -> serde_json::Value {
    let (renames, nested_key): (&[(&str, &str)], Option<&str>) = match command {
        "manage_models" => (
            &[("modelId", "model_id"), ("selectedIds", "selected_ids")],
            Some("payload"),
        ),
        "resolve_memory_revisions" => (&[("projectId", "project_id")], Some("request")),
        "start_session" | "continue_session" | "delete_session" | "get_turns"
        | "compact_session" => (&[("sessionId", "session_id")], None),
        "update_session" => (
            &[
                ("sessionId", "session_id"),
                ("isPinned", "is_pinned"),
                ("projectId", "project_id"),
            ],
            None,
        ),
        "create_session" | "get_sessions" | "search_history" => {
            (&[("projectId", "project_id")], None)
        }
        "set_appearance" => (
            &[
                ("darkAccent", "dark_accent"),
                ("lightAccent", "light_accent"),
                ("darkBg", "dark_bg"),
                ("lightBg", "light_bg"),
            ],
            None,
        ),
        "save_personal_memory" => (
            &[
                ("expectedVersion", "expected_version"),
                ("projectId", "project_id"),
            ],
            None,
        ),
        "get_observations" => (
            &[
                ("projectId", "project_id"),
                ("observationType", "observation_type"),
            ],
            None,
        ),
        "get_personal_memory"
        | "consolidate_personal_memory"
        | "regenerate_personal_memory"
        | "get_personal_memory_versions"
        | "set_active_personal_memory_version"
        | "get_memory_revisions" => (&[("projectId", "project_id")], None),
        "get_provider_caps" => (&[("providerId", "provider_id")], None),
        "toggle_model_favorite" => (&[("modelId", "model_id")], None),
        "probe_provider_target" => (
            &[
                ("providerId", "provider_id"),
                ("baseUrl", "base_url"),
                ("apiKey", "api_key"),
            ],
            None,
        ),
        "probe_model_capabilities" => (
            &[("modelId", "model_id"), ("targetCap", "target_cap")],
            None,
        ),
        "synthesize_voice_preview"
        | "toggle_voice_favorite"
        | "record_voice_used"
        | "set_active_voice" => (&[("voiceId", "voice_id")], None),
        // NotificationFilter { ids, group_key, category, action_type }
        // (persistence/notifications.rs); nested under `filter`.
        "mark_notifications_read" | "dismiss_notifications" => (
            &[("groupKey", "group_key"), ("actionType", "action_type")],
            Some("filter"),
        ),
        _ => (&[], None),
    };
    let translated = if renames.is_empty() {
        args.clone()
    } else {
        match nested_key {
            Some(key) if args.get(key).is_some() => {
                let mut translated = args.as_object().cloned().unwrap_or_default();
                if let Some(nested) = translated.get(key).cloned() {
                    translated.insert(key.to_string(), rename_keys(&nested, renames));
                }
                serde_json::Value::Object(translated)
            }
            _ => rename_keys(args, renames),
        }
    };
    // Provider configs ride nested under `provider` on these three arms
    // (probe_model_capabilities also renames top-level keys above, hence
    // the post-step rather than a table entry).
    match command {
        "check_provider_health" | "list_llm_models" | "probe_model_capabilities" => {
            rename_inside(&translated, "provider", PROVIDER_RENAMES)
        }
        _ => translated,
    }
}

fn rename_inside(
    value: &serde_json::Value,
    key: &str,
    renames: &[(&str, &str)],
) -> serde_json::Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut translated = object.clone();
    if let Some(nested) = translated.get(key).cloned() {
        translated.insert(key.to_string(), rename_keys(&nested, renames));
    }
    serde_json::Value::Object(translated)
}

fn rename_keys(value: &serde_json::Value, renames: &[(&str, &str)]) -> serde_json::Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut renamed = object.clone();
    for (wire_key, gateway_key) in renames {
        if let Some(v) = renamed.remove(*wire_key) {
            renamed.entry(gateway_key.to_string()).or_insert(v);
        }
    }
    serde_json::Value::Object(renamed)
}

fn error_code(error: &VoxIpcError) -> &'static str {
    match error {
        VoxIpcError::Internal(_) => "Internal",
        VoxIpcError::InvalidArgument(_) => "InvalidArgument",
        VoxIpcError::InvalidState(_) => "InvalidState",
        VoxIpcError::NotFound(_) => "NotFound",
        VoxIpcError::Database(_) => "Database",
        VoxIpcError::Engine(_) => "Engine",
        VoxIpcError::Network(_) => "Network",
        VoxIpcError::Conflict(_) => "Conflict",
        VoxIpcError::Pipeline(_) => "Pipeline",
    }
}
