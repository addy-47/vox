use std::sync::Arc;

use std::{sync::mpsc, time::Duration};

use crate::{
    core::{
        events::{InteractionMode, PipelineMode},
        state::{AppState, InteractionOwner, InteractionState},
    },
    pipeline::{assistant::interrupt::on_interrupt, transition, RoutingContext},
    services::{
        audio::SAMPLE_RATE,
        stt::actor::SttCommand,
        vad::{VadCommand, VAD_VALIDATION_TIMEOUT_MS},
    },
};

/// Handles Push-To-Talk key press event, evaluating barge-in and opening the VAD validation window.
pub fn on_ptt_start(state: &Arc<AppState>, ctx: &RoutingContext) {
    state.pipeline.record_user_activity();
    if ctx.interaction_mode == InteractionMode::Passive {
        log::debug!("[Pipeline::Ptt] PttStart dropped in Passive mode");
        return;
    }

    let current_state = state.pipeline.state();
    if current_state == InteractionState::Idle
        || current_state == InteractionState::Paused
        || current_state == InteractionState::Sleeping
    {
        log::warn!(
            "[Pipeline::Ptt] PttStart dropped: session not active ({:?})",
            current_state
        );
        return;
    }

    if current_state == InteractionState::AwaitingInput {
        log::info!("[Pipeline::Ptt] PttStart in AwaitingInput: capturing draft without interrupt");
        let utterance_id = state.pipeline.next_utterance_id();
        if let Ok(guard) = state.engine.try_lock() {
            if let Some(ref engine) = *guard {
                if let Err(e) = engine.vad_tx.send(VadCommand::StartWindowValidation {
                    turn_id: state.pipeline.peek_turn_id(),
                    utterance_id,
                    auto_stop_silence_ms: None,
                    stream_partials: false,
                    owner: InteractionOwner::Assistant,
                }) {
                    log::warn!("[Pipeline::Ptt] Failed to start window validation: {}", e);
                }
            }
        }
        return;
    }

    if current_state == InteractionState::Listening {
        log::warn!("[Pipeline::Ptt] PttStart dropped: already Listening");
        return;
    }

    log::info!(
        "[Pipeline::Ptt] PttStart accepted (state {:?}, mode {:?}/{:?}, owner {:?})",
        current_state,
        ctx.pipeline_mode,
        ctx.interaction_mode,
        ctx.owner
    );

    let turn_id = if current_state == InteractionState::Thinking
        || current_state == InteractionState::Speaking
        || current_state == InteractionState::Working
    {
        on_interrupt(state, ctx)
    } else {
        let (new_turn_id, _) = state.pipeline.next_turn();
        state.pipeline_accumulator.lock().clear();

        if let Ok(guard) = state.engine.try_lock() {
            if let Some(ref engine) = *guard {
                engine.playback_engine.cancel();
            }
        }

        transition(
            InteractionState::Listening,
            None,
            ctx,
            &state.event_sink,
            state,
        );
        new_turn_id
    };

    state.turn_metrics.start_turn(turn_id);

    let utterance_id = state.pipeline.next_utterance_id();
    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            if let Err(e) = engine.vad_tx.send(VadCommand::StartWindowValidation {
                turn_id,
                utterance_id,
                auto_stop_silence_ms: None,
                stream_partials: false,
                owner: InteractionOwner::Assistant,
            }) {
                log::warn!("[Pipeline::Ptt] Failed to start window validation: {}", e);
            }
        }
    }

    log::info!("[Pipeline::Ptt] PTT recording started (turn: {})", turn_id);
}

/// Dispatches validated speech audio to STT worker or realtime actor without a
/// turn transition. Returns `false` when the dispatch channel is closed.
fn dispatch_ptt_final(
    turn_id: u32,
    audio: Vec<f32>,
    stt_tx: &mpsc::Sender<SttCommand>,
    state: &Arc<AppState>,
    ctx: &RoutingContext,
) -> bool {
    log::info!(
        "[Pipeline::Ptt] Dispatching validated PTT audio (turn {}, samples {}, {:.2}s, mode {:?})",
        turn_id,
        audio.len(),
        audio.len() as f32 / SAMPLE_RATE as f32,
        ctx.pipeline_mode
    );

    if ctx.pipeline_mode == PipelineMode::Modular {
        if let Err(e) = stt_tx.send(SttCommand::Final {
            turn_id,
            utterance_id: state.pipeline.peek_utterance_id(),
            audio,
            owner: InteractionOwner::Assistant,
        }) {
            log::warn!("[Pipeline::Ptt] Failed to send Final to STT: {}", e);
            return false;
        }
    } else if ctx.pipeline_mode == PipelineMode::Realtime {
        let i16_samples: Vec<i16> = audio
            .iter()
            .map(|&x| (x.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
        if let Ok(guard) = state.realtime_engine.try_lock() {
            if let Some(ref rt_actor) = *guard {
                if let Err(e) = rt_actor.signal_speech_committed(&i16_samples) {
                    log::warn!("[Pipeline::Ptt] Failed to commit speech turn: {}", e);
                }
            }
        }
    }
    true
}

/// Transitions to Thinking and dispatches validated PTT speech for a normal turn.
fn dispatch_ptt_speech_audio(
    turn_id: u32,
    audio: Vec<f32>,
    stt_tx: &mpsc::Sender<SttCommand>,
    state: &Arc<AppState>,
    ctx: &RoutingContext,
) {
    transition(
        InteractionState::Thinking,
        None,
        ctx,
        &state.event_sink,
        state,
    );
    if !dispatch_ptt_final(turn_id, audio, stt_tx, state, ctx) {
        transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
    }
}

/// Handles Push-To-Talk key release event, querying VAD validation and dispatching audio if confirmed.
pub fn on_ptt_stop(state: &Arc<AppState>, ctx: &RoutingContext) {
    if ctx.interaction_mode == InteractionMode::Passive {
        log::debug!("[Pipeline::Ptt] PttStop dropped in Passive mode");
        return;
    }

    let current_state = state.pipeline.state();
    let awaiting = current_state == InteractionState::AwaitingInput;
    if !awaiting && current_state != InteractionState::Listening {
        log::debug!(
            "[Pipeline::Ptt] PttStop dropped: state is {:?}",
            current_state
        );
        return;
    }

    let turn_id = state.pipeline.peek_turn_id();
    let (vad_tx, stt_tx) = {
        match state.engine.try_lock() {
            Ok(guard) => match guard.as_ref() {
                Some(engine) => (engine.vad_tx.clone(), engine.stt_tx.clone()),
                None => {
                    log::error!("[Pipeline::Ptt] Engine not ready on PTT stop");
                    return;
                }
            },
            Err(_) => {
                log::warn!("[Pipeline::Ptt] Engine lock contended on PTT stop; discarding hold");
                if !awaiting {
                    transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
                }
                return;
            }
        }
    };

    let (response_tx, response_rx) = mpsc::channel();
    if let Err(e) = vad_tx.send(VadCommand::StopWindowValidation { response_tx }) {
        log::warn!("[Pipeline::Ptt] Failed to stop window validation: {}", e);
        if !awaiting {
            transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
        }
        return;
    }

    let validation_result = response_rx
        .recv_timeout(Duration::from_millis(VAD_VALIDATION_TIMEOUT_MS))
        .ok();

    let (is_speech, audio) = match validation_result {
        Some(val) => (val.is_speech_detected, val.audio),
        None => (false, Vec::new()),
    };

    if !is_speech || audio.is_empty() {
        log::info!(
            "[Pipeline::Ptt] Non-speech PTT hold discarded (turn: {})",
            turn_id
        );
        if !awaiting {
            transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
        }
        return;
    }

    let validated_samples = audio.len();
    state.turn_metrics.record_speech_end();

    if awaiting {
        // Draft only: feed STT without changing state or cancelling the turn.
        let dispatched = dispatch_ptt_final(turn_id, audio, &stt_tx, state, ctx);
        log::info!(
            "[Pipeline::Ptt] AwaitingInput draft captured (turn {}, validated_samples {}, dispatched {})",
            turn_id,
            validated_samples,
            dispatched
        );
        return;
    }

    dispatch_ptt_speech_audio(turn_id, audio, &stt_tx, state, ctx);

    log::info!(
        "[Pipeline::Ptt] PTT stop processed (turn {}, validated_samples {}, {:.2}s)",
        turn_id,
        validated_samples,
        validated_samples as f32 / SAMPLE_RATE as f32
    );
}

/// Cancels an in-progress Push-To-Talk recording without speech dispatch and restores Ready state.
pub fn on_ptt_cancel(state: &Arc<AppState>, ctx: &RoutingContext) {
    if ctx.interaction_mode == InteractionMode::Passive {
        log::debug!("[Pipeline::Ptt] PttCancel dropped in Passive mode");
        return;
    }

    if state.pipeline.state() == InteractionState::AwaitingInput {
        // Draft only: close the VAD window without cancelling the suspended turn.
        if let Ok(guard) = state.engine.try_lock() {
            if let Some(ref engine) = *guard {
                let (response_tx, _) = mpsc::channel();
                if let Err(e) = engine
                    .vad_tx
                    .send(VadCommand::StopWindowValidation { response_tx })
                {
                    log::warn!("[Pipeline::Ptt] Failed to stop window validation: {}", e);
                }
            }
        }
        log::info!("[Pipeline::Ptt] AwaitingInput PTT draft cancelled");
        return;
    }

    if state.pipeline.state() != InteractionState::Listening {
        log::debug!("[Pipeline::Ptt] PttCancel dropped: state is not Listening");
        return;
    }

    let is_speech_held = state
        .harness
        .lock()
        .as_ref()
        .map(|h| h.inbox().is_speech_held())
        .unwrap_or(false);

    if is_speech_held {
        if let Some(ref harness) = *state.harness.lock() {
            harness.inbox().release_speech_hold();
        }
        state.pipeline_accumulator.lock().clear();
        transition(
            InteractionState::Working,
            None,
            ctx,
            &state.event_sink,
            state,
        );
        log::info!(
            "[Pipeline::Ptt] PTT cancelled during speech-held turn {}; released hold -> Working",
            state.pipeline.peek_turn_id()
        );
        return;
    }

    state.pipeline_accumulator.lock().clear();
    state.pipeline.cancel_active_turn();

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            engine.playback_engine.cancel();
            let (response_tx, _) = mpsc::channel();
            if let Err(e) = engine
                .vad_tx
                .send(VadCommand::StopWindowValidation { response_tx })
            {
                log::warn!("[Pipeline::Ptt] Failed to stop window validation: {}", e);
            }
        }
    }

    transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
    log::info!(
        "[Pipeline::Ptt] PTT recording cancelled (turn: {})",
        state.pipeline.peek_turn_id()
    );
}

/// Convenience test and invocation wrapper for starting PTT recording.
pub fn ptt_start(state: &Arc<AppState>) -> Result<(), String> {
    let ctx = RoutingContext::from_app_state(state);
    on_ptt_start(state, &ctx);
    Ok(())
}

/// Convenience test and invocation wrapper for stopping PTT recording.
pub async fn ptt_stop(state: &Arc<AppState>) -> Result<(), String> {
    let ctx = RoutingContext::from_app_state(state);
    on_ptt_stop(state, &ctx);
    Ok(())
}

/// Convenience test and invocation wrapper for cancelling PTT recording.
pub fn ptt_cancel(state: &Arc<AppState>) -> Result<(), String> {
    let ctx = RoutingContext::from_app_state(state);
    on_ptt_cancel(state, &ctx);
    Ok(())
}
