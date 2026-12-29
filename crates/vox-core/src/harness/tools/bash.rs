use std::{path::Path, time::Duration};

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::{
    core::events::{PipelineMode, TaskStatus},
    services::tasks::PromotionOutcome,
};

/// Wait before a running command is promoted to a managed background task.
const DEFAULT_ASYNC_AFTER_MS: u64 = 5_000;
const MIN_ASYNC_AFTER_MS: u64 = 200;
const MAX_ASYNC_AFTER_MS: u64 = 120_000;

/// Soft-guidance label fallback (tools-spec §4): used when the model omits
/// `description`; long labels are truncated for task/UI display only.
const DEFAULT_DESCRIPTION_LABEL: &str = "Run command";
const MAX_DESCRIPTION_LABEL_CHARS: usize = 80;

/// Built-in tool that executes OS shell commands in an isolated process group.
pub struct BashTool;

impl ToolDefinition for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::TailHeavy { tail_ratio: 0.8 }
    }

    fn handles_own_timeout(&self) -> bool {
        true
    }

    fn supports_background_promotion(&self) -> bool {
        true
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Executes one shell command line in an isolated child process group and returns its combined output. Use for running programs, inspecting the system, and file operations that have no dedicated tool. Long-running commands promote to a managed background task after async_after_ms."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The exact shell command line string to execute."
                },
                "description": {
                    "type": "string",
                    "description": "Short 1-line human-readable label for the activity timeline, such as 'Run workspace tests'. Optional; defaults to 'Run command'."
                },
                "async_after_ms": {
                    "type": "integer",
                    "description": "Milliseconds to wait before promoting the command to a background task. Defaults to 5000; allowed range 200-120000.",
                    "minimum": MIN_ASYNC_AFTER_MS,
                    "maximum": MAX_ASYNC_AFTER_MS
                }
            },
            "required": ["command"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            if command.is_empty() {
                return Err(ToolError::InvalidArguments(
                    "Parameter 'command' must be a non-empty string".to_string(),
                ));
            }

            // Soft guidance only (tools-spec §4, ISS-04): any non-empty label
            // is accepted; blank/missing falls back, long labels truncate for
            // display. Never hard-reject a runnable command over its label.
            let raw_description = args
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let description: String = if raw_description.is_empty() {
                DEFAULT_DESCRIPTION_LABEL.to_string()
            } else if raw_description.chars().count() > MAX_DESCRIPTION_LABEL_CHARS {
                let cut = raw_description.floor_char_boundary(
                    raw_description
                        .char_indices()
                        .nth(MAX_DESCRIPTION_LABEL_CHARS)
                        .map(|(idx, _)| idx)
                        .unwrap_or(raw_description.len()),
                );
                format!("{}…", &raw_description[..cut])
            } else {
                raw_description.to_string()
            };

            let async_after_ms = match args.get("async_after_ms") {
                None => DEFAULT_ASYNC_AFTER_MS,
                Some(value) => match value.as_u64() {
                    Some(ms) if (MIN_ASYNC_AFTER_MS..=MAX_ASYNC_AFTER_MS).contains(&ms) => ms,
                    _ => {
                        return Err(ToolError::InvalidArguments(format!(
                            "Parameter 'async_after_ms' must be an integer in {MIN_ASYNC_AFTER_MS}..={MAX_ASYNC_AFTER_MS}"
                        )))
                    }
                },
            };

            let handle = ctx
                .app_state
                .tasks
                .spawn_supervised_task(
                    &ctx.app_state.runtime_handle,
                    &ctx.app_state.paths,
                    ctx.session_id,
                    Some(ctx.call_id.clone()),
                    command.clone(),
                    description.to_string(),
                )
                .map_err(|e| ToolError::ExecutionFailed(format!("Failed to spawn task: {}", e)))?;

            let timeout_duration = Duration::from_millis(async_after_ms);

            let mut completion_rx = handle.completion_rx;
            let task_id = handle.task_id;
            let log_path = handle.log_path;

            tokio::select! {
                _ = ctx.cancel.cancelled() => {
                    log::info!("[BashTool] Turn cancelled; terminating process group for task {}", task_id);
                    let _ = ctx.app_state.tasks.kill_task(&task_id).await;
                    Err(ToolError::Cancelled)
                }
                status_res = &mut completion_rx => {
                    match status_res {
                        Ok(status) => {
                            if !matches!(status, TaskStatus::Killed { .. }) {
                                ctx.app_state.tasks.prune_unpromoted(&task_id);
                            }
                            terminal_result(ctx, &status, &log_path).await
                        }
                        Err(_) => {
                            ctx.app_state.tasks.prune_unpromoted(&task_id);
                            Err(ToolError::ExecutionFailed(
                                "Execution channel closed unexpectedly".to_string(),
                            ))
                        }
                    }
                }
                _ = tokio::time::sleep(timeout_duration) => {
                    log::info!(
                        "[BashTool] Exceeded {:?}; auto-promoting task {}",
                        timeout_duration,
                        task_id
                    );
                    let message = "Process running in background. Use manage_task to monitor or kill.";

                    match ctx.app_state.tasks.mark_promoted(&task_id).await {
                        PromotionOutcome::Promoted => {
                            let payload = json!({
                                "status": "running_in_background",
                                "task_id": task_id.clone(),
                                "command": command,
                                "log_path": log_path.to_string_lossy(),
                                "message": message
                            });
                            // The timeline expander reads metadata.taskId to fetch the log tail.
                            Ok(ToolResult::backgrounded(payload.to_string())
                                .with_metadata(json!({ "taskId": task_id })))
                        }
                        PromotionOutcome::AlreadyFinished(status) => {
                            ctx.app_state.tasks.prune_unpromoted(&task_id);
                            terminal_result(ctx, &status, &log_path).await
                        }
                        PromotionOutcome::Gone => Err(ToolError::ExecutionFailed(
                            "Task is no longer running".to_string(),
                        )),
                    }
                }
            }
        }
        .boxed()
    }
}

/// Formats a supervised child's terminal status as the tool observation.
async fn terminal_result(
    ctx: &ToolExecutionContext,
    status: &TaskStatus,
    log_path: &Path,
) -> Result<ToolResult, ToolError> {
    match status {
        TaskStatus::Completed { exit_code, .. } => {
            let tail = ctx
                .app_state
                .tasks
                .read_log_tail(log_path, 50)
                .await
                .unwrap_or_default();
            if *exit_code == 0 {
                Ok(ToolResult::new(format!("Exit code: 0\nOutput:\n{}", tail)))
            } else {
                Err(ToolError::ExecutionFailed(format!(
                    "Exit code: {}\nOutput:\n{}",
                    exit_code, tail
                )))
            }
        }
        TaskStatus::Failed { error, .. } => Err(ToolError::ExecutionFailed(format!(
            "Execution failed: {}",
            error
        ))),
        TaskStatus::Killed { .. } => Err(ToolError::ExecutionFailed(
            "Process was terminated".to_string(),
        )),
        TaskStatus::Running { .. } => Err(ToolError::ExecutionFailed(
            "Task is still running".to_string(),
        )),
    }
}
