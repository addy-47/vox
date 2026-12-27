use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    core::{
        events::{PipelineMode, Severity, TaskStatus},
        state::{AppState, InteractionState},
    },
    harness::stages::inbox::{InboxMessage, QueuedMessageDelivery},
    persistence::tasks::record_task_finished,
    pipeline::{transition, RoutingContext},
    services::notifications::{notify, Action, NotificationCategory, NotificationParams},
};

fn format_task_wakeup(task_id: &str, status: &TaskStatus, description: &str, log_tail: &str) -> String {
    let mut msg = format!(
        "[Background Task Finished] task_id={} status={} description={}",
        task_id,
        status.as_str(),
        description
    );
    let tail = log_tail.trim_end();
    if !tail.is_empty() {
        msg.push_str("\nLog tail:\n");
        msg.push_str(tail);
    }
    msg
}

/// Handles incoming background task finished notifications according to the 9-state matrix.
pub fn on_task_finished(
    task_id: String,
    session_id: i64,
    status: TaskStatus,
    description: String,
    log_tail: String,
    state: &Arc<AppState>,
    ctx: &RoutingContext,
) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    // 1. Asynchronously persist terminal task state to Turso DB (upsert to handle direct event dispatches)
    let db = Arc::clone(&state.db);
    let tid = task_id.clone();
    let stat = status.clone();
    state.runtime_handle.clone().spawn(async move {
        if let Ok(conn) = db.connect() {
            let _ = record_task_finished(&conn, &tid, session_id, &stat).await;
        }
    });

    // 2. Route through the universal alert front door: OS toast + group-keyed drawer card.
    let notify_event_sink = Arc::clone(&state.event_sink);
    let notify_alert_sink = Arc::clone(&state.alert_sink);
    let notify_db = Arc::clone(&state.db);
    let notify_task_id = task_id.clone();
    let notify_status = status.clone();
    let notify_description = description.clone();
    state.runtime_handle.clone().spawn(async move {
        let title = format!("Task {}", notify_status.as_str());
        let message = if notify_description.is_empty() {
            format!(
                "Background task {} finished with status {}",
                notify_task_id,
                notify_status.as_str()
            )
        } else {
            format!(
                "Background task \"{}\" ({}) finished with status {}",
                notify_description,
                notify_task_id,
                notify_status.as_str()
            )
        };
        let group_key = format!("task:{}", notify_task_id);
        if let Err(e) = notify(
            &notify_event_sink,
            &notify_alert_sink,
            &notify_db,
            NotificationParams {
                group_key: Some(&group_key),
                category: NotificationCategory::Task,
                severity: Severity::Info,
                impact: None,
                action: Action::Receipt,
                title: &title,
                message: &message,
                session_id: Some(session_id),
                metadata: None,
                duration_ms: None,
            },
        )
        .await
        {
            log::warn!(
                "[Pipeline::Tasks] Task notification delivery failed for {}: {}",
                notify_task_id,
                e
            );
        }
    });

    // Terminal completions from an ended session must not steer the active conversation.
    if session_id != state.conversation_id.load(Ordering::Relaxed) as i64 {
        log::info!(
            "[Pipeline::Tasks] Ignoring proactive handling for stale session {} (task {})",
            session_id,
            task_id
        );
        return;
    }

    // 3. Evaluate 10-state handling matrix
    let current_state = state.pipeline.state();

    // Realtime conversations are full-duplex: notify the peer and return. The StepInbox
    // is never drained in realtime, so pushing to it would strand the message.
    if ctx.pipeline_mode == PipelineMode::Realtime {
        forward_task_notice_to_realtime(&task_id, &status, &description, &log_tail, state);
        return;
    }

    match current_state {
        InteractionState::Ready => {
            let last_activity = state.pipeline.last_user_activity_ms.load(Ordering::Relaxed);
            let is_active = now.saturating_sub(last_activity) < 5 * 60 * 1000;
            if !is_active {
                log::info!(
                    "[Pipeline::Tasks] Quiet window (>5m) in Ready; suppressing spoken announcement for task {}",
                    task_id
                );
                return;
            }

            let query = format_task_wakeup(&task_id, &status, &description, &log_tail);

            // Single writer for Ready -> Thinking. Competing events are buffered for the
            // next inbox drain instead of spawning a second proactive turn.
            if state
                .pipeline
                .proactive_turn_in_flight
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                buffer_task_notification(&task_id, &status, &description, &log_tail, now, state);
                return;
            }

            if state.pipeline.state() != InteractionState::Ready {
                state
                    .pipeline
                    .proactive_turn_in_flight
                    .store(false, Ordering::Release);
                return;
            }

            let state_arc = Arc::clone(state);
            let ctx_clone = ctx.clone();
            let should_coalesce = state.tasks.active_tasks_count(session_id) > 0;

            let (new_turn_id, _) = state.pipeline.next_turn();
            state.pipeline_accumulator.lock().clear();
            state.turn_metrics.start_turn(new_turn_id);
            state.turn_metrics.record_speech_end();

            {
                let mut guard = state.harness.lock();
                if let Some(ref mut harness) = *guard {
                    harness.stage_user_query(new_turn_id, query.clone());
                }
            }
            state
                .pipeline_accumulator
                .lock()
                .set_user_transcript(query.clone());
            state.turn_metrics.record_transcript_final();

            transition(
                InteractionState::Thinking,
                None,
                ctx,
                &state.event_sink,
                state,
            );

            state.runtime_handle.clone().spawn(async move {
                if should_coalesce {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                let still_valid = state_arc.pipeline.state() == InteractionState::Thinking
                    && state_arc.pipeline.peek_turn_id() == new_turn_id
                    && !state_arc.pipeline.is_turn_cancelled();
                if still_valid {
                    let mut final_query = query;
                    if should_coalesce {
                        let late_text = {
                            let guard = state_arc.harness.lock();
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
                        };
                        if !late_text.is_empty() {
                            final_query = format!("{}\n{}", final_query, late_text);
                            {
                                let mut guard = state_arc.harness.lock();
                                if let Some(ref mut harness) = *guard {
                                    harness.stage_user_query(new_turn_id, final_query.clone());
                                }
                            }
                            state_arc
                                .pipeline_accumulator
                                .lock()
                                .set_user_transcript(final_query.clone());
                        }
                    }
                    super::transcript::spawn_harness_turn_task(
                        new_turn_id,
                        final_query,
                        &state_arc,
                        &ctx_clone,
                    );
                } else {
                    log::info!(
                        "[Pipeline::Tasks] Proactive turn {} superseded after coalescing wait",
                        new_turn_id
                    );
                }
                state_arc
                    .pipeline
                    .proactive_turn_in_flight
                    .store(false, Ordering::Release);
            });
        }
        InteractionState::Listening
        | InteractionState::Thinking
        | InteractionState::Working
        | InteractionState::Speaking
        | InteractionState::AwaitingInput => {
            let guard = state.harness.lock();
            if let Some(ref harness) = *guard {
                let msg = InboxMessage::new(
                    format_task_wakeup(&task_id, &status, &description, &log_tail),
                    QueuedMessageDelivery::Immediate,
                    now,
                );
                harness.inbox().push_task_notification(msg);
                log::info!(
                    "[Pipeline::Tasks] Buffered TaskFinished into StepInbox during {:?} (task {})",
                    current_state,
                    task_id
                );
            }
        }
        InteractionState::Idle
        | InteractionState::Paused
        | InteractionState::Sleeping
        | InteractionState::Error => {
            log::info!(
                "[Pipeline::Tasks] TaskFinished processed in {:?}; zero audio synthesized (task {})",
                current_state,
                task_id
            );
        }
    }
}

/// Drains any pending task notifications buffered in StepInbox and dispatches a proactive turn if active.
pub fn check_and_dispatch_inbox_tasks(state: &Arc<AppState>, ctx: &RoutingContext) {
    // Realtime sessions converse through the provider peer; never start a modular harness turn.
    if ctx.pipeline_mode == PipelineMode::Realtime {
        return;
    }

    // Acquire before draining: a competing turn must not swallow the drained messages.
    if state
        .pipeline
        .proactive_turn_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let release_latch = || {
        state
            .pipeline
            .proactive_turn_in_flight
            .store(false, Ordering::Release);
    };

    let inbox_msgs = {
        let guard = state.harness.lock();
        if let Some(ref harness) = *guard {
            harness.inbox().drain_immediate()
        } else {
            Vec::new()
        }
    };

    if inbox_msgs.is_empty() {
        release_latch();
        return;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let last_activity = state.pipeline.last_user_activity_ms.load(Ordering::Relaxed);
    if now.saturating_sub(last_activity) >= 5 * 60 * 1000
        || state.pipeline.state() != InteractionState::Ready
    {
        release_latch();
        return;
    }

    let state_arc = Arc::clone(state);
    let ctx_clone = ctx.clone();

    let combined_query = inbox_msgs
        .into_iter()
        .map(|m| m.text)
        .collect::<Vec<_>>()
        .join("\n");

    let (new_turn_id, _) = state.pipeline.next_turn();
    state.pipeline_accumulator.lock().clear();
    state.turn_metrics.start_turn(new_turn_id);
    state.turn_metrics.record_speech_end();

    {
        let mut guard = state.harness.lock();
        if let Some(ref mut harness) = *guard {
            harness.stage_user_query(new_turn_id, combined_query.clone());
        }
    }
    state
        .pipeline_accumulator
        .lock()
        .set_user_transcript(combined_query.clone());
    state.turn_metrics.record_transcript_final();

    transition(
        InteractionState::Thinking,
        None,
        ctx,
        &state.event_sink,
        state,
    );

    state.runtime_handle.clone().spawn(async move {
        let still_valid = state_arc.pipeline.state() == InteractionState::Thinking
            && state_arc.pipeline.peek_turn_id() == new_turn_id
            && !state_arc.pipeline.is_turn_cancelled();
        if still_valid {
            super::transcript::spawn_harness_turn_task(
                new_turn_id,
                combined_query,
                &state_arc,
                &ctx_clone,
            );
        }
        state_arc
            .pipeline
            .proactive_turn_in_flight
            .store(false, Ordering::Release);
    });
}

/// Forwards a task completion notice to the realtime provider peer.
fn forward_task_notice_to_realtime(
    task_id: &str,
    status: &TaskStatus,
    description: &str,
    log_tail: &str,
    state: &Arc<AppState>,
) {
    if let Ok(guard) = state.realtime_engine.try_lock() {
        if let Some(ref rt) = *guard {
            let notice = format_task_wakeup(task_id, status, description, log_tail);
            if let Err(e) = rt.send_text(&notice) {
                log::warn!(
                    "[Pipeline::Tasks] Failed to forward TaskFinished to realtime: {}",
                    e
                );
            }
        }
    }
}

/// Buffers a task completion for the next inbox drain without spawning a turn.
fn buffer_task_notification(
    task_id: &str,
    status: &TaskStatus,
    description: &str,
    log_tail: &str,
    now: u64,
    state: &Arc<AppState>,
) {
    let guard = state.harness.lock();
    if let Some(ref harness) = *guard {
        let msg = InboxMessage::new(
            format_task_wakeup(task_id, status, description, log_tail),
            QueuedMessageDelivery::Immediate,
            now,
        );
        harness.inbox().push_task_notification(msg);
    }
}
