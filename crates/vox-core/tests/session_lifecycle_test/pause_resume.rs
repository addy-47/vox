use super::*;

/// PURPOSE:  Pausing must stop the current turn and hand the microphone to
///           dictation; a pause that leaves the turn running makes the
///           assistant talk over the user's dictation.
/// SCENARIO: Dispatch `PauseSession` through the router and read the state,
///           the cancel flag, the turn token and the owner.
/// ASSERTS:  The state is `Paused`, the turn token is cancelled, and the owner is `Dictation`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip `state.pipeline.cancel_active_turn()` in the pause handler — the token assertion would fail.
#[tokio::test]
async fn pause_transitions_to_paused_cancels_the_turn_and_yields_ownership() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        {
            let mut settings = state.settings.write().unwrap();
            settings.dictation.interaction_mode = DictationInteractionMode::Ptt;
        }

        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
        state.pipeline.set_state(InteractionState::Ready);

        let token_before_pause = state.pipeline.turn_cancel_token();
        assert!(!token_before_pause.is_cancelled());

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::PauseSession)
            .expect("Failed to send PauseSession");

        wait_for_state(&state, InteractionState::Paused, Duration::from_secs(5)).await;

        assert!(state.pipeline.turn_cancel_token().is_cancelled());
        assert!(
            token_before_pause.is_cancelled(),
            "Turn token must be cancelled on pause"
        );
        assert_eq!(
            state.owner.load(Ordering::Relaxed),
            InteractionOwner::Dictation as u32,
            "Owner must yield to Dictation on pause"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("pause_transitions_to_paused_cancels_the_turn_and_yields_ownership timed out");
}

/// PURPOSE:  Pausing must put the VAD into the mode dictation is configured
///           for; the wrong mode means the pause actually changes how the
///           microphone behaves.
/// SCENARIO: Configure dictation for PTT, dispatch `PauseSession` and read
///           the VAD command.
/// ASSERTS:  A `VadCommand::SetOperationalMode` arrives carrying
///           `WindowedValidation`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Leave the VAD mode untouched on pause — the mode assertion
///           would fail.
#[tokio::test]
async fn pause_switches_the_vad_to_the_dictation_mode() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        {
            let mut settings = state.settings.write().unwrap();
            settings.dictation.interaction_mode = DictationInteractionMode::Ptt;
        }

        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
        state.pipeline.set_state(InteractionState::Ready);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::PauseSession)
            .expect("Failed to send PauseSession");

        wait_for_state(&state, InteractionState::Paused, Duration::from_secs(5)).await;

        let vad_cmd = vad_cmd_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("VAD command must be sent on pause");
        match vad_cmd {
            VadCommand::SetOperationalMode(mode) => {
                assert_eq!(
                    mode,
                    VadOperationalMode::WindowedValidation,
                    "Pause must sync VAD to dictation PTT mode (WindowedValidation)"
                );
            }
            _ => panic!("Expected VadCommand::SetOperationalMode"),
        }

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("pause_switches_the_vad_to_the_dictation_mode timed out");
}

/// PURPOSE:  Resuming must restore the ready state, the assistant ownership
///           and an armed turn token; a resume that leaves the token
///           cancelled makes every following turn a no-op.
/// SCENARIO: Pause the session, then dispatch `ResumeSession` and read the
///           state, the owner, the cancel flag and the turn token.
/// ASSERTS:  The state is `Ready`, the owner is `Assistant`, the cancel flag
///           is cleared and the turn token is not cancelled.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip `state.pipeline.rearm_turn_cancel_token()` in the resume handler —
///           the token assertion would fail.
#[tokio::test]
async fn resume_restores_ready_and_the_assistant_ownership() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        {
            let mut settings = state.settings.write().unwrap();
            settings.dictation.interaction_mode = DictationInteractionMode::Ptt;
        }

        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
        state.pipeline.set_state(InteractionState::Ready);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::PauseSession)
            .expect("Failed to send PauseSession");
        wait_for_state(&state, InteractionState::Paused, Duration::from_secs(5)).await;

        // Consume the pause's own VAD command so the next command read from
        // the channel is the one the resume emits.
        let _pause_vad = vad_cmd_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("VAD command must be sent on pause");

        event_tx
            .send(VoxEvent::ResumeSession)
            .expect("Failed to send ResumeSession");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;

        assert_eq!(
            state.owner.load(Ordering::Relaxed),
            InteractionOwner::Assistant as u32,
            "Owner must be restored to Assistant on resume"
        );
        assert!(!state.pipeline.turn_cancel_token().is_cancelled());
        assert!(!state.pipeline.turn_cancel_token().is_cancelled());

        // The VAD must be restored to the assistant's passive mode.
        let vad_cmd_resume = vad_cmd_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("VAD command must be sent on resume");
        match vad_cmd_resume {
            VadCommand::SetOperationalMode(mode) => {
                assert_eq!(
                    mode,
                    VadOperationalMode::ContinuousSegmentation,
                    "Resume must restore VAD mode to ContinuousSegmentation"
                );
            }
            _ => panic!("Expected VadCommand::SetOperationalMode"),
        }

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("resume_restores_ready_and_the_assistant_ownership timed out");
}

/// PURPOSE:  A sleeping or errored session must be resumable; a user whose
///           session is stuck in Error can never talk to the assistant again.
/// SCENARIO: Put the pipeline into `Sleeping`, resume, then put it into
///           `Error` and resume again.
/// ASSERTS:  Both resumes restore `Ready` and the `Assistant` owner.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Allow only `Paused` in the resume guard — the Sleeping case
///           would fail.
#[tokio::test]
async fn resume_from_sleeping_and_error_restores_ready() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        // Case A: Resume from Sleeping
        state.pipeline.set_state(InteractionState::Sleeping);
        assert_eq!(state.pipeline.state(), InteractionState::Sleeping);

        event_tx
            .send(VoxEvent::ResumeSession)
            .expect("Failed to send ResumeSession");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        assert_eq!(
            state.owner.load(Ordering::Relaxed),
            InteractionOwner::Assistant as u32
        );

        // Case B: Resume from Error
        state.pipeline.set_state(InteractionState::Error);
        assert_eq!(state.pipeline.state(), InteractionState::Error);

        event_tx
            .send(VoxEvent::ResumeSession)
            .expect("Failed to send ResumeSession");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        assert_eq!(
            state.owner.load(Ordering::Relaxed),
            InteractionOwner::Assistant as u32
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("resume_from_sleeping_and_error_restores_ready timed out");
}

/// PURPOSE:  A resume from `Idle` must be dropped; there is no session to
///           resume, and honouring the event would start a session behind the
///           user's back.
/// SCENARIO: Put the pipeline into `Idle`, dispatch `ResumeSession` and wait
///           for the router's own rejection acknowledgement.
/// ASSERTS:  The router reports it cannot resume and the pipeline is still
///           `Idle`.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Accept `Idle` in the resume guard — the state assertion would
///           fail.
#[tokio::test]
async fn resume_from_idle_is_ignored() {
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
            .send(VoxEvent::ResumeSession)
            .expect("Failed to send ResumeSession");

        // The router's rejection line is the acknowledgement that the resume
        // was consumed and dropped.
        wait_for_log("Cannot resume session", Duration::from_secs(5)).await;

        assert_eq!(
            state.pipeline.state(),
            InteractionState::Idle,
            "Resume must drop when called from Idle"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("resume_from_idle_is_ignored timed out");
}

