use std::sync::Arc;


use crate::{
    core::state::{AppState, InteractionState},
    pipeline::dictation::{ptt, transition_dictation, DictationSession},
};

/// Handles user speech onset for dictation. With an active PTT session it
/// only resets the rolling idle timer (RULE-DICT-03); passive mode allocates
/// its own turn exactly as before.
pub fn on_speech_start(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    if let Some(active) = session.as_mut() {
        ptt::reset_idle_timer(state, active);
        return;
    }
    let current = state.pipeline.dictation_state();
    match current {
        InteractionState::Idle => return,
        InteractionState::Listening => return,
        InteractionState::Thinking => {
            // Pipelined overlap: allocate turn N+1 without aborting turn N STT
        }
        InteractionState::Ready => {}
        _ => return,
    }

    let (turn_id, _token) = state.pipeline.next_turn();
    let utterance_id = state.pipeline.next_utterance_id();
    if let Some(channels) = state.sync_engine_channels() {
        if let Err(e) = channels
            .vad_tx
            .send(crate::services::vad::VadCommand::BindUtterance {
                turn_id,
                utterance_id,
            })
        {
            log::warn!("[Dictation::Speech] Failed to bind utterance: {}", e);
        }
    }
    transition_dictation(InteractionState::Listening, state);
    log::info!(
        "[Dictation::Speech] Passive speech started (turn: {}, utterance: {})",
        turn_id,
        utterance_id
    );
}

/// Handles user speech completion for background passive dictation.
pub fn on_speech_end(state: &Arc<AppState>) {
    if state.pipeline.dictation_state() != InteractionState::Listening {
        return;
    }

    let turn_id = state.pipeline.peek_turn_id();
    transition_dictation(InteractionState::Thinking, state);
    log::info!(
        "[Dictation::Speech] Passive speech ended -> Thinking (turn: {})",
        turn_id
    );
}
