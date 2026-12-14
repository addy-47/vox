use std::sync::Arc;

use std::{
    sync::{atomic::Ordering, mpsc},
    time::Duration,
};


use crate::{
    core::{
        error::{PipelineError, PipelineImpact},
        events::{InteractionOwner, Severity, VoxEvent},
        state::{AppState, InteractionState},
    },
    pipeline::dictation::{error, transition_dictation},
    services::{
        dictation::DICTATION_SILENCE_AUTOSTOP_MS,
        notifications::lifecycle::{self, LifecycleCard},
        stt::SttCommand,
        vad::{VadCommand, VAD_VALIDATION_TIMEOUT_MS},
    },
};

/// Starts Push-To-Talk dictation recording on hotkey press.
pub fn on_ptt_start(state: &Arc<AppState>) {
    let assistant_state = state.pipeline.state();
    if matches!(
        assistant_state,
        InteractionState::Listening
            | InteractionState::Thinking
            | InteractionState::Speaking
            | InteractionState::Working
    ) {
        log::info!(
            "[Dictation] Hotkey pressed while Assistant engaged ({:?}); dropping",
            assistant_state
        );
        let notify_settings = std::sync::Arc::clone(&state.settings);

        let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
        let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
        let notify_db = state.db.clone();
        let generation = lifecycle::current_card_generation();
        state.runtime_handle.clone().spawn(async move {
            lifecycle::dictation_terminal(
                &notify_settings,
                &notify_event_sink,
                &notify_alert_sink,
                &notify_db,
                LifecycleCard {
                    title: "Dictation",
                    message: "Assistant is currently active",
                    severity: Severity::Info,
                    duration_ms: 2000,
                },
                generation,
            )
            .await;
        });
        return;
    }

    let current = state.pipeline.dictation_state();
    log::debug!(
        "[Dictation::Trace] on_ptt_start invoked (current state: {:?})",
        current
    );
    match current {
        InteractionState::Idle => {
            log::warn!("[Dictation::Trace] Dictation not ready (state Idle); aborting PTT");
            error::on_error(
                PipelineError {
                    turn_id: 0,
                    message: "Dictation is not ready.".to_string(),
                    source: "DictationPtt".to_string(),
                    impact: PipelineImpact::TurnAborted,
                },
                state,
            );
            return;
        }
        InteractionState::Listening => {
            log::debug!("[Dictation::Trace] Already Listening; ignoring duplicate PttStart");
            return;
        }
        InteractionState::Thinking => {
            log::debug!("[Dictation] Already Thinking (transcribing previous speech); ignoring overlapping PttStart");
            let notify_settings = std::sync::Arc::clone(&state.settings);

            let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
            let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
            let notify_db = state.db.clone();
            let generation = lifecycle::current_card_generation();
            state.runtime_handle.clone().spawn(async move {
                lifecycle::dictation_terminal(
                    &notify_settings,
                    &notify_event_sink,
                    &notify_alert_sink,
                    &notify_db,
                    LifecycleCard {
                        title: "Dictation",
                        message: "Previous turn transcribing",
                        severity: Severity::Info,
                        duration_ms: 1500,
                    },
                    generation,
                )
                .await;
            });
            return;
        }
        InteractionState::Ready => {}
        _ => {
            log::warn!(
                "[Dictation::Trace] State {:?} does not accept PttStart; aborting",
                current
            );
            return;
        }
    }

    let (turn_id, _token) = state.pipeline.next_turn();

    // Session open (RULE-DICT-03): the turn stays the session id across
    // utterances; each utterance gets a fresh utterance_id via arm.
    state
        .pipeline
        .dictation_session_open
        .store(true, Ordering::SeqCst);
    state
        .pipeline
        .dictation_session_end_pending
        .store(false, Ordering::SeqCst);
    state
        .pipeline
        .dictation_ended_by_idle
        .store(false, Ordering::SeqCst);
    state.pipeline.touch_dictation_activity();
    arm_ptt_window(state, turn_id);

    let session_idle_timeout_secs = state
        .settings
        .read()
        .map(|s| s.dictation.session_idle_timeout_secs)
        .unwrap_or(0);
    if session_idle_timeout_secs > 0 {
        spawn_session_idle_watcher(
            Arc::clone(state),
            turn_id,
            session_idle_timeout_secs,
        );
    }

    transition_dictation(InteractionState::Listening, state);
    log::info!(
        "[Dictation::Trace] PTT recording started (turn: {}) -> dictation state: Listening",
        turn_id
    );
}

/// Arms one utterance window: allocates the next utterance id and asks
/// the VAD actor to start a fresh WindowedValidation window. Shared by
/// session open and per-utterance re-arm (RULE-DICT-03).
fn arm_ptt_window(state: &Arc<AppState>, turn_id: u32) {
    let auto_stop_ms = state
        .settings
        .read()
        .map(|s| s.dictation.silence_auto_stop_ms)
        .unwrap_or(DICTATION_SILENCE_AUTOSTOP_MS);
    state.pipeline.next_utterance_id();
    let auto_stop_silence_ms = if auto_stop_ms > 0 {
        Some(auto_stop_ms)
    } else {
        None
    };

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            if let Err(e) = engine.vad_tx.send(VadCommand::StartWindowValidation {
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
                    "[Dictation::Trace] VAD window validation started for turn: {}",
                    turn_id
                );
            }
        }
    }
}

/// Decides session continuation after one utterance finalized (STT
/// completion or empty result): toggle-off/hold-release/idle-end ends
/// the session at `Ready`; otherwise re-arm the window at `Listening`.
pub(crate) fn after_utterance_finalized(state: &Arc<AppState>) {
    let end_pending = state
        .pipeline
        .dictation_session_end_pending
        .swap(false, Ordering::SeqCst);
    if end_pending || !state.pipeline.dictation_session_open.load(Ordering::SeqCst) {
        state
            .pipeline
            .dictation_session_open
            .store(false, Ordering::SeqCst);
        state
            .pipeline
            .dictation_ended_by_idle
            .store(false, Ordering::SeqCst);
        transition_dictation(InteractionState::Ready, state);
        return;
    }
    state.pipeline.touch_dictation_activity();
    transition_dictation(InteractionState::Listening, state);
    // The terminal card cleared the resident id at utterance end;
    // re-show the Listening card so live partials keep morphing it
    // across the session (M2). dictation_listening also resets the
    // last-partial gate when it stores the new id.
    let notify_settings = Arc::clone(&state.settings);
    let notify_event_sink = Arc::clone(&state.event_sink);
    let notify_alert_sink = Arc::clone(&state.alert_sink);
    let notify_db = state.db.clone();
    state.runtime_handle.clone().spawn(async move {
        lifecycle::dictation_listening(
            &notify_settings,
            &notify_event_sink,
            &notify_alert_sink,
            &notify_db,
        )
        .await;
    });
    arm_ptt_window(state, state.pipeline.peek_turn_id());
}

/// Rolling idle watcher (RULE-DICT-03.3): sleeps until the activity
/// deadline, re-checks, and ends the session only if still expired and
/// still the same session. No busy poll.
fn spawn_session_idle_watcher(
    state: Arc<AppState>,
    session_turn_id: u32,
    timeout_secs: u64,
) {
    state.runtime_handle.clone().spawn(async move {
        loop {
            let last_activity_ms = state
                .pipeline
                .dictation_last_activity_ms
                .load(Ordering::Relaxed);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let deadline_ms = last_activity_ms.saturating_add(timeout_secs * 1000);
            if now_ms >= deadline_ms {
                let still_open = state.pipeline.dictation_session_open.load(Ordering::SeqCst);
                if !still_open || state.pipeline.peek_turn_id() != session_turn_id {
                    return;
                }
                log::info!(
                    "[Dictation] Session idle timeout ({timeout_secs}s) elapsed; ending session"
                );
                end_session_due_to_idle(&state);
                return;
            }
            tokio::time::sleep(Duration::from_millis(deadline_ms - now_ms)).await;
        }
    });
}

/// Ends a session whose idle deadline expired: marks end-pending, then
/// finalizes a Listening window through the router (same dispatch the
/// hotkey release uses); a Thinking utterance ends via its completion.
fn end_session_due_to_idle(state: &Arc<AppState>) {
    state
        .pipeline
        .dictation_ended_by_idle
        .store(true, Ordering::SeqCst);
    state
        .pipeline
        .dictation_session_end_pending
        .store(true, Ordering::SeqCst);
    match state.pipeline.dictation_state() {
        InteractionState::Listening => {
            match state.event_tx.lock().clone() {
                Some(event_tx) => {
                    if let Err(e) = event_tx.send(VoxEvent::PttStop {
                        owner: InteractionOwner::Dictation,
                    }) {
                        log::warn!(
                            "[Dictation] Idle-end PttStop dispatch failed: {}; forcing session Ready",
                            e
                        );
                        state
                            .pipeline
                            .dictation_session_open
                            .store(false, Ordering::SeqCst);
                        state
                            .pipeline
                            .dictation_session_end_pending
                            .store(false, Ordering::SeqCst);
                        transition_dictation(InteractionState::Ready, state);
                    }
                }
                None => {
                    log::warn!(
                        "[Dictation] No event router for idle-end finalize; forcing session Ready"
                    );
                    state
                        .pipeline
                        .dictation_session_open
                        .store(false, Ordering::SeqCst);
                    state
                        .pipeline
                        .dictation_session_end_pending
                        .store(false, Ordering::SeqCst);
                    transition_dictation(InteractionState::Ready, state);
                }
            }
        }
        InteractionState::Thinking => {
            // Utterance completion consumes the pending end.
        }
        _ => {
            state
                .pipeline
                .dictation_session_open
                .store(false, Ordering::SeqCst);
            state
                .pipeline
                .dictation_session_end_pending
                .store(false, Ordering::SeqCst);
        }
    }
}

/// Finalizes Push-To-Talk dictation recording on hotkey release and dispatches to STT.
pub fn on_ptt_stop(state: &Arc<AppState>) {
    on_ptt_stop_with_sender(state, None);
}

/// Finalizes Push-To-Talk dictation recording with optional direct STT command sender override for testing.
pub fn on_ptt_stop_with_sender(
    state: &Arc<AppState>,
    stt_tx: Option<&mpsc::Sender<SttCommand>>,
) {
    if state.pipeline.dictation_state() != InteractionState::Listening {
        log::debug!(
            "[Dictation::Trace] PttStop dropped: state is not Listening ({:?})",
            state.pipeline.dictation_state()
        );
        return;
    }
    // Utterance end is speech activity for the rolling idle clock.
    state.pipeline.touch_dictation_activity();

    let turn_id = state.pipeline.peek_turn_id();
    log::info!("[Dictation::Trace] on_ptt_stop invoked (turn: {})", turn_id);

    let (vad_tx_opt, engine_stt_tx_opt) = match state.engine.try_lock() {
        Ok(guard) => (
            guard.as_ref().map(|e| e.vad_tx.clone()),
            guard.as_ref().map(|e| e.stt_tx.clone()),
        ),
        Err(_) => {
            log::warn!(
                "[Dictation::Trace] Engine lock contended; could not access vad_tx / stt_tx"
            );
            (None, None)
        }
    };

    let validation_result = if let Some(vad_tx) = vad_tx_opt {
        let (tx, rx) = mpsc::channel();
        if vad_tx
            .send(VadCommand::StopWindowValidation { response_tx: tx })
            .is_ok()
        {
            rx.recv_timeout(Duration::from_millis(VAD_VALIDATION_TIMEOUT_MS))
                .ok()
        } else {
            None
        }
    } else {
        None
    };

    let (is_speech, audio) = match validation_result {
        Some(val) => (val.is_speech_detected, val.audio),
        None => (false, Vec::new()),
    };

    log::debug!(
        "[Dictation] VAD validation complete (turn: {}, is_speech: {}, audio_samples: {})",
        turn_id,
        is_speech,
        audio.len()
    );

    if !is_speech || audio.len() < 1600 {
        // Idle-expiry ends on an empty window are silent (the user did
        // not press anything); user release keeps the warning card.
        let ended_by_idle = state
            .pipeline
            .dictation_ended_by_idle
            .swap(false, Ordering::SeqCst);
        log::info!(
            "[Dictation] Non-speech/short audio (<100ms) discarded (turn: {}) -> returning to Ready (idle_ended={})",
            turn_id,
            ended_by_idle
        );
        if !ended_by_idle {
            let notify_settings = std::sync::Arc::clone(&state.settings);

            let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
            let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
            let notify_db = state.db.clone();
            let generation = lifecycle::current_card_generation();
            state.runtime_handle.clone().spawn(async move {
                lifecycle::dictation_terminal(
                    &notify_settings,
                    &notify_event_sink,
                    &notify_alert_sink,
                    &notify_db,
                    LifecycleCard {
                        title: "No Speech Detected",
                        message: "Speak clearly into the microphone",
                        severity: Severity::Warning,
                        duration_ms: 3000,
                    },
                    generation,
                )
                .await;
            });
        }
        // No-speech finalize only arrives via user release or idle end:
        // the session is over either way (silence auto-stop requires
        // detected speech, so it never lands here mid-session).
        state
            .pipeline
            .dictation_session_open
            .store(false, Ordering::SeqCst);
        state
            .pipeline
            .dictation_session_end_pending
            .store(false, Ordering::SeqCst);
        transition_dictation(InteractionState::Ready, state);
        return;
    }

    log::info!(
        "[Dictation] Valid speech captured (turn: {}, {:.2}s) -> transcribing...",
        turn_id,
        audio.len() as f32 / 16000.0
    );

    let notify_settings = std::sync::Arc::clone(&state.settings);


    let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
    let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
    let notify_db = state.db.clone();
    let generation = lifecycle::current_card_generation();
    state.runtime_handle.clone().spawn(async move {
        lifecycle::dictation_transcribing(&notify_settings, &notify_event_sink, &notify_alert_sink, &notify_db, generation).await;
    });

    transition_dictation(InteractionState::Thinking, state);

    if let Some(tx) = stt_tx {
        if let Err(e) = tx.send(SttCommand::Final {
            turn_id,
            utterance_id: state.pipeline.peek_utterance_id(),
            audio,
            owner: InteractionOwner::Dictation,
        }) {
            log::warn!(
                "[Dictation::Trace] Failed to dispatch Final audio to direct STT sender: {}",
                e
            );
        } else {
            log::info!(
                "[Dictation::Trace] Dispatched final audio to direct STT sender (turn: {})",
                turn_id
            );
        }
    } else if let Some(stt_tx) = engine_stt_tx_opt {
        if let Err(e) = stt_tx.send(SttCommand::Final {
            turn_id,
            utterance_id: state.pipeline.peek_utterance_id(),
            audio,
            owner: InteractionOwner::Dictation,
        }) {
            log::warn!(
                "[Dictation::Trace] Failed to dispatch Final audio to STT: {}",
                e
            );
        } else {
            log::info!(
                "[Dictation::Trace] Dispatched final audio to STT engine (turn: {})",
                turn_id
            );
        }
    }

    log::info!(
        "[Dictation::Trace] Hotkey recording finalized (turn: {}) -> dictation state: Thinking",
        turn_id
    );
}

/// Cancels in-flight PTT dictation recording and discards audio.
pub fn on_ptt_cancel(state: &Arc<AppState>) {
    // Capture before any state transition: a new session's listening
    // store landing between capture and the terminal spawn would
    // otherwise be captured as current and let this stale terminal
    // overwrite/clear the new card.
    let generation = lifecycle::current_card_generation();
    if state.pipeline.dictation_state() == InteractionState::Thinking {
        // STT is already in flight and cannot be discarded here: end
        // the session when the utterance completes (no re-arm).
        log::info!(
            "[Dictation::Trace] Cancel during Thinking -> session ends at utterance completion"
        );
        state
            .pipeline
            .dictation_session_end_pending
            .store(true, Ordering::SeqCst);
        state
            .pipeline
            .dictation_session_open
            .store(false, Ordering::SeqCst);
        return;
    }
    if state.pipeline.dictation_state() != InteractionState::Listening {
        return;
    }

    log::info!("[Dictation::Trace] on_ptt_cancel invoked");
    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            let (resp_tx, _) = mpsc::channel();
            if let Err(e) = engine.vad_tx.send(VadCommand::StopWindowValidation {
                response_tx: resp_tx,
            }) {
                log::warn!(
                    "[Dictation::Trace] Failed to send StopWindowValidation: {}",
                    e
                );
            }
        }
    }

    state
        .pipeline
        .dictation_session_open
        .store(false, Ordering::SeqCst);
    state
        .pipeline
        .dictation_session_end_pending
        .store(false, Ordering::SeqCst);
    state
        .pipeline
        .dictation_ended_by_idle
        .store(false, Ordering::SeqCst);
    transition_dictation(InteractionState::Ready, state);
    let notify_settings = std::sync::Arc::clone(&state.settings);

    let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
    let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
    let notify_db = state.db.clone();
    state.runtime_handle.clone().spawn(async move {
        lifecycle::dictation_terminal(
            &notify_settings,
            &notify_event_sink,
            &notify_alert_sink,
            &notify_db,
            LifecycleCard {
                title: "Dictation",
                message: "Dictation cancelled",
                severity: Severity::Info,
                duration_ms: 1500,
            },
            generation,
        )
        .await;
    });
    log::info!("[Dictation::Trace] PTT cancelled -> dictation state: Ready");
}

/// Assistant takeover (M3): an assistant `start_session` must end any
/// open PTT dictation session explicitly instead of overlapping it.
/// Listening: cancel-discard the pending window (never finalized).
/// Thinking: STT is in flight — mark end-pending and clear open intent
/// so completion lands `Ready` with no re-arm. No session: no-op.
pub(crate) fn end_session_for_assistant_takeover(state: &Arc<AppState>) {
    if !state.pipeline.dictation_session_open.load(Ordering::SeqCst) {
        return;
    }
    match state.pipeline.dictation_state() {
        InteractionState::Listening => {
            log::info!(
                "[Dictation] Assistant session takeover: cancelling open dictation session (Listening)"
            );
            on_ptt_cancel(state);
        }
        InteractionState::Thinking => {
            log::info!(
                "[Dictation] Assistant session takeover during transcription: session ends at utterance completion"
            );
            state
                .pipeline
                .dictation_session_end_pending
                .store(true, Ordering::SeqCst);
            state
                .pipeline
                .dictation_session_open
                .store(false, Ordering::SeqCst);
        }
        _ => {
            state
                .pipeline
                .dictation_session_open
                .store(false, Ordering::SeqCst);
            state
                .pipeline
                .dictation_session_end_pending
                .store(false, Ordering::SeqCst);
        }
    }
}
