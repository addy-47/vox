use super::*;

/// PURPOSE:  Ending the assistant session must not tear down the audio
///           engine while dictation is ready; the user is still dictating
///           and losing the engine kills their dictation.
/// SCENARIO: Configure dictation as enabled and ready, dispatch `EndSession`
///           and inspect the engine and the VAD mode.
/// ASSERTS:  The engine is still present, the owner is `Dictation` and the
///           VAD was switched to the dictation PTT mode.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Always stop the audio engine on session end — the engine
///           assertion would fail.
#[tokio::test]
async fn session_end_keeps_the_audio_engine_while_dictation_is_ready() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let _paths_guard = common::paths::TempPathsGuard::new();

        let (_app, state) = common::harness::get_test_app_and_state().await;
        let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        // Configure dictation enabled and Ready
        {
            let mut settings = state.settings.write().unwrap();
            settings.dictation.enabled = true;
            settings.dictation.interaction_mode = DictationInteractionMode::Ptt;
        }
        transition_dictation(InteractionState::Ready, &state);
        state.pipeline.set_state(InteractionState::Ready);
        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::EndSession { force: false })
            .expect("Failed to send EndSession");

        wait_for_state(&state, InteractionState::Idle, Duration::from_secs(5)).await;

        assert_eq!(
            state.owner.load(Ordering::Relaxed),
            InteractionOwner::Dictation as u32,
            "Owner must yield to Dictation on session end"
        );

        // CRITICAL CPAL GATE: Engine must NOT be dropped because dictation is Ready
        assert!(
            state.engine.lock().await.is_some(),
            "CPAL engine must remain active when dictation is Ready"
        );

        let vad_cmd = vad_cmd_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("VAD command must be sent on session end when dictation is active");
        match vad_cmd {
            VadCommand::SetOperationalMode(mode) => {
                assert_eq!(
                    mode,
                    VadOperationalMode::WindowedValidation,
                    "VAD mode must be switched to dictation's PTT mode"
                );
            }
            _ => panic!("Expected VadCommand::SetOperationalMode"),
        }

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_end_keeps_the_audio_engine_while_dictation_is_ready timed out");
}

/// PURPOSE:  Ending the assistant session must stop the audio engine when
///           dictation is idle; keeping the engine alive pins the microphone
///           and the ONNX sessions for nothing.
/// SCENARIO: Configure dictation as disabled and idle, dispatch `EndSession`
///           and inspect the engine.
/// ASSERTS:  The pipeline is `Idle` and the engine has been removed from the
///           app state.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Never stop the audio engine on session end — the engine
///           assertion would fail.
#[tokio::test]
async fn session_end_stops_the_audio_engine_when_dictation_is_idle() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let _paths_guard = common::paths::TempPathsGuard::new();

        let (_app, state) = common::harness::get_test_app_and_state().await;
        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        // Configure dictation disabled and Idle
        {
            let mut settings = state.settings.write().unwrap();
            settings.dictation.enabled = false;
        }
        transition_dictation(InteractionState::Idle, &state);
        state.pipeline.set_state(InteractionState::Ready);
        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::EndSession { force: false })
            .expect("Failed to send EndSession");

        wait_for_state(&state, InteractionState::Idle, Duration::from_secs(5)).await;

        // CRITICAL CPAL GATE: Engine must be None after stop_audio_engine_sync
        assert!(
            state.engine.lock().await.is_none(),
            "CPAL audio engine must be stopped when dictation is Idle"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_end_stops_the_audio_engine_when_dictation_is_idle timed out");
}

/// PURPOSE:  Ending the session must unmount the harness, clear the
///           accumulator and purge the realtime cache; a leftover harness
///           keeps the previous session's context alive.
/// SCENARIO: Mount a harness with residual tokens and write a realtime cache
///           file, then dispatch `EndSession`.
/// ASSERTS:  The harness is unmounted, the accumulator is empty and the cache
///           file is gone from disk.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip unmounting the harness in the end handler — the
///           `harness.is_none()` assertion would fail.
#[tokio::test]
async fn session_end_unmounts_the_harness_clears_the_accumulator_and_purges_the_cache() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        wire_persistence_worker(&state);

        // Populate session cache file
        let cache_dir = state.paths.cache_dir();
        std::fs::create_dir_all(&cache_dir).ok();
        let cache_file = cache_dir.join(vox_core::services::realtime::SESSION_CACHE_FILENAME);
        std::fs::write(&cache_file, b"{\"handle\":\"test-resumption-handle\"}")
            .expect("Failed to write test cache file");
        assert!(
            cache_file.exists(),
            "Cache file must exist before EndSession"
        );

        // Start in Ready with a known conversation ID and mounted HarnessSession
        let conv_id = 99887766u64;
        state.conversation_id.store(conv_id, Ordering::Relaxed);
        state.pipeline.set_state(InteractionState::Ready);
        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);

        {
            let mut settings = state.settings.write().unwrap();
            settings.interaction.pipeline_mode = PipelineMode::Realtime;
        }

        let harness = vox_core::harness::Harness::new_realtime(
            Some(conv_id as i64),
            "System prompt".to_string(),
            None,
            &state.settings.read().unwrap(),
        );
        *state.harness.lock() = Some(harness);
        assert!(state.harness.lock().is_some());

        // Put residual tokens in accumulator
        state
            .pipeline_accumulator
            .lock()
            .push_token("residual token");
        assert!(!state
            .pipeline_accumulator
            .lock()
            .assistant_response
            .is_empty());

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::EndSession { force: false })
            .expect("Failed to dispatch EndSession");

        wait_for_state(&state, InteractionState::Idle, Duration::from_secs(5)).await;

        // Zero Harness Instances in Memory Invariant
        assert!(
            state.harness.lock().is_none(),
            "HarnessSession must be unmounted (None) on session end"
        );

        assert!(
            state
                .pipeline_accumulator
                .lock()
                .assistant_response
                .is_empty(),
            "Accumulator response must be cleared on session end"
        );
        assert!(
            state.pipeline_accumulator.lock().user_transcript.is_empty(),
            "Accumulator transcript must be cleared on session end"
        );

        assert!(
            !cache_file.exists(),
            "Realtime session cache file must be purged after on_end"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect(
        "session_end_unmounts_the_harness_clears_the_accumulator_and_purges_the_cache timed out",
    );
}

/// PURPOSE:  Ending the session must cancel the in-flight turn; a token that
///           stays live lets the assistant answer a turn the user already
///           abandoned.
/// SCENARIO: Dispatch `EndSession` and inspect the turn token and the cancel
///           flag.
/// ASSERTS:  The turn token is cancelled.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip `cancel_active_turn()` in the session-end handler — the token assertion would fail.
#[tokio::test]
async fn session_end_cancels_the_in_flight_turn() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        wire_persistence_worker(&state);

        state.pipeline.set_state(InteractionState::Ready);
        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::EndSession { force: false })
            .expect("Failed to dispatch EndSession");

        wait_for_state(&state, InteractionState::Idle, Duration::from_secs(5)).await;

        assert!(state.pipeline.turn_cancel_token().is_cancelled());
        assert!(state.pipeline.turn_cancel_token().is_cancelled());

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_end_cancels_the_in_flight_turn timed out");
}

