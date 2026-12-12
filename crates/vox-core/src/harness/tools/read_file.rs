use std::path::Path;

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

const DEFAULT_LIMIT: usize = 500;
const MAX_LIMIT: usize = 2000;
const MAX_OUTPUT_BYTES: usize = 50 * 1024;
const MAX_LINE_CHARS: usize = 2000;

/// Built-in tool that reads a bounded, line-numbered window of a text file.
pub struct ReadFileTool;

impl ReadFileTool {
    fn parse_usize(args: &Value, key: &str) -> Option<usize> {
        args.get(key)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
    }

    /// Renders the requested window with absolute line numbers and a pagination footer.
    fn render_window(content: &str, offset: usize, limit: usize) -> String {
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();

        if offset > total {
            return format!(
                "Offset {offset} is past the end of the file ({total} lines). Use offset=1 to start from the beginning."
            );
        }

        let start = offset - 1;
        let end = (start + limit).min(total);
        let mut rendered = String::new();
        let mut emitted_end = start;

        for (index, line) in lines[start..end].iter().enumerate() {
            let line_number = start + index + 1;
            let clipped = clamp_line(line);
            let entry = format!("{line_number}: {clipped}\n");
            if rendered.len() + entry.len() > MAX_OUTPUT_BYTES {
                break;
            }
            rendered.push_str(&entry);
            emitted_end = line_number;
        }

        if emitted_end < total {
            rendered.push_str(&format!(
                "(Showing lines {}-{} of {total}. Use offset={} to continue.)",
                start + 1,
                emitted_end,
                emitted_end + 1
            ));
        }

        rendered.trim_end_matches('\n').to_string()
    }
}

impl ToolDefinition for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Reads a text file and returns numbered lines. Use offset and limit to page through large files instead of reading the whole file at once."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the file to read, absolute or relative to the working directory." },
                "offset": { "type": "integer", "minimum": 1, "description": "1-based first line to return. Defaults to 1." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Maximum number of lines to return. Defaults to 500." }
            },
            "required": ["path"]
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
            let path = Path::new(path);
            let offset = Self::parse_usize(&args, "offset").unwrap_or(1).max(1);
            let limit = Self::parse_usize(&args, "limit")
                .unwrap_or(DEFAULT_LIMIT)
                .clamp(1, MAX_LIMIT);

            let _guard = ctx.app_state.file_locks.read_lock(path).await;

            if path.is_dir() {
                return Err(ToolError::ExecutionFailed(format!(
                    "Cannot read '{}': is a directory",
                    path.display()
                )));
            }

            let bytes = tokio::fs::read(path).await.map_err(|error| {
                ToolError::ExecutionFailed(format!("Failed to read '{}': {error}", path.display()))
            })?;

            if bytes.contains(&0) {
                return Err(ToolError::ExecutionFailed(format!(
                    "Cannot read '{}': binary file contains NUL bytes",
                    path.display()
                )));
            }

            let content = String::from_utf8(bytes).map_err(|_| {
                ToolError::ExecutionFailed(format!(
                    "Cannot read '{}': file is not valid UTF-8",
                    path.display()
                ))
            })?;

            Ok(ToolResult::new(Self::render_window(
                &content, offset, limit,
            )))
        }
        .boxed()
    }
}

/// Clamps an over-long line to keep one pathological line from dominating the window.
fn clamp_line(line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let mut clipped: String = line.chars().take(MAX_LINE_CHARS).collect();
    clipped.push('…');
    clipped
}
