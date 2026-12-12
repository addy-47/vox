use std::path::Path;

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    file_ops::{resolve_and_lock, write_atomic},
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

/// Built-in tool that writes a file atomically, preserving symlinks and POSIX mode.
pub struct WriteFileTool;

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
        "Writes the complete content to a file, creating missing parent directories and overwriting any existing file. Use edit_file for partial changes to an existing file; use this only for new files or full rewrites."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the file to create or overwrite, absolute or relative to the working directory." },
                "content": { "type": "string", "description": "The complete new file content. The previous content is replaced entirely." }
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

            let (target, _guard) = resolve_and_lock(&ctx.app_state, Path::new(path)).await;
            write_atomic(&target, content).await?;

            Ok(ToolResult::new(format!(
                "Wrote {} bytes to {}",
                content.len(),
                target.display()
            )))
        }
        .boxed()
    }
}
