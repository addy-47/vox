use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::{
    core::events::PipelineMode,
    persistence::{sessions::PLACEHOLDER_SESSION_TITLE_UNTITLED, PersistenceEvent},
};

const TITLE_ACK_TIMEOUT: Duration = Duration::from_secs(2);

/// Outcome of a title write request.
enum TitleOutcome {
    Applied,
    Ignored,
}

/// Built-in tool that assigns a concise title to initialize a conversation session.
pub struct SetTitleTool;

impl ToolDefinition for SetTitleTool {
    fn name(&self) -> &str {
        "set_title"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Assigns a concise 3 to 5 word title summarizing the user's intent to initialize this new conversation session."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "A concise, descriptive 3-5 word title summarizing the user's initial query."
                }
            },
            "required": ["title"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(PLACEHOLDER_SESSION_TITLE_UNTITLED)
                .trim()
                .to_string();

            if title.is_empty() {
                return Err(ToolError::InvalidArguments(
                    "Parameter 'title' must be a non-empty string".to_string(),
                ));
            }

            match apply_session_title(&title, ctx).await? {
                TitleOutcome::Applied => {
                    Ok(ToolResult::new(format!("Session title set to '{}'", title)))
                }
                TitleOutcome::Ignored => Ok(ToolResult::new(
                    json!({
                        "status": "ignored",
                        "message": "Session title has already been set and is locked for this session."
                    })
                    .to_string(),
                )),
            }
        }
        .boxed()
    }
}

/// Executes the compare-and-set title write and reports whether it applied.
async fn apply_session_title(
    title: &str,
    ctx: &ToolExecutionContext,
) -> Result<TitleOutcome, ToolError> {
    let is_private = ctx
        .app_state
        .telemetry
        .is_private_mode
        .load(std::sync::atomic::Ordering::Relaxed);
    if is_private {
        log::info!(
            "[SetTitle] Private mode active; skipping session title DB write for session {}",
            ctx.session_id
        );
        return Ok(TitleOutcome::Applied);
    }

    let persist_tx = ctx.app_state.persist_tx.lock().clone();
    let Some(tx) = persist_tx else {
        log::warn!(
            "[SetTitle] No persistence worker; title not set for session {}",
            ctx.session_id
        );
        return Ok(TitleOutcome::Applied);
    };

    let (ack_tx, ack_rx) = crossbeam_channel::bounded::<u64>(1);
    tx.try_send(PersistenceEvent::SetSessionTitle {
        session_id: ctx.session_id,
        title: title.to_string(),
        ack: ack_tx,
    })
    .map_err(|e| ToolError::ExecutionFailed(format!("Persistence queue error: {}", e)))?;

    let affected = tokio::task::spawn_blocking(move || ack_rx.recv_timeout(TITLE_ACK_TIMEOUT))
        .await
        .map_err(|e| ToolError::ExecutionFailed(format!("Title ack task failed: {}", e)))?;

    match affected {
        Ok(0) => {
            log::info!(
                "[SetTitle] Session {} already titled; CAS suppressed '{}'",
                ctx.session_id,
                title
            );
            Ok(TitleOutcome::Ignored)
        }
        Ok(_) => {
            if let Some(ref notify_cb) = ctx.on_sessions_changed {
                notify_cb();
            }
            log::info!(
                "[SetTitle] Set title for session {} to '{}'",
                ctx.session_id,
                title
            );
            Ok(TitleOutcome::Applied)
        }
        Err(e) => Err(ToolError::ExecutionFailed(format!(
            "Title write not acknowledged: {}",
            e
        ))),
    }
}
