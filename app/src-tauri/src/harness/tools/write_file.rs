use std::path::{Path, PathBuf};

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

/// Built-in tool that writes a file atomically, preserving symlinks and POSIX mode.
pub struct WriteFileTool;

impl WriteFileTool {
    /// Resolves the real target of `path`, following an existing symlink.
    fn resolve_target(path: &Path) -> PathBuf {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
            }
            _ => path.to_path_buf(),
        }
    }

    /// Returns the current POSIX mode bits of `path`, when it already exists.
    #[cfg(unix)]
    fn existing_mode(path: &Path) -> Option<u32> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .ok()
            .map(|metadata| metadata.permissions().mode())
    }

    /// Writes `content` to a sibling temp file and atomically renames it into place.
    async fn write_atomic(target: &Path, content: &str) -> Result<(), ToolError> {
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(io_error)?;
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
        if let Some(mode) = Self::existing_mode(target) {
            use std::os::unix::fs::PermissionsExt;
            let permissions = std::fs::Permissions::from_mode(mode);
            let _ = tokio::fs::set_permissions(&tmp, permissions).await;
        }

        tokio::fs::rename(&tmp, target).await.map_err(|error| {
            let _ = std::fs::remove_file(&tmp);
            io_error(error)
        })
    }
}

impl ToolDefinition for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Writes content to a file, creating missing parent directories."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path to write." },
                "content": { "type": "string", "description": "Full file content." }
            },
            "required": ["path", "content"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::InvalidArguments("missing 'path'".to_string()))?;
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::InvalidArguments("missing 'content'".to_string()))?;

            let target = Self::resolve_target(Path::new(path));
            let _guard = ctx.app_state.file_locks.write_lock(&target).await;
            Self::write_atomic(&target, content).await?;

            Ok(ToolResult::new(format!(
                "Wrote {} bytes to {}",
                content.len(),
                target.display()
            )))
        }
        .boxed()
    }
}

fn io_error(error: std::io::Error) -> ToolError {
    ToolError::ExecutionFailed(error.to_string())
}
