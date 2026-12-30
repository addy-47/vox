use std::{
    fs::read_to_string,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread::{Builder, JoinHandle},
    time::{Duration, Instant},
};

use ringbuf::traits::Split;

use crate::{
    config::VoxSettings,
    core::{
        defaults::DEFAULT_TTS_SPEED,
        error::{PipelineImpact, VoxIpcError},
        events::{InteractionMode, IpcEvent, Severity, TranscriptPayload, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState, SyncEngineChannels},
    },
    monitoring::TelemetryEvent,
    persistence::{worker::spawn_persistence_worker, PersistenceEvent},
    pipeline::{
        assistant::session::resolve_llm_execution_params, dictation::DictationInteractionMode,
        router::spawn_router, target_window,
    },
    services::{
        audio::{
            detect_audio_output_mode,
            playback::{PlaybackEngineHandles, PlaybackTelemetryHandles},
            sink::PlaybackReferenceTap,
            spawn_aec_worker, spawn_audio_route_watcher, AecCommand, AecProcessor, AudioStream,
            PlaybackEngine, SharedRingProducer, AEC_REFERENCE_BUFFER_SAMPLES,
        },
        llm::{
            actor::{cool_down_llm, warm_up_llm, LlmWarmUpHandles},
            LlmCommand, QWEN_MODEL_DIR, QWEN_MODEL_FILE,
        },
        memory::{ensure_embedder_loaded, is_embedder_loaded, trim_heap, unload_all_onnx_models},
        notifications::{notify, Action, NotificationCategory, NotificationParams},
        remote::{
            audio::{NetworkAudioCapture, NetworkAudioIngestor, NetworkAudioSink},
            session::RemoteLinkState,
        },
        stt::{
            actor::{spawn_stt_worker, SttActorChannels, SttActorHandles, SttCommand},
            create_stt_instance_from_settings, SttProvider,
        },
        tts::{
            actor::{cool_down_tts, warm_up_tts, TtsWarmUpConfig, TtsWarmUpHandles},
            resolve_reference_audio, TtsCommand, SUPERTONIC_MODEL_DIR,
        },
        vad::{
            actor::{spawn_vad_actor, VadActorChannels, VadActorConfig, VadActorHandles},
            create_vad_instance_from_settings, VadBackend, VadCommand,
        },
    },
    setup::manifest::VoxManifest,
};

/// Native audio and worker thread runtime bundle for the modular voice engine.
pub struct VoxEngine {
    pub audio_stream: AudioStream,
    pub stt_tx: mpsc::Sender<SttCommand>,
    pub vad_tx: mpsc::Sender<VadCommand>,
    pub aec_tx: Option<mpsc::Sender<AecCommand>>,
    pub llm_tx: Option<mpsc::Sender<LlmCommand>>,
    pub tts_tx: Option<mpsc::Sender<TtsCommand>>,
    pub telemetry_tx: crossbeam_channel::Sender<TelemetryEvent>,
    pub pipeline_tx: mpsc::Sender<VoxEvent>,
    pub playback_engine: Arc<PlaybackEngine>,
    pub aec_handle: Option<JoinHandle<()>>,
    pub stt_handle: Option<JoinHandle<()>>,
    pub vad_handle: Option<JoinHandle<()>>,
    pub route_watcher_handle: Option<JoinHandle<()>>,
    pub llm_handle: Option<JoinHandle<()>>,
    pub tts_handle: Option<JoinHandle<()>>,
    pub orchestrator_handle: Option<JoinHandle<()>>,
}

const RING_BUFFER_SIZE: usize = 16000 * 4; // 4s buffer

/// Total bound for joining engine threads during stop before detaching.
const ENGINE_THREAD_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Poll interval while waiting for engine threads to finish.
const ENGINE_THREAD_JOIN_POLL: Duration = Duration::from_millis(10);
/// Bound for awaiting STT model load/warmup before allowing `SessionStart` to enter `Ready`.
const STT_WARMUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Ensures the persistence background worker is active and holds a valid channel.
fn ensure_persistence_worker(state: &AppState) {
    let mut persist_lock = state.persist_tx.lock();
    if persist_lock.is_none() {
        log::info!("[Core::Engine] Spawning persistence worker");
        let tx = spawn_persistence_worker(
            state.runtime_handle.clone(),
            Arc::clone(&state.paths),
            Arc::clone(&state.db),
            Arc::clone(&state.telemetry.is_db_healthy),
            Arc::clone(&state.telemetry.latest_persistence_rate),
            Arc::clone(&state.telemetry.is_private_mode),
        );
        *persist_lock = Some(tx);
    }
}

/// Ensures the models manifest is loaded into memory from disk.
async fn ensure_manifest_loaded(state: &AppState) {
    let mut m = state.manifest.write().await;
    if m.is_none() {
        let manifest_path = state.paths.models.join("models_manifest.json");
        if manifest_path.exists() {
            if let Ok(content) = read_to_string(&manifest_path) {
                if let Ok(manifest) = serde_json::from_str::<VoxManifest>(&content) {
                    *m = Some(manifest);
                }
            }
        }
    }
}

/// Resolves and instantiates the active STT provider.
fn create_stt_instance(state: &AppState) -> Result<Box<dyn SttProvider>, String> {
    let settings = state
        .settings
        .read()
        .map_err(|e| format!("[Core::Engine] Settings lock poisoned: {}", e))?;
    let models_dir = state.paths.models.clone();
    create_stt_instance_from_settings(&settings.stt, &models_dir)
        .map_err(|e| format!("[Core::Engine] {}", e))
}

/// Resolves and instantiates the active VAD backend engine.
async fn create_vad_instance(state: &AppState) -> Result<VadBackend, String> {
    let settings = state
        .settings
        .read()
        .map_err(|e| format!("[Core::Engine] Settings lock poisoned: {}", e))?;
    let models_dir = state.paths.models.clone();
    let init_output = create_vad_instance_from_settings(&settings.vad, &models_dir)
        .map_err(|e| format!("[Core::Engine] {}", e))?;

    if let (Some(_from), Some(reason)) = (init_output.fallback_from, init_output.fallback_reason) {
        log::warn!("[Core::Engine] VAD fallback active: {:?}", reason);
        let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
        let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
        let db_clone = state.db.clone();
        state.runtime_handle.clone().spawn(async move {
            let _ = notify(
                &notify_event_sink,
                &notify_alert_sink,
                &db_clone,
                NotificationParams {
                    impact: Some(PipelineImpact::Degraded),
                    severity: Severity::Warning,
                    action: Action::Transient,
                    category: NotificationCategory::Models,
                    title: "VAD Model Fallback",
                    message: "Configured VAD model missing. Falling back to Earshot.",
                    duration_ms: Some(4000),
                    group_key: Some("vad:fallback"),
                    session_id: None,
                    metadata: None,
                },
            )
            .await;
        });
    }

    Ok(init_output.backend)
}

/// Creates and initializes the CPAL audio playback engine.
fn create_playback_engine(
    state: &AppState,
    event_tx: mpsc::Sender<VoxEvent>,
    reference_tap: Option<PlaybackReferenceTap>,
) -> Result<Arc<PlaybackEngine>, String> {
    let telemetry_handles = PlaybackTelemetryHandles {
        energy: Arc::clone(&state.telemetry.latest_playback_energy),
        low: Arc::clone(&state.telemetry.latest_playback_low),
        mid: Arc::clone(&state.telemetry.latest_playback_mid),
        high: Arc::clone(&state.telemetry.latest_playback_high),
        underruns: Arc::clone(&state.pipeline.playback_underruns),
    };

    let engine_handles = PlaybackEngineHandles {
        cancel_flag: Arc::clone(&state.pipeline.hardware_cancel_flag),
        state_atomic: Arc::clone(&state.pipeline.assistant_state_atomic),
        current_turn_id: Arc::clone(&state.pipeline.turn_id),
        pending_synthesis_jobs: Arc::clone(&state.pipeline.pending_tts_jobs),
        sink_occupied: Arc::clone(&state.pipeline.sink_occupied),
        event_tx,
        is_playback_muted: Arc::clone(&state.pipeline.is_playback_muted),
        turn_metrics: Some(Arc::clone(&state.turn_metrics)),
    };

    let pe = PlaybackEngine::new(
        engine_handles,
        telemetry_handles,
        reference_tap,
        state.runtime_handle.clone(),
    )
    .map_err(|e| format!("[Core::Engine] Playback engine init failed: {}", e))?;

    // Remote session: route TTS downlink to the phone speaker.
    if state.remote_manager.state() == RemoteLinkState::Connected {
        let sink = NetworkAudioSink::new(
            state.remote_manager.audio_link_slot(),
            Arc::new(AtomicU64::new(1)),
        );
        pe.set_remote_sink(Some(Arc::new(sink)));
    }

    Ok(Arc::new(pe))
}

fn init_audio_stream(
    state: &AppState,
    cap_prod: ringbuf::HeapProd<f32>,
    event_tx: mpsc::Sender<VoxEvent>,
    stt_tx: mpsc::Sender<SttCommand>,
) -> Result<AudioStream, String> {
    let shared_prod = SharedRingProducer::new(cap_prod);
    let epoch = Arc::new(AtomicU64::new(0));
    let net_cap = Arc::new(
        NetworkAudioCapture::new(
            shared_prod.clone(),
            Arc::clone(&epoch),
            Arc::clone(&state.pipeline.ingestion_gate),
        )
        .with_event_tx(event_tx)
        .with_stt(stt_tx, Arc::clone(&state.pipeline.turn_id)),
    );

    *state.remote_audio_ingestor.lock() =
        Some(Arc::clone(&net_cap) as Arc<dyn NetworkAudioIngestor + Send + Sync>);

    let audio_stream = AudioStream::new(shared_prod, Arc::clone(&state.pipeline.ingestion_gate))
        .map_err(|e| e.to_string())?;

    if state.remote_manager.state() == RemoteLinkState::Connected {
        let _ = audio_stream.pause();
    } else {
        audio_stream.start().map_err(|e| e.to_string())?;
    }

    Ok(audio_stream)
}

/// Starts the global Vox native audio engine, initializes hardware streams, and spawns worker threads.
pub async fn start_audio_engine(state: &Arc<AppState>) -> Result<(), String> {
    let mut lock = state.engine.lock().await;
    if lock.is_some() {
        log::info!("[Core::Engine] Audio Engine is already running");
        return Ok(());
    }

    log::info!("[Core::Engine] Booting 3-Tier Audio Engine...");

    ensure_manifest_loaded(state).await;
    ensure_persistence_worker(state);

    let (stt_tx, stt_rx) = mpsc::channel();
    let (vad_tx, vad_rx) = mpsc::channel();
    let (vox_event_tx, vox_event_rx) = mpsc::channel();

    let stt_provider = create_stt_instance(state)?;
    let vad = create_vad_instance(state).await?;

    let (threshold, silence_duration_ms, speech_onset_ms, mode, audio_mode) = {
        let s = state
            .settings
            .read()
            .map_err(|e| format!("[Core::Engine] Settings lock poisoned: {}", e))?;
        let active_owner: InteractionOwner = state.owner.load(Ordering::Relaxed).into();
        let mode = match active_owner {
            InteractionOwner::Dictation => match s.dictation.interaction_mode {
                DictationInteractionMode::Passive => InteractionMode::Passive,
                DictationInteractionMode::Ptt => InteractionMode::PTT,
            },
            InteractionOwner::Assistant => s.interaction.mode,
        };
        let audio_mode = detect_audio_output_mode();
        log::info!(
            "[Core::Engine] Auto-detected audio output route: {:?}",
            audio_mode
        );
        (
            s.vad.threshold,
            s.vad.silence_duration_ms,
            s.vad.speech_onset_ms,
            mode,
            audio_mode,
        )
    };

    let _is_remote = state.remote_manager.state() == RemoteLinkState::Connected;

    let cap_ring_buffer = ringbuf::HeapRb::<f32>::new(RING_BUFFER_SIZE);
    let (cap_prod, cap_cons) = cap_ring_buffer.split();

    state
        .pipeline
        .engine_shutdown
        .store(false, Ordering::Relaxed);

    // In remote mode the controller already ran AEC and VAD before sending frames.
    // The host skips both workers and feeds incoming audio directly to STT via
    // SpeechStart / SpeechEnd boundary signals from the audio socket (spec §7.6).
    let (aec_tx, aec_handle, vad_handle, reference_tap) = {
        let (aec_tx, aec_rx) = mpsc::channel();

        let aec_ref_rb = ringbuf::HeapRb::<f32>::new(AEC_REFERENCE_BUFFER_SAMPLES);
        let (ref_prod, ref_cons) = aec_ref_rb.split();
        let reference_tap = PlaybackReferenceTap::new(ref_prod);

        let aec = AecProcessor::new(Some(ref_cons))
            .map_err(|e| format!("[Core::Engine] AEC init failed: {}", e))?;

        let clean_ring_buffer = ringbuf::HeapRb::<f32>::new(RING_BUFFER_SIZE);
        let (clean_prod, clean_cons) = clean_ring_buffer.split();

        let aec_handle = spawn_aec_worker(
            aec,
            cap_cons,
            clean_prod,
            Arc::clone(&state.pipeline.engine_shutdown),
            Some(aec_rx),
        )
        .map_err(|e| format!("[Core::Engine] Failed to spawn AEC worker: {}", e))?;

        let vad_config = VadActorConfig {
            paths: Arc::clone(&state.paths),
            initial_threshold: threshold,
            initial_silence_duration_ms: silence_duration_ms,
            initial_speech_onset_ms: speech_onset_ms,
            initial_mode: mode,
            initial_audio_mode: audio_mode,
        };

        let vad_handles = VadActorHandles {
            state_atomic: Arc::clone(&state.pipeline.assistant_state_atomic),
            turn_id_atomic: Arc::clone(&state.pipeline.turn_id),
            audio_suppressed: Arc::new(AtomicBool::new(false)),
            engine_shutdown: Arc::clone(&state.pipeline.engine_shutdown),
            dropped_counter: Arc::clone(&state.telemetry.dropped_telemetry_events),
            purged_frames_counter: Arc::new(AtomicU64::new(0)),
            ingestion_gate: Arc::clone(&state.pipeline.ingestion_gate),
            owner_atomic: Arc::clone(&state.owner),
        };

        let vad_channels = VadActorChannels {
            stt_tx: stt_tx.clone(),
            vad_rx,
            telemetry_tx: state.telemetry.telemetry_tx.clone(),
            vox_event_tx: Some(vox_event_tx.clone()),
        };

        let vad_handle = Builder::new()
            .name("vox-vad-actor".to_string())
            .spawn(move || {
                if let Err(e) =
                    spawn_vad_actor(vad, clean_cons, vad_channels, vad_handles, vad_config)
                {
                    log::error!(
                        "[Core::Engine] VAD actor thread terminated with error: {:?}",
                        e
                    );
                }
            })
            .map_err(|e| format!("[Core::Engine] Failed to spawn VAD thread: {}", e))?;

        (
            aec_tx,
            Some(aec_handle),
            Some(vad_handle),
            Some(reference_tap),
        )
    };

    let partial_sink = Arc::clone(&state.event_sink);
    let partial_feedback = Arc::clone(&state.dictation_feedback);
    let partial_event_tx = vox_event_tx.clone();
    let partial_dictation_atomic = Arc::clone(&state.pipeline.dictation_state_atomic);
    #[cfg(desktop)]
    let partial_settings = Arc::clone(&state.settings);
    #[cfg(desktop)]
    let partial_agreement = Arc::clone(&state.local_agreement);
    #[cfg(desktop)]
    let partial_handle = state.runtime_handle.clone();
    #[cfg(desktop)]
    let partial_paths = Arc::clone(&state.paths);
    let partial_emitter = Some(Arc::new(
        move |turn_id: u32, owner: InteractionOwner, text: String| {
            let target = target_window(owner);
            log::debug!(
                "[STT::Partial::Trace] turn={} owner={:?} target={} chars={}",
                turn_id,
                owner,
                target,
                text.chars().count()
            );
            if let Err(e) = partial_sink.emit_to(
                target,
                IpcEvent::TranscriptPartial(TranscriptPayload {
                    turn_id,
                    text: text.clone(),
                    owner: Some(owner),
                }),
            ) {
                log::trace!(
                    "[Core::Engine] Failed to emit partial transcript IPC: {}",
                    e
                );
            }
            if owner == InteractionOwner::Dictation {
                // FIFO feedback actor enqueue only (RULE-NOTIF-08): the STT
                // worker thread never spawns notification subprocesses.
                partial_feedback.update_partial(turn_id, text.clone());
                // Rolling idle refresh (RULE-DICT-03): speech activity re-enters
                // the router as SpeechStart only while Listening. The PTT session
                // branch resets the idle timer; the passive Listening branch
                // returns harmlessly and can never allocate a turn. Thinking and
                // no-session states never emit.
                let dictation_state =
                    InteractionState::from(partial_dictation_atomic.load(Ordering::SeqCst));
                if dictation_state == InteractionState::Listening {
                    if let Err(e) = partial_event_tx.send(VoxEvent::SpeechStart {
                        owner: InteractionOwner::Dictation,
                    }) {
                        log::warn!("[Core::Engine] Failed to emit partial SpeechStart: {}", e);
                    }
                    #[cfg(desktop)]
                    {
                        use crate::pipeline::dictation::DictationOutputMode;
                        use crate::services::dictation::{
                            input::create_input_adapter,
                            session::{paste_transport, PasteTransport},
                        };
                        let (stream_uinput, transliterate_enabled) = partial_settings
                            .read()
                            .map(|s| {
                                (
                                    s.dictation.output_mode == DictationOutputMode::Paste,
                                    s.stt.transliterate_enabled,
                                )
                            })
                            .unwrap_or((false, false));
                        if stream_uinput && paste_transport() == PasteTransport::UinputTyping {
                            if let Some(delta) = partial_agreement.lock().next_delta(turn_id, &text)
                            {
                                let paths_for_translit = Arc::clone(&partial_paths);
                                partial_handle.spawn_blocking(move || {
                                    let typed = crate::services::translit::transliterate_if_hi(
                                        &delta,
                                        true,
                                        transliterate_enabled,
                                        &paths_for_translit,
                                    );
                                    if !typed.is_empty() {
                                        if let Err(e) = create_input_adapter().type_text(&typed) {
                                            log::debug!(
                                                "[Dictation::LocalAgreement] Live delta type skipped: {:?}",
                                                e
                                            );
                                        }
                                    }
                                });
                            }
                        }
                    }
                }
            }
        },
    )
        as Arc<dyn Fn(u32, InteractionOwner, String) + Send + Sync>);

    let stt_channels = SttActorChannels {
        rx: stt_rx,
        pipeline_event_tx: Some(vox_event_tx.clone()),
        partial_emitter,
        diagnostics_audio_dir: Some(state.paths.diagnostics.join("audio")),
    };

    let stt_handles = SttActorHandles {
        cancel_flag: Arc::clone(&state.pipeline.hardware_cancel_flag),
        engine_shutdown: Arc::clone(&state.pipeline.engine_shutdown),
    };

    let stt_handle = spawn_stt_worker(stt_channels, stt_provider, stt_handles)
        .map_err(|e| format!("[Core::Engine] Failed to spawn STT worker: {}", e))?;

    let audio_stream = init_audio_stream(state, cap_prod, vox_event_tx.clone(), stt_tx.clone())?;

    let playback_engine = create_playback_engine(state, vox_event_tx.clone(), reference_tap)?;
    let orchestrator_handle = spawn_router(Arc::clone(state), vox_event_rx)?;
    let route_watcher_handle =
        spawn_audio_route_watcher(vad_tx.clone(), Arc::clone(&state.pipeline.engine_shutdown));

    *state.sync_engine_channels.lock() = Some(SyncEngineChannels {
        vad_tx: vad_tx.clone(),
        stt_tx: stt_tx.clone(),
    });

    *lock = Some(VoxEngine {
        audio_stream,
        stt_tx,
        vad_tx,
        aec_tx: Some(aec_tx),
        llm_tx: None,
        tts_tx: None,
        telemetry_tx: state.telemetry.telemetry_tx.clone(),
        pipeline_tx: vox_event_tx.clone(),
        playback_engine,
        aec_handle,
        stt_handle: Some(stt_handle),
        vad_handle,
        route_watcher_handle,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: Some(orchestrator_handle),
    });

    state.tasks.set_event_tx(vox_event_tx.clone());
    *state.event_tx.lock() = Some(vox_event_tx);

    log::info!("[Core::Engine] 3-Tier Audio Engine online");
    Ok(())
}

/// Bounded-joins engine worker threads under one shared deadline
/// (`ENGINE_THREAD_JOIN_TIMEOUT`). Threads that outlive the bound are
/// detached with a warning; the calling thread never joins itself (the
/// router thread reaches stop via `block_on` on the EndSession path).
async fn join_engine_threads(handles: Vec<(&'static str, JoinHandle<()>)>) {
    let deadline = Instant::now() + ENGINE_THREAD_JOIN_TIMEOUT;
    let current_id = std::thread::current().id();
    for (label, handle) in handles {
        if handle.thread().id() == current_id {
            log::warn!(
                "[Core::Engine] Detaching {} thread: stop called from the worker itself",
                label
            );
            continue;
        }
        while !handle.is_finished() && Instant::now() < deadline {
            tokio::time::sleep(ENGINE_THREAD_JOIN_POLL).await;
        }
        if handle.is_finished() {
            if let Err(e) = handle.join() {
                log::warn!("[Core::Engine] {} thread panicked: {:?}", label, e);
            } else {
                log::info!("[Core::Engine] {} thread joined", label);
            }
        } else {
            log::warn!(
                "[Core::Engine] Detaching {} thread after {:?} join bound",
                label,
                ENGINE_THREAD_JOIN_TIMEOUT
            );
        }
    }
}

/// Shuts down all audio engine background threads, flushes persistence, and unloads models.
pub async fn stop_audio_engine(state: &AppState) -> Result<(), String> {
    let mut engine = {
        let mut lock = state.engine.lock().await;
        match lock.take() {
            Some(e) => e,
            None => return Ok(()),
        }
    };

    log::info!("[Core::Engine] Shutting down audio engine threads");

    state
        .pipeline
        .engine_shutdown
        .store(true, Ordering::Relaxed);
    *state.sync_engine_channels.lock() = None;
    if state.pipeline.state() == InteractionState::Sleeping {
        // RULE-DICT-04: idle STT/capture unload preserves Assistant Sleeping.
        log::info!("[Core::Engine] Preserving Sleeping state during engine unload");
    } else {
        state.pipeline.set_state(InteractionState::Idle);
    }
    state.tasks.clear_event_tx();
    *state.event_tx.lock() = None;

    let _ = engine.pipeline_tx.send(VoxEvent::Shutdown);
    let _ = engine.stt_tx.send(SttCommand::Shutdown);
    let _ = engine.vad_tx.send(VadCommand::Shutdown);

    cool_down_llm(&mut engine.llm_tx, Some(&state.llm_provider));
    cool_down_tts(&mut engine.tts_tx, &mut engine.tts_handle);

    // Bounded-join every worker before native unload: detached STT/VAD
    // threads may still be inside blocking inference against the models
    // `unload_all_onnx_models` releases (double-cycle SIGSEGV, M3).
    let mut handles: Vec<(&'static str, JoinHandle<()>)> = Vec::new();
    if let Some(handle) = engine.stt_handle.take() {
        handles.push(("stt", handle));
    }
    if let Some(handle) = engine.vad_handle.take() {
        handles.push(("vad", handle));
    }
    if let Some(handle) = engine.aec_handle.take() {
        handles.push(("aec", handle));
    }
    if let Some(handle) = engine.orchestrator_handle.take() {
        handles.push(("router", handle));
    }
    if let Some(handle) = engine.route_watcher_handle.take() {
        handles.push(("route_watcher", handle));
    }
    if let Some(handle) = engine.llm_handle.take() {
        handles.push(("llm", handle));
    }
    if let Some(handle) = engine.tts_handle.take() {
        handles.push(("tts", handle));
    }
    join_engine_threads(handles).await;

    {
        let mut persist_lock = state.persist_tx.lock();
        if let Some(tx) = persist_lock.take() {
            let _ = tx.send(PersistenceEvent::Shutdown);
        }
    }

    unload_all_onnx_models();
    trim_heap("stop_audio_engine");
    log::info!("[Core::Engine] Audio engine resources cleanly released");
    Ok(())
}

/// Synchronous wrapper for stop_audio_engine on the stored runtime handle.
pub async fn restart_engine_inner(
    state: &Arc<AppState>,
    reengage_session: bool,
) -> Result<(), VoxIpcError> {
    let active_session_id = if state.pipeline.state() != InteractionState::Idle {
        let conv_id = state.conversation_id.load(Ordering::Relaxed);
        if conv_id > 0 {
            Some(conv_id as i64)
        } else {
            None
        }
    } else {
        None
    };

    stop_audio_engine(state)
        .await
        .map_err(VoxIpcError::Engine)?;
    start_audio_engine(state)
        .await
        .map_err(VoxIpcError::Engine)?;

    if reengage_session {
        if active_session_id.is_some() && state.pipeline.state() == InteractionState::Sleeping {
            state.pipeline.set_state(InteractionState::Idle);
        }
        if let Some(sid) = active_session_id {
            log::info!(
                "[Core::Engine] Re-engaging active session {} post-restart",
                sid
            );
            let event_tx = state
                .event_tx
                .lock()
                .clone()
                .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;

            event_tx
                .send(VoxEvent::SessionStart {
                    owner: InteractionOwner::Assistant,
                    session_id: Some(sid),
                })
                .map_err(|e| {
                    VoxIpcError::Engine(format!("Failed to send SessionStart on restart: {}", e))
                })?;
        }
    }

    Ok(())
}

pub fn stop_audio_engine_sync(state: &AppState) -> Result<(), String> {
    state.runtime_handle.block_on(stop_audio_engine(state))
}

/// Initializes and warms up the LLM and TTS actor threads asynchronously if not already loaded.
pub async fn ensure_modular_workers(state: &AppState) -> Result<(), String> {
    let (llm_path, tts_path, settings) = {
        let s = state
            .settings
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let models_dir = state.paths.models.clone();
        let llm = models_dir.join(QWEN_MODEL_DIR).join(QWEN_MODEL_FILE);
        let tts = models_dir.join(SUPERTONIC_MODEL_DIR);
        (llm, tts, s)
    };

    let voice_id = if !settings.tts.active_voice_id.is_empty() {
        Some(settings.tts.active_voice_id.as_str())
    } else {
        None
    };
    let conn = state.db.connect().ok();
    let reference_audio = if let Some(ref c) = conn {
        resolve_reference_audio(c, voice_id).await
    } else {
        None
    };

    let Some(_claim) = WarmUpClaim::acquire(&state.worker_warmup_claimed) else {
        log::debug!(
            "[Core::Engine] LLM/TTS warm-up already in progress; skipping duplicate construction"
        );
        return Ok(());
    };

    let (needs_llm, needs_tts, playback_engine, pipeline_tx) = {
        let lock = state.engine.lock().await;
        let engine = lock.as_ref().ok_or("Audio engine not ready")?;
        (
            engine.llm_tx.is_none(),
            engine.tts_tx.is_none(),
            Arc::clone(&engine.playback_engine),
            engine.pipeline_tx.clone(),
        )
    };

    let mut new_llm_tx = None;
    let mut new_llm_handle = None;
    if needs_llm {
        let llm_params = resolve_llm_execution_params(&state.db, &settings, &state.paths).await;
        warm_up_llm(
            LlmWarmUpHandles {
                llm_tx: &mut new_llm_tx,
                llm_handle: &mut new_llm_handle,
                llm_provider_cache: Some(Arc::clone(&state.llm_provider)),
            },
            &settings,
            &llm_params,
            &llm_path,
            &state.paths,
        )?;
    }

    let mut new_tts_tx = None;
    let mut new_tts_handle = None;
    if needs_tts {
        warm_up_tts(
            TtsWarmUpHandles {
                tts_tx: &mut new_tts_tx,
                tts_handle: &mut new_tts_handle,
                cancel_flag: Arc::clone(&state.pipeline.hardware_cancel_flag),
                engine_shutdown: Arc::clone(&state.pipeline.engine_shutdown),
                playback_engine,
                pending_synthesis_jobs: Some(Arc::clone(&state.pipeline.pending_tts_jobs)),
                telemetry_rtf: Some(Arc::clone(&state.telemetry.latest_tts_rtf)),
                turn_metrics: Some(Arc::clone(&state.turn_metrics)),
            },
            TtsWarmUpConfig {
                paths: Arc::clone(&state.paths),
                settings: &settings.tts,
                providers: Some(&settings.providers.tts),
                super_tts_path: &tts_path,
                reference_audio: reference_audio.as_deref(),
                speed: DEFAULT_TTS_SPEED,
            },
            pipeline_tx,
        )?;
    }

    if needs_llm || needs_tts {
        let mut lock = state.engine.lock().await;
        if let Some(ref mut engine) = *lock {
            if needs_llm && engine.llm_tx.is_none() {
                engine.llm_tx = new_llm_tx;
                engine.llm_handle = new_llm_handle;
            }
            if needs_tts && engine.tts_tx.is_none() {
                engine.tts_tx = new_tts_tx;
                engine.tts_handle = new_tts_handle;
            }
        }
    }

    ensure_memory_embedder(
        &settings,
        &state.runtime_handle,
        std::sync::Arc::clone(&state.paths),
    );

    let stt_warmup_rx = {
        let lock = state.engine.lock().await;
        if let Some(ref engine) = *lock {
            let (done_tx, done_rx) = mpsc::sync_channel(1);
            if let Err(e) = engine.stt_tx.send(SttCommand::Warmup {
                done: Some(done_tx),
            }) {
                return Err(format!("[Core::Engine] Failed to enqueue STT warmup: {}", e));
            }
            Some(done_rx)
        } else {
            None
        }
    };

    if let Some(done_rx) = stt_warmup_rx {
        let warmup_outcome = state
            .runtime_handle
            .spawn_blocking(move || done_rx.recv_timeout(STT_WARMUP_TIMEOUT))
            .await
            .map_err(|e| format!("[Core::Engine] STT warmup waiter panicked: {}", e))?;
        match warmup_outcome {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                return Err(format!("[Core::Engine] STT warmup failed: {}", e));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "[Core::Engine] STT warmup timed out after {:?}",
                    STT_WARMUP_TIMEOUT
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(
                    "[Core::Engine] STT worker disconnected before completing warmup".to_string(),
                );
            }
        }
    }

    Ok(())
}

struct WarmUpClaim<'a>(&'a AtomicBool);

impl<'a> WarmUpClaim<'a> {
    fn acquire(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for WarmUpClaim<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub fn ensure_memory_embedder(
    settings: &VoxSettings,
    runtime_handle: &tokio::runtime::Handle,
    paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
) {
    if settings.memory.context_retrieval_enabled && !is_embedder_loaded() {
        runtime_handle.spawn_blocking(move || {
            if let Err(e) = ensure_embedder_loaded(true, &paths) {
                log::warn!("[Core::Engine] Failed to pre-warm memory embedder: {}", e);
            } else {
                log::info!("[Core::Engine] Memory embedder pre-warmed successfully");
            }
        });
    }
}

pub fn ensure_modular_workers_sync(state: &AppState) -> Result<(), String> {
    state.runtime_handle.block_on(ensure_modular_workers(state))
}
