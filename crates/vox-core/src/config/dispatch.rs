use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};


use crate::{
    config::types::ActiveSelection,
    core::{
        engine::{ensure_memory_embedder, restart_engine_inner, start_audio_engine, stop_audio_engine},
        events::{EngineRestartStatePayload, InteractionMode, IpcEvent, HaloWindowAction},
        state::{AppState, InteractionOwner, InteractionState},
    },
    persistence::models::upsert_model_active,
    pipeline::dictation::{transition_dictation_if_inactive, DictationInteractionMode},
    services::{
        dictation::init_dictation_hotkey_listener,
        memory::{
            spawn_ingestion_sweep, start_consolidation_scheduler, stop_consolidation_scheduler,
            unload_memory_pipeline_onnx_models,
        },
        remote::session::{RemoteLinkState, SessionRole},
        tts::{voice::resolve_voice_index_for_provider, TtsCommand},
        vad::{VadCommand, VadOperationalMode},
    },
};

/// Disk write is deferred by this duration after the last setting change.
/// Prevents thrashing disk on rapid slider updates (dozens of changes/sec).
pub const SETTINGS_SAVE_DEBOUNCE_MS: u64 = 1500;

pub const RESTART_COALESCE_MS: u64 = 150;

pub fn request_engine_restart(
    state: &Arc<AppState>,
    reason: &str,
) -> bool {
    let _ = state.event_sink.emit(IpcEvent::EngineRestartState(EngineRestartStatePayload {
            restarting: true,
            target: Some("engine".to_string()),
        }),
    );

    state.restart_requested.store(true, Ordering::Release);

    if state
        .restart_runner
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        log::debug!(
            "[Settings] Restart already in progress; folding '{}' into it",
            reason
        );
        return true;
    }

    let state = Arc::clone(state);
    let reason = reason.to_string();
    state.runtime_handle.clone().spawn(async move {
        log::info!("[Settings] Engine restart scheduled ({})", reason);
        loop {
            tokio::time::sleep(Duration::from_millis(RESTART_COALESCE_MS)).await;

            if !state.restart_requested.swap(false, Ordering::AcqRel) {
                state.restart_runner.store(false, Ordering::Release);
                if !state.restart_requested.swap(false, Ordering::AcqRel) {
                    break;
                }
                if state
                    .restart_runner
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    break;
                }
                continue;
            }

            state.restart_in_flight.store(true, Ordering::Release);
            let _ = state.event_sink.emit(IpcEvent::EngineRestartState(EngineRestartStatePayload {
                    restarting: true,
                    target: Some("engine".to_string()),
                }),
            );
            let outcome = restart_engine_inner(&state, true).await;
            state.restart_in_flight.store(false, Ordering::Release);

            match outcome {
                Ok(()) => log::info!("[Settings] Engine restart completed"),
                Err(e) => log::error!("[Settings] Engine restart failed: {}", e),
            }
        }
        let _ = state.event_sink.emit(IpcEvent::EngineRestartState(EngineRestartStatePayload {
                restarting: false,
                target: None,
            }),
        );
        log::debug!("[Settings] Engine restart runner finished");
    });

    true
}

async fn handle_dictation_side_effects(
    state: &Arc<AppState>,
    key: &str,
    value: &serde_json::Value,
) {
    if key == "enabled" {
        let enabled = value.as_bool().unwrap_or(true);
        log::info!("[Settings] Dictation Lifecycle Event: enabled={}", enabled);

        let new_dict_state = if enabled {
            InteractionState::Ready
        } else {
            InteractionState::Idle
        };
        // No session event exists for settings (revised RULE-DICT-03.5):
        // with no active session, CAS-transition directly; an active session
        // runs out and lands in Idle at close (router checks enabled). The
        // CAS loses cleanly if the router opened a session in between.
        let applied = transition_dictation_if_inactive(new_dict_state, state);
        let session_active = !applied
            && matches!(
                state.pipeline.dictation_state(),
                InteractionState::Listening | InteractionState::Thinking
            );
        if session_active {
            log::info!(
                "[Settings] Dictation enabled={} while a session is active; it will run out",
                enabled
            );
        }

        let owner: InteractionOwner = state.owner.load(Ordering::Relaxed).into();
        if enabled && owner == InteractionOwner::Dictation {
            let dictation_mode = state
                .settings
                .read()
                .map(|s| s.dictation.interaction_mode)
                .unwrap_or(DictationInteractionMode::Ptt);
            let vad_op_mode = match dictation_mode {
                DictationInteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
                DictationInteractionMode::Ptt => VadOperationalMode::WindowedValidation,
            };
            match state.sync_engine_channels() {
                Some(channels) => {
                    if let Err(e) = channels
                        .vad_tx
                        .send(VadCommand::SetOperationalMode(vad_op_mode))
                    {
                        log::warn!(
                            "[SettingsMutation] Failed to send SetOperationalMode to VAD: {}",
                            e
                        );
                    }
                }
                None => {
                    log::warn!(
                        "[SettingsMutation] No engine channels to send SetOperationalMode to VAD"
                    );
                }
            }
        }


        if !enabled && !session_active {
            state.event_sink.halo_window_action(HaloWindowAction::Destroy);

            if matches!(
                state.pipeline.state(),
                InteractionState::Idle | InteractionState::Sleeping
            ) {
                let state_clone = Arc::clone(state);
                state.runtime_handle.clone().spawn(async move {
                    if let Err(e) = stop_audio_engine(&state_clone).await {
                        log::warn!("[Settings::Mutation] Failed to stop audio engine: {}", e);
                    }
                });
            }
        } else if enabled {
            // Feedback surface is always-on (RULE-DICT-05): ensure the
            // HUD whenever dictation is enabled, in every output mode.
            state.event_sink.halo_window_action(HaloWindowAction::Ensure);
            // M6a: eager engine start only for Passive (continuous VAD needs
            // the engine). PTT stays lazy per RULE-DICT-04 until first press.
            let is_passive = state
                .settings
                .read()
                .map(|s| s.dictation.interaction_mode == DictationInteractionMode::Passive)
                .unwrap_or(false);
            if is_passive {
                let state_clone = Arc::clone(state);
                state.runtime_handle.clone().spawn(async move {
                    if let Err(e) = start_audio_engine(&state_clone).await {
                        log::error!("[Settings] Failed to launch engine for dictation: {}", e);
                    }
                });
            } else {
                log::debug!(
                    "[Settings] Dictation enabled in PTT mode; engine stays lazy until first press"
                );
            }
        }
    } else if key == "output_mode" {
        // Delivery destination only; feedback stays ensured while enabled.
        let enabled = state
            .settings
            .read()
            .map(|s| s.dictation.enabled)
            .unwrap_or(false);
        if enabled {
            state.event_sink.halo_window_action(HaloWindowAction::Ensure);
        }
    } else if key == "interaction_mode" {
        let owner: InteractionOwner = state.owner.load(Ordering::Relaxed).into();
        if owner == InteractionOwner::Dictation {
            if let Ok(mode) = serde_json::from_value::<DictationInteractionMode>(value.clone()) {
                let vad_op_mode = match mode {
                    DictationInteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
                    DictationInteractionMode::Ptt => VadOperationalMode::WindowedValidation,
                };
                match state.sync_engine_channels() {
                    Some(channels) => {
                        if let Err(e) = channels
                            .vad_tx
                            .send(VadCommand::SetOperationalMode(vad_op_mode))
                        {
                            log::warn!("[Settings::Mutation] Failed to update VAD mode on dictation interaction_mode change: {}", e);
                        }
                    }
                    None => {
                        log::warn!(
                            "[Settings::Mutation] No engine channels to update VAD mode on dictation interaction_mode change"
                        );
                    }
                }
            }
        }
    } else if key == "hotkey" {
        if let Some(new_shortcut) = value.as_str() {
            log::info!(
                "[Dictation::Trace] Settings mutation: re-registering global dictation hotkey: '{}'",
                new_shortcut
            );
            if let Err(e) = init_dictation_hotkey_listener(Arc::clone(state), new_shortcut, state.runtime_handle.clone(), std::sync::Arc::clone(&state.hotkey_driver)) {
                log::warn!(
                    "[Dictation::Trace] Failed to re-register dictation hotkey: {:?}",
                    e
                );
            }
        }
    }
}

async fn handle_interaction_side_effects(
    state: &Arc<AppState>,
    key: &str,
    value: &serde_json::Value,
) {
    if key == "mode" {
        let (dictation_enabled, interaction_mode) = state
            .settings
            .read()
            .map(|s| (s.dictation.enabled, s.interaction.mode))
            .unwrap_or((false, InteractionMode::PTT));

        if !dictation_enabled
            && state.pipeline.state() == InteractionState::Idle
            && interaction_mode == InteractionMode::PTT
        {
            let state_clone = Arc::clone(state);
            state.runtime_handle.clone().spawn(async move {
                if let Err(e) = stop_audio_engine(&state_clone).await {
                    log::warn!("[Settings::Mutation] Failed to stop engine: {}", e);
                }
            });
        } else if interaction_mode == InteractionMode::Passive {
            let state_clone = Arc::clone(state);
            state.runtime_handle.clone().spawn(async move {
                if let Err(e) = start_audio_engine(&state_clone).await {
                    log::warn!("[Settings::Mutation] Failed to launch engine: {}", e);
                }
            });
        }

        let owner: InteractionOwner = state.owner.load(Ordering::Relaxed).into();
        if owner == InteractionOwner::Assistant {
            if let Some(engine) = state.engine.lock().await.as_ref() {
                if let Ok(mode) = serde_json::from_value::<InteractionMode>(value.clone()) {
                    if let Err(e) = engine.vad_tx.send(VadCommand::UpdateMode(mode)) {
                        log::warn!("[Settings] Failed to send VadCommand::UpdateMode: {}", e);
                    }
                }
            }
        }
    }
}

async fn handle_memory_side_effects(
    state: &Arc<AppState>,
    key: &str,
    value: &serde_json::Value,
) {
    if key == "consolidation_cadence" || key == "consolidation_time" {
        let cadence = state
            .settings
            .read()
            .map(|s| s.memory.consolidation_cadence.clone())
            .unwrap_or_default();
        if cadence == "daily" {
            let state_arc = Arc::clone(state);
            start_consolidation_scheduler(state_arc);
        } else {
            stop_consolidation_scheduler(state);
        }
    } else if key == "context_retrieval_enabled" {
        let enabled = value.as_bool().unwrap_or(false);
        if let Some(ref mut h) = *state.harness.lock() {
            h.set_memory_retrieval_enabled(enabled);
        }
        if enabled {
            let is_active = state.pipeline.state() != InteractionState::Idle;
            if is_active {
                let settings = state
                    .settings
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                ensure_memory_embedder(&settings, &state.runtime_handle, std::sync::Arc::clone(&state.paths));
            }
        } else {
            state.runtime_handle.clone().spawn_blocking(|| {
                unload_memory_pipeline_onnx_models();
                log::info!("[Settings] Memory embedder evicted on retrieval disable");
            });
        }
    } else if key == "pipeline_processing_enabled" {
        let enabled = value.as_bool().unwrap_or(false);
        if enabled {
            let state_arc = Arc::clone(state);
            spawn_ingestion_sweep(state_arc, None);
            log::info!("[Settings] Pipeline processing enabled; spawned ingestion sweep");
        } else if let Some(token) = state.ingestion_cancel.lock().take() {
            token.cancel();
            log::info!(
                "[Settings] Pipeline processing disabled; cancelled running ingestion sweep"
            );
        }
    }
}

async fn handle_active_model_side_effects(
    state: &AppState,
    domain: &str,
    value: &serde_json::Value,
) {
    if let Ok(active) = serde_json::from_value::<ActiveSelection>(value.clone()) {
        if active.model.trim().is_empty() {
            log::warn!(
                "[Settings] Skipping models-table upsert for {} with empty model id",
                domain
            );
            return;
        }
        if let Ok(conn) = state.db.connect() {
            if let Err(e) = upsert_model_active(
                &conn,
                &active.model,
                domain,
                &active.category,
                active.provider.as_deref(),
            )
            .await
            {
                log::warn!(
                    "[Settings] Failed to record active model in database for {}: {}",
                    domain,
                    e
                );
            }
        }
    }
}

pub async fn handle_setting_side_effects(
    state: &Arc<AppState>,
    domain: &str,
    key: &str,
    value: &serde_json::Value,
) {
    if domain == "memory" && key == "private_mode" {
        let is_private = value.as_bool().unwrap_or(false);
        state
            .telemetry
            .is_private_mode
            .store(is_private, Ordering::Relaxed);
        log::info!("[Settings] Privacy Mode updated: enabled={}", is_private);
    } else if domain == "dictation" {
        handle_dictation_side_effects(state, key, value).await;
    } else if domain == "interaction" {
        handle_interaction_side_effects(state, key, value).await;
        if key == "web_search_enabled" {
            let enabled = value.as_bool().unwrap_or(false);
            if let Some(ref mut h) = *state.harness.lock() {
                h.set_web_search_enabled(enabled);
            }
            log::info!(
                "[Settings] Interaction web search runtime enabled={}",
                enabled
            );
        }
    } else if domain == "memory" {
        handle_memory_side_effects(state, key, value).await;
    } else if (domain == "llm" || domain == "tts" || domain == "stt") && key == "active" {
        handle_active_model_side_effects(state, domain, value).await;
    } else if domain == "remote" && key == "accepts_controllers" {
        let accepts = value.as_bool().unwrap_or(false);
        if state.remote_manager.role() == SessionRole::Host {
            if !accepts {
                log::info!("[Remote] accepts_controllers disabled: disconnecting active links and setting Disabled");
                let _ = state.remote_manager.disconnect_host_initiated().await;
                state.remote_manager.set_peer_identity(None);
                state.remote_manager.set_state(RemoteLinkState::Disabled);
            } else {
                log::info!("[Remote] accepts_controllers enabled: reconciling link state from paired_devices");
                state.remote_manager.hydrate_from_db(&state.db).await;
            }
        }
    }
}

/// Dispatches a hot-update command to the appropriate worker thread.
/// Called only for `WorkerCommand` policy settings.
pub async fn dispatch_worker_command(
    state: &Arc<AppState>,
    domain: &str,
    key: &str,
    value: &serde_json::Value,
) {
    let engine_lock = state.engine.lock().await;

    if let Some(engine) = engine_lock.as_ref() {
        match (domain, key) {
            ("vad", "threshold") => {
                if let Some(v) = value.as_f64() {
                    if let Err(e) = engine.vad_tx.send(VadCommand::UpdateThreshold(v as f32)) {
                        log::warn!(
                            "[Settings] Failed to send VadCommand::UpdateThreshold: {}",
                            e
                        );
                    }
                    log::debug!("[Settings] VadCommand::UpdateThreshold({}) dispatched", v);
                }
            }
            ("vad", "ptt_noise_gate") => {
                if let Some(v) = value.as_f64() {
                    if let Err(e) = engine.vad_tx.send(VadCommand::UpdateNoiseGate(v as f32)) {
                        log::warn!(
                            "[Settings] Failed to send VadCommand::UpdateNoiseGate: {}",
                            e
                        );
                    }
                    log::debug!("[Settings] VadCommand::UpdateNoiseGate({}) dispatched", v);
                }
            }
            ("vad", "silence_duration_ms") => {
                if let Some(v) = value.as_u64() {
                    if let Err(e) = engine
                        .vad_tx
                        .send(VadCommand::UpdateSilenceDuration(v as u32))
                    {
                        log::warn!(
                            "[Settings] Failed to send VadCommand::UpdateSilenceDuration: {}",
                            e
                        );
                    }
                    log::debug!(
                        "[Settings] VadCommand::UpdateSilenceDuration({}) dispatched",
                        v
                    );
                }
            }
            ("vad", "speech_onset_ms") => {
                if let Some(v) = value.as_u64() {
                    if let Err(e) = engine.vad_tx.send(VadCommand::UpdateSpeechOnset(v as u32)) {
                        log::warn!(
                            "[Settings] Failed to send VadCommand::UpdateSpeechOnset: {}",
                            e
                        );
                    }
                    log::debug!("[Settings] VadCommand::UpdateSpeechOnset({}) dispatched", v);
                }
            }
            ("tts", "voice_id" | "voice" | "active_voice_id") => {
                if let Some(ref tts_tx) = engine.tts_tx {
                    if let Some(id) = value.as_str() {
                        // The voice index is resolved against the ACTIVE
                        // provider's catalogue. Resolving it against the
                        // Kokoro catalogue for every provider handed the
                        // worker an index that named a different voice, or no
                        // voice at all.
                        let provider = state
                            .settings
                            .read()
                            .map(|s| s.tts.active.model.clone())
                            .unwrap_or_default();
                        match resolve_voice_index_for_provider(&provider, id) {
                            Ok(idx) => {
                                if let Err(e) = tts_tx.send(TtsCommand::SetVoice(idx)) {
                                    log::warn!(
                                        "[Settings] Failed to send TtsCommand::SetVoice: {}",
                                        e
                                    );
                                }
                                log::debug!(
                                    "[Settings] TtsCommand::SetVoice({}) dispatched for provider {}",
                                    idx,
                                    provider
                                );
                            }
                            Err(e) => {
                                // An unrecognised provider id is never resolved
                                // to a catalogue index: a wrong index would
                                // silently select a voice the user did not
                                // choose.
                                log::warn!(
                                    "[Settings] Voice index not resolved for provider {}: {}",
                                    provider,
                                    e
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Returns true if `dispatch_worker_command` handles the given `(domain, key)` combination.
pub fn dispatch_worker_command_has_arm(domain: &str, key: &str) -> bool {
    matches!(
        (domain, key),
        ("vad", "threshold")
            | ("vad", "ptt_noise_gate")
            | ("vad", "silence_duration_ms")
            | ("vad", "speech_onset_ms")
            | ("tts", "voice_id" | "voice" | "active_voice_id")
    )
}

/// Schedules a debounced settings save: cancels any pending save, spawns a new
/// task that waits `SETTINGS_SAVE_DEBOUNCE_MS` then writes to disk.
pub async fn schedule_debounced_save(state: Arc<AppState>) {
    let mut debounce = state.save_debounce.lock().await;

    // Cancel the previous pending write
    if let Some(handle) = debounce.take() {
        handle.abort();
    }

    // Scrubbed at snapshot time so an ephemeral boot override's dictation
    // trio can never reach disk via this debounced save (RULE-CLI-07).
    let snapshot = state.scrubbed_settings_snapshot();

    let paths = Arc::clone(&state.paths);
    let handle = state.runtime_handle.clone().spawn(async move {
        tokio::time::sleep(Duration::from_millis(SETTINGS_SAVE_DEBOUNCE_MS)).await;

        // Use spawn_blocking to avoid stalling the async executor with synchronous I/O
        let result = tokio::task::spawn_blocking(move || snapshot.save(&paths)).await;

        match result {
            Ok(Ok(_)) => log::debug!("[Settings] Debounced save completed."),
            Ok(Err(e)) => log::error!("[Settings] Debounced save failed: {}", e),
            Err(e) => log::error!("[Settings] Debounced save task panicked: {}", e),
        }
    });

    *debounce = Some(handle);
}
