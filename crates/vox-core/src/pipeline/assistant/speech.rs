use std::sync::Arc;

use crate::{
    core::{
        events::InteractionMode,
        state::{AppState, InteractionState},
    },
    pipeline::{assistant::interrupt::on_interrupt, transition, RoutingContext},
};

/// Handles user speech onset for passive domains, evaluating barge-in vs continuation vs direct onset.
pub fn on_speech_start(state: &Arc<AppState>, ctx: &RoutingContext) {
    state.pipeline.record_user_activity();
    if ctx.interaction_mode == InteractionMode::PTT {
        log::debug!("[Pipeline::Speech] SpeechStart ignored in PTT mode");
        return;
    }

    let current_state = state.pipeline.state();
    if current_state == InteractionState::Idle || current_state == InteractionState::Paused {
        log::debug!(
            "[Pipeline::Speech] SpeechStart dropped in {:?} state",
            current_state
        );
        return;
    }

    if current_state == InteractionState::AwaitingInput {
        // Voice is a draft for the open question: keep STT running without barge-in.
        state.pipeline.rearm_hardware_cancel_flag();
        log::info!(
            "[Pipeline::Speech] SpeechStart in AwaitingInput: capturing draft without interrupt"
        );
        return;
    }

    let active_turn_id = if current_state == InteractionState::Thinking
        || current_state == InteractionState::Speaking
        || current_state == InteractionState::Working
    {
        on_interrupt(state, ctx)
    } else if current_state == InteractionState::Ready {
        let (new_turn_id, _) = state.pipeline.next_turn();
        let utterance_id = state.pipeline.next_utterance_id();
        state.pipeline_accumulator.lock().clear();

        if let Ok(guard) = state.engine.try_lock() {
            if let Some(ref engine) = *guard {
                engine.playback_engine.cancel();
                if let Err(e) =
                    engine
                        .vad_tx
                        .send(crate::services::vad::VadCommand::BindUtterance {
                            turn_id: new_turn_id,
                            utterance_id,
                        })
                {
                    log::warn!("[Pipeline::Speech] Failed to bind utterance: {}", e);
                }
            }
        }

        transition(
            InteractionState::Listening,
            None,
            ctx,
            &state.event_sink,
            state,
        );
        state.turn_metrics.start_turn(new_turn_id);
        new_turn_id
    } else {
        return;
    };

    log::info!(
        "[Pipeline::Speech] Speech start processed (turn: {}, utterance: {})",
        active_turn_id,
        state.pipeline.peek_utterance_id()
    );
}

/// Handles user speech completion boundary for passive domains, transitioning to Thinking.
pub fn on_speech_end(state: &Arc<AppState>, ctx: &RoutingContext) {
    if ctx.interaction_mode == InteractionMode::PTT {
        log::debug!("[Pipeline::Speech] SpeechEnd ignored in PTT mode");
        return;
    }

    if state.pipeline.state() == InteractionState::AwaitingInput {
        log::debug!("[Pipeline::Speech] SpeechEnd ignored while AwaitingInput");
        return;
    }

    if state.pipeline.state() != InteractionState::Listening {
        log::debug!(
            "[Pipeline::Speech] SpeechEnd dropped: state is {:?}, expected Listening",
            state.pipeline.state()
        );
        return;
    }

    state.turn_metrics.record_speech_end();
    transition(
        InteractionState::Thinking,
        None,
        ctx,
        &state.event_sink,
        state,
    );

    log::info!(
        "[Pipeline::Speech] Speech end processed (turn: {})",
        state.pipeline.peek_turn_id()
    );
}
