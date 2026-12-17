use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use crate::{
    core::{
        engine::stop_audio_engine,
        events::{HaloWindowAction, Severity, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState},
    },
    pipeline::dictation::{transition_dictation, DictationInteractionMode, DictationSession},
    services::{
        dictation::DICTATION_SILENCE_AUTOSTOP_MS,
        notifications::lifecycle::FeedbackCard,
        remote::session::RemoteLinkState,
        stt::SttCommand,
        vad::{VadCommand, VAD_VALIDATION_TIMEOUT_MS},
    },
};

const MIN_WINDOW_SPEECH_SAMPLES: usize = 1600;

fn remote_connected(state: &AppState) -> bool {
    state.remote_manager.state() == RemoteLinkState::Connected
}

/// Hold-key press / IPC `ptt_start` (dictation owner).
pub fn on_ptt_start(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    if remote_connected(state) {
        log::info!(
            "[Dictation] PttStart dropped while remote controller is Connected (RULE-OWN-13)"
        );
        return;
    }
    if session.is_some() {
        if state.pipeline.dictation_state() == InteractionState::Thinking {
            // M7: transient only — a replaceable terminal here would consume
            // the active turn's resident card id.
            feedback_transient(
                state,
                "Dictation",
                "Previous turn transcribing",
                Severity::Info,
                1500,
            );
        } else {
            log::debug!("[Dictation::Trace] Already Listening; ignoring duplicate PttStart");
        }
        return;
    }
    open_session(state, session);
}

/// Hold-key release / IPC `ptt_stop` (dictation owner): sets `closing` and
/// finalizes any Listening utterance; in Thinking it closes at completion.
pub fn on_ptt_stop(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    let Some(active) = session.as_mut() else {
        return;
    };
    match state.pipeline.dictation_state() {
        InteractionState::Listening => {
            active.closing = true;
            finalize_listening_window(state, session, FinalizeOrigin::UserStop);
        }
        InteractionState::Thinking => {
            active.closing = true;
        }
        _ => {}
    }
}

/// Toggle resolved atomically on the router: Ready starts, Listening stops,
/// Thinking marks closing (RULE-DICT-03, RULE-OWN-08). When the pill is already
/// open in `Ready` state (after a manual pill Mic pause), pressing the hotkey
/// closes the pill instead of re-opening a listening session.
pub fn on_ptt_toggle(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    if remote_connected(state) {
        log::info!(
            "[Dictation] PttToggle dropped while remote controller is Connected (RULE-OWN-13)"
        );
        return;
    }
    state.hud_pinned_by_pill.store(false, Ordering::Relaxed);
    if session.is_none() {
        if state.hud_visible.swap(false, Ordering::Relaxed) {
            state.local_agreement.lock().reset_session();
            state
                .event_sink
                .halo_window_action(HaloWindowAction::Destroy);
            log::info!("[Dictation] PttToggle closed paused Halo pill");
            return;
        }
        open_session(state, session);
        return;
    }
    match state.pipeline.dictation_state() {
        InteractionState::Listening => {
            if let Some(active) = session.as_mut() {
                active.closing = true;
            }
            finalize_listening_window(state, session, FinalizeOrigin::UserStop);
        }
        InteractionState::Thinking => {
            if let Some(active) = session.as_mut() {
                active.closing = true;
            }
        }
        _ => {}
    }
}

/// Escape / Halo hide / IPC `ptt_cancel` (dictation owner).
pub fn on_ptt_cancel(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    cancel_active_session(state, session);
}

/// VAD 1200ms silence in PTT mode: finalize this utterance, keep session open.
pub fn on_speech_end(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    if session.is_none() {
        return;
    }
    if state.pipeline.dictation_state() == InteractionState::Listening {
        finalize_listening_window(state, session, FinalizeOrigin::SpeechEnd);
    }
}

/// Rolling idle expiry (revised RULE-DICT-03.4): epoch-guarded silent close.
pub fn on_idle_timeout(
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
    turn_id: u32,
) {
    let matches = session
        .as_ref()
        .is_some_and(|active| active.matches_turn(turn_id));
    if !matches {
        log::debug!("[Dictation] Dropping stale idle timeout (turn {})", turn_id);
        return;
    }
    match state.pipeline.dictation_state() {
        InteractionState::Listening => {
            if let Some(active) = session.as_mut() {
                active.closing = true;
                active.closed_by_idle = true;
            }
            finalize_listening_window(state, session, FinalizeOrigin::IdleTimeout);
        }
        InteractionState::Thinking => {
            if let Some(active) = session.as_mut() {
                active.closing = true;
                active.closed_by_idle = true;
            }
        }
        _ => {}
    }
}

/// Async output-router completion for one utterance (RULE-DICT-03.3).
pub fn on_output_complete(
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
    turn_id: u32,
) {
    if let Some(active) = session.as_ref() {
        if !active.matches_turn(turn_id) {
            log::debug!(
                "[Dictation] Dropping stale output completion (turn {})",
                turn_id
            );
            return;
        }
    }
    after_utterance_finalized(state, session);
}

/// Decides session continuation after one utterance finalized: re-arm at
/// `Listening` while not closing, close to Ready/Idle while closing.
pub(crate) fn after_utterance_finalized(
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
) {
    let Some(active) = session.as_mut() else {
        transition_dictation(close_target(state), state);
        return;
    };
    if !active.closing {
        let turn_id = active.turn_id;
        let utterance_id = state.pipeline.next_utterance_id();
        active.utterance_id = utterance_id;
        state.local_agreement.lock().reset_session();
        state.hud_pinned_by_pill.store(false, Ordering::Relaxed);
        state.hud_visible.store(true, Ordering::Relaxed);
        transition_dictation(InteractionState::Listening, state);
        state.event_sink.halo_window_action(HaloWindowAction::Show);
        state.dictation_feedback.show_listening(turn_id);
        arm_ptt_window(state, turn_id, utterance_id);
        reset_idle_timer(state, active);
        return;
    }

    let closed_by_idle = active.closed_by_idle;
    let ended = take_session(session);
    if let Some(ended_session) = ended {
        state
            .dictation_feedback
            .session_ended(ended_session.turn_id);
    }
    transition_dictation(close_target(state), state);
    close_pill_if_unpinned(state);
    if closed_by_idle {
        unload_idle_engine(state);
    }
}

/// Assistant takeover (SessionStart row): closes any open dictation session
/// inside the router before the Assistant session mounts.
pub(crate) fn end_session_for_assistant_takeover(
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
) {
    cancel_active_session(state, session);
}

/// Discard/cancel the active session: Listening windows are discarded via
/// `StopWindowValidation`; Thinking utterances close at completion.
fn cancel_active_session(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    let Some(active) = session.as_mut() else {
        return;
    };
    match state.pipeline.dictation_state() {
        InteractionState::Listening => {
            let turn_id = active.turn_id;
            discard_window(state);
            feedback_terminal(
                state,
                turn_id,
                "Dictation",
                "Dictation cancelled",
                Severity::Info,
                1500,
            );
            let ended = take_session(session);
            if let Some(ended_session) = ended {
                state
                    .dictation_feedback
                    .session_ended(ended_session.turn_id);
            }
            transition_dictation(close_target(state), state);
            state.hud_pinned_by_pill.store(false, Ordering::Relaxed);
            close_pill_if_unpinned(state);
        }
        InteractionState::Thinking => {
            active.closing = true;
        }
        _ => {}
    }
}

fn open_session(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    // B2: PTT sessions open only in PTT mode (RULE-DICT-03.5). In Passive
    // mode the hotkey must not kick VAD out of ContinuousSegmentation.
    let is_ptt = state
        .settings
        .read()
        .map(|s| s.dictation.interaction_mode == DictationInteractionMode::Ptt)
        .unwrap_or(true);
    if !is_ptt {
        log::debug!("[Dictation] Dropping PTT open in Passive mode");
        return;
    }
    let turn_id_peek = state.pipeline.peek_turn_id();
    if state.pipeline.dictation_state() == InteractionState::Idle {
        log::warn!("[Dictation] Trigger dropped: dictation disabled (Idle)");
        feedback_terminal(
            state,
            turn_id_peek,
            "Dictation",
            "Dictation is disabled in Settings",
            Severity::Info,
            2000,
        );
        return;
    }
    if state.pipeline.dictation_state() == InteractionState::Thinking {
        // Defensive: Thinking without a session should be unreachable in PTT
        // mode after the B1 guard, but never consume a resident card here.
        feedback_transient(
            state,
            "Dictation",
            "Previous turn transcribing",
            Severity::Info,
            1500,
        );
        return;
    }
    if state.pipeline.dictation_state() != InteractionState::Ready {
        log::debug!(
            "[Dictation::Trace] State {:?} does not accept a new session",
            state.pipeline.dictation_state()
        );
        return;
    }

    let assistant_state = state.pipeline.state();
    if matches!(
        assistant_state,
        InteractionState::Listening
            | InteractionState::Thinking
            | InteractionState::Speaking
            | InteractionState::Working
            | InteractionState::AwaitingInput
    ) {
        log::info!(
            "[Dictation] Trigger dropped while Assistant engaged ({:?})",
            assistant_state
        );
        feedback_terminal(
            state,
            turn_id_peek,
            "Dictation",
            "Cannot use dictation hotkey while Assistant is engaged",
            Severity::Info,
            2000,
        );
        return;
    }

    let (turn_id, _token) = state.pipeline.next_turn();
    let utterance_id = state.pipeline.next_utterance_id();
    *session = Some(DictationSession::new(turn_id, utterance_id));
    arm_ptt_window(state, turn_id, utterance_id);
    if let Some(active) = session.as_mut() {
        reset_idle_timer(state, active);
    }
    state.local_agreement.lock().reset_session();
    state.hud_pinned_by_pill.store(false, Ordering::Relaxed);
    state.hud_visible.store(true, Ordering::Relaxed);
    transition_dictation(InteractionState::Listening, state);
    state.event_sink.halo_window_action(HaloWindowAction::Show);
    state.dictation_feedback.show_listening(turn_id);
    log::info!(
        "[Dictation::Trace] Session opened (turn: {}, utterance: {}) -> Listening",
        turn_id,
        utterance_id
    );
}

/// Arms one utterance window with explicit identity on the VAD actor.
fn arm_ptt_window(state: &Arc<AppState>, turn_id: u32, utterance_id: u32) {
    let auto_stop_ms = state
        .settings
        .read()
        .map(|s| s.dictation.silence_auto_stop_ms)
        .unwrap_or(DICTATION_SILENCE_AUTOSTOP_MS);
    let auto_stop_silence_ms = if auto_stop_ms > 0 {
        Some(auto_stop_ms)
    } else {
        None
    };
    match state.sync_engine_channels() {
        Some(channels) => {
            if let Err(e) = channels.vad_tx.send(VadCommand::StartWindowValidation {
                turn_id,
                utterance_id,
                auto_stop_silence_ms,
                stream_partials: true,
                owner: InteractionOwner::Dictation,
            }) {
                log::warn!(
                    "[Dictation::Trace] Failed to start window validation: {}",
                    e
                );
            } else {
                log::info!(
                    "[Dictation::Trace] VAD window validation started (turn: {}, utterance: {})",
                    turn_id,
                    utterance_id
                );
            }
        }
        None => log::warn!("[Dictation::Trace] No engine channels to arm VAD window"),
    }
}

/// (Re)arms the single cancellable rolling idle timer for this session.
pub(crate) fn reset_idle_timer(state: &Arc<AppState>, session: &mut DictationSession) {
    session.cancel_idle_timer();
    // M4: a closing session never re-arms the 5-minute timer.
    if session.closing {
        return;
    }
    session.closed_by_idle = false;
    let timeout_secs = state
        .settings
        .read()
        .map(|s| s.dictation.session_idle_timeout_secs)
        .unwrap_or(0);
    if timeout_secs == 0 {
        return;
    }
    let turn_id = session.turn_id;
    let event_tx = state.event_tx.lock().clone();
    let Some(event_tx) = event_tx else {
        log::warn!("[Dictation] No event router to arm session idle timer");
        return;
    };
    let handle = state.runtime_handle.clone().spawn(async move {
        tokio::time::sleep(Duration::from_secs(timeout_secs)).await;
        if let Err(e) = event_tx.send(VoxEvent::DictationIdleTimeout { turn_id }) {
            log::warn!("[Dictation] Idle-timeout dispatch failed: {}", e);
        }
    });
    session.idle_timer = Some(handle.abort_handle());
}

/// Why a Listening window is being finalized synchronously on the router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinalizeOrigin {
    SpeechEnd,
    UserStop,
    IdleTimeout,
}

/// Runs `StopWindowValidation` synchronously via the sync vad channel
/// (revised plan §5: bounded wait for the validation result on this turn).
fn finalize_listening_window(
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
    origin: FinalizeOrigin,
) {
    let Some(active) = session.as_ref() else {
        return;
    };
    let turn_id = active.turn_id;
    let utterance_id = active.utterance_id;
    let closing = active.closing;
    let closed_by_idle = active.closed_by_idle;

    let channels = state.sync_engine_channels();
    let validation = channels.as_ref().and_then(|channels| {
        let (response_tx, response_rx) = std::sync::mpsc::channel();
        if channels
            .vad_tx
            .send(VadCommand::StopWindowValidation { response_tx })
            .is_err()
        {
            return None;
        }
        response_rx
            .recv_timeout(Duration::from_millis(VAD_VALIDATION_TIMEOUT_MS))
            .ok()
    });
    let (is_speech, audio) = match validation {
        Some(result) => (result.is_speech_detected, result.audio),
        None => (false, Vec::new()),
    };

    if is_speech && audio.len() >= MIN_WINDOW_SPEECH_SAMPLES {
        log::info!(
            "[Dictation] Speech window finalized (turn: {}, {:.2}s) -> transcribing",
            turn_id,
            audio.len() as f32 / 16000.0
        );
        state.dictation_feedback.show_transcribing(turn_id);
        transition_dictation(InteractionState::Thinking, state);
        if origin != FinalizeOrigin::IdleTimeout && !closing {
            if let Some(active) = session.as_mut() {
                reset_idle_timer(state, active);
            }
        }
        match channels {
            Some(channels) => {
                if let Err(e) = channels.stt_tx.send(SttCommand::Final {
                    turn_id,
                    utterance_id,
                    audio,
                    owner: InteractionOwner::Dictation,
                }) {
                    log::warn!("[Dictation] Failed to dispatch Final audio to STT: {}", e);
                    close_after_failed_dispatch(state, session);
                }
            }
            None => {
                log::warn!("[Dictation] No STT channel to dispatch Final audio");
                close_after_failed_dispatch(state, session);
            }
        }
        return;
    }

    // Empty/short/undelivered window.
    if closing {
        let ended = take_session(session);
        if let Some(ended_session) = ended {
            state
                .dictation_feedback
                .session_ended(ended_session.turn_id);
        }
        if origin != FinalizeOrigin::IdleTimeout {
            feedback_terminal(
                state,
                turn_id,
                "No Speech Detected",
                "Speak clearly into the microphone",
                Severity::Warning,
                3000,
            );
        }
        transition_dictation(close_target(state), state);
        close_pill_if_unpinned(state);
        if closed_by_idle || origin == FinalizeOrigin::IdleTimeout {
            unload_idle_engine(state);
        }
        return;
    }

    // SpeechEnd on a spurious short window: session stays open; re-arm a
    // fresh utterance window and keep Listening (closing remains false).
    log::info!(
        "[Dictation] Short window discarded on SpeechEnd (turn {}); re-arming utterance",
        turn_id
    );
    let fresh_utterance_id = state.pipeline.next_utterance_id();
    if let Some(active) = session.as_mut() {
        active.utterance_id = fresh_utterance_id;
        reset_idle_timer(state, active);
    }
    arm_ptt_window(state, turn_id, fresh_utterance_id);
}

fn close_after_failed_dispatch(state: &Arc<AppState>, session: &mut Option<DictationSession>) {
    let ended = take_session(session);
    if let Some(ended_session) = ended {
        state
            .dictation_feedback
            .session_ended(ended_session.turn_id);
    }
    transition_dictation(close_target(state), state);
    close_pill_if_unpinned(state);
}

fn close_pill_if_unpinned(state: &AppState) {
    state.local_agreement.lock().reset_session();
    if !state.hud_pinned_by_pill.load(Ordering::Relaxed) {
        state.hud_visible.store(false, Ordering::Relaxed);
        state
            .event_sink
            .halo_window_action(HaloWindowAction::Destroy);
    }
}

fn take_session(session: &mut Option<DictationSession>) -> Option<DictationSession> {
    let mut ended = session.take();
    if let Some(active) = ended.as_mut() {
        active.cancel_idle_timer();
    }
    ended
}

/// Discards the pending VAD window without transcribing it.
fn discard_window(state: &Arc<AppState>) {
    if let Some(channels) = state.sync_engine_channels() {
        let (response_tx, _) = std::sync::mpsc::channel();
        if let Err(e) = channels
            .vad_tx
            .send(VadCommand::StopWindowValidation { response_tx })
        {
            log::warn!("[Dictation] Failed to discard window on cancel: {}", e);
        }
    }
}

/// Landing state at session close: `Idle` when dictation was disabled
/// mid-session, otherwise `Ready` (RULE-DICT-03.4/03.5).
pub(crate) fn close_target(state: &AppState) -> InteractionState {
    let enabled = state
        .settings
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .dictation
        .enabled;
    if enabled {
        InteractionState::Ready
    } else {
        InteractionState::Idle
    }
}

/// Immediate STT/capture unload for an idle-expired close while the
/// Assistant track is inactive (RULE-DICT-04.1, PTT mode).
fn unload_idle_engine(state: &Arc<AppState>) {
    let is_ptt = state
        .settings
        .read()
        .map(|s| {
            s.dictation.interaction_mode
                == crate::pipeline::dictation::DictationInteractionMode::Ptt
        })
        .unwrap_or(false);
    if !is_ptt {
        return;
    }
    if !matches!(
        state.pipeline.state(),
        InteractionState::Idle | InteractionState::Sleeping
    ) {
        return;
    }
    let unload_state = Arc::clone(state);
    state.runtime_handle.clone().spawn(async move {
        if let Err(e) = stop_audio_engine(&unload_state).await {
            log::warn!("[Dictation] Idle-close engine unload failed: {}", e);
        }
    });
}

/// Ephemeral gating toast that never touches the resident lifecycle card.
fn feedback_transient(
    state: &Arc<AppState>,
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: u64,
) {
    state.dictation_feedback.show_transient(FeedbackCard {
        title: title.to_string(),
        message: message.to_string(),
        severity,
        duration_ms,
    });
}

fn feedback_terminal(
    state: &Arc<AppState>,
    turn_id: u32,
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: u64,
) {
    state.dictation_feedback.show_terminal(
        turn_id,
        FeedbackCard {
            title: title.to_string(),
            message: message.to_string(),
            severity,
            duration_ms,
        },
    );
}
