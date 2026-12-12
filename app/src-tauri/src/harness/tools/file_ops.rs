use std::path::{Path, PathBuf};

use tokio::sync::OwnedRwLockWriteGuard;

use super::ToolError;
use crate::core::state::AppState;

/// Resolves the real write target of `path`, following an existing symlink.
///
/// Locking and renaming must both use this resolved path so a symlink and its
/// target share one lock and the symlink itself is preserved.
pub(crate) fn resolve_target(path: &Path) -> PathBuf {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    }
}

/// Resolves `path` and holds its exclusive write lock until the guard drops.
pub(crate) async fn resolve_and_lock(
    state: &AppState,
    path: &Path,
) -> (PathBuf, OwnedRwLockWriteGuard<()>) {
    let target = resolve_target(path);
    let guard = state.file_locks.write_lock(&target).await;
    (target, guard)
}

/// Writes `content` to a sibling temp file and atomically renames it onto `target`.
///
/// The existing POSIX mode is preserved across the rename.
pub(crate) async fn write_atomic(target: &Path, content: &str) -> Result<(), ToolError> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }
    }

    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".{}.{}.tmp", file_name, uuid::Uuid::new_v4()));

    tokio::fs::write(&tmp, content).await.map_err(io_error)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(target) {
            let permissions = std::fs::Permissions::from_mode(metadata.permissions().mode());
            let _ = tokio::fs::set_permissions(&tmp, permissions).await;
        }
    }

    tokio::fs::rename(&tmp, target).await.map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        io_error(error)
    })
}

fn io_error(error: std::io::Error) -> ToolError {
    ToolError::ExecutionFailed(error.to_string())
}
