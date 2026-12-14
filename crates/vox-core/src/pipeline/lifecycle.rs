use std::{sync::Arc, time::Duration};


use super::{INACTIVITY_PAUSED_TIMEOUT, INACTIVITY_READY_TIMEOUT};
use crate::{
    core::{
        engine::stop_audio_engine,
        events::{IpcEvent, StateChangedPayload, VoxEvent},
        state::{AppState, AppWindow, InteractionOwner, InteractionState},
    },
    pipeline::dictation::DictationInteractionMode,
    services::{llm::actor::cool_down_llm, memory::trim_heap, tts::actor::cool_down_tts},
};

/// Spawns an idle observer for the assistant pipeline that auto-pauses after 7 minutes of Ready
/// and reclaims model RAM after 5 minutes of sustained Paused state.
pub fn spawn_idle_monitor(state: Arc<AppState>) {
    spawn_idle_monitor_with_timeouts(state, INACTIVITY_READY_TIMEOUT, INACTIVITY_PAUSED_TIMEOUT);
}

/// Spawns an idle observer for the assistant pipeline with configurable inactivity timeouts.
pub fn spawn_idle_monitor_with_timeouts(
    state: Arc<AppState>,
    ready_timeout: Duration,
    paused_timeout: Duration,
) {
    state.runtime_handle.clone().spawn(async move {
        let mut state_rx = state.pipeline.subscribe_state();
        loop {
            let current = *state_rx.borrow_and_update();
            if current == InteractionState::Idle {
                if state_rx.changed().await.is_err() {
                    break;
                }
                continue;
            }

            if current == InteractionState::Ready {
                tokio::select! {
                    _ = tokio::time::sleep(ready_timeout) => {
                        if state.pipeline.state() == InteractionState::Ready {
                            log::info!("[Pipeline] Auto-pausing session after idle Ready timeout.");
                            let event_tx_opt = state.event_tx.lock().clone();
                            if let Some(tx) = event_tx_opt {
                                if let Err(e) = tx.send(VoxEvent::PauseSession) {
                                    log::warn!("[Pipeline] Failed to send PauseSession from idle monitor: {}", e);
                                }
                            }
                        }
                    }
                    res = state_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                    }
                }
            } else if current == InteractionState::Paused {
                tokio::select! {
                    _ = tokio::time::sleep(paused_timeout) => {
                        if state.pipeline.state() == InteractionState::Paused {
                            let session_id = state.conversation_id.load(std::sync::atomic::Ordering::Relaxed) as i64;
                            if state.tasks.has_running_tasks(session_id) {
                                log::info!("[Pipeline] Inactive sleep suppressed by RULE-EVT-12: background tasks running");
                                continue;
                            }
                            log::info!("[Pipeline] Offloading idle models after sustained Paused timeout.");
                            let mut lock = state.engine.lock().await;
                            if let Some(ref mut engine) = *lock {
                                cool_down_llm(&mut engine.llm_tx, Some(&state.llm_provider));
                                cool_down_tts(&mut engine.tts_tx, &mut engine.tts_handle);
                            }
                            drop(lock);
                            trim_heap("secondary_paused_offload");

                            state.pipeline.set_state(InteractionState::Sleeping);
                            let turn_id = state.pipeline.peek_turn_id();
                            let payload = StateChangedPayload {
                                owner: InteractionOwner::Assistant,
                                state: "Sleeping".to_string(),
                                turn_id,
                                activity: None,
                            };
                            if let Err(e) = state.event_sink.emit_to(AppWindow::Main,
                                IpcEvent::StateChanged(payload),
                            ) {
                                log::warn!("[Pipeline] Failed to emit Sleeping state_changed: {}", e);
                            }
                            log::info!("[Pipeline] Transitioned to Sleeping after model offload");
                        }
                    }
                    res = state_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                    }
                }
            } else if state_rx.changed().await.is_err() {
                break;
            }
        }
    });
}

/// Spawns the unified dictation standby observer (RULE-DICT-04.2): in PTT
/// mode, when Dictation is `Ready` and the Assistant is `Idle` or `Sleeping`
/// for `dictation.session_idle_timeout_secs`, STT weights and capture unload.
pub fn spawn_dictation_idle_monitor(state: Arc<AppState>) {
    spawn_dictation_idle_monitor_with_timeout(state, None);
}

/// Standby observer with an optional explicit timeout override (tests).
pub fn spawn_dictation_idle_monitor_with_timeout(
    state: Arc<AppState>,
    timeout_override: Option<Duration>,
) {
    if let Some(timeout) = timeout_override {
        if timeout.is_zero() {
            return;
        }
    }
    state.runtime_handle.clone().spawn(async move {
        let mut dictation_rx = state.pipeline.subscribe_dictation_state();
        let mut assistant_rx = state.pipeline.subscribe_state();
        loop {
            let (timeout, standby) = {
                let settings = state
                    .settings
                    .read()
                    .unwrap_or_else(|p| p.into_inner());
                let timeout = timeout_override.unwrap_or_else(|| {
                    Duration::from_secs(settings.dictation.session_idle_timeout_secs)
                });
                let is_ptt =
                    settings.dictation.interaction_mode == DictationInteractionMode::Ptt;
                let standby = is_ptt
                    && !timeout.is_zero()
                    && *dictation_rx.borrow_and_update() == InteractionState::Ready
                    && matches!(
                        *assistant_rx.borrow_and_update(),
                        InteractionState::Idle | InteractionState::Sleeping
                    )
                    && state.event_tx.lock().is_some();
                (timeout, standby)
            };
            if !standby {
                tokio::select! {
                    res = dictation_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = assistant_rx.changed() => {
                        if res.is_err() { break; }
                    }
                }
                continue;
            }

            tokio::select! {
                _ = tokio::time::sleep(timeout) => {
                    let still_standby = state.pipeline.dictation_state() == InteractionState::Ready
                        && matches!(
                            state.pipeline.state(),
                            InteractionState::Idle | InteractionState::Sleeping
                        )
                        && state.event_tx.lock().is_some();
                    if still_standby {
                        log::info!(
                            "[Pipeline] Unloading idle STT/capture after dictation standby timeout ({:?})",
                            timeout
                        );
                        if let Err(e) = stop_audio_engine(&state).await {
                            log::warn!("[Pipeline] Dictation standby unload failed: {}", e);
                        }
                    }
                }
                res = dictation_rx.changed() => {
                    if res.is_err() { break; }
                }
                res = assistant_rx.changed() => {
                    if res.is_err() { break; }
                }
            }
        }
    });
}
