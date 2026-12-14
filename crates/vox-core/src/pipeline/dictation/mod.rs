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

/// Helper function to atomically transition dictation state and emit StateChanged to AppWindow::Halo.
pub fn transition_dictation(
    new_state: InteractionState,
    state: &Arc<AppState>,
) {
    if state.pipeline.dictation_state() == new_state {
        return;
    }

    state.pipeline.set_dictation_state(new_state);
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
pub fn handle_event(state: &Arc<AppState>, event: VoxEvent) {
    match event {
        VoxEvent::SpeechStart { .. } => speech::on_speech_start(state),
        VoxEvent::SpeechEnd { .. } => speech::on_speech_end(state),
        VoxEvent::PttStart { .. } => ptt::on_ptt_start(state),
        VoxEvent::PttStop { .. } => ptt::on_ptt_stop(state),
        VoxEvent::PttCancel { .. } => ptt::on_ptt_cancel(state),
        VoxEvent::TranscriptFinal { turn_id, text, .. } => {
            transcript::on_transcript_final(turn_id, text, state)
        }
        VoxEvent::Cancelled { turn_id, .. } => error::on_cancelled(turn_id, state),
        VoxEvent::Error(err) => error::on_error(err, state),
        _ => {}
    }
}

#[cfg(not(desktop))]
pub fn handle_event(_state: &Arc<AppState>, _event: VoxEvent) {}
