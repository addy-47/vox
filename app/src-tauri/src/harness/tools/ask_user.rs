use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

/// Built-in tool that suspends the active turn to collect structured user answers.
pub struct AskUserTool;

impl ToolDefinition for AskUserTool {
    fn name(&self) -> &str {
        "ask_user"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::Modular
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn handles_own_timeout(&self) -> bool {
        true
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Asks the user one to three questions and waits for their answers."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "maxItems": 3,
                    "items": {
                        "type": "object",
                        "properties": {
                            "header": { "type": "string", "maxLength": 30 },
                            "question": { "type": "string" },
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string" },
                                        "description": { "type": "string" }
                                    },
                                    "required": ["label"]
                                }
                            },
                            "multiple": { "type": "boolean" }
                        },
                        "required": ["header", "question"]
                    }
                }
            },
            "required": ["questions"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move { unimplemented!("AskUserTool lands in Batch 2") }.boxed()
    }
}
