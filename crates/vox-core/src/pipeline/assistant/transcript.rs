use std::sync::Arc;

use crate::{
    core::{
        error::PipelineImpact,
        events::{IpcEvent, PipelineMode, Severity, TranscriptPayload},
        state::{AppState, InteractionState},
    },
    harness::{Harness, TurnExecutionRequest, TurnOutcome},
    pipeline::{target_window, transition, RoutingContext},
    services::{
        self,
        notifications::{Action, NotificationCategory, NotificationParams},
        translit::transliterate_if_hi,
    },
};

/// Spawns the background asynchronous task to execute a modular conversational turn through the Harness.
pub(crate) fn spawn_harness_turn_task(
    turn_id: u32,
    query: String,
    state: &Arc<AppState>,
    ctx: &RoutingContext,
) {
    let cancel = state.pipeline.turn_cancel_token();
    let stream_cancel = state.pipeline.stream_cancel_token();
    let pending_jobs = Arc::clone(&state.pipeline.pending_tts_jobs);
    let accumulator = Arc::clone(&state.pipeline_accumulator);
    let ctx_clone = ctx.clone();
    let ctx_owner = ctx.owner;

    let app_state = Arc::clone(state);
    let harness_arc = Arc::clone(&state.harness);
    let provider_arc = Arc::clone(&state.llm_provider);

    state.runtime_handle.clone().spawn(async move {
        let (tts_tx, llm_tx, pipeline_tx) = {
            let guard = app_state.engine.lock().await;
            guard
                .as_ref()
                .map(|e| {
                    (
                        e.tts_tx.clone(),
                        e.llm_tx.clone(),
                        Some(e.pipeline_tx.clone()),
                    )
                })
                .unwrap_or((None, None, None))
        };

        let req = TurnExecutionRequest {
            query,
            turn_id,
            // Traced: the GUI turn path carries no project root (RoutingContext
            // has only mode/interaction/owner), so skills stay global-only.
            workspace_root: None,
            cancel,
            stream_cancel,
            owner: ctx_owner,
            llm_tx,
            tts_tx,
            provider: provider_arc.read().clone(),
            db: Arc::clone(&app_state.db),
            pipeline_tx,
            accumulator,
            pending_synthesis_jobs: pending_jobs,
            emitter: Arc::clone(&app_state.event_sink),
            routing_ctx: ctx_clone.clone(),
            app_state: Arc::clone(&app_state),
        };

        let outcome = Harness::execute_turn(&harness_arc, req).await;

        match outcome {
            TurnOutcome::Completed {
                turn_id,
                assistant_response,
            } => {
                log::info!(
                    "[Pipeline::Transcript] Turn {} completed (chars {})",
                    turn_id,
                    assistant_response.len()
                );
                let mut guard = harness_arc.lock();
                if let Some(ref mut harness) = *guard {
                    harness.on_turn_completed(Arc::clone(&app_state), Arc::clone(&harness_arc));
                }
                if turn_id == app_state.pipeline.peek_turn_id() {
                    let mut acc = app_state.pipeline_accumulator.lock();
                    acc.continuation_prefix.clear();
                    acc.user_transcript.clear();
                }
            }
            TurnOutcome::DuplicateIgnored { turn_id } => {
                log::info!("[Pipeline::Transcript] Duplicate turn {} ignored", turn_id);
                if turn_id == app_state.pipeline.peek_turn_id() {
                    transition(
                        InteractionState::Ready,
                        None,
                        &ctx_clone,
                        &app_state.event_sink,
                        &app_state,
                    );
                }
            }
            TurnOutcome::Cancelled { turn_id } => {
                log::info!("[Pipeline::Transcript] Turn {} cancelled", turn_id);
                if turn_id == app_state.pipeline.peek_turn_id() {
                    let current = app_state.pipeline.state();
                    if current != InteractionState::Listening
                        && current != InteractionState::Idle
                        && current != InteractionState::Ready
                        && current != InteractionState::Paused
                        && current != InteractionState::Sleeping
                    {
                        transition(
                            InteractionState::Ready,
                            None,
                            &ctx_clone,
                            &app_state.event_sink,
                            &app_state,
                        );
                    }
                }
            }
            TurnOutcome::Error { turn_id, message } => {
                log::error!(
                    "[Pipeline::Transcript] Turn {} failed: {}",
                    turn_id,
                    message
                );
                if turn_id == app_state.pipeline.peek_turn_id() {
                    transition(
                        InteractionState::Ready,
                        None,
                        &ctx_clone,
                        &app_state.event_sink,
                        &app_state,
                    );
                }
            }
        }
    });
}

/// Handles finalized speech transcripts from the STT engine (Stage 2 of RULE-EVT-08).
pub fn on_transcript_final(
    turn_id: u32,
    text: String,
    state: &Arc<AppState>,
    ctx: &RoutingContext,
) {
    log::info!(
        "[Pipeline::Transcript::Trace] assistant_final_entry turn={} owner={:?} target={} chars={}",
        turn_id,
        ctx.owner,
        target_window(ctx.owner),
        text.chars().count()
    );

    let current_state = state.pipeline.state();
    let trimmed = text.trim().to_string();
    if !trimmed.is_empty() {
        state.pipeline.record_user_activity();
    }

    if current_state == InteractionState::AwaitingInput {
        // Voice draft for the open question: emit the transcript without starting a turn.
        let payload = TranscriptPayload {
            turn_id,
            text: text.clone(),
            owner: Some(ctx.owner),
        };
        let _ = state
            .event_sink
            .emit_to(target_window(ctx.owner), IpcEvent::TranscriptFinal(payload));
        log::info!(
            "[Pipeline::Transcript] AwaitingInput draft captured for turn {} ({} chars)",
            turn_id,
            text.chars().count()
        );
        return;
    }

    let is_held = {
        let guard = state.harness.lock();
        guard
            .as_ref()
            .map(|h| h.inbox().is_speech_held())
            .unwrap_or(false)
    };

    if is_held {
        if trimmed.is_empty() {
            let has_continuation = !state
                .pipeline_accumulator
                .lock()
                .continuation_prefix
                .is_empty();
            if !has_continuation {
                // False barge-in: resume the active turn without cancelling it.
                {
                    let guard = state.harness.lock();
                    if let Some(ref harness) = *guard {
                        harness.inbox().release_speech_hold();
                    }
                }
                state.pipeline.rearm_hardware_cancel_flag();

                let resumed_playback = state
                    .engine
                    .try_lock()
                    .ok()
                    .and_then(|g| g.as_ref().map(|e| e.playback_engine.resume_after_false_barge_in()))
                    .unwrap_or(false);

                if resumed_playback {
                    // PlaybackStarted re-emitted by resume_after_false_barge_in will restore Speaking.
                } else if state.pipeline.is_llm_done() {
                    transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
                } else if state.pipeline.current_activity().is_some() {
                    transition(
                        InteractionState::Working,
                        None,
                        ctx,
                        &state.event_sink,
                        state,
                    );
                } else {
                    state.pipeline.rearm_stream_cancel_token();
                    transition(
                        InteractionState::Thinking,
                        None,
                        ctx,
                        &state.event_sink,
                        state,
                    );
                }
                log::info!(
                    "[Pipeline::Transcript] False barge-in on turn {} released speech hold",
                    turn_id
                );
                let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
                let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
                let db = state.db.clone();
                state.runtime_handle.clone().spawn(async move {
                    let params = NotificationParams {
                        category: NotificationCategory::Pipeline,
                        severity: Severity::Info,
                        impact: Some(PipelineImpact::None),
                        action: Action::Transient,
                        title: "Voice Assistant",
                        message: "Speech detected, but no words recognized.",
                        group_key: Some("assistant:empty_speech"),
                        session_id: None,
                        metadata: None,
                        duration_ms: None,
                    };
                    let _ = services::notifications::notify(
                        &notify_event_sink,
                        &notify_alert_sink,
                        &db,
                        params,
                    )
                    .await;
                });
                return;
            }

            // Empty transcript promotes stashed continuation_prefix for turn_id without rotating.
            {
                let guard = state.harness.lock();
                if let Some(ref harness) = *guard {
                    harness.inbox().release_speech_hold();
                }
            }
            let raw_query = {
                let mut acc = state.pipeline_accumulator.lock();
                let merged = acc.resolve_merged_transcript("");
                acc.continuation_prefix.clear();
                acc.awaiting_continuation = false;
                acc.bound_utterance_id = None;
                merged
            };
            let transliterate_enabled = state
                .settings
                .read()
                .map(|s| s.stt.transliterate_enabled)
                .unwrap_or(false);
            let query = transliterate_if_hi(&raw_query, true, transliterate_enabled, &state.paths);

            state.pipeline_accumulator.lock().clear();
            state
                .pipeline_accumulator
                .lock()
                .set_user_transcript(query.clone());
            state.turn_metrics.start_turn(turn_id);
            state.turn_metrics.record_transcript_final();
            let payload = TranscriptPayload {
                turn_id,
                text: query.clone(),
                owner: Some(ctx.owner),
            };
            let _ = state
                .event_sink
                .emit_to(target_window(ctx.owner), IpcEvent::TranscriptFinal(payload));
            transition(
                InteractionState::Thinking,
                None,
                ctx,
                &state.event_sink,
                state,
            );
            spawn_harness_turn_task(turn_id, query, state, ctx);
            return;
        }

        // Real barge-in during an active turn. Voice never enters StepInbox.
        let committed_work = {
            let guard = state.harness.lock();
            guard
                .as_ref()
                .map(|h| h.has_committed_work_for_turn(turn_id))
                .unwrap_or(false)
        };
        let staged = {
            let mut guard = state.harness.lock();
            guard.as_mut().and_then(|h| h.take_staged_query(turn_id))
        };

        // A final for a segment whose query is still in flight is stashed, not dispatched.
        // Committed turns (including non-tool Speaking turns) always dispatch standalone
        // so `speech_hold` can never wedge waiting for an uncommitted query that already ran.
        let has_stashed_text = {
            let acc = state.pipeline_accumulator.lock();
            !acc.user_transcript.trim().is_empty() || !acc.continuation_prefix.is_empty()
        };
        if !committed_work && staged.is_none() && !has_stashed_text {
            state
                .pipeline_accumulator
                .lock()
                .append_continuation_prefix(&trimmed);
            return;
        }

        // Task notifications buffered during the hold ride along as one user turn.
        // Voice is never re-inserted into StepInbox (RULE-EVT-08 §2b / RULE-HARN-18).
        let held_task_text = drain_inbox_prefix(state);
        let combined_text = if held_task_text.is_empty() {
            trimmed.clone()
        } else {
            format!("{}\n{}", held_task_text, trimmed)
        };

        // RULE-EVT-08A merges only an uncommitted Step 0 query; Step K >= 1 stays standalone.
        let raw_query = if committed_work {
            combined_text
        } else if let Some(prefix) = staged.filter(|p| !p.trim().is_empty()) {
            format!("{} {}", prefix.trim(), combined_text)
        } else {
            let mut acc = state.pipeline_accumulator.lock();
            let merged = acc.resolve_merged_transcript(&combined_text);
            acc.continuation_prefix.clear();
            acc.awaiting_continuation = false;
            acc.bound_utterance_id = None;
            merged
        };

        let transliterate_enabled = state
            .settings
            .read()
            .map(|s| s.stt.transliterate_enabled)
            .unwrap_or(false);
        let query = transliterate_if_hi(&raw_query, true, transliterate_enabled, &state.paths);

        // Non-empty transcript on barge-in cancels the prior turn and advances to a new dialogue turn (RULE-EVT-08A / RULE-EVT-08 §2b).
        // Stage 1 only paused playback preserving buffered PCM; Stage 2 real barge-in must cancel playback to clear `sink_occupied`.
        if let Ok(guard) = state.engine.try_lock() {
            if let Some(ref engine) = *guard {
                engine.playback_engine.cancel();
            }
        }
        state.pipeline.cancel_active_turn();
        {
            let guard = state.harness.lock();
            if let Some(ref harness) = *guard {
                harness.inbox().release_speech_hold();
            }
        }
        let (new_turn_id, _) = state.pipeline.next_turn();
        state.pipeline_accumulator.lock().clear();
        state
            .pipeline_accumulator
            .lock()
            .set_user_transcript(query.clone());
        state.turn_metrics.start_turn(new_turn_id);
        state.turn_metrics.record_transcript_final();
        let payload = TranscriptPayload {
            turn_id: new_turn_id,
            text: query.clone(),
            owner: Some(ctx.owner),
        };
        let _ = state
            .event_sink
            .emit_to(target_window(ctx.owner), IpcEvent::TranscriptFinal(payload));
        transition(
            InteractionState::Thinking,
            None,
            ctx,
            &state.event_sink,
            state,
        );
        spawn_harness_turn_task(new_turn_id, query, state, ctx);
        return;
    }

    // Late final from an older physical speech segment (RULE-EVT-01A).
    if current_state == InteractionState::Listening {
        let is_late = {
            let acc = state.pipeline_accumulator.lock();
            acc.awaiting_continuation
                && acc
                    .bound_utterance_id
                    .map(|bound| bound < state.pipeline.peek_utterance_id())
                    .unwrap_or(false)
        };
        if is_late {
            state
                .pipeline_accumulator
                .lock()
                .append_continuation_prefix(&text);
            log::info!(
                "[Pipeline::Transcript] Captured late final for bound utterance while in Listening"
            );
            return;
        }
    }

    if current_state != InteractionState::Thinking {
        log::debug!(
            "[Pipeline::Transcript] Transcript dropped: state is {:?}, expected Thinking",
            current_state
        );
        return;
    }

    // Single-flight routing (ISS-02): a non-empty final for the active turn
    // while its harness task is already in flight is a real barge-in
    // continuation (RULE-EVT-08A/B), not a fresh dispatch. Cancel + rotate
    // and dispatch once under the new turn_id; never spawn a second loop
    // on the same turn_id or emit a duplicate user bubble.
    if !trimmed.is_empty() && turn_id == state.pipeline.peek_turn_id() {
        let turn_in_flight = {
            let guard = state.harness.lock();
            guard
                .as_ref()
                .map(|h| h.active_turn_id() == Some(turn_id))
                .unwrap_or(false)
        };
        if turn_in_flight {
            let staged = {
                let mut guard = state.harness.lock();
                guard.as_mut().and_then(|h| h.take_staged_query(turn_id))
            };
            let held_task_text = drain_inbox_prefix(state);
            let combined_text = if held_task_text.is_empty() {
                trimmed.clone()
            } else {
                format!("{}\n{}", held_task_text, trimmed)
            };
            let raw_query = if let Some(prefix) = staged.filter(|p| !p.trim().is_empty()) {
                format!("{} {}", prefix.trim(), combined_text)
            } else {
                let mut acc = state.pipeline_accumulator.lock();
                let merged = acc.resolve_merged_transcript(&combined_text);
                acc.continuation_prefix.clear();
                acc.awaiting_continuation = false;
                acc.bound_utterance_id = None;
                merged
            };

            let transliterate_enabled = state
                .settings
                .read()
                .map(|s| s.stt.transliterate_enabled)
                .unwrap_or(false);
            let query = transliterate_if_hi(&raw_query, true, transliterate_enabled, &state.paths);

            state.pipeline.cancel_active_turn();
            {
                let guard = state.harness.lock();
                if let Some(ref harness) = *guard {
                    harness.inbox().release_speech_hold();
                }
            }
            let (new_turn_id, _) = state.pipeline.next_turn();
            state.pipeline_accumulator.lock().clear();
            state
                .pipeline_accumulator
                .lock()
                .set_user_transcript(query.clone());
            state.turn_metrics.start_turn(new_turn_id);
            state.turn_metrics.record_transcript_final();
            let payload = TranscriptPayload {
                turn_id: new_turn_id,
                text: query.clone(),
                owner: Some(ctx.owner),
            };
            let _ = state
                .event_sink
                .emit_to(target_window(ctx.owner), IpcEvent::TranscriptFinal(payload));
            transition(
                InteractionState::Thinking,
                None,
                ctx,
                &state.event_sink,
                state,
            );
            spawn_harness_turn_task(new_turn_id, query, state, ctx);
            return;
        }
    }

    // Buffered task results fold into this turn, so step 6 finds nothing to drain
    // and no second proactive turn is spawned.
    let inbox_prefix = if trimmed.is_empty() {
        String::new()
    } else {
        drain_inbox_prefix(state)
    };
    let combined_text = if inbox_prefix.is_empty() {
        trimmed.clone()
    } else {
        format!("{}\n{}", inbox_prefix, trimmed)
    };

    let mut acc = state.pipeline_accumulator.lock();
    let raw_query = if trimmed.is_empty() {
        if !acc.continuation_prefix.is_empty() {
            log::info!(
                "[Pipeline::Transcript] Empty transcript for turn {}; promoting stashed continuation_prefix: '{}'",
                turn_id,
                acc.continuation_prefix
            );
            acc.resolve_merged_transcript("")
        } else {
            log::debug!(
                "[Pipeline::Transcript] Dropping empty transcript for turn {}",
                turn_id
            );
            acc.clear();
            drop(acc);
            transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
            let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
            let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
            let db = state.db.clone();
            state.runtime_handle.clone().spawn(async move {
                let params = NotificationParams {
                    category: NotificationCategory::Pipeline,
                    severity: Severity::Info,
                    impact: Some(PipelineImpact::None),
                    action: Action::Transient,
                    title: "Voice Assistant",
                    message: "Speech detected, but no words recognized.",
                    group_key: Some("assistant:empty_speech"),
                    session_id: None,
                    metadata: None,
                    duration_ms: None,
                };
                let _ = services::notifications::notify(
                    &notify_event_sink,
                    &notify_alert_sink,
                    &db,
                    params,
                )
                .await;
            });
            return;
        }
    } else {
        acc.resolve_merged_transcript(&combined_text)
    };
    drop(acc);

    let transliterate_enabled = state
        .settings
        .read()
        .map(|s| s.stt.transliterate_enabled)
        .unwrap_or(false);
    let query = transliterate_if_hi(&raw_query, true, transliterate_enabled, &state.paths);

    if ctx.pipeline_mode == PipelineMode::Modular && is_duplicate_user_turn(state, &query) {
        log::info!(
            "[Pipeline::Transcript] Duplicate turn {} suppressed pre-dispatch ('{}')",
            turn_id,
            query
        );
        state.pipeline_accumulator.lock().clear();
        if turn_id == state.pipeline.peek_turn_id() {
            transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
        }
        return;
    }

    log::info!(
        "[Pipeline::Transcript] Turn {}: User said: '{}'",
        turn_id,
        query
    );
    state
        .pipeline_accumulator
        .lock()
        .set_user_transcript(query.clone());
    state.turn_metrics.record_transcript_final();
    let payload = TranscriptPayload {
        turn_id,
        text: query.clone(),
        owner: Some(ctx.owner),
    };
    let _ = state
        .event_sink
        .emit_to(target_window(ctx.owner), IpcEvent::TranscriptFinal(payload));
    transition(
        InteractionState::Thinking,
        None,
        ctx,
        &state.event_sink,
        state,
    );

    match ctx.pipeline_mode {
        PipelineMode::Modular => spawn_harness_turn_task(turn_id, query, state, ctx),
        PipelineMode::Realtime => {
            log::info!(
                "[Pipeline::Transcript] Turn {} voice transcript processed in Realtime mode",
                turn_id
            );
        }
    }
}

/// Drains buffered task notifications so they can prefix the current user turn.
fn drain_inbox_prefix(state: &Arc<AppState>) -> String {
    let guard = state.harness.lock();
    guard
        .as_ref()
        .map(|h| {
            h.inbox()
                .drain_immediate()
                .into_iter()
                .map(|m| m.text)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Returns true when the query matches the most recent user turn recorded in Harness history.
pub(super) fn is_duplicate_user_turn(state: &Arc<AppState>, query: &str) -> bool {
    let guard = state.harness.lock();
    guard
        .as_ref()
        .map(|harness| harness.history.is_duplicate_user_turn(query))
        .unwrap_or(false)
}
