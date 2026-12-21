use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::{
    core::events::PipelineMode,
    harness::skills::{split_frontmatter, SKILL_ASSET_DIRS},
};

/// Built-in tool exposing Tier 2 full skill instructions on demand.
pub struct LoadSkillTool;

impl ToolDefinition for LoadSkillTool {
    fn name(&self) -> &str {
        "load_skill"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Loads one skill listed in <available_skills>: returns its full instructions plus sibling references/ and scripts/ asset paths. Call it when the current task matches a skill name."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Skill name exactly as listed in <available_skills>."
                }
            },
            "required": ["name"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if name.is_empty() {
                return Err(ToolError::InvalidArguments(
                    "Parameter 'name' must be a non-empty string".to_string(),
                ));
            }

            let Some(skill) = ctx.skill_catalog.get(name) else {
                return Err(ToolError::InvalidArguments(format!(
                    "Unknown skill '{name}': not in the available skills catalog"
                )));
            };

            let content = tokio::fs::read_to_string(skill.skill_file())
                .await
                .map_err(|e| {
                    ToolError::ExecutionFailed(format!("Failed to read skill '{name}': {e}"))
                })?;
            let (_, body) = split_frontmatter(&content);

            let mut observation = format!(
                "<skill_content name=\"{}\">\n{}\n</skill_content>",
                skill.name,
                body.trim()
            );
            for asset in SKILL_ASSET_DIRS {
                let path = skill.dir.join(asset);
                if path.is_dir() {
                    observation.push_str(&format!("\n{asset}/: {}", path.display()));
                }
            }

            Ok(ToolResult::new(observation))
        }
        .boxed()
    }
}
