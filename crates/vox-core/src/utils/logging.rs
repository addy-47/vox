use std::{
    fs::{create_dir_all, metadata, read_dir, remove_file},
    path::{Path, PathBuf},
};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

/// Initializes the tracing-based logging system.
///
/// Logging is process-global: the first successful call installs the
/// subscriber and wins. Repeat calls (multi-boot processes: tests and
/// future embedded hosts) are tolerated no-ops for installation —
/// they return a sink-backed guard whose drop-flush does nothing —
/// while directory creation and old-log cleanup still run (both are
/// idempotent).
pub fn init(log_dir: PathBuf) -> WorkerGuard {
    let dir_error = create_dir_all(&log_dir).err().map(|e| e.to_string());
    let log_dir_display = format!("{log_dir:?}");

    cleanup_old_logs(&log_dir, 5);

    let file_appender = tracing_appender::rolling::daily(log_dir, "vox.log");

    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let installed = tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new("info,ort=warn,onnxruntime=warn,sherpa_onnx=warn,ort_sys=warn,onnx=warn,turso=warn,cpal=warn")
        }))
        .with(fmt::layer().with_writer(std::io::stderr).with_ansi(true).with_target(false))
        .with(
            fmt::layer()
                .json()
                .with_writer(non_blocking)
                .with_ansi(false)
                .with_target(true)
                .with_thread_ids(true),
        )
        .try_init();

    let guard = match installed {
        Ok(()) => {
            log::info!("[Logging] Tracing initialized (Non-blocking, daily rolling).");
            guard
        }
        Err(_) => {
            let (sink_writer, sink_guard) = tracing_appender::non_blocking(std::io::sink());
            drop(sink_writer);
            sink_guard
        }
    };

    if let Some(e) = dir_error {
        log::error!(
            "[Logging] Failed to create log directory {}: {}",
            log_dir_display,
            e
        );
    }

    guard
}

fn cleanup_old_logs(log_dir: &Path, max_files: usize) {
    let mut files = match read_dir(log_dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .filter_map(|e| {
                let path = e.path();
                let meta = metadata(&path).ok()?;
                let modified = meta.modified().ok()?;
                Some((path, modified))
            })
            .collect::<Vec<_>>(),
        Err(_) => return,
    };

    if files.len() > max_files {
        files.sort_by_key(|&(_, m)| m);

        let to_delete = files.len() - max_files;
        for (path, _) in files.iter().take(to_delete) {
            if let Err(e) = remove_file(path) {
                log::debug!("[Logging] Old log deletion notice for {:?}: {}", path, e);
            }
        }
    }
}
