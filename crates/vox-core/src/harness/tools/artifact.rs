use std::path::PathBuf;

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};
use turso::Connection;

use super::{
    file_ops::{resolve_and_lock, write_atomic},
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::{
    core::{
        events::{
            ArtifactReadyPayload, IpcEvent, PipelineMode, SessionArtifactSummary,
            ToolActivityPayload,
        },
        state::AppWindow,
    },
    harness::current_timestamp_ms,
    persistence::artifacts::{
        fetch_artifact_by_id, fetch_session_artifacts, insert_artifact, update_artifact,
    },
};

const DEFAULT_KIND: &str = "report";
const VALID_KINDS: &[&str] = &["report", "plan", "document"];

/// Built-in tool that creates, updates, reads, and lists durable Markdown artifacts.
pub struct ArtifactTool;

impl ArtifactTool {
    fn artifact_dir(session_id: i64, paths: &crate::utils::paths::VoxPaths) -> PathBuf {
        paths.brain_artifacts_dir(session_id)
    }

    async fn ensure_dir(
        session_id: i64,
        paths: &crate::utils::paths::VoxPaths,
    ) -> Result<PathBuf, ToolError> {
        let dir = Self::artifact_dir(session_id, paths);
        tokio::fs::create_dir_all(&dir).await.map_err(io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).await;
        }
        Ok(dir)
    }

    fn validate_kind(kind: &str) -> Result<&str, ToolError> {
        if VALID_KINDS.contains(&kind) {
            Ok(kind)
        } else {
            Err(ToolError::InvalidArguments(format!(
                "'kind' must be one of {VALID_KINDS:?}, got '{kind}'"
            )))
        }
    }

    async fn create(ctx: &ToolExecutionContext, args: &Value) -> Result<ToolResult, ToolError> {
        let title = required_str(args, "title")?;
        let content = required_str(args, "content")?;
        let kind = Self::validate_kind(
            args.get("kind")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_KIND),
        )?;
        let now = current_timestamp_ms() as i64;
        let artifact_id = format!("art_{}_{}", ctx.session_id, uuid::Uuid::new_v4());
        let filename = format!("{artifact_id}.md");

        let dir = Self::ensure_dir(ctx.session_id, &ctx.app_state.paths).await?;
        let artifact_path = dir.join(&filename);
        let (target, _guard) = resolve_and_lock(&ctx.app_state, &artifact_path).await;
        write_atomic(&target, content).await?;

        let summary = SessionArtifactSummary {
            artifact_id,
            session_id: ctx.session_id,
            turn_id: ctx.turn_id as i64,
            call_id: Some(ctx.call_id.clone()).filter(|call| !call.is_empty()),
            title: title.to_string(),
            kind: kind.to_string(),
            filename,
            version: 1,
            byte_size: content.len() as i64,
            created_at: now,
            updated_at: now,
        };

        let conn = ctx
            .app_state
            .db
            .connect()
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;
        insert_artifact(&conn, &summary)
            .await
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;

        emit_artifact_ready(ctx, &summary);

        Ok(ToolResult::new(format!(
            "Created artifact '{}' ({})",
            summary.title, summary.artifact_id
        )))
    }

    async fn update(ctx: &ToolExecutionContext, args: &Value) -> Result<ToolResult, ToolError> {
        let artifact_id = required_str(args, "artifact_id")?;
        let content = required_str(args, "content")?;
        let conn = ctx
            .app_state
            .db
            .connect()
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;

        let located = Self::load_owned(&conn, artifact_id, ctx.session_id).await?;
        let dir = Self::ensure_dir(ctx.session_id, &ctx.app_state.paths).await?;
        let artifact_path = dir.join(&located.filename);
        let (target, _guard) = resolve_and_lock(&ctx.app_state, &artifact_path).await;

        // Re-fetch under the lock so concurrent updates cannot collide on version + 1.
        let existing = Self::load_owned(&conn, artifact_id, ctx.session_id).await?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&existing.title);
        let kind = Self::validate_kind(
            args.get("kind")
                .and_then(Value::as_str)
                .unwrap_or(&existing.kind),
        )?;
        let now = current_timestamp_ms() as i64;
        let version = existing.version + 1;

        write_atomic(&target, content).await?;

        update_artifact(
            &conn,
            artifact_id,
            title,
            kind,
            version,
            content.len() as i64,
            now,
        )
        .await
        .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;

        let summary = SessionArtifactSummary {
            title: title.to_string(),
            kind: kind.to_string(),
            version,
            byte_size: content.len() as i64,
            updated_at: now,
            ..existing
        };
        emit_artifact_ready(ctx, &summary);

        Ok(ToolResult::new(format!(
            "Updated artifact '{}' to version {}",
            title, version
        )))
    }

    async fn read(ctx: &ToolExecutionContext, args: &Value) -> Result<ToolResult, ToolError> {
        let artifact_id = required_str(args, "artifact_id")?;
        let conn = ctx
            .app_state
            .db
            .connect()
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;
        let summary = Self::load_owned(&conn, artifact_id, ctx.session_id).await?;

        let artifact_path =
            Self::artifact_dir(ctx.session_id, &ctx.app_state.paths).join(&summary.filename);
        let _guard = ctx.app_state.file_locks.read_lock(&artifact_path).await;
        let content = tokio::fs::read_to_string(&artifact_path)
            .await
            .map_err(io_error)?;
        Ok(ToolResult::new(content))
    }

    async fn list(ctx: &ToolExecutionContext) -> Result<ToolResult, ToolError> {
        let conn = ctx
            .app_state
            .db
            .connect()
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;
        let artifacts = fetch_session_artifacts(&conn, ctx.session_id)
            .await
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?;

        if artifacts.is_empty() {
            return Ok(ToolResult::new("No artifacts in this session."));
        }
        let listing = artifacts
            .iter()
            .map(|artifact| {
                format!(
                    "- {} [{}] ({}, v{})",
                    artifact.title, artifact.artifact_id, artifact.kind, artifact.version
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolResult::new(listing))
    }

    /// Loads an artifact only when it belongs to `session_id` (ownership check).
    async fn load_owned(
        conn: &Connection,
        artifact_id: &str,
        session_id: i64,
    ) -> Result<SessionArtifactSummary, ToolError> {
        fetch_artifact_by_id(conn, artifact_id)
            .await
            .map_err(|error| ToolError::ExecutionFailed(error.to_string()))?
            .filter(|artifact| artifact.session_id == session_id)
            .ok_or_else(|| {
                ToolError::ExecutionFailed(format!("artifact '{artifact_id}' not found"))
            })
    }
}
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
        "Creates, updates, reads, or lists durable Markdown artifacts for this session. Always use this for detailed reports, deep analyses, plans, and long structured outputs instead of answering with the full text; then summarize the result briefly in your reply."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "update", "read", "list"],
                    "description": "create: save a new artifact (requires title and content). update: replace the content of an existing artifact (requires artifact_id and content; title and kind optional). read: return an existing artifact's content (requires artifact_id). list: list this session's artifacts with their ids."
                },
                "artifact_id": { "type": "string", "description": "Id of an existing artifact. Required for update and read; obtained from create or list." },
                "title": { "type": "string", "description": "Artifact title. Required for create; optional replacement title for update." },
                "kind": { "type": "string", "enum": ["report", "plan", "document"], "description": "Artifact category for create (default report) and update." },
                "content": { "type": "string", "description": "Full Markdown content. Required for create and update." }
            },
            "required": ["action"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            match args.get("action").and_then(Value::as_str) {
                Some("create") => Self::create(ctx, &args).await,
                Some("update") => Self::update(ctx, &args).await,
                Some("read") => Self::read(ctx, &args).await,
                Some("list") => Self::list(ctx).await,
                other => Err(ToolError::InvalidArguments(format!(
                    "'action' must be create|update|read|list, got {other:?}"
                ))),
            }
        }
        .boxed()
    }
}

fn emit_artifact_ready(ctx: &ToolExecutionContext, summary: &SessionArtifactSummary) {
    let Some(emitter) = &ctx.emitter else {
        return;
    };
    let payload = ToolActivityPayload::ArtifactReady(ArtifactReadyPayload {
        turn_id: ctx.turn_id,
        call_id: ctx.call_id.clone(),
        artifact: summary.clone(),
    });
    if let Err(e) = emitter.emit_to(AppWindow::Main, IpcEvent::ToolActivity(payload)) {
        log::warn!("[ArtifactTool] Failed to emit ArtifactReady: {}", e);
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments(format!("missing '{key}'")))
}

fn io_error(error: std::io::Error) -> ToolError {
    ToolError::ExecutionFailed(error.to_string())
}
