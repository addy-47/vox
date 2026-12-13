use std::path::Path;

#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::core::error::VoxIpcError;

/// Message carried by every stub rejection until the real dispatch lands.
const UNIMPLEMENTED_MESSAGE: &str = "control server not implemented yet";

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

/// Binds the control socket and answers every request `ok:false`.
///
/// Stub by design: no command is dispatched yet, so callers must observe
/// `InvalidState` rejections until the real server replaces this body.
#[cfg(unix)]
pub async fn run_control_server(socket_path: &Path) -> std::io::Result<()> {
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    let listener = tokio::net::UnixListener::bind(socket_path)?;
    loop {
        let (stream, _) = listener.accept().await?;
        let (reader, mut writer) = stream.into_split();
        let mut lines = BufReader::new(reader).lines();
        while let Some(line) = lines.next_line().await? {
            let response = stub_response(&line);
            let encoded = serde_json::to_string(&response)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            writer.write_all(format!("{encoded}\n").as_bytes()).await?;
        }
    }
}

/// Non-Unix transport has no socket to bind yet; the named-pipe arm lands
/// with the real server. Host compile gates cover this arm only.
#[cfg(not(unix))]
pub async fn run_control_server(_socket_path: &Path) -> std::io::Result<()> {
    Ok(())
}

fn stub_response(line: &str) -> ControlResponse {
    let id = serde_json::from_str::<ControlRequest>(line)
        .map(|request| request.id)
        .unwrap_or_default();
    ControlResponse::error(
        id,
        ControlError::from_ipc_error(&VoxIpcError::InvalidState(
            UNIMPLEMENTED_MESSAGE.to_string(),
        )),
    )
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
