//! Synchronous bounded control-socket client for `status` and `service`.
//! Mirrors the core JSON-line framing (RULE-CLI-05).

use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    time::Duration,
};

use vox_core::core::control::{ControlRequest, ControlResponse};

/// One request/response round-trip with connect-timeouts applied to the
/// stream. Runs on the caller's thread; callers keep it off async paths.
pub fn exchange(
    socket_path: &Path,
    command: &str,
    args: serde_json::Value,
    timeout: Duration,
) -> Result<ControlResponse, String> {
    let request = ControlRequest {
        id: "cli-1".to_string(),
        command: command.to_string(),
        args,
    };
    let raw = format!(
        "{}\n",
        serde_json::to_string(&request).map_err(|e| format!("serialize request failed: {e}"))?
    );
    let line = round_trip(socket_path, &raw, timeout)?;
    serde_json::from_str(&line).map_err(|e| format!("parse response failed: {e}"))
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
fn round_trip(socket_path: &Path, raw: &str, timeout: Duration) -> Result<String, String> {
    use std::os::unix::net::UnixStream;

    let mut stream = UnixStream::connect(socket_path)
        .map_err(|e| format!("connect to {} failed: {e}", socket_path.display()))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("set read timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| format!("set write timeout failed: {e}"))?;
    stream
        .write_all(raw.as_bytes())
        .map_err(|e| format!("write request failed: {e}"))?;
    read_line(stream)
}

#[cfg(windows)]
fn round_trip(socket_path: &Path, raw: &str, _timeout: Duration) -> Result<String, String> {
    // Best-effort: std named-pipe files have no set-timeout knob.
    let pipe_name = vox_core::utils::paths::windows_pipe_name("ctl", Some(socket_path));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_name)
        .map_err(|e| format!("connect to {pipe_name} failed: {e}"))?;
    file.write_all(raw.as_bytes())
        .map_err(|e| format!("write request failed: {e}"))?;
    read_line(file)
}

#[cfg(not(any(unix, windows)))]
fn round_trip(_socket_path: &Path, _raw: &str, _timeout: Duration) -> Result<String, String> {
    Err("vox.sock transport unsupported on this platform".to_string())
}

fn read_line<R: std::io::Read>(reader: R) -> Result<String, String> {
    let mut buffered = BufReader::new(reader);
    let mut line = String::new();
    buffered
        .read_line(&mut line)
        .map_err(|e| format!("read response failed: {e}"))?;
    Ok(line)
}
