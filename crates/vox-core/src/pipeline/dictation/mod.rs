use std::sync::Arc;

pub mod config;
#[cfg(desktop)]
pub mod error;
#[cfg(desktop)]
pub mod ptt;
#[cfg(desktop)]
pub mod speech;
#[cfg(desktop)]
pub mod transcript;

pub use config::*;

use crate::core::{
    events::{IpcEvent, StateChangedPayload, VoxEvent},
    state::{AppState, AppWindow, InteractionOwner, InteractionState},
};

/// Single-writer dictation session owned exclusively by the `vox-router`
/// pump (RULE-DICT-04A). Never shared across threads.
pub struct DictationSession {
    pub turn_id: u32,
    pub utterance_id: u32,
    pub closing: bool,
    pub idle_timer: Option<tokio::task::AbortHandle>,
}

impl DictationSession {
    pub fn new(turn_id: u32, utterance_id: u32) -> Self {
        Self {
            turn_id,
            utterance_id,
            closing: false,
            idle_timer: None,
        }
    }

    pub fn matches_turn(&self, turn_id: u32) -> bool {
        self.turn_id == turn_id
    }

    /// True when the idle timer has fired (finished) without being re-armed.
    /// This is the sole idle-origin marker: PTT stop/toggle never finish it.
    pub fn idle_expired(&self) -> bool {
        self.idle_timer
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
    }

    pub fn cancel_idle_timer(&mut self) {
        if let Some(handle) = self.idle_timer.take() {
            handle.abort();
        }
    }
}

/// Helper function to atomically transition dictation state and emit StateChanged to AppWindow::Halo.
pub fn transition_dictation(
    new_state: InteractionState,
    state: &Arc<AppState>,
) {
    if state.pipeline.dictation_state() == new_state {
        return;
    }

    state.pipeline.set_dictation_state(new_state);
    emit_dictation_state_changed(state, new_state);
}

/// CAS transition used by settings dispatch: applies only when no dictation
/// session is active (not Listening/Thinking). Returns false cleanly when
/// the router opened a session first, so dispatch can never overwrite a
/// live session. Emits StateChanged only on an actual change.
pub fn transition_dictation_if_inactive(
    new_state: InteractionState,
    state: &Arc<AppState>,
) -> bool {
    loop {
        let current = state.pipeline.dictation_state();
        if matches!(
            current,
            InteractionState::Listening | InteractionState::Thinking
        ) {
            return false;
        }
        if current == new_state {
            return true;
        }
        if state
            .pipeline
            .compare_exchange_dictation_state(current, new_state)
        {
            emit_dictation_state_changed(state, new_state);
            return true;
        }
    }
}

fn emit_dictation_state_changed(state: &Arc<AppState>, new_state: InteractionState) {
    let turn_id = state.pipeline.peek_turn_id();
    let state_str = match new_state {
        InteractionState::Idle => "Idle",
        InteractionState::Ready => "Ready",
        InteractionState::Listening => "Listening",
        InteractionState::Thinking => "Thinking",
        InteractionState::Error => "Error",
        _ => {
            log::warn!("[Dictation] Invalid transition target: {:?}", new_state);
            return;
        }
    };
    let payload = StateChangedPayload {
        owner: InteractionOwner::Dictation,
        state: state_str.to_string(),
        turn_id,
        activity: None,
    };
    if let Err(e) = state.event_sink.emit_to(AppWindow::Halo, IpcEvent::StateChanged(payload)) {
        log::warn!("[Dictation] Failed to emit state_changed: {}", e);
    }
}

/// Main event dispatcher for the unified dictation domain.
#[cfg(desktop)]
pub fn handle_event(
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
    event: VoxEvent,
) {
    match event {
        VoxEvent::SpeechStart { .. } => speech::on_speech_start(state, session),
        VoxEvent::SpeechEnd { .. } => {
            if session.is_some() {
                ptt::on_speech_end(state, session);
            } else {
                speech::on_speech_end(state);
            }
        }
        VoxEvent::PttStart { .. } => ptt::on_ptt_start(state, session),
        VoxEvent::PttStop { .. } => ptt::on_ptt_stop(state, session),
        VoxEvent::PttCancel { .. } => ptt::on_ptt_cancel(state, session),
        VoxEvent::PttToggle { .. } => ptt::on_ptt_toggle(state, session),
        VoxEvent::DictationOutputComplete { turn_id } => {
            ptt::on_output_complete(state, session, turn_id)
        }
        VoxEvent::DictationIdleTimeout { turn_id } => {
            ptt::on_idle_timeout(state, session, turn_id)
        }
        VoxEvent::TranscriptFinal { turn_id, text, .. } => {
            transcript::on_transcript_final(turn_id, text, state, session)
        }
        VoxEvent::Cancelled { turn_id, .. } => error::on_cancelled(turn_id, state, session),
        VoxEvent::Error(err) => error::on_error(err, state, session),
        _ => {}
    }
}

#[cfg(not(desktop))]
pub fn handle_event(
    _state: &Arc<AppState>,
    _session: &mut Option<DictationSession>,
    _event: VoxEvent,
) {
}
