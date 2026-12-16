use std::sync::Arc;

use anyhow::{anyhow, Result};
use tokio_util::sync::CancellationToken;
use turso::Connection;

use crate::{
    core::{
        defaults::DEFAULT_LLM_CONTEXT_WINDOW,
        events::{AlertSink, EventSink, IpcEvent, Severity},
        state::{AppState, InteractionState},
    },
    harness::{ChatMessage, PromptTag, Role},
    persistence::{
        compactions::{
            commit_compaction_output, fetch_latest_compaction_run, fetch_turns_for_compaction,
            record_compaction_finish, record_compaction_start,
        },
        models::get_model_parameters,
        notifications::{find_notification_by_group, resolve_notification_in_place},
        sessions::fetch_session_by_id,
        TurnRow, VoxDb,
    },
    services::{
        llm::{
            actor::create_llm_provider_from_llm_settings, LlmProvider, LlmProvidersConfig,
            LlmSettings, QWEN_MODEL_DIR, QWEN_MODEL_FILE,
        },
        memory::compaction::runner::run_compaction,
        notifications::{notify, Action, ActionPayload, NotificationCategory, NotificationParams},
    },
    utils::json::parse_unified_compaction_json,
};

/// Summary of a successfully executed compaction slice.
#[derive(Debug, Clone)]
pub struct CompactionExecutionSummary {
    pub session_id: i64,
    pub facts_enqueued: u32,
    pub session_context: String,
    pub from_turn_id: u32,
    pub to_turn_id: u32,
}

pub struct CompactionCoordinator;

impl CompactionCoordinator {
    /// Executes a compaction slice for a session, checking lock mutual exclusion and updating persistent state.
    pub async fn run_compaction_slice(
        state: &Arc<AppState>,
        session_id: i64,
        trigger_kind: &str,
        cancel_token: Option<&CancellationToken>,
    ) -> Result<Option<CompactionExecutionSummary>> {
        if trigger_kind == "soft" {
            let current_state = state.pipeline.state();
            if current_state != InteractionState::Ready && current_state != InteractionState::Paused
            {
                log::info!(
                    "[CompactionCoordinator] Deferring compaction for session {}: pipeline state is {:?}",
                    session_id,
                    current_state
                );
                return Ok(None);
            }
        }

        let _lock_guard = match state.compaction_lock.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                log::info!(
                    "[CompactionCoordinator] Global compaction lock held; deferring/rejecting compaction for session {}",
                    session_id
                );
                return Ok(None);
            }
        };

        let conn = state.db.connect()?;

        let latest_run = match fetch_latest_compaction_run(&conn, session_id).await {
            Ok(Some(latest)) => {
                if latest.status == "in_progress" {
                    log::info!(
                        "[CompactionCoordinator] Compaction already in progress for session {}",
                        session_id
                    );
                    return Ok(None);
                }
                if latest.status == "completed" {
                    Some(latest)
                } else {
                    None
                }
            }
            _ => None,
        };

        let last_compacted_turn = latest_run.as_ref().map(|r| r.to_turn_id).unwrap_or(0);

        let turns =
            fetch_turns_for_compaction(&conn, session_id, last_compacted_turn + 1, u32::MAX)
                .await?;
        if turns.is_empty() {
            log::info!(
                "[CompactionCoordinator] No turns pending compaction for session {}",
                session_id
            );
            return Ok(None);
        }

        let from_turn_id = turns.first().map(|t| t.turn_id).unwrap_or(1);
        let to_turn_id = turns.last().map(|t| t.turn_id).unwrap_or(from_turn_id);

        let run_id = match record_compaction_start(
            &conn,
            session_id,
            trigger_kind,
            from_turn_id,
            to_turn_id,
        )
        .await
        {
            Ok(id) => id,
            Err(e) if e.to_string().contains("UNIQUE constraint failed") => {
                log::info!(
                    "[CompactionCoordinator] Duplicate compaction run rejected for session {}",
                    session_id
                );
                return Ok(None);
            }
            Err(e) => return Err(e),
        };

        let prior_summary = latest_run.as_ref().and_then(|run| {
            let trimmed = run.compaction_output.trim();
            if trimmed.is_empty() || trimmed == "{}" {
                return None;
            }
            if let Some(payload) = parse_unified_compaction_json(trimmed) {
                let formatted = payload.format_session_context();
                if !formatted.trim().is_empty() {
                    Some(formatted)
                } else if !payload.context_summary.trim().is_empty() {
                    Some(payload.context_summary)
                } else {
                    Some(trimmed.to_string())
                }
            } else {
                Some(trimmed.to_string())
            }
        });

        let history_messages = build_history_messages(&turns, prior_summary.as_deref());
        let (llm_settings, llm_providers) = state
            .settings
            .read()
            .map(|s| (s.llm.clone(), s.providers.llm.clone()))
            .unwrap_or_default();

        let active_provider =
            match resolve_llm_provider(&llm_settings, Some(&llm_providers), &state.paths) {
                Some(p) => p,
                None => {
                    let err_msg = "Failed to initialize LLM provider for compaction";
                    if let Err(e) =
                        record_compaction_finish(&conn, run_id, "", "failed", Some(err_msg)).await
                    {
                        log::warn!(
                            "[CompactionCoordinator] Failed to record compaction finish: {}",
                            e
                        );
                    }
                    return Err(anyhow!(err_msg));
                }
            };

        log::info!(
            "[CompactionCoordinator] Running compaction for session {} (turns {}-{}) via {:?}",
            session_id,
            from_turn_id,
            to_turn_id,
            trigger_kind
        );

        let resolved_ctx = get_model_parameters(&conn, llm_settings.active_model())
            .await
            .ok()
            .and_then(|p| {
                p.get("context_window")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32)
            });

        let compaction_res = match run_compaction(
            active_provider.as_ref(),
            &history_messages,
            Some(&llm_settings),
            cancel_token,
            resolved_ctx,
        )
        .await
        {
            Ok(res) => res,
            Err(e) => {
                let err_str = e.to_string();
                log::error!(
                    "[CompactionCoordinator] Compaction failed for session {}: {}",
                    session_id,
                    err_str
                );
                if let Err(record_err) =
                    record_compaction_finish(&conn, run_id, "", "failed", Some(&err_str)).await
                {
                    log::warn!(
                        "[CompactionCoordinator] Failed to record compaction failure: {}",
                        record_err
                    );
                }
                emit_session_compaction_failure_receipt(
                    &state.event_sink,
                    &state.alert_sink,
                    &state.db,
                    session_id,
                    &err_str,
                )
                .await;
                return Err(e);
            }
        };

        let facts_count = compaction_res.facts.len() as u32;
        commit_compaction_output(
            &conn,
            run_id,
            &compaction_res.raw_json,
            &compaction_res.facts,
            session_id,
        )
        .await?;

        emit_session_compaction_success_receipt(
            &state.event_sink,
            &state.alert_sink,
            &state.db,
            &conn,
            session_id,
            facts_count,
        )
        .await;

        let _ = state.event_sink.emit(IpcEvent::SessionsChanged);

        log::info!(
            "[CompactionCoordinator] Successfully compacted session {} (enqueued {} facts)",
            session_id,
            facts_count
        );

        Ok(Some(CompactionExecutionSummary {
            session_id,
            facts_enqueued: facts_count,
            session_context: compaction_res.session_context,
            from_turn_id,
            to_turn_id,
        }))
    }

    /// Emits a new notification alerting the user that a session has uncompacted turns.
    pub async fn notify_uncompacted_session(
        event_sink: &Arc<dyn EventSink>,
        alert_sink: &Arc<dyn AlertSink>,
        db: &VoxDb,
        session_id: i64,
        uncompacted_turns: u32,
    ) -> Result<Option<String>> {
        let group_key = format!("session_compaction:{}", session_id);
        let display_name = if let Ok(conn) = db.connect() {
            resolve_session_display_name(&conn, session_id).await
        } else {
            None
        };
        let (title, message) = match display_name {
            Some(name) => (
                format!("\"{}\" Ready to Compact", name),
                format!(
                    "\"{}\" ended with {} uncompacted turn(s). Compact to extract personal memory facts.",
                    name, uncompacted_turns
                ),
            ),
            None => (
                "Session Ready to Compact".to_string(),
                format!(
                    "Session ended with {} uncompacted turn(s). Compact to extract personal memory facts.",
                    uncompacted_turns
                ),
            ),
        };
        let metadata = format!(
            "{{\"uncompacted_turns\": {}, \"resolution\": \"pending\"}}",
            uncompacted_turns
        );

        let params = NotificationParams {
            group_key: Some(&group_key),
            category: NotificationCategory::SessionCompaction,
            severity: Severity::Info,
            impact: None,
            action: Action::Interactive(ActionPayload::CompactSession { session_id }),
            title: &title,
            message: &message,
            session_id: Some(session_id),
            metadata: Some(&metadata),
            duration_ms: None,
        };

        notify(event_sink, alert_sink, db, params).await
    }
}

async fn resolve_session_display_name(conn: &Connection, session_id: i64) -> Option<String> {
    if let Ok(Some(row)) = fetch_session_by_id(conn, session_id).await {
        if let Some(t) = row.title {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if let Some(fm) = row.first_message {
            let trimmed = fm.trim();
            if !trimmed.is_empty() {
                let snippet: String = trimmed.chars().take(40).collect();
                return Some(snippet);
            }
        }
    }
    None
}

/// Helper building ChatMessage list from turns with optional prior summary.
pub fn build_history_messages(turns: &[TurnRow], prior_summary: Option<&str>) -> Vec<ChatMessage> {
    let mut messages = Vec::with_capacity(turns.len() * 2 + 1);
    if let Some(summary) = prior_summary {
        let trimmed = summary.trim();
        if !trimmed.is_empty() {
            let wrapped = PromptTag::SessionContext.wrap(trimmed);
            messages.push(ChatMessage::new(Role::System, wrapped));
        }
    }
    for turn in turns {
        if !turn.user_text.trim().is_empty() {
            messages.push(ChatMessage::new(Role::User, turn.user_text.clone()));
        }
        if !turn.assistant_text.trim().is_empty() {
            messages.push(ChatMessage::new(
                Role::Assistant,
                turn.assistant_text.clone(),
            ));
        }
    }
    messages
}

/// Resolves the LLM provider for compaction from settings.
fn resolve_llm_provider(
    settings: &LlmSettings,
    providers: Option<&LlmProvidersConfig>,
    paths: &crate::utils::paths::VoxPaths,
) -> Option<Box<dyn LlmProvider>> {
    let models_dir = paths.models.clone();
    let llm_path = models_dir.join(QWEN_MODEL_DIR).join(QWEN_MODEL_FILE);
    create_llm_provider_from_llm_settings(
        settings,
        providers,
        &llm_path,
        DEFAULT_LLM_CONTEXT_WINDOW,
        paths,
    )
    .ok()
}

/// Resolves any interactive card in-place and always creates a receipt notification on compaction success.
async fn emit_session_compaction_success_receipt(
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    conn: &Connection,
    session_id: i64,
    facts_count: u32,
) {
    let group_key = format!("session_compaction:{}", session_id);
    let display_name = resolve_session_display_name(conn, session_id).await;
    let (title, message) = match display_name {
        Some(name) => (
            format!("\"{}\" Compacted", name),
            format!(
                "Successfully compacted \"{}\" and extracted {} memory facts.",
                name, facts_count
            ),
        ),
        None => (
            "Session Compacted".to_string(),
            format!(
                "Successfully compacted session and extracted {} memory facts.",
                facts_count
            ),
        ),
    };

    // If an interactive card exists, update it in-place to resolved
    if let Ok(Some(existing)) = find_notification_by_group(conn, &group_key).await {
        if let Ok(Some(updated)) =
            resolve_notification_in_place(conn, &existing.id, "resolved", Some(&message)).await
        {
            let _ = event_sink.emit(IpcEvent::NotificationUpdated(updated));
        }
    }

    // Always emit a visible receipt notification to the notification tray
    let receipt_group = format!("compaction_receipt:{}", session_id);

    let params = NotificationParams {
        group_key: Some(&receipt_group),
        category: NotificationCategory::SessionCompaction,
        severity: Severity::Info,
        impact: None,
        action: Action::Receipt,
        title: &title,
        message: &message,
        session_id: Some(session_id),
        metadata: None,
        duration_ms: None,
    };

    if let Err(e) = notify(event_sink, alert_sink, db, params).await {
        log::warn!(
            "[CompactionCoordinator] Failed to emit success receipt: {}",
            e
        );
    }
}

/// Resolves any interactive card in-place and always creates a receipt notification on compaction failure.
async fn emit_session_compaction_failure_receipt(
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    session_id: i64,
    err_str: &str,
) {
    let group_key = format!("session_compaction:{}", session_id);
    let display_name = if let Ok(conn) = db.connect() {
        resolve_session_display_name(&conn, session_id).await
    } else {
        None
    };
    let (title, message) = match display_name {
        Some(name) => (
            format!("\"{}\" Compaction Failed", name),
            format!("Failed to compact \"{}\": {}", name, err_str),
        ),
        None => (
            "Session Compaction Failed".to_string(),
            format!("Failed to compact session: {}", err_str),
        ),
    };

    if let Ok(conn) = db.connect() {
        if let Ok(Some(existing)) = find_notification_by_group(&conn, &group_key).await {
            if let Ok(Some(updated)) =
                resolve_notification_in_place(&conn, &existing.id, "failed", Some(&message)).await
            {
                let _ = event_sink.emit(IpcEvent::NotificationUpdated(updated));
            }
        }
    }

    let receipt_group = format!("compaction_receipt:{}", session_id);

    let params = NotificationParams {
        group_key: Some(&receipt_group),
        category: NotificationCategory::SessionCompaction,
        severity: Severity::Warning,
        impact: None,
        action: Action::Receipt,
        title: &title,
        message: &message,
        session_id: Some(session_id),
        metadata: None,
        duration_ms: None,
    };

    if let Err(e) = notify(event_sink, alert_sink, db, params).await {
        log::warn!(
            "[CompactionCoordinator] Failed to emit failure receipt: {}",
            e
        );
    }
}
