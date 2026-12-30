use std::sync::Arc;

use std::sync::atomic::Ordering;

use crate::{
    core::{
        error::{PipelineError, PipelineImpact},
        events::Severity,
        state::{AppState, InteractionState},
    },
    pipeline::{transition, RoutingContext},
    services::notifications::{
        notify, Action, ActionPayload, NotificationCategory, NotificationParams,
    },
};

/// Handles pipeline subsystem errors according to the 2D Error Classification Matrix.
pub fn on_error(err: PipelineError, state: &Arc<AppState>, ctx: &RoutingContext) {
    log::error!(
        "[Pipeline::Error] Error on turn {} (source: {}, impact: {:?}): {}",
        err.turn_id,
        err.source,
        err.impact,
        err.message
    );

    // Guard against stale error events from past turns
    if err.turn_id != state.pipeline.peek_turn_id() && err.impact == PipelineImpact::TurnAborted {
        log::debug!(
            "[Pipeline::Error] Ignoring stale TurnAborted error for turn {} (active turn is {})",
            err.turn_id,
            state.pipeline.peek_turn_id()
        );
        return;
    }

    match err.impact {
        PipelineImpact::None | PipelineImpact::Degraded => {
            // Degraded fidelity or None: Turn continues without stopping. No state transition, no token cancellation.
        }
        PipelineImpact::TurnAborted => {
            if let Ok(guard) = state.engine.try_lock() {
                if let Some(ref engine) = *guard {
                    engine.playback_engine.cancel();
                }
            }
            state.pipeline.cancel_active_turn();
            state.pipeline.pending_tts_jobs.store(0, Ordering::Relaxed);
            transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
        }
        PipelineImpact::SessionHalted => {
            if let Ok(guard) = state.engine.try_lock() {
                if let Some(ref engine) = *guard {
                    engine.playback_engine.cancel();
                }
            }
            state.pipeline.cancel_active_turn();
            state.pipeline.pending_tts_jobs.store(0, Ordering::Relaxed);
            transition(InteractionState::Error, None, ctx, &state.event_sink, state);
        }
    }

    let msg_lower = err.message.to_lowercase();
    let is_hw_error = err.source.contains("Audio")
        || err.source.contains("Microphone")
        || msg_lower.contains("microphone")
        || msg_lower.contains("audio device");

    let is_model_error = err.source.contains("Model")
        || msg_lower.contains("model")
        || msg_lower.contains("404")
        || msg_lower.contains("not found")
        || msg_lower.contains("nosuchmodel");

    let category = if is_hw_error {
        NotificationCategory::Hardware
    } else if is_model_error {
        NotificationCategory::Models
    } else {
        NotificationCategory::Pipeline
    };

    let severity = match err.impact {
        PipelineImpact::None | PipelineImpact::Degraded => Severity::Warning,
        PipelineImpact::TurnAborted => Severity::Warning,
        PipelineImpact::SessionHalted => Severity::Critical,
    };

    let action = match err.impact {
        PipelineImpact::None | PipelineImpact::Degraded => Action::Transient,
        PipelineImpact::TurnAborted => {
            if msg_lower.contains("context")
                || msg_lower.contains("prompt too long")
                || msg_lower.contains("nokvcache")
                || msg_lower.contains("rate limit")
                || msg_lower.contains("rate_limit")
                || msg_lower.contains("429")
                || msg_lower.contains("quota")
            {
                Action::Interactive(ActionPayload::Navigate {
                    target: "settings/ai".to_string(),
                })
            } else {
                Action::Transient
            }
        }
        PipelineImpact::SessionHalted => {
            if is_hw_error {
                Action::Interactive(ActionPayload::Navigate {
                    target: "settings/audio".to_string(),
                })
            } else if is_model_error {
                Action::Interactive(ActionPayload::Navigate {
                    target: "settings/models".to_string(),
                })
            } else {
                Action::Interactive(ActionPayload::Navigate {
                    target: "settings/ai".to_string(),
                })
            }
        }
    };

    let title = if is_hw_error {
        "Voice Notice: Audio".to_string()
    } else if is_model_error {
        "Voice Notice: Models".to_string()
    } else if msg_lower.contains("context") || msg_lower.contains("prompt too long") {
        "Voice Notice: Context".to_string()
    } else if msg_lower.contains("rate limit") || msg_lower.contains("429") {
        "Voice Notice: Rate Limit".to_string()
    } else if msg_lower.contains("auth")
        || msg_lower.contains("401")
        || msg_lower.contains("api key")
    {
        "Voice Notice: Auth".to_string()
    } else {
        format!("Voice Notice: {}", err.source)
    };

    let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
    let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
    let db = std::sync::Arc::clone(&state.db);
    let message = err.message.clone();
    let group_key = format!("pipeline_error:{}", err.source);
    let impact = err.impact;

    state.runtime_handle.clone().spawn(async move {
        if let Err(e) = notify(
            &notify_event_sink,
            &notify_alert_sink,
            &db,
            NotificationParams {
                group_key: Some(&group_key),
                category,
                severity,
                impact: Some(impact),
                action,
                title: &title,
                message: &message,
                session_id: None,
                metadata: None,
                duration_ms: None,
            },
        )
        .await
        {
            log::warn!(
                "[Pipeline::Error] Failed to dispatch error notification: {}",
                e
            );
        }
    });
}

/// Handles turn cancellation by clearing accumulator state, resetting synthesis jobs, and returning to Ready.
pub fn on_cancelled(turn_id: u32, state: &Arc<AppState>, ctx: &RoutingContext) {
    let current_turn = state.pipeline.peek_turn_id();
    if turn_id != current_turn {
        log::debug!(
            "[Pipeline::Cancelled] Ignoring stale Cancelled event for turn {} (active turn is {})",
            turn_id,
            current_turn
        );
        return;
    }

    // Defense-in-depth (ISS-01 / RULE-EVT-08): an async Cancelled from a turn
    // paused or cancelled during Stage-1 acoustic barge-in must never stomp
    // Listening, clear the in-flight continuation accumulator, or un-pause a
    // suspended session.
    let current_state = state.pipeline.state();
    if current_state == InteractionState::Listening
        || current_state == InteractionState::Paused
        || current_state == InteractionState::Sleeping
    {
        log::debug!(
            "[Pipeline::Cancelled] Ignoring Cancelled for turn {} while {:?}",
            turn_id,
            current_state
        );
        return;
    }

    log::info!(
        "[Pipeline::Cancelled] Interaction cancelled on turn {}",
        turn_id
    );

    state.pipeline_accumulator.lock().clear();
    state.pipeline.pending_tts_jobs.store(0, Ordering::Relaxed);

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            engine.playback_engine.cancel();
        }
    }

    transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
}
