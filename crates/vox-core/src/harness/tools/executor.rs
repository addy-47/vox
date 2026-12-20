use std::{sync::Arc, time::Instant};

use futures_util::stream::{FuturesUnordered, StreamExt};

use super::{registry::ToolRegistry, ToolDefinition, ToolExecutionContext, ToolResult};
use crate::{
    core::{
        events::{
            ActivityCallStatus, ActivityCallSummary, CallFinishedPayload, CallStartedPayload,
            IpcEvent, PipelineMode, StepGroupStartedPayload, ToolActivityPayload,
        },
        state::AppWindow,
    },
    harness::TOOL_EXECUTION_TIMEOUT,
    services::llm::CanonicalToolCall,
};

const SKIPPED_AFTER_QUESTION: &str = "Tool execution skipped due to user interaction suspension";
const CANCELLED: &str = "Tool execution cancelled";

/// Outcome record of a single executed tool invocation.
#[derive(Debug, Clone)]
pub struct ToolExecutionOutcome {
    pub call_id: String,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub result: ToolResult,
    pub is_error: bool,
    pub duration_ms: u64,
    pub truncated: bool,
    pub spillover_path: Option<String>,
    pub status: ActivityCallStatus,
    pub metadata: Option<serde_json::Value>,
}

/// Runtime executor for invoking cognitive tools under isolation and persistence guarantees.
pub struct ToolExecutor;

impl ToolExecutor {
    /// Executes a single canonical tool call against the registry with timeout and metrics.
    pub async fn execute_tool(
        registry: &ToolRegistry,
        mode: PipelineMode,
        call: CanonicalToolCall,
        mut ctx: ToolExecutionContext,
    ) -> ToolExecutionOutcome {
        let start = Instant::now();
        ctx.app_state.turn_metrics.record_tool_start(&call.name);
        let tool = match registry.get(&call.name) {
            Some(t) => t,
            None => {
                log::warn!("[ToolExecutor] Tool '{}' not found in registry", call.name);
                let duration_ms = start.elapsed().as_millis() as u64;
                ctx.app_state
                    .turn_metrics
                    .record_tool_finish(duration_ms, true);
                let err_msg = format!("Tool '{}' not found in registry", call.name);
                return ToolExecutionOutcome {
                    call_id: call.id,
                    tool_name: call.name,
                    arguments: call.arguments,
                    result: ToolResult::new(err_msg),
                    is_error: true,
                    duration_ms,
                    truncated: false,
                    spillover_path: None,
                    status: ActivityCallStatus::Failed,
                    metadata: None,
                };
            }
        };

        if !tool.domain().matches(mode) {
            log::warn!(
                "[ToolExecutor] Tool '{}' does not support pipeline mode {:?}",
                call.name,
                mode
            );
            let duration_ms = start.elapsed().as_millis() as u64;
            ctx.app_state
                .turn_metrics
                .record_tool_finish(duration_ms, true);
            let err_msg = format!(
                "Tool '{}' does not support pipeline mode {:?}",
                call.name, mode
            );
            return ToolExecutionOutcome {
                call_id: call.id,
                tool_name: call.name,
                arguments: call.arguments,
                result: ToolResult::new(err_msg),
                is_error: true,
                duration_ms,
                truncated: false,
                spillover_path: None,
                status: ActivityCallStatus::Failed,
                metadata: None,
            };
        }

        ctx.call_id = call.id.clone();
        let (mut result, is_error, status) = run_with_guards(&tool, mode, &call, &ctx).await;
        let duration_ms = start.elapsed().as_millis() as u64;

        let max_tokens = ctx.max_observation_tokens.unwrap_or(2000);
        let (preview_content, truncated, spillover_path) =
            crate::harness::stages::truncation::TruncationStage::apply(
                ctx.session_id,
                &ctx.app_state.paths,
                &call.id,
                &call.name,
                &result.content,
                max_tokens,
                tool.truncation_policy(),
            );
        result.content = preview_content;
        result.truncated = truncated;
        result.spillover_path = spillover_path.clone();

        ctx.app_state
            .turn_metrics
            .record_tool_finish(duration_ms, is_error);

        log::info!(
            "[ToolExecutor] Executed {} (mode: {:?}) in {}ms (is_error: {}, status: {:?}, truncated: {})",
            call.name,
            mode,
            duration_ms,
            is_error,
            status,
            truncated
        );

        ToolExecutionOutcome {
            call_id: call.id,
            tool_name: call.name,
            arguments: call.arguments,
            metadata: result.metadata.clone(),
            result,
            is_error,
            duration_ms,
            truncated,
            spillover_path,
            status,
        }
    }

    /// Executes a batch of canonical tool calls concurrently, preserving declaration order.
    ///
    /// An `ask_user` call is located before dispatch: preceding calls run concurrently,
    /// `ask_user` runs alone, and trailing calls are synthesized as skipped without
    /// ever being spawned (`RULE-HARN-11B` bijection).
    pub async fn execute_batch(
        registry: &ToolRegistry,
        mode: PipelineMode,
        calls: Vec<CanonicalToolCall>,
        base_ctx: &ToolExecutionContext,
    ) -> Vec<ToolExecutionOutcome> {
        let total = calls.len();
        let mut slots: Vec<Option<ToolExecutionOutcome>> = (0..total).map(|_| None).collect();
        let group_id = base_ctx.step_id.clone();

        emit_step_group_started(base_ctx, &group_id, &calls);

        match calls.iter().position(|call| call.name == "ask_user") {
            None => {
                let results = run_concurrent(registry, mode, calls, base_ctx, &group_id).await;
                for (index, outcome) in results.into_iter().enumerate() {
                    slots[index] = Some(outcome);
                }
            }
            Some(ask_index) => {
                let (prefix, rest) = calls.split_at(ask_index);
                let prefix_results =
                    run_concurrent(registry, mode, prefix.to_vec(), base_ctx, &group_id).await;
                for (index, outcome) in prefix_results.into_iter().enumerate() {
                    slots[index] = Some(outcome);
                }

                let cancelled = base_ctx.cancel.is_cancelled();
                emit_call_started(base_ctx, &group_id, &rest[0]);
                let ask_outcome = if cancelled {
                    synthesize_outcome(&rest[0], CANCELLED, ActivityCallStatus::Cancelled)
                } else {
                    Self::execute_tool(registry, mode, rest[0].clone(), base_ctx.clone()).await
                };
                emit_call_finished(base_ctx, &ask_outcome);
                slots[ask_index] = Some(ask_outcome);

                for (offset, call) in rest.iter().skip(1).enumerate() {
                    let (message, status) = if cancelled {
                        (CANCELLED, ActivityCallStatus::Cancelled)
                    } else {
                        (SKIPPED_AFTER_QUESTION, ActivityCallStatus::Failed)
                    };
                    let outcome = synthesize_outcome(call, message, status);
                    emit_call_finished(base_ctx, &outcome);
                    slots[ask_index + 1 + offset] = Some(outcome);
                }
            }
        }

        slots.into_iter().flatten().collect()
    }
}

/// Executes `calls` concurrently, emitting start/finish activity per call as it completes.
async fn run_concurrent(
    registry: &ToolRegistry,
    mode: PipelineMode,
    calls: Vec<CanonicalToolCall>,
    base_ctx: &ToolExecutionContext,
    group_id: &str,
) -> Vec<ToolExecutionOutcome> {
    let count = calls.len();
    let mut pending = FuturesUnordered::new();

    for (index, call) in calls.into_iter().enumerate() {
        emit_call_started(base_ctx, group_id, &call);
        let ctx = base_ctx.clone();
        pending.push(async move {
            (
                index,
                ToolExecutor::execute_tool(registry, mode, call, ctx).await,
            )
        });
    }

    let mut slots: Vec<Option<ToolExecutionOutcome>> = (0..count).map(|_| None).collect();
    while let Some((index, outcome)) = pending.next().await {
        emit_call_finished(base_ctx, &outcome);
        slots[index] = Some(outcome);
    }
    slots.into_iter().flatten().collect()
}

/// Builds a non-executed outcome for calls cancelled or skipped by the `ask_user` gate.
fn synthesize_outcome(
    call: &CanonicalToolCall,
    message: &str,
    status: ActivityCallStatus,
) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        arguments: call.arguments.clone(),
        result: ToolResult::new(message),
        is_error: true,
        duration_ms: 0,
        truncated: false,
        spillover_path: None,
        status,
        metadata: None,
    }
}

/// Emits `StepGroupStarted` for the batch when an emitter is attached.
fn emit_step_group_started(
    ctx: &ToolExecutionContext,
    group_id: &str,
    calls: &[CanonicalToolCall],
) {
    let summaries = calls
        .iter()
        .map(|call| ActivityCallSummary {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            status: ActivityCallStatus::Pending,
            parallel_group_id: Some(group_id.to_string()),
            output_preview: None,
            error: None,
            duration_ms: 0,
            metadata: None,
        })
        .collect();
    emit_activity(
        ctx,
        ToolActivityPayload::StepGroupStarted(StepGroupStartedPayload {
            turn_id: ctx.turn_id,
            step_index: ctx.step_index,
            group_id: group_id.to_string(),
            calls: summaries,
        }),
    );
}

/// Extracts the model-provided activity label from a tool call's arguments.
pub(crate) fn tool_activity_description(
    tool_name: &str,
    args: &serde_json::Value,
) -> Option<String> {
    if tool_name != "bash" {
        return None;
    }
    args.get("description")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map(str::to_string)
}

/// Emits `CallStarted` for one tool call.
fn emit_call_started(ctx: &ToolExecutionContext, group_id: &str, call: &CanonicalToolCall) {
    emit_activity(
        ctx,
        ToolActivityPayload::CallStarted(CallStartedPayload {
            turn_id: ctx.turn_id,
            step_index: ctx.step_index,
            group_id: group_id.to_string(),
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            args: call.arguments.clone(),
            description: tool_activity_description(&call.name, &call.arguments),
            started_at: crate::harness::current_timestamp_ms(),
        }),
    );
}

/// Emits `CallFinished` with the outcome's real status.
fn emit_call_finished(ctx: &ToolExecutionContext, outcome: &ToolExecutionOutcome) {
    emit_activity(
        ctx,
        ToolActivityPayload::CallFinished(CallFinishedPayload {
            turn_id: ctx.turn_id,
            step_index: ctx.step_index,
            call_id: outcome.call_id.clone(),
            status: outcome.status,
            duration_ms: outcome.duration_ms,
            summary: tool_activity_description(&outcome.tool_name, &outcome.arguments),
            output_preview: Some(outcome.result.content.clone()),
            spillover_path: outcome.spillover_path.clone(),
            error: outcome.is_error.then(|| outcome.result.content.clone()),
            metadata: outcome.metadata.clone(),
        }),
    );
}

/// Dispatches one activity payload to the emitter when present.
fn emit_activity(ctx: &ToolExecutionContext, payload: ToolActivityPayload) {
    let Some(emitter) = &ctx.emitter else {
        return;
    };
    if let Err(error) = emitter.emit_to(AppWindow::Main, IpcEvent::ToolActivity(payload)) {
        log::warn!("[ToolExecutor] Failed to emit tool_activity: {}", error);
    }
}

/// Executes a tool future with strict timeout and cancellation races.
async fn run_with_guards(
    tool: &Arc<dyn ToolDefinition>,
    mode: PipelineMode,
    call: &CanonicalToolCall,
    ctx: &ToolExecutionContext,
) -> (ToolResult, bool, ActivityCallStatus) {
    if tool.handles_own_timeout() {
        tokio::select! {
            _ = ctx.cancel.cancelled() => {
                log::info!("[ToolExecutor] Tool {} cancelled", call.name);
                (ToolResult::new(CANCELLED), true, ActivityCallStatus::Cancelled)
            }
            res = tool.execute(mode, call.arguments.clone(), ctx) => {
                match res {
                    Ok(result) => {
                        let status = result.status;
                        (result, false, status)
                    }
                    Err(err) => {
                        log::warn!("[ToolExecutor] Tool {} returned error: {}", call.name, err);
                        (ToolResult::new(err.to_string()), true, ActivityCallStatus::Failed)
                    }
                }
            }
        }
    } else {
        tokio::select! {
            _ = ctx.cancel.cancelled() => {
                log::info!("[ToolExecutor] Tool {} cancelled", call.name);
                (ToolResult::new(CANCELLED), true, ActivityCallStatus::Cancelled)
            }
            res = tokio::time::timeout(TOOL_EXECUTION_TIMEOUT, tool.execute(mode, call.arguments.clone(), ctx)) => {
                match res {
                    Ok(Ok(result)) => {
                        let status = result.status;
                        (result, false, status)
                    }
                    Ok(Err(err)) => {
                        log::warn!("[ToolExecutor] Tool {} returned error: {}", call.name, err);
                        (ToolResult::new(err.to_string()), true, ActivityCallStatus::Failed)
                    }
                    Err(_) => {
                        log::warn!("[ToolExecutor] Tool {} timed out after {:?}", call.name, TOOL_EXECUTION_TIMEOUT);
                        (ToolResult::new(format!("Tool execution timed out after {:?}", TOOL_EXECUTION_TIMEOUT)), true, ActivityCallStatus::Failed)
                    }
                }
            }
        }
    }
}
