use super::*;

/// PURPOSE:  Starting a session must move the pipeline to Ready and mint a
///           non-zero conversation id; without a conversation id the turn
///           history cannot be written back.
/// SCENARIO: Dispatch `SessionStart` through the production router.
/// ASSERTS:  The pipeline state is `Ready` and the conversation id is
///           positive.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the `state.pipeline.set_state(InteractionState::Ready)` in
///           `on_session_start` — the state assertion would fail.
#[tokio::test]
async fn session_start_transitions_to_ready_and_assigns_a_conversation_id() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        state.pipeline.set_state(InteractionState::Idle);
        assert_eq!(state.pipeline.state(), InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;

        let conv_id = state.conversation_id.load(Ordering::Relaxed);
        assert!(conv_id > 0, "Conversation ID must be positive timestamp");

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_start_transitions_to_ready_and_assigns_a_conversation_id timed out");
}

/// PURPOSE:  The started session must be written to the database; an
///           in-memory-only session disappears when the app restarts.
/// SCENARIO: Dispatch `SessionStart` with the real persistence worker wired
///           and then read the sessions table.
/// ASSERTS:  A row exists for the minted conversation id.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the `SessionStarted` event in `on_session_start` — the row
///           assertion would fail.
#[tokio::test]
async fn session_start_persists_the_session_row() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        state.pipeline.set_state(InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        let conv_id = state.conversation_id.load(Ordering::Relaxed);

        let db_conn = state.db.connect().expect("Failed to connect to db");
        let poll_deadline = Instant::now() + Duration::from_secs(5);
        let mut row_found = false;
        while Instant::now() < poll_deadline {
            let mut rows = db_conn
                .query(
                    "SELECT COUNT(*) FROM sessions WHERE id = ?;",
                    (conv_id as i64,),
                )
                .await
                .expect("Failed to query sessions table");
            if let Ok(Some(row)) = rows.next().await {
                let count: i64 = row.get(0).unwrap_or(0);
                if count > 0 {
                    row_found = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            row_found,
            "Turso SQLite must contain inserted session row from persistence worker"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_start_persists_the_session_row timed out");
}

/// PURPOSE:  The session must preload the user's identity facts into the
///           working memory prompt; a session that starts blank makes the
///           assistant forget who it is talking to.
/// SCENARIO: Seed an identity fact, start a session and read the assembled
///           system prompt from the mounted harness.
/// ASSERTS:  The assembled prompt contains the seeded identity text.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the identity preload when the harness is created — the
///           prompt assertion would fail.
#[tokio::test]
async fn session_start_loads_identity_facts_into_the_working_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let db_path = state.paths.db.clone();
        seed_test_identity_facts(&db_path)
            .await
            .expect("Failed to seed identity facts");

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        state.pipeline.set_state(InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;

        let assembled_prompt = state
            .harness
            .lock()
            .as_ref()
            .expect("HarnessSession must be mounted")
            .assembled_system_prompt();
        assert!(
            assembled_prompt.contains("advanced systems engineer"),
            "Working memory system prompt must contain seeded identity fact: {}",
            assembled_prompt
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_start_loads_identity_facts_into_the_working_prompt timed out");
}

/// PURPOSE:  A passive session must put the VAD into continuous
///           segmentation; the wrong VAD mode means the assistant never
///           hears the user.
/// SCENARIO: Start a session and read the VAD command the router emits.
/// ASSERTS:  A `VadCommand::SetOperationalMode` arrives carrying
///           `ContinuousSegmentation`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Set the VAD to `WindowedValidation` on session start — the mode
///           assertion would fail.
#[tokio::test]
async fn session_start_switches_vad_to_continuous_segmentation() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        state.pipeline.set_state(InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        let mut got_operational_mode = false;
        while let Ok(vad_cmd) = vad_cmd_rx.recv_timeout(Duration::from_millis(500)) {
            match vad_cmd {
                VadCommand::SetOperationalMode(mode) => {
                    assert_eq!(
                        mode,
                        VadOperationalMode::ContinuousSegmentation,
                        "Passive interaction mode must set VAD to ContinuousSegmentation"
                    );
                    got_operational_mode = true;
                    break;
                }
                VadCommand::UpdateAudioMode(_) => continue,
                _ => break,
            }
        }
        assert!(
            got_operational_mode,
            "Expected VadCommand::SetOperationalMode on session start"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_start_switches_vad_to_continuous_segmentation timed out");
}

/// PURPOSE:  A second `SessionStart` while the session is already running
///           must be ignored; honouring it would mint a new conversation id
///           and orphan the turns of the live session.
/// SCENARIO: Start a session, dispatch a duplicate `SessionStart` and wait
///           for the router's own "cannot start" acknowledgement.
/// ASSERTS:  The conversation id is unchanged and the pipeline stays `Ready`.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Remove the `current_state != InteractionState::Idle` guard in
///           `on_session_start` — the conversation-id assertion would fail.
#[tokio::test]
async fn duplicate_session_start_while_ready_is_ignored() {
    tokio::time::timeout(Duration::from_secs(10), async {
        common::log_capture::install();

        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        state.pipeline.set_state(InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        let conv_id = state.conversation_id.load(Ordering::Relaxed);
        let _ = common::log_capture::take_text();

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to send duplicate SessionStart");

        // The router's rejection line is the acknowledgement that the duplicate
        // was consumed and dropped.
        wait_for_log("Cannot start session", Duration::from_secs(5)).await;

        assert_eq!(
            state.conversation_id.load(Ordering::Relaxed),
            conv_id,
            "Second SessionStart while Ready must be a no-op guard"
        );
        assert_eq!(state.pipeline.state(), InteractionState::Ready);

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("duplicate_session_start_while_ready_is_ignored timed out");
}

/// PURPOSE:  `SessionStart` must gate `Idle -> Ready` on STT warmup completion
///           so Turn 1 cannot silently stall behind cold model loading.
/// SCENARIO: Replace the mock engine's `stt_tx` with a test-controlled receiver,
///           dispatch `SessionStart`, verify state stays `Idle` while warmup is
///           unacknowledged, then send `Ok(())` on `done`.
/// ASSERTS:  State stays `Idle` before ack and transitions to `Ready` after ack.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Skip awaiting `done_rx` in `ensure_modular_workers`.
#[tokio::test]
async fn session_start_waits_for_stt_warmup_ack_before_ready() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_orig_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);
        let (gated_stt_tx, gated_stt_rx) =
            mpsc::channel::<vox_core::services::stt::SttCommand>();
        {
            let mut guard = state.engine.lock().await;
            if let Some(ref mut engine) = *guard {
                engine.stt_tx = gated_stt_tx;
            }
        }

        state.pipeline.set_state(InteractionState::Idle);
        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        let done_tx = match gated_stt_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("SessionStart must send SttCommand::Warmup")
        {
            vox_core::services::stt::SttCommand::Warmup { done: Some(tx) } => tx,
            _ => panic!("expected SttCommand::Warmup with ack channel"),
        };

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            state.pipeline.state(),
            InteractionState::Idle,
            "SessionStart must NOT enter Ready before STT warmup completes"
        );

        done_tx.try_send(Ok(())).expect("send warmup ack");
        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_start_waits_for_stt_warmup_ack_before_ready timed out");
}

/// PURPOSE:  A failed STT warmup during `SessionStart` must fail loudly into
///           `Error` rather than entering `Ready` with an unusable decoder.
/// SCENARIO: Send `Err("model missing")` on the `SttCommand::Warmup` ack channel.
/// ASSERTS:  Pipeline transitions to `InteractionState::Error`.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Swallow `Err` from `done_rx` inside `ensure_modular_workers`.
#[tokio::test]
async fn session_start_transitions_to_error_when_stt_warmup_fails() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_orig_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);
        let (gated_stt_tx, gated_stt_rx) =
            mpsc::channel::<vox_core::services::stt::SttCommand>();
        {
            let mut guard = state.engine.lock().await;
            if let Some(ref mut engine) = *guard {
                engine.stt_tx = gated_stt_tx;
            }
        }

        state.pipeline.set_state(InteractionState::Idle);
        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        let done_tx = match gated_stt_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("SessionStart must send SttCommand::Warmup")
        {
            vox_core::services::stt::SttCommand::Warmup { done: Some(tx) } => tx,
            _ => panic!("expected SttCommand::Warmup with ack channel"),
        };

        done_tx
            .try_send(Err("model missing".to_string()))
            .expect("send warmup failure");
        wait_for_state(&state, InteractionState::Error, Duration::from_secs(5)).await;

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_start_transitions_to_error_when_stt_warmup_fails timed out");
}
