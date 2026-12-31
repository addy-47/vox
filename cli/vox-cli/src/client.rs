//! Synchronous bounded control-socket client for `status` and `service`.
//! Mirrors the core JSON-line framing (RULE-CLI-05).

use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    time::Duration,
};

use vox_core::core::control::{ControlRequest, ControlResponse};

/// Distinguishes an absent/unreachable control endpoint (safe to fall back
/// to offline local boot) from transport/parse errors on a live host.
#[derive(Debug, Clone)]
pub enum ExchangeError {
    Unreachable(String),
    Other(String),
}

impl std::fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(msg) | Self::Other(msg) => f.write_str(msg),
        }
    }
}

/// One request/response round-trip with connect-timeouts applied to the
/// stream, preserving whether the control endpoint was unreachable.
pub fn try_exchange(
    socket_path: &Path,
    command: &str,
    args: serde_json::Value,
    timeout: Duration,
) -> Result<ControlResponse, ExchangeError> {
    let request = ControlRequest {
        id: "cli-1".to_string(),
        command: command.to_string(),
        args,
    };
    let raw = format!(
        "{}\n",
        serde_json::to_string(&request)
            .map_err(|e| ExchangeError::Other(format!("serialize request failed: {e}")))?
    );
    let line = round_trip(socket_path, &raw, timeout)?;
    serde_json::from_str(&line)
        .map_err(|e| ExchangeError::Other(format!("parse response failed: {e}")))
}

/// One request/response round-trip with connect-timeouts applied to the
/// stream. Runs on the caller's thread; callers keep it off async paths.
pub fn exchange(
    socket_path: &Path,
    command: &str,
    args: serde_json::Value,
    timeout: Duration,
) -> Result<ControlResponse, String> {
    try_exchange(socket_path, command, args, timeout).map_err(|e| e.to_string())
}

/// Convenience probe used by `service start` readiness polling.
pub fn snapshot_query(socket_path: &Path, timeout: Duration) -> Result<ControlResponse, String> {
    exchange(
        socket_path,
        "get_runtime_snapshot",
        serde_json::json!({}),
        timeout,
    )
}

#[cfg(unix)]
fn round_trip(socket_path: &Path, raw: &str, timeout: Duration) -> Result<String, ExchangeError> {
    use std::os::unix::net::UnixStream;

    let mut stream = UnixStream::connect(socket_path).map_err(|e| {
        ExchangeError::Unreachable(format!("connect to {} failed: {e}", socket_path.display()))
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| ExchangeError::Other(format!("set read timeout failed: {e}")))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| ExchangeError::Other(format!("set write timeout failed: {e}")))?;
    stream
        .write_all(raw.as_bytes())
        .map_err(|e| ExchangeError::Other(format!("write request failed: {e}")))?;
    read_line(stream).map_err(ExchangeError::Other)
}

#[cfg(windows)]
fn round_trip(socket_path: &Path, raw: &str, _timeout: Duration) -> Result<String, ExchangeError> {
    // Best-effort: std named-pipe files have no set-timeout knob.
    let pipe_name = vox_core::utils::paths::windows_pipe_name("ctl", Some(socket_path));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_name)
        .map_err(|e| ExchangeError::Unreachable(format!("connect to {pipe_name} failed: {e}")))?;
    file.write_all(raw.as_bytes())
        .map_err(|e| ExchangeError::Other(format!("write request failed: {e}")))?;
    read_line(file).map_err(ExchangeError::Other)
}

#[cfg(not(any(unix, windows)))]
fn round_trip(
    _socket_path: &Path,
    _raw: &str,
    _timeout: Duration,
) -> Result<String, ExchangeError> {
    Err(ExchangeError::Unreachable(
        "vox.sock transport unsupported on this platform".to_string(),
    ))
}

fn read_line<R: std::io::Read>(reader: R) -> Result<String, String> {
    let mut buffered = BufReader::new(reader);
    let mut line = String::new();
    buffered
        .read_line(&mut line)
        .map_err(|e| format!("read response failed: {e}"))?;
    Ok(line)
}
