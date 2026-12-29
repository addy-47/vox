use std::sync::Arc;

use std::sync::atomic::Ordering;

use crate::{
    core::{
        events::{IpcEvent, PipelineMode},
        state::{AppState, InteractionState},
    },
    pipeline::{transition, RoutingContext},
};

// `TurnCompleted` persistence has a single writer: the harness terminal
// commit (`finalize_persistence` in `harness/loop.rs`, ISS-12). This module
// only evaluates the duplex latch and metrics on `LlmFinished`.

/// Flushes audio pre-roll buffer in the playback engine based on pipeline mode.
fn flush_pre_roll(state: &Arc<AppState>, mode: &PipelineMode) {
    if *mode == PipelineMode::Realtime {
        state.pipeline.pending_tts_jobs.store(0, Ordering::Relaxed);
    }
    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            engine.playback_engine.flush_pre_roll();
        }
    }
}

/// Finalizes LLM output generation, flushes audio pre-roll, and evaluates the synthesis latch.
pub fn on_llm_finished(turn_id: u32, state: &Arc<AppState>, ctx: &RoutingContext) {
    let active_turn_id = state.pipeline.peek_turn_id();
    if turn_id != active_turn_id {
        log::debug!(
            "[Pipeline::Llm] Dropping stale LlmFinished for turn {} (active: {})",
            turn_id,
            active_turn_id
        );
        return;
    }

    let current_state = state.pipeline.state();
    if current_state != InteractionState::Thinking
        && current_state != InteractionState::Speaking
        && current_state != InteractionState::Working
    {
        log::debug!(
            "[Pipeline::Llm] LlmFinished dropped: state is {:?}, expected Thinking, Speaking, or Working",
            current_state
        );
        return;
    }

    state.turn_metrics.record_llm_finish();
    flush_pre_roll(state, &ctx.pipeline_mode);

    let full_text = state.pipeline_accumulator.lock().assistant_response.clone();
    if !full_text.trim().is_empty() {
        log::info!(
            "[Pipeline::Llm] LlmFinished processed (turn {}, chars {}): '{}'",
            turn_id,
            full_text.chars().count(),
            full_text
        );
    } else {
        // No assistant artifact was produced. The harness discards its staged
        // query at the terminal commit; history stays untouched. No rollback.
        log::warn!(
            "[Pipeline::Llm] LlmFinished with empty response (turn {}); staged query discarded",
            turn_id
        );
    }

    evaluate_synthesis_latch(turn_id, state, ctx);
}

/// Marks the turn complete and resolves quiescence once its audio has drained.
fn evaluate_synthesis_latch(turn_id: u32, state: &Arc<AppState>, ctx: &RoutingContext) {
    state.pipeline.mark_llm_finished(turn_id);

    let pending_jobs = state.pipeline.pending_tts_jobs.load(Ordering::Acquire);
    let sink_active = state.pipeline.sink_occupied.load(Ordering::Acquire);
    if pending_jobs > 0 || sink_active {
        // RULE-EVT-09 §3: keep the current state until the sound card drains.
        log::info!(
            "[Pipeline::Llm] LlmFinished latch marked; audio active (pending_jobs={}, sink_active={}, turn {})",
            pending_jobs,
            sink_active,
            turn_id
        );
        return;
    }

    if state.turn_metrics.playback_start_ms.load(Ordering::Relaxed) == 0 {
        let payload = state.turn_metrics.build_payload(turn_id);
        let _ = state.event_sink.emit(IpcEvent::TurnMetrics(payload));
    }

    transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
    log::info!(
        "[Pipeline::Llm] LlmFinished latch resolved (audio drained) -> Ready (turn {})",
        turn_id
    );

    super::tasks::check_and_dispatch_inbox_tasks(state, ctx);
}
