use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

/// Built-in tool that reads a bounded, line-numbered window of a text file.
pub struct ReadFileTool;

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
        "Reads a line-numbered window of a text file."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path to read." },
                "offset": { "type": "integer", "minimum": 1, "description": "1-based first line. Defaults to 1." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Maximum lines to return. Defaults to 500." }
            },
            "required": ["path"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move { unimplemented!("ReadFileTool lands in Batch 2") }.boxed()
    }
}
