use std::{
    path::PathBuf,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
};

use tauri::Manager;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

use crate::{
    core::events::{EventSink, IpcEvent},
    setup::model_manager::{ModelSetupStatus, SetupStep},
};

static REMOTE_SETUP_RUNNING: AtomicBool = AtomicBool::new(false);

struct RemoteSetupGuard;

impl Drop for RemoteSetupGuard {
    fn drop(&mut self) {
        REMOTE_SETUP_RUNNING.store(false, Ordering::SeqCst);
    }
}

pub fn resolve_setup_script<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<PathBuf, String> {
    let resource_path = app
        .path()
        .resource_dir()
        .map_err(|e| format!("Failed to resolve resource dir: {}", e))?
        .join("resources")
        .join("setup_server.sh");

    let dev_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("setup_server.sh");

    if resource_path.exists() {
        Ok(resource_path)
    } else if dev_path.exists() {
        log::info!("[SetupRemote] Using dev path: {:?}", dev_path);
        Ok(dev_path)
    } else {
        Err(format!(
            "Remote setup script not found at {:?} or {:?}",
            resource_path, dev_path
        ))
    }
}

pub fn parse_setup_progress(line: &str) -> Option<(SetupStep, f32)> {
    if line.contains("Phase 1") {
        Some((SetupStep::Downloading, 10.0))
    } else if line.contains("Phase 2") {
        Some((SetupStep::Downloading, 25.0))
    } else if line.contains("Phase 3") {
        Some((SetupStep::Downloading, 40.0))
    } else if line.contains("Phase 4") {
        Some((SetupStep::Extracting, 75.0))
    } else if line.contains("Phase 5") {
        Some((SetupStep::Verifying, 85.0))
    } else if line.contains("Phase 6") {
        Some((SetupStep::Verifying, 90.0))
    } else if line.contains("Phase 7") {
        Some((SetupStep::Verifying, 95.0))
    } else if line.contains("Smoke test passed") {
        Some((SetupStep::Completed, 100.0))
    } else {
        None
    }
}

pub async fn run_remote_ssh_task(event_sink: std::sync::Arc<dyn EventSink>,
    script_path: PathBuf,
    connection_string: String,
    ssh_port: Option<u16>,
    identity_key_path: Option<String>,
    remote_path: String,
    server_port: u16,
) {
    let _guard = RemoteSetupGuard;

    let mut cmd = Command::new("ssh");
    if let Some(ref key_path) = identity_key_path {
        if !key_path.trim().is_empty() {
            cmd.arg("-i").arg(key_path);
        }
    }
    if let Some(port_val) = ssh_port {
        cmd.arg("-p").arg(port_val.to_string());
    }
    cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");
    cmd.arg(&connection_string)
        .arg("bash")
        .arg("-s")
        .arg("--")
        .arg(&remote_path)
        .arg(server_port.to_string());
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let err_msg = format!("Failed to spawn ssh command: {}", e);
            log::error!("{}", err_msg);
            if let Err(emit_err) = event_sink.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                    model_id: "chatterbox_remote_server".to_string(),
                    step: SetupStep::Failed,
                    progress: 0.0,
                    bytes_downloaded: 0,
                    total_bytes: 100,
                    error: Some(err_msg),
                }),
            ) {
                log::warn!(
                    "[RemoteServer] Failed to emit ModelProgress failure: {}",
                    emit_err
                );
            }
            return;
        }
    };

    let script_content = match tokio::fs::read(&script_path).await {
        Ok(c) => c,
        Err(e) => {
            let err_msg = format!("Failed to read setup script: {}", e);
            log::error!("{}", err_msg);
            if let Err(ipc_err) = event_sink.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                    model_id: "chatterbox_remote_server".to_string(),
                    step: SetupStep::Failed,
                    progress: 0.0,
                    bytes_downloaded: 0,
                    total_bytes: 100,
                    error: Some(err_msg),
                }),
            ) {
                log::warn!(
                    "[SetupRemote] Failed to emit ModelProgress IPC: {}",
                    ipc_err
                );
            }
            return;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let sink_clone = std::sync::Arc::clone(&event_sink);
        tokio::task::spawn(async move {
            if let Err(e) = stdin.write_all(&script_content).await {
                log::error!(
                    "[SetupRemote] Failed to write script content into stdin: {}",
                    e
                );
                if let Err(ipc_err) = sink_clone.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                        model_id: "chatterbox_remote_server".to_string(),
                        step: SetupStep::Failed,
                        progress: 0.0,
                        bytes_downloaded: 0,
                        total_bytes: 100,
                        error: Some(e.to_string()),
                    }),
                ) {
                    log::warn!(
                        "[SetupRemote] Failed to emit ModelProgress IPC on write error: {}",
                        ipc_err
                    );
                }
            }
        });
    }

    let stdout_loop = {
        let stdout = child.stdout.take();
        let sink_clone = std::sync::Arc::clone(&event_sink);
        async move {
            if let Some(out) = stdout {
                let mut reader = BufReader::new(out).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    log::info!("[SetupRemote:STDOUT] {}", line);
                    let Some((step, progress)) = parse_setup_progress(&line) else {
                        continue;
                    };
                    if let Err(e) = sink_clone.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                            model_id: "chatterbox_remote_server".to_string(),
                            step,
                            progress,
                            bytes_downloaded: progress as u64,
                            total_bytes: 100,
                            error: None,
                        }),
                    ) {
                        log::warn!(
                            "[SetupRemote] Failed to emit ModelProgress on stdout: {}",
                            e
                        );
                    }
                }
            }
        }
    };

    let stderr_loop = {
        let stderr = child.stderr.take();
        let sink_clone = std::sync::Arc::clone(&event_sink);
        async move {
            if let Some(err) = stderr {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    log::warn!("[SetupRemote:STDERR] {}", line);
                    let Some((step, progress)) = parse_setup_progress(&line) else {
                        continue;
                    };
                    if let Err(e) = sink_clone.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                            model_id: "chatterbox_remote_server".to_string(),
                            step,
                            progress,
                            bytes_downloaded: progress as u64,
                            total_bytes: 100,
                            error: None,
                        }),
                    ) {
                        log::warn!(
                            "[SetupRemote] Failed to emit ModelProgress on stderr: {}",
                            e
                        );
                    }
                }
            }
        }
    };

    tokio::join!(stdout_loop, stderr_loop);

    match child.wait().await {
        Ok(status) if status.success() => {
            log::info!("[SetupRemote] Setup completed successfully.");
            if let Err(e) = event_sink.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                    model_id: "chatterbox_remote_server".to_string(),
                    step: SetupStep::Completed,
                    progress: 100.0,
                    bytes_downloaded: 100,
                    total_bytes: 100,
                    error: None,
                }),
            ) {
                log::warn!("[SetupRemote] Failed to emit ModelProgress success: {}", e);
            }
        }
        Ok(status) => {
            let err_msg = format!("SSH command exited with code: {:?}", status.code());
            log::error!("[SetupRemote] {}", err_msg);
            if let Err(e) = event_sink.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                    model_id: "chatterbox_remote_server".to_string(),
                    step: SetupStep::Failed,
                    progress: 0.0,
                    bytes_downloaded: 0,
                    total_bytes: 100,
                    error: Some(err_msg),
                }),
            ) {
                log::warn!("[SetupRemote] Failed to emit ModelProgress error: {}", e);
            }
        }
        Err(e) => {
            let err_msg = format!("Failed to wait for SSH child: {}", e);
            log::error!("[SetupRemote] {}", err_msg);
            if let Err(emit_err) = event_sink.emit(IpcEvent::ModelProgress(ModelSetupStatus {
                    model_id: "chatterbox_remote_server".to_string(),
                    step: SetupStep::Failed,
                    progress: 0.0,
                    bytes_downloaded: 0,
                    total_bytes: 100,
                    error: Some(err_msg),
                }),
            ) {
                log::warn!(
                    "[SetupRemote] Failed to emit ModelProgress error: {}",
                    emit_err
                );
            }
        }
    }
}

/// Connection and path parameters for one remote server bootstrap run.
pub struct RemoteSetupConfig {
    pub connection_string: String,
    pub ssh_port: Option<u16>,
    pub identity_key_path: Option<String>,
    pub remote_path: String,
    pub server_port: u16,
}

pub fn start_remote_setup<R: tauri::Runtime + 'static>(
    app: tauri::AppHandle<R>,
    event_sink: std::sync::Arc<dyn EventSink>,
    runtime_handle: tokio::runtime::Handle,
    config: RemoteSetupConfig,
) -> Result<(), String> {
    let RemoteSetupConfig {
        connection_string,
        ssh_port,
        identity_key_path,
        remote_path,
        server_port,
    } = config;
    if REMOTE_SETUP_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("Remote server setup is already in progress".to_string());
    }

    log::info!(
        "[SetupRemote] Triggering remote server setup. connection_string={}, remote_path={}, server_port={}",
        connection_string,
        remote_path,
        server_port
    );

    let script_path = match resolve_setup_script(&app) {
        Ok(p) => p,
        Err(e) => {
            REMOTE_SETUP_RUNNING.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };

    runtime_handle.spawn(run_remote_ssh_task(
        event_sink,
        script_path,
        connection_string,
        ssh_port,
        identity_key_path,
        remote_path,
        server_port,
    ));

    Ok(())
}
