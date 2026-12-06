use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

/// Built-in tool that creates, updates, reads, and lists durable Markdown artifacts.
pub struct ArtifactTool;

impl ToolDefinition for ArtifactTool {
    fn name(&self) -> &str {
        "artifact"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Creates, updates, reads, or lists durable Markdown artifacts for this session."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "update", "read", "list"]
                },
                "artifact_id": { "type": "string" },
                "title": { "type": "string" },
                "kind": { "type": "string", "enum": ["report", "plan", "document"] },
                "content": { "type": "string" }
            },
            "required": ["action"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move { unimplemented!("ArtifactTool lands in Batch 2") }.boxed()
    }
}
