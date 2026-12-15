use std::sync::Arc;


use crate::{
    core::state::{AppState, InteractionState},
    pipeline::dictation::{
        ptt, transition_dictation, DictationInteractionMode, DictationSession,
    },
};

fn dictation_is_ptt(state: &AppState) -> bool {
    state
        .settings
        .read()
        .map(|s| s.dictation.interaction_mode == DictationInteractionMode::Ptt)
        .unwrap_or(true)
}

/// Handles user speech onset for dictation. With an active PTT session it
/// only resets the rolling idle timer (RULE-DICT-03); passive mode allocates
/// its own turn exactly as before.
pub fn on_speech_start(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    if let Some(active) = session.as_mut() {
        ptt::reset_idle_timer(state, active);
        return;
    }
    // B1: in PTT mode a sessionless SpeechStart is stray (e.g. queued before
    // PttStop/PttCancel landed). Passive allocation must never run there:
    // it would wedge Dictation in Thinking with no window owner.
    if dictation_is_ptt(state) {
        log::debug!("[Dictation::Speech] Dropping sessionless SpeechStart in PTT mode");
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
    // B1: same PTT boundary as on_speech_start — a sessionless SpeechEnd in
    // PTT mode has no window owner and must not drive Thinking.
    if dictation_is_ptt(state) {
        log::debug!("[Dictation::Speech] Dropping sessionless SpeechEnd in PTT mode");
        return;
    }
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
