use std::{
    collections::HashMap,
    fs,
    sync::{atomic::Ordering, Arc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::from_str;
use tokio::time::{sleep, timeout};

use crate::{
    config::VoxSettings,
    core::{
        defaults::{
            DEFAULT_LLM_CONTEXT_WINDOW, DEFAULT_LLM_REASONING_ENABLED, DEFAULT_LLM_TEMPERATURE,
            MIN_LLM_CONTEXT_WINDOW,
        },
        engine::{ensure_memory_embedder, ensure_modular_workers_sync, stop_audio_engine_sync},
        error::PipelineImpact,
        events::{
            InteractionMode, PipelineMode, QuestionPromptedPayload, Severity, ToolActivityPayload,
        },
        state::{AppState, InteractionOwner, InteractionState},
    },
    harness::{Harness, LlmExecutionParams},
    persistence::{
        compactions::{fetch_latest_compaction_run, fetch_turns_for_compaction},
        models::get_model_parameters,
        personal_memory::get_personal_memory,
        sessions::fetch_session_continuation,
        PersistenceEvent, VoxDb,
    },
    pipeline::{
        dictation::DictationInteractionMode, spawn_idle_monitor, transition, RoutingContext,
    },
    services::{
        self,
        audio::detect_audio_output_mode,
        llm::{
            actor::{cool_down_llm, LlmCommand},
            catalog::{
                get_baseline_spec, lookup_preset, probe_capabilities, ModelCapabilities,
                CAP_KIND_CLOUD, CAP_KIND_EMBEDDED, CAP_KIND_SERVER,
            },
            LlmRuntimeTarget, Support,
        },
        memory::{
            compaction::coordinator::CompactionCoordinator, spawn_ingestion_sweep, trim_heap,
        },
        notifications::{Action, ActionPayload, NotificationCategory, NotificationParams},
        realtime::{create_realtime_provider, purge_session_cache, RealtimeActor},
        tts::actor::cool_down_tts,
        vad::{VadCommand, VadOperationalMode},
    },
};

/// Configures and arms the modular speech-to-text, LLM, and TTS worker pipelines.
fn start_modular_session(state: &Arc<AppState>, ctx: &RoutingContext) -> Result<(), String> {
    ensure_modular_workers_sync(state)?;

    let vad_mode = match ctx.interaction_mode {
        InteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
        InteractionMode::PTT => VadOperationalMode::WindowedValidation,
    };

    let detected_audio_mode = detect_audio_output_mode();
    log::info!(
        "[Pipeline::Session] Probed audio output route: {:?}",
        detected_audio_mode
    );

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            let _ = engine
                .vad_tx
                .send(VadCommand::UpdateAudioMode(detected_audio_mode));
            if let Err(e) = engine.vad_tx.send(VadCommand::SetOperationalMode(vad_mode)) {
                log::warn!(
                    "[Pipeline::Session] Failed to set VAD operational mode: {}",
                    e
                );
            }
        }
    }

    Ok(())
}

/// Connects to the real-time speech-to-speech provider and configures bidirectional audio streaming.
fn start_realtime_session(state: &Arc<AppState>, ctx: &RoutingContext) -> Result<(), String> {
    let (vad_tx, pipeline_tx, playback_engine) = {
        let guard = state.engine.blocking_lock();
        let engine = guard.as_ref().ok_or("Audio engine not ready")?;
        (
            engine.vad_tx.clone(),
            engine.pipeline_tx.clone(),
            engine.playback_engine.clone(),
        )
    };

    let mut rt_guard = state.realtime_engine.blocking_lock();
    if let Some(mut old_rt) = rt_guard.take() {
        old_rt.stop();
        if let Err(e) = vad_tx.send(VadCommand::StopRealtime) {
            log::warn!("[Pipeline::Session] Failed to send StopRealtime: {}", e);
        }
    }

    let provider = create_realtime_provider(state)?;
    let mut rt_actor = RealtimeActor::new(provider, state.runtime_handle.clone());

    rt_actor
        .start(
            ctx.interaction_mode,
            playback_engine,
            pipeline_tx,
            Arc::clone(state),
            Arc::clone(&state.event_sink),
        )
        .map_err(|e| format!("[Pipeline::Session] Realtime actor start failed: {}", e))?;

    let audio_tx = rt_actor
        .get_audio_sender()
        .ok_or("Failed to obtain realtime audio sender")?;

    let is_ptt = ctx.interaction_mode == InteractionMode::PTT;
    if let Err(e) = vad_tx.send(VadCommand::StartRealtime {
        tx: audio_tx,
        is_ptt,
    }) {
        log::warn!(
            "[Pipeline::Session] Failed to send StartRealtime to VAD: {}",
            e
        );
    }

    let settings = state
        .settings
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    ensure_memory_embedder(
        &settings,
        &state.runtime_handle,
        std::sync::Arc::clone(&state.paths),
    );

    *rt_guard = Some(rt_actor);
    Ok(())
}

/// Restarts real-time provider session and wires audio streaming on resume.
fn resume_realtime(state: &Arc<AppState>, ctx: &RoutingContext) -> Result<(), String> {
    let (vad_tx, playback_engine, pipeline_tx) = {
        let guard = state.engine.blocking_lock();
        let engine = guard.as_ref().ok_or("Audio engine not ready")?;
        (
            engine.vad_tx.clone(),
            engine.playback_engine.clone(),
            engine.pipeline_tx.clone(),
        )
    };

    let mut rt_guard = state.realtime_engine.blocking_lock();
    if let Some(ref mut rt_actor) = *rt_guard {
        rt_actor.stop();
        rt_actor
            .start(
                ctx.interaction_mode,
                playback_engine,
                pipeline_tx,
                Arc::clone(state),
                Arc::clone(&state.event_sink),
            )
            .map_err(|e| format!("Realtime actor restart failed: {}", e))?;

        let audio_tx = rt_actor
            .get_audio_sender()
            .ok_or_else(|| "Failed to obtain realtime audio sender".to_string())?;

        let is_ptt = ctx.interaction_mode == InteractionMode::PTT;
        if let Err(e) = vad_tx.send(VadCommand::StartRealtime {
            tx: audio_tx,
            is_ptt,
        }) {
            log::warn!(
                "[Pipeline::Session] Failed to send StartRealtime on resume: {}",
                e
            );
        }

        Ok(())
    } else {
        drop(rt_guard);
        start_realtime_session(state, ctx)
    }
}

/// Starts or continues an assistant voice conversation session.
pub fn on_session_start(
    owner: InteractionOwner,
    session_id: Option<i64>,
    state: &Arc<AppState>,
    _ctx: &RoutingContext,
) {
    // During an engine restart, ignore implicit session starts (session_id == None)
    // so the restart's explicit re-engagement with the preserved session id wins.
    if state.restart_in_flight.load(Ordering::Acquire) && session_id.is_none() {
        log::info!("[Pipeline::Session] Ignoring implicit session start during engine restart");
        return;
    }

    let current_state = state.pipeline.state();
    if current_state != InteractionState::Idle {
        log::warn!(
            "[Pipeline::Session] Cannot start session: pipeline state is {:?}, expected Idle",
            current_state
        );
        return;
    }

    state.owner.store(owner as u32, Ordering::Relaxed);

    // Cancel any in-flight background ingestion sweep to avoid CPU/ONNX contention during session
    if let Some(token) = state.ingestion_cancel.lock().take() {
        log::info!("[Pipeline::Session] Cancelling background ingestion sweep for session start.");
        token.cancel();
    }

    let session_ctx = RoutingContext::from_app_state(state);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let conv_id = session_id.map(|s| s as u64).unwrap_or(now);
    state.conversation_id.store(conv_id, Ordering::Relaxed);
    // A fresh session is active by definition; task receipts must not be quiet-suppressed.
    state.pipeline.record_user_activity();

    let persist_lock = state.persist_tx.lock();
    if let Some(ref tx) = *persist_lock {
        if let Err(e) = tx.try_send(PersistenceEvent::SessionStarted {
            session_id: conv_id as i64,
            timestamp_ms: now,
        }) {
            log::warn!(
                "[Pipeline::Session] Failed to send SessionStarted to persistence: {}",
                e
            );
        }
    }

    let start_res = match session_ctx.pipeline_mode {
        PipelineMode::Modular => start_modular_session(state, &session_ctx),
        PipelineMode::Realtime => start_realtime_session(state, &session_ctx),
    };

    if let Err(e) = start_res {
        log::error!("[Pipeline::Session] Session start failed: {}", e);
        transition(
            InteractionState::Error,
            None,
            &session_ctx,
            &state.event_sink,
            state,
        );

        let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
        let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
        let db = state.db.clone();
        let error_msg = format!("Session start failed: {}. Please check settings.", e);

        state.runtime_handle.clone().spawn(async move {
            let params = NotificationParams {
                category: NotificationCategory::Pipeline,
                severity: Severity::Critical,
                impact: Some(PipelineImpact::SessionHalted),
                action: Action::Interactive(ActionPayload::Navigate {
                    target: "settings/ai".to_string(),
                }),
                title: "Session Start Failed",
                message: &error_msg,
                group_key: Some("session:start_failed"),
                session_id: None,
                metadata: None,
                duration_ms: None,
            };
            if let Err(notify_err) =
                services::notifications::notify(&notify_event_sink, &notify_alert_sink, &db, params)
                    .await
            {
                log::warn!(
                    "[Pipeline::Session] Failed to dispatch start failure notification: {}",
                    notify_err
                );
            }
        });
        return;
    }

    let settings = state
        .settings
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let prompt = state.resolve_base_prompt();

    let conn = state.db.connect().ok();
    let (personal_memory, summary, turns, max_turn_id, title_is_set) =
        if let (Some(sid), Some(conn)) = (session_id, conn.as_ref()) {
            match state
                .runtime_handle
                .block_on(fetch_session_continuation(conn, sid))
            {
                Ok(data) => (
                    data.personal_memory_markdown,
                    data.latest_summary,
                    data.turns,
                    data.max_turn_id,
                    data.title_is_set,
                ),
                Err(e) => {
                    log::warn!("[Pipeline::Session] Failed to fetch continuation: {}", e);
                    (None, None, Vec::new(), 0, false)
                }
            }
        } else if let Some(conn) = conn.as_ref() {
            let mem = state
                .runtime_handle
                .block_on(get_personal_memory(conn, None))
                .ok()
                .filter(|r| !r.markdown.trim().is_empty())
                .map(|r| r.markdown);
            (mem, None, Vec::new(), 0, false)
        } else {
            (None, None, Vec::new(), 0, false)
        };

    state.pipeline.turn_id.store(max_turn_id, Ordering::Relaxed);
    state.pipeline.rearm_turn_cancel_token();
    log::info!(
        "[Pipeline::Session] Synchronized turn counter to {} for session {}",
        max_turn_id,
        conv_id
    );

    match session_ctx.pipeline_mode {
        PipelineMode::Modular => {
            let llm_tx_opt = state
                .engine
                .try_lock()
                .ok()
                .and_then(|g| g.as_ref().and_then(|e| e.llm_tx.clone()));
            if let Some(llm_tx) = llm_tx_opt {
                let llm_params = state.runtime_handle.block_on(resolve_llm_execution_params(
                    &state.db,
                    &settings,
                    &state.paths,
                ));

                let supports_tools = resolve_model_tool_support(state, &settings);
                let mut harness = Harness::new_modular(
                    session_id,
                    prompt,
                    personal_memory,
                    &settings,
                    llm_params,
                    llm_tx.clone(),
                    supports_tools,
                );
                if !turns.is_empty() || summary.is_some() {
                    harness.seed_continuation(summary, turns, title_is_set);
                }
                let warmup_prompt = harness.initial_warmup_prompt();
                if let Err(e) = llm_tx.send(LlmCommand::Warmup {
                    system_prompt: warmup_prompt,
                }) {
                    log::warn!("[Pipeline::Session] Failed to dispatch LLM Warmup: {}", e);
                }
                *state.harness.lock() = Some(harness);
            } else {
                log::warn!("[Pipeline::Session] No LLM tx available for Harness mount");
            }
        }
        PipelineMode::Realtime => {
            let mut harness = Harness::new_realtime(session_id, prompt, personal_memory, &settings);
            if !turns.is_empty() || summary.is_some() {
                harness.seed_continuation(summary, turns, title_is_set);
            }
            *state.harness.lock() = Some(harness);
        }
    }

    spawn_idle_monitor(Arc::clone(state));

    state.pipeline_accumulator.lock().clear();
    transition(
        InteractionState::Ready,
        None,
        &session_ctx,
        &state.event_sink,
        state,
    );
    log::info!(
        "[Pipeline::Session] Session started (ID: {}, mode: {:?})",
        conv_id,
        session_ctx.pipeline_mode
    );
}

/// Transitions the assistant pipeline to Paused and mutes real-time audio streams.
pub fn on_pause(state: &Arc<AppState>, ctx: &RoutingContext) {
    let current_state = state.pipeline.state();
    if current_state == InteractionState::Idle
        || current_state == InteractionState::Paused
        || current_state == InteractionState::Sleeping
    {
        log::debug!(
            "[Pipeline::Session] Pause dropped: already in {:?}",
            current_state
        );
        return;
    }

    // RULE-EVT-04 / RULE-EVT-14 §4: an open `ask_user` question suspends in
    // place on pause (stream muted only); only StopTurn/EndSession dismiss it.
    let suspended_question = state.pipeline.pending_question.lock().is_some();
    if suspended_question {
        state.pipeline.cancel_active_stream();
    } else {
        state.pipeline.cancel_active_turn();
        state.pipeline_accumulator.lock().clear();
    }

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            engine.playback_engine.cancel();
            if ctx.pipeline_mode == PipelineMode::Realtime {
                if let Err(e) = engine.vad_tx.send(VadCommand::StopRealtime) {
                    log::warn!(
                        "[Pipeline::Session] Failed to send StopRealtime on pause: {}",
                        e
                    );
                }
            }
        }
    }

    if !suspended_question {
        super::mod_dismiss_pending_question(ctx, state);
    }

    // Unconditionally yield owner to Dictation without reading settings for ownership.
    // dictation_state (Ready vs Idle) governs whether dictation actually reacts.
    state
        .owner
        .store(InteractionOwner::Dictation as u32, Ordering::Relaxed);

    // Sync VAD operational mode to Dictation's configured interaction mode (Passive vs PTT)
    let dictation_mode = state
        .settings
        .read()
        .map(|s| s.dictation.interaction_mode)
        .unwrap_or(DictationInteractionMode::Ptt);
    let vad_op_mode = match dictation_mode {
        DictationInteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
        DictationInteractionMode::Ptt => VadOperationalMode::WindowedValidation,
    };
    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            if let Err(e) = engine
                .vad_tx
                .send(VadCommand::SetOperationalMode(vad_op_mode))
            {
                log::warn!(
                    "[Pipeline::Session] Failed to set VAD operational mode for dictation on pause: {}",
                    e
                );
            }
        }
    }

    let assistant_ctx = RoutingContext {
        owner: InteractionOwner::Assistant,
        ..ctx.clone()
    };
    transition(
        InteractionState::Paused,
        None,
        &assistant_ctx,
        &state.event_sink,
        state,
    );
    log::info!("[Pipeline::Session] Session paused");
}

/// Resumes a paused, sleeping, or error-state voice session, re-arming VAD and provider pipelines.
pub fn on_resume(state: &Arc<AppState>, _ctx: &RoutingContext) {
    let current_state = state.pipeline.state();
    if current_state != InteractionState::Paused
        && current_state != InteractionState::Sleeping
        && current_state != InteractionState::Error
    {
        log::warn!(
            "[Pipeline::Session] Cannot resume session: current state is {:?}, expected Paused, Sleeping, or Error",
            current_state
        );
        return;
    }

    // A question suspended by PauseSession (RULE-EVT-14 §4) keeps its captured
    // turn token alive; rearming would cancel it and kill the parked ask_user.
    let suspended_question = {
        let guard = state.pipeline.pending_question.lock();
        guard
            .as_ref()
            .map(|q| (q.turn_id, q.call_id.clone(), q.questions.clone()))
    };

    state
        .owner
        .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
    if suspended_question.is_none() {
        state.pipeline.rearm_turn_cancel_token();
    } else {
        state.pipeline.rearm_stream_cancel_token();
    }
    // Resuming counts as user presence for the quiet-window task announcement guard.
    state.pipeline.record_user_activity();

    let assistant_ctx = RoutingContext::from_app_state(state);

    let resume_res = match assistant_ctx.pipeline_mode {
        PipelineMode::Modular => {
            // Re-warm workers offloaded during sustained Paused/Sleeping so
            // resume never lands in Ready with dead LLM/TTS channels.
            if let Err(e) = ensure_modular_workers_sync(state) {
                Err(e)
            } else {
                let vad_mode = match assistant_ctx.interaction_mode {
                    InteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
                    InteractionMode::PTT => VadOperationalMode::WindowedValidation,
                };
                if let Ok(guard) = state.engine.try_lock() {
                    if let Some(ref engine) = *guard {
                        if let Err(e) = engine.vad_tx.send(VadCommand::SetOperationalMode(vad_mode))
                        {
                            log::warn!(
                                "[Pipeline::Session] Failed to set VAD mode on resume: {}",
                                e
                            );
                        }
                    }
                }
                Ok(())
            }
        }
        PipelineMode::Realtime => resume_realtime(state, &assistant_ctx),
    };

    if let Err(e) = resume_res {
        log::error!("[Pipeline::Session] Resumption failed: {}", e);
        transition(
            InteractionState::Error,
            None,
            &assistant_ctx,
            &state.event_sink,
            state,
        );

        let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
        let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
        let db = state.db.clone();
        let error_msg = format!(
            "Resumption failed: {}. Please check settings or start a new session.",
            e
        );

        state.runtime_handle.clone().spawn(async move {
            let params = NotificationParams {
                category: NotificationCategory::Pipeline,
                severity: Severity::Critical,
                impact: Some(PipelineImpact::SessionHalted),
                action: Action::Interactive(ActionPayload::Navigate {
                    target: "settings/ai".to_string(),
                }),
                title: "Resumption failed",
                message: &error_msg,
                group_key: Some("session:resume_failed"),
                session_id: None,
                metadata: None,
                duration_ms: None,
            };
            if let Err(notify_err) =
                services::notifications::notify(&notify_event_sink, &notify_alert_sink, &db, params)
                    .await
            {
                log::warn!(
                    "[Pipeline::Session] Failed to dispatch resume failure notification: {}",
                    notify_err
                );
            }
        });
        return;
    }

    if let Some((question_turn_id, question_call_id, questions)) = suspended_question {
        super::emit_activity(
            &state.event_sink,
            &assistant_ctx,
            ToolActivityPayload::QuestionPrompted(QuestionPromptedPayload {
                turn_id: question_turn_id,
                call_id: question_call_id,
                questions: questions.clone(),
            }),
        );
        super::dispatch_prompt_tts(state, question_turn_id, &questions);
        transition(
            InteractionState::AwaitingInput,
            None,
            &assistant_ctx,
            &state.event_sink,
            state,
        );
        log::info!("[Pipeline::Session] Session resumed -> AwaitingInput (suspended question restored)");
        return;
    }

    transition(
        InteractionState::Ready,
        None,
        &assistant_ctx,
        &state.event_sink,
        state,
    );
    log::info!("[Pipeline::Session] Session resumed -> Ready");
}

/// Aborts the active turn and transitions the pipeline to Ready without unmounting the harness or ending the session.
pub fn on_stop_turn(state: &Arc<AppState>, ctx: &RoutingContext) {
    let current_state = state.pipeline.state();
    if current_state == InteractionState::Idle || current_state == InteractionState::Ready {
        log::debug!("[Pipeline::Session] StopTurn called while Idle or Ready; no-op");
        return;
    }

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            engine.playback_engine.cancel();
            if let Some(ref aec_tx) = engine.aec_tx {
                let _ = aec_tx.send(crate::services::audio::aec::AecCommand::ClearRenderQueue);
            }
        }
    }

    state.pipeline.cancel_active_turn();
    state.pipeline.pending_tts_jobs.store(0, Ordering::Relaxed);
    super::mod_dismiss_pending_question(ctx, state);

    let has_assistant_response = !state
        .pipeline_accumulator
        .lock()
        .assistant_response
        .trim()
        .is_empty();
    state.pipeline_accumulator.lock().clear();
    let active_turn_id = state.pipeline.peek_turn_id();
    {
        let mut guard = state.harness.lock();
        if let Some(ref mut harness) = *guard {
            harness.inbox().clear();
            if !has_assistant_response {
                harness.discard_pending_turn(active_turn_id);
            }
        }
    }

    transition(InteractionState::Ready, None, ctx, &state.event_sink, state);
    log::info!("[Pipeline::Session] Turn stopped -> Ready");
}

/// Ends active conversation session, persists final metadata, and triggers background compaction.
pub fn on_end(state: &Arc<AppState>, ctx: &RoutingContext, force: bool) {
    let current_state = state.pipeline.state();
    if current_state == InteractionState::Idle {
        log::debug!("[Pipeline::Session] EndSession called while already Idle; no-op");
        return;
    }

    let session_id = state.conversation_id.load(Ordering::Relaxed) as i64;
    let active_count = state.tasks.active_tasks_count(session_id);
    if !force && active_count > 0 {
        log::warn!(
            "[Pipeline::Session] Cannot end session: {} tasks running and force=false",
            active_count
        );
        return;
    }

    // Terminate all process groups for this session and reap children
    state.tasks.kill_all(&state.runtime_handle, session_id);

    state.pipeline.cancel_active_turn();
    state.pipeline_accumulator.lock().clear();
    state.harness.lock().take();
    super::mod_dismiss_pending_question(ctx, state);

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            engine.playback_engine.cancel();
            if ctx.pipeline_mode == PipelineMode::Realtime {
                if let Err(e) = engine.vad_tx.send(VadCommand::StopRealtime) {
                    log::warn!(
                        "[Pipeline::Session] Failed to send StopRealtime on end: {}",
                        e
                    );
                }
            }
        }
    }

    if ctx.pipeline_mode == PipelineMode::Realtime {
        if let Ok(mut rt_guard) = state.realtime_engine.try_lock() {
            if let Some(mut rt_actor) = rt_guard.take() {
                rt_actor.stop();
            }
        }
        purge_session_cache(&state.paths);
    }

    let conv_id = state.conversation_id.load(Ordering::Relaxed);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    {
        let persist_lock = state.persist_tx.lock();
        if let Some(ref tx) = *persist_lock {
            if let Err(e) = tx.try_send(PersistenceEvent::SessionEnded {
                session_id: conv_id as i64,
                timestamp_ms: now,
            }) {
                log::warn!(
                    "[Pipeline::Session] Failed to send SessionEnded to persistence: {}",
                    e
                );
            }
        }
    }

    // Unconditionally yield owner to Dictation.
    state
        .owner
        .store(InteractionOwner::Dictation as u32, Ordering::Relaxed);

    // Stop CPAL engine only if dictation track is disabled (Idle).
    // Otherwise, dictation is active (Ready/Listening/Thinking): keep VAD + STT hot in memory,
    // switch VAD to dictation mode, and offload LLM and TTS since assistant session has ended.
    if state.pipeline.dictation_state() == InteractionState::Idle {
        if let Err(e) = stop_audio_engine_sync(state) {
            log::warn!("[Pipeline::Session] Error stopping audio engine: {}", e);
        }
    } else {
        if let Ok(mut guard) = state.engine.try_lock() {
            if let Some(ref mut engine) = *guard {
                cool_down_llm(&mut engine.llm_tx, Some(&state.llm_provider));
                cool_down_tts(&mut engine.tts_tx, &mut engine.tts_handle);
                let dictation_mode = state
                    .settings
                    .read()
                    .map(|s| s.dictation.interaction_mode)
                    .unwrap_or(DictationInteractionMode::Ptt);
                let vad_op_mode = match dictation_mode {
                    DictationInteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
                    DictationInteractionMode::Ptt => VadOperationalMode::WindowedValidation,
                };
                if let Err(e) = engine
                    .vad_tx
                    .send(VadCommand::SetOperationalMode(vad_op_mode))
                {
                    log::warn!(
                        "[Pipeline::Session] Failed to set VAD operational mode for dictation on session end: {}",
                        e
                    );
                }
            }
        }
        trim_heap("session_end_dictation_standby");
    }

    transition(InteractionState::Idle, None, ctx, &state.event_sink, state);
    log::info!("[Pipeline::Session] Session ended -> Idle");

    // Check compaction for the completed session
    let auto_compaction = state
        .settings
        .read()
        .map(|s| s.memory.auto_compaction)
        .unwrap_or(false);

    let session_id = conv_id as i64;
    let db = state.db.clone();
    let state_arc = Arc::clone(state);

    state.runtime_handle.clone().spawn(async move {
        sleep(Duration::from_millis(500)).await;

        let conn = match db.connect() {
            Ok(c) => c,
            Err(e) => {
                log::warn!(
                    "[Pipeline::Session] Failed to vend connection for post-session check: {}",
                    e
                );
                return;
            }
        };
        let last_compacted = match fetch_latest_compaction_run(&conn, session_id).await {
            Ok(Some(run)) if run.status == "completed" => run.to_turn_id,
            _ => 0,
        };

        if let Ok(turns) =
            fetch_turns_for_compaction(&conn, session_id, last_compacted, u32::MAX).await
        {
            let uncompacted_count = turns.len() as u32;
            if uncompacted_count > 0 {
                if auto_compaction {
                    let app_state = Arc::clone(&state_arc);
                    if let Err(e) = CompactionCoordinator::notify_uncompacted_session(
                        &app_state.event_sink,
                        &app_state.alert_sink,
                        &db,
                        session_id,
                        uncompacted_count,
                    )
                    .await
                    {
                        log::warn!(
                            "[Pipeline::Session] Failed to emit uncompacted notification for session {}: {}",
                            session_id, e
                        );
                    }
                    if let Err(e) = CompactionCoordinator::run_compaction_slice(
                        &app_state,
                        session_id,
                        "auto",
                        None,
                    )
                    .await
                    {
                        log::warn!(
                            "[Pipeline::Session] Auto-compaction failed for session {}: {}",
                            session_id,
                            e
                        );
                    }
                } else if let Err(e) = CompactionCoordinator::notify_uncompacted_session(
                    &state_arc.event_sink,
                    &state_arc.alert_sink,
                    &db,
                    session_id,
                    uncompacted_count,
                )
                .await
                {
                    log::warn!(
                            "[Pipeline::Session] Failed to emit uncompacted notification for session {}: {}",
                            session_id, e
                        );
                }
            }
        }

        // Trigger background ingestion sweep to drain all facts enqueued during session
        spawn_ingestion_sweep(state_arc, None);
    });
}

/// Capability-cache provider-kind label for the active settings category.
fn capability_kind(settings: &VoxSettings) -> &'static str {
    match settings.llm.active.category.as_str() {
        "server" => CAP_KIND_SERVER,
        "cloud" => CAP_KIND_CLOUD,
        _ => CAP_KIND_EMBEDDED,
    }
}

/// Reads one model's probed capabilities from the on-disk capability cache.
fn read_cached_capabilities(
    kind: &str,
    model_id: &str,
    paths: &crate::utils::paths::VoxPaths,
) -> Option<ModelCapabilities> {
    let cache_file = paths.cache.join("model_capabilities.json");
    let content = fs::read_to_string(&cache_file).ok()?;
    let map = from_str::<HashMap<String, ModelCapabilities>>(&content).ok()?;
    map.get(&format!("{}:{}", kind, model_id)).cloned()
}

/// Resolves interactive execution parameters.
///
/// Explicit per-model user configuration stored in the models table wins
/// when present (clamped to the known model ceiling). Otherwise resolution is
/// provider- and hardware-aware: Cloud uses the catalog/probed ceiling; Server
/// (Ollama) uses `/api/ps` `loaded_context_length` when loaded or leaves
/// `wire_context_window` as `None` when unloaded so Ollama selects a VRAM-safe
/// default; Embedded keeps the local safe default/ceiling without a global cap.
/// Output tokens default to `None` (provider-managed). Reasoning defaults to
/// `DEFAULT_LLM_REASONING_ENABLED` (true) and can be overridden per model.
/// Background compaction keeps its own disabled policy (RULE-MEM-06).
pub(crate) async fn resolve_llm_execution_params(
    db: &VoxDb,
    settings: &VoxSettings,
    paths: &crate::utils::paths::VoxPaths,
) -> LlmExecutionParams {
    let model_id = settings.llm.active_model();
    let user = load_user_model_params(db, model_id).await;
    let auto = AutoMaxCeilings::resolve(settings, model_id, paths);

    let (context_window, wire_context_window) = auto.resolve_with_user_override(user.context_window);
    let max_output_tokens = user
        .max_output_tokens
        .map(|value| auto.clamp_output(value))
        .or(auto.max_output_tokens);

    log::info!(
        "[Pipeline::Session] Resolved params model={} context_window={} wire_context_window={:?} max_output_tokens={:?} temperature={} reasoning_enabled={}",
        model_id,
        context_window,
        wire_context_window,
        max_output_tokens,
        user.temperature,
        user.reasoning_enabled
    );
    LlmExecutionParams {
        context_window,
        wire_context_window,
        max_output_tokens,
        temperature: user.temperature,
        reasoning_enabled: user.reasoning_enabled,
    }
}

/// Explicit per-model user configuration from the models table.
struct UserModelParams {
    context_window: Option<u32>,
    max_output_tokens: Option<u32>,
    temperature: f32,
    reasoning_enabled: bool,
}

async fn load_user_model_params(db: &VoxDb, model_id: &str) -> UserModelParams {
    let raw = match db.connect() {
        Ok(conn) => get_model_parameters(&conn, model_id)
            .await
            .unwrap_or_default(),
        Err(e) => {
            log::warn!(
                "[Pipeline::Session] Failed to connect to db for model params: {}",
                e
            );
            serde_json::json!({})
        }
    };
    UserModelParams {
        context_window: raw
            .get("context_window")
            .and_then(|v| v.as_u64())
            .filter(|v| *v > 0)
            .map(|v| v as u32),
        max_output_tokens: raw
            .get("max_output_tokens")
            .and_then(|v| v.as_u64())
            .filter(|v| *v > 0)
            .map(|v| v as u32),
        temperature: raw
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32)
            .unwrap_or(DEFAULT_LLM_TEMPERATURE),
        reasoning_enabled: raw
            .get("reasoning_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(DEFAULT_LLM_REASONING_ENABLED),
    }
}

/// Automatic context and output bounds resolved from capabilities cache,
/// baseline catalog, and preset metadata without a global cross-provider cap.
/// User overrides win when present and are clamped to the known ceiling so a
/// stale value cannot exceed what the model actually offers.
struct AutoMaxCeilings {
    context_window: usize,
    wire_context_window: Option<u32>,
    max_output_tokens: Option<usize>,
    context_ceiling: Option<u32>,
    output_ceiling: Option<u32>,
}

impl AutoMaxCeilings {
    fn resolve(
        settings: &VoxSettings,
        model_id: &str,
        paths: &crate::utils::paths::VoxPaths,
    ) -> Self {
        let cached = read_cached_capabilities(capability_kind(settings), model_id, paths);
        let baseline = get_baseline_spec(model_id);
        let target = settings.llm.runtime_target(Some(&settings.providers.llm));
        let preset_context = match &target {
            LlmRuntimeTarget::Server { provider_id, .. }
            | LlmRuntimeTarget::Cloud { provider_id, .. } => provider_id
                .as_deref()
                .and_then(lookup_preset)
                .and_then(|preset| preset.context_window),
            LlmRuntimeTarget::Embedded | LlmRuntimeTarget::Unresolved { .. } => None,
        };
        let context_ceiling = [
            cached.as_ref().and_then(|caps| caps.context_window),
            baseline.as_ref().and_then(|spec| spec.context_window),
            preset_context,
        ]
        .into_iter()
        .flatten()
        .max();
        let loaded_context = cached
            .as_ref()
            .and_then(|caps| caps.loaded_context_length)
            .filter(|&v| v > 0);
        let output_ceiling = [
            cached.as_ref().and_then(|caps| caps.max_output_tokens),
            baseline.as_ref().and_then(|spec| spec.max_output_tokens),
        ]
        .into_iter()
        .flatten()
        .max();

        let (context_window, wire_context_window) = match target {
            LlmRuntimeTarget::Cloud { .. } => {
                let effective = context_ceiling
                    .unwrap_or(DEFAULT_LLM_CONTEXT_WINDOW)
                    .max(MIN_LLM_CONTEXT_WINDOW);
                (
                    effective as usize,
                    context_ceiling.map(|c| c.max(MIN_LLM_CONTEXT_WINDOW)),
                )
            }
            LlmRuntimeTarget::Server { .. } => {
                if let Some(loaded) = loaded_context {
                    // Use the exact `/api/ps` loaded `context_length` without
                    // clamping upward to `MIN_LLM_CONTEXT_WINDOW` so an already-
                    // loaded 4k model is never evicted and reloaded.
                    (loaded as usize, Some(loaded))
                } else {
                    let budget = context_ceiling
                        .unwrap_or(DEFAULT_LLM_CONTEXT_WINDOW)
                        .max(MIN_LLM_CONTEXT_WINDOW);
                    // Unloaded server: omit `options.num_ctx` on the wire so
                    // Ollama selects a VRAM-safe default without spilling KV cache.
                    (budget as usize, None)
                }
            }
            LlmRuntimeTarget::Embedded | LlmRuntimeTarget::Unresolved { .. } => {
                let effective = context_ceiling
                    .unwrap_or(DEFAULT_LLM_CONTEXT_WINDOW)
                    .max(MIN_LLM_CONTEXT_WINDOW);
                (effective as usize, Some(effective))
            }
        };

        Self {
            context_window,
            wire_context_window,
            max_output_tokens: output_ceiling.filter(|v| *v > 0).map(|v| v as usize),
            context_ceiling,
            output_ceiling,
        }
    }

    fn resolve_with_user_override(&self, user_override: Option<u32>) -> (usize, Option<u32>) {
        match user_override {
            Some(value) => {
                let clamped = self.clamp_context(value);
                (clamped, Some(clamped as u32))
            }
            None => (self.context_window, self.wire_context_window),
        }
    }

    fn clamp_context(&self, user_value: u32) -> usize {
        let ceiling = self
            .context_ceiling
            .map(|ceiling| ceiling.max(MIN_LLM_CONTEXT_WINDOW));
        let clamped = ceiling.map_or(user_value, |ceiling| user_value.min(ceiling));
        clamped.max(MIN_LLM_CONTEXT_WINDOW) as usize
    }

    fn clamp_output(&self, user_value: u32) -> usize {
        let clamped = self
            .output_ceiling
            .map_or(user_value, |ceiling| user_value.min(ceiling));
        clamped.max(1) as usize
    }
}

/// Resolves tool calling capability for the active model from capability cache or 4s probe.
fn resolve_model_tool_support(state: &Arc<AppState>, settings: &VoxSettings) -> bool {
    let active_model = settings.llm.active_model();
    let provider_kind = capability_kind(settings);
    let key = format!("{}:{}", provider_kind, active_model);

    if let Some(caps) = read_cached_capabilities(provider_kind, active_model, &state.paths) {
        match caps.supports_tools {
            Support::Supported => {
                log::info!(
                    "[Pipeline::Session] Cached capability for {}: tools supported",
                    key
                );
                return true;
            }
            Support::Unsupported => {
                log::info!(
                    "[Pipeline::Session] Cached capability for {}: tools unsupported",
                    key
                );
                emit_tool_unsupported_notification(state, active_model);
                return false;
            }
            Support::Unknown => {
                log::info!(
                    "[Pipeline::Session] Cached capability for {} is unknown; leaving tools enabled",
                    key
                );
                return true;
            }
        }
    }

    log::info!(
        "[Pipeline::Session] Model {} unprobed; spawning async background probe",
        key
    );
    let state_arc = Arc::clone(state);
    let model_name = active_model.to_string();

    state.runtime_handle.clone().spawn(async move {
        let probe_res = timeout(
            Duration::from_secs(4),
            probe_capabilities(&state_arc, None, None, None),
        )
        .await;

        let supported = match probe_res {
            Ok(Ok(probe_result)) => match probe_result.capabilities.supports_tools {
                Support::Supported => {
                    log::info!(
                        "[Pipeline::Session] Background probe resolved for {}: tools supported",
                        key
                    );
                    Some(true)
                }
                Support::Unsupported => {
                    log::info!(
                        "[Pipeline::Session] Background probe resolved for {}: tools unsupported",
                        key
                    );
                    Some(false)
                }
                Support::Unknown => {
                    log::warn!(
                        "[Pipeline::Session] Background probe for {} could not determine tool support; leaving tools enabled",
                        key
                    );
                    None
                }
            },
            Ok(Err(err)) => {
                log::warn!(
                    "[Pipeline::Session] Background probe failed for {}: {}",
                    key,
                    err
                );
                None
            }
            Err(_) => {
                log::warn!(
                    "[Pipeline::Session] Background probe timed out (4s) for {}",
                    key
                );
                None
            }
        };

        if let Some(enabled) = supported {
            let mut guard = state_arc.harness.lock();
            if let Some(ref mut harness) = *guard {
                harness.supports_tools = enabled;
            }
            if !enabled {
                emit_tool_unsupported_notification(&state_arc, &model_name);
            }
        }
    });

    true
}

/// Dispatches a warning notification when tool calling is unavailable on the active model.
fn emit_tool_unsupported_notification(state: &Arc<AppState>, model: &str) {
    let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
    let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
    let db = state.db.clone();
    let model_name = model.to_string();

    state.runtime_handle.clone().spawn(async move {
        let msg = format!(
            "Active model '{}' does not support tool calling. Advanced agentic tools disabled.",
            model_name
        );
        let params = NotificationParams {
            category: NotificationCategory::Pipeline,
            severity: Severity::Warning,
            impact: Some(PipelineImpact::Degraded),
            action: Action::Interactive(ActionPayload::Navigate {
                target: "settings/ai".to_string(),
            }),
            title: "Tool Calling Unavailable",
            message: &msg,
            group_key: Some("model_tool_unsupported"),
            session_id: None,
            metadata: None,
            duration_ms: Some(5000),
        };
        if let Err(notify_err) =
            services::notifications::notify(&notify_event_sink, &notify_alert_sink, &db, params)
                .await
        {
            log::warn!(
                "[Pipeline::Session] Failed to dispatch tool unsupported notification: {}",
                notify_err
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{AutoMaxCeilings, CAP_KIND_CLOUD, CAP_KIND_EMBEDDED, CAP_KIND_SERVER};
    use crate::{
        config::VoxSettings,
        services::llm::{
            catalog::{CapabilityProvenance, ModelCapabilities},
            Support,
        },
        utils::paths::{HostPathsConfig, VoxPaths},
    };

    fn make_caps(
        provider_kind: &str,
        model_id: &str,
        context_window: Option<u32>,
        loaded_context_length: Option<u32>,
    ) -> ModelCapabilities {
        ModelCapabilities {
            model_id: model_id.to_string(),
            provider_kind: provider_kind.to_string(),
            supports_tools: Support::Supported,
            supports_latin: Support::Supported,
            supports_devanagari: Support::Unknown,
            context_window,
            loaded_context_length,
            max_output_tokens: None,
            provenance: CapabilityProvenance::ProbedServer,
            tps: None,
            ttft_ms: None,
            server_has_gpu: true,
            is_gpu_accelerated: true,
            gpu_status: "100% GPU".to_string(),
            vram_bytes: None,
            parameter_size: None,
            quantization: None,
            family: None,
            tested_at_epoch: 0,
            checks: Vec::new(),
        }
    }

    fn write_cache(paths: &VoxPaths, key: String, caps: ModelCapabilities) {
        fs::create_dir_all(&paths.cache).expect("create cache dir");
        let mut cache = std::collections::HashMap::new();
        cache.insert(key, caps);
        fs::write(
            paths.cache.join("model_capabilities.json"),
            serde_json::to_string(&cache).expect("serialize cache"),
        )
        .expect("write cache");
    }

    fn temp_paths(tag: &str) -> (std::path::PathBuf, VoxPaths) {
        let dir = std::env::temp_dir().join(format!(
            "vox_auto_max_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.clone()));
        (dir, paths)
    }

    #[test]
    fn cloud_keeps_full_catalog_ceiling_without_32k_cap() {
        let (dir, paths) = temp_paths("cloud");
        let model_id = "test-cloud-200k";
        write_cache(
            &paths,
            format!("{CAP_KIND_CLOUD}:{model_id}"),
            make_caps(CAP_KIND_CLOUD, model_id, Some(200_000), None),
        );
        let mut settings = VoxSettings::default();
        settings.llm.active.category = CAP_KIND_CLOUD.to_string();
        settings.llm.active.provider = Some("openai".to_string());
        settings.llm.active.model = model_id.to_string();

        let auto = AutoMaxCeilings::resolve(&settings, model_id, &paths);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(auto.context_window, 200_000);
        assert_eq!(auto.wire_context_window, Some(200_000));
        assert_eq!(auto.clamp_context(500_000), 200_000);
    }

    #[test]
    fn loaded_ollama_uses_api_ps_context_length() {
        let (dir, paths) = temp_paths("ollama_loaded");
        let model_id = "test-granite-128k";
        write_cache(
            &paths,
            format!("{CAP_KIND_SERVER}:{model_id}"),
            make_caps(CAP_KIND_SERVER, model_id, Some(131_072), Some(24_576)),
        );
        let mut settings = VoxSettings::default();
        settings.llm.active.category = CAP_KIND_SERVER.to_string();
        settings.llm.active.provider = Some("ollama".to_string());
        settings.llm.active.model = model_id.to_string();

        let auto = AutoMaxCeilings::resolve(&settings, model_id, &paths);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(auto.context_window, 24_576);
        assert_eq!(auto.wire_context_window, Some(24_576));
        assert_eq!(auto.clamp_context(65_536), 65_536);
        assert_eq!(auto.clamp_context(262_144), 131_072);
    }

    #[test]
    fn unloaded_ollama_omits_wire_num_ctx_and_budgets_from_ceiling() {
        let (dir, paths) = temp_paths("ollama_unloaded");
        let model_id = "test-granite-unloaded";
        write_cache(
            &paths,
            format!("{CAP_KIND_SERVER}:{model_id}"),
            make_caps(CAP_KIND_SERVER, model_id, Some(131_072), None),
        );
        let mut settings = VoxSettings::default();
        settings.llm.active.category = CAP_KIND_SERVER.to_string();
        settings.llm.active.provider = Some("ollama".to_string());
        settings.llm.active.model = model_id.to_string();

        let auto = AutoMaxCeilings::resolve(&settings, model_id, &paths);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(auto.context_window, 131_072);
        assert_eq!(auto.wire_context_window, None);
        assert_eq!(auto.clamp_context(16_384), 16_384);
        assert_eq!(
            auto.resolve_with_user_override(Some(16_384)),
            (16_384, Some(16_384))
        );
        assert_eq!(auto.resolve_with_user_override(None), (131_072, None));
    }

    #[test]
    fn loaded_ollama_below_8k_uses_exact_api_ps_context_length_without_reload() {
        let (dir, paths) = temp_paths("ollama_loaded_4k");
        let model_id = "test-ollama-4k";
        write_cache(
            &paths,
            format!("{CAP_KIND_SERVER}:{model_id}"),
            make_caps(CAP_KIND_SERVER, model_id, Some(131_072), Some(4_096)),
        );
        let mut settings = VoxSettings::default();
        settings.llm.active.category = CAP_KIND_SERVER.to_string();
        settings.llm.active.provider = Some("ollama".to_string());
        settings.llm.active.model = model_id.to_string();

        let auto = AutoMaxCeilings::resolve(&settings, model_id, &paths);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(auto.context_window, 4_096);
        assert_eq!(auto.wire_context_window, Some(4_096));
    }

    #[test]
    fn embedded_uses_local_ceiling_without_32k_cap_and_reasoning_defaults_enabled() {
        let (dir, paths) = temp_paths("embedded");
        let model_id = "test-embedded-local";
        write_cache(
            &paths,
            format!("{CAP_KIND_EMBEDDED}:{model_id}"),
            make_caps(CAP_KIND_EMBEDDED, model_id, Some(16_384), None),
        );
        let mut settings = VoxSettings::default();
        settings.llm.active.category = CAP_KIND_EMBEDDED.to_string();
        settings.llm.active.model = model_id.to_string();

        let auto = AutoMaxCeilings::resolve(&settings, model_id, &paths);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(auto.context_window, 16_384);
        assert_eq!(auto.wire_context_window, Some(16_384));
        assert!(crate::harness::LlmExecutionParams::default().reasoning_enabled);
    }
}
