use std::sync::Arc;


use crate::{
    core::{
        error::{PipelineError, PipelineImpact},
        events::Severity,
        state::{AppState, InteractionState},
    },
    pipeline::dictation::{transition_dictation, DictationSession},
    services::{
        self,
        notifications::{Action, NotificationCategory, NotificationParams},
    },
};

fn clear_session(session: &mut Option<DictationSession>) {
    if let Some(mut active) = session.take() {
        active.cancel_idle_timer();
    }
}

/// Logs dictation errors, updates halo state, and handles recovery per 2D Error Classification.
pub fn on_error(err: PipelineError, state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    log::error!(
        "[Dictation::Error] Error on turn {} (impact: {:?}): {}",
        err.turn_id,
        err.impact,
        err.message
    );

    let was_idle = state.pipeline.dictation_state() == InteractionState::Idle;

    match err.impact {
        PipelineImpact::None | PipelineImpact::Degraded => {
            // Degraded dictation or None (e.g. transliteration dropped): No state change
        }
        PipelineImpact::TurnAborted => {
            clear_session(session);
            // Transient STT recovery: if dictation remains enabled, transition back to Ready.
            if was_idle {
                transition_dictation(InteractionState::Idle, state);
            } else {
                transition_dictation(InteractionState::Ready, state);
            }
        }
        PipelineImpact::SessionHalted => {
            clear_session(session);
            transition_dictation(InteractionState::Error, state);
        }
    }

    let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
    let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
    let db = state.db.clone();
    let message = err.message.clone();
    let impact = err.impact;
    let severity = match impact {
        PipelineImpact::None => Severity::Info,
        PipelineImpact::Degraded => Severity::Warning,
        _ => Severity::Critical,
    };
    let action = match impact {
        PipelineImpact::SessionHalted => {
            Action::Interactive(services::notifications::ActionPayload::Navigate {
                target: "settings/dictation".to_string(),
            })
        }
        _ => Action::Transient,
    };

    state.runtime_handle.clone().spawn(async move {
        let params = NotificationParams {
            category: NotificationCategory::Dictation,
            severity,
            impact: Some(impact),
            action,
            title: "Dictation Notice",
            message: &message,
            group_key: Some("dictation:error"),
            session_id: None,
            metadata: None,
            duration_ms: None,
        };
        if let Err(e) = services::notifications::notify(&notify_event_sink, &notify_alert_sink, &db, params).await {
            log::warn!("[Dictation::Error] Failed to dispatch notification: {}", e);
        }
    });
}

/// Handles cancellation event and resets state machine to Ready.
pub fn on_cancelled(turn_id: u32, state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    log::info!(
        "[Dictation::Error] Interaction cancelled on turn {}",
        turn_id
    );
    let ended_turn = session.as_ref().map(|active| active.turn_id);
    clear_session(session);
    if let Some(ended_turn) = ended_turn {
        state.dictation_feedback.session_ended(ended_turn);
    }
    transition_dictation(InteractionState::Ready, state);
}
