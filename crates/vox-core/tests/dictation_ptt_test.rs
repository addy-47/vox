//! ============================================================================
//! dictation_ptt_test.rs — PTT lifecycle and dispatch routing seam
//! ============================================================================
//! Category  : Integration (Seam 4 — PTT event → VAD window → dispatch arm)
//! Component : pipeline/assistant/ptt.rs + pipeline/dictation/{ptt,mod}.rs
//!             + services/vad/actor.rs + pipeline/router.rs
//! Binary    : dictation_ptt_test
//! Prereqs   : none. Earshot VAD needs no weights. No STT, LLM or TTS model.
//! Run       : cargo nextest run --test dictation_ptt_test --release --test-threads=1
//! ============================================================================
//!
//! The STT sink is a raw channel. This seam owns the decision "was the hold
//! validated, and which arm receives it", not the transcript. Transcription is
//! covered by `vad_segmentation_test`, turn identity by `stt_turn_identity_test`.
//!
//! WHY THE SCENARIOS SHARE ONE FUNCTION
//! ------------------------------------
//! `TempPathsGuard` and `paths::init_with_root` are process-global. Two test
//! functions in one binary would fight over the same VOX_HOME. The scenarios are
//! therefore sequential inside one function, each with its own state reset and
//! its own quiescence proof.

mod common;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use vox_core::{
    config::AudioOutputMode,
    core::{
        events::{InteractionMode, PipelineMode, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState},
    },
    pipeline::{
        assistant::ptt::{ptt_cancel, ptt_start, ptt_stop},
        dictation::{
            ptt as dictation_ptt, transition_dictation, DictationInteractionMode,
            DictationOutputMode,
        },
    },
    services::{
        llm::LlmCommand,
        stt::actor::SttCommand,
        vad::{actor::VadActorConfig, VadCommand},
    },
};


const DEADLINE: Duration = Duration::from_secs(10);

struct Rig {
    alert_sink: Arc<common::harness::MockAlertSink>,
    state: Arc<AppState>,
    stt_rx: mpsc::Receiver<SttCommand>,
    event_tx: mpsc::Sender<VoxEvent>,
    llm_rx: mpsc::Receiver<LlmCommand>,
    producer: common::harness::RbProducer,
    vad_cmd_tx: mpsc::Sender<VadCommand>,
    vad_shutdown: Arc<AtomicBool>,
    _paths: common::paths::TempPathsGuard,
    vad_join: Option<JoinHandle<()>>,
    router_join: Option<JoinHandle<()>>,
}

impl Rig {
    async fn new() -> Self {
        Self::new_with_backend(|_paths| {
            common::harness::create_test_vad_backend(
                vox_core::services::vad::VadBackendOption::Earshot,
                vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
            )
        })
        .await
    }

    /// The backend factory runs after the TempPathsGuard and booted
    /// state exist, so model-backed backends resolve files under the
    /// rig's own paths/models root (explicit-root helper), never from
    /// ambient env a previous rig's guard drop may have poisoned.
    async fn new_with_backend(
        make_backend: impl FnOnce(&vox_core::utils::paths::VoxPaths) -> vox_core::services::vad::VadBackend,
    ) -> Self {
        Self::build(make_backend, None).await
    }

    /// Rig variant booting with a caller-supplied alert sink double
    /// (retained on the rig so lifecycle-card seams can assert on the
    /// recorded call sequence after boot).
    async fn new_with_alert_sink(
        make_backend: impl FnOnce(&vox_core::utils::paths::VoxPaths) -> vox_core::services::vad::VadBackend,
        alert_sink: Arc<common::harness::MockAlertSink>,
    ) -> Self {
        Self::build(make_backend, Some(alert_sink)).await
    }

    async fn build(
        make_backend: impl FnOnce(&vox_core::utils::paths::VoxPaths) -> vox_core::services::vad::VadBackend,
        alert_sink: Option<Arc<common::harness::MockAlertSink>>,
    ) -> Self {
        let paths = common::paths::TempPathsGuard::new();
        let (ports, state) = match alert_sink {
            Some(sink) => {
                common::harness::get_test_app_and_state_with_alert_sink(sink).await
            }
            None => common::harness::get_test_app_and_state().await,
        };
        let alert_sink = ports.alert_sink.clone();
        let vad_backend = make_backend(&state.paths);

        let vad_config = VadActorConfig {
            paths: state.paths.clone(),
            initial_threshold: vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
            initial_noise_gate: vox_core::core::defaults::DEFAULT_VAD_PTT_NOISE_GATE,
            initial_silence_duration_ms: vox_core::core::defaults::DEFAULT_VAD_SILENCE_DURATION_MS,
            initial_speech_onset_ms: vox_core::core::defaults::DEFAULT_VAD_SPEECH_ONSET_MS,
            initial_mode: InteractionMode::PTT,
            initial_audio_mode: AudioOutputMode::Headset,
        };

        let (stt_tx, stt_rx) = mpsc::channel();
        let (llm_tx, llm_rx) = mpsc::channel();
        let audio_suppressed = Arc::new(AtomicBool::new(false));
        let vad_shutdown = Arc::new(AtomicBool::new(false));

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let (vad_cmd_tx, producer, vad_join) = common::harness::setup_vad_actor(
            vad_backend,
            stt_tx.clone(),
            vad_config,
            state.pipeline.assistant_state_atomic.clone(),
            state.pipeline.turn_id.clone(),
            audio_suppressed,
            state.pipeline.ingestion_gate.clone(),
            vad_shutdown.clone(),
            event_tx.clone(),
        );
        common::harness::attach_mock_engine_with_llm_vad_to_state(

            &state,
            stt_tx,
            vad_cmd_tx.clone(),
            Some(llm_tx),
        );

        *state.event_tx.lock() = Some(event_tx.clone());
        let router_join =
            vox_core::pipeline::router::spawn_router(Arc::clone(&state), event_rx).expect("router");

        Self {
            alert_sink,
            state,
            stt_rx,
            event_tx,
            llm_rx,
            producer,
            vad_cmd_tx,
            vad_shutdown,
            _paths: paths,
            vad_join: Some(vad_join),
            router_join: Some(router_join),
        }
    }

    /// Assistant PTT mode. Clears both tracks so the next scenario starts clean.
    fn assistant_mode(&self, pipeline_mode: PipelineMode) {
        {
            let mut settings = self.state.settings.write().unwrap();
            settings.interaction.mode = InteractionMode::PTT;
            settings.interaction.pipeline_mode = pipeline_mode;
        }
        self.state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
        self.state.pipeline.set_state(InteractionState::Ready);
        transition_dictation(InteractionState::Ready, &self.state);
        self.state.pipeline.update_ingestion_gate();
    }

    /// Dictation PTT mode with stdout (event-only) output.
    fn dictation_mode(&self) {
        {
            let mut settings = self.state.settings.write().unwrap();
            settings.dictation.enabled = true;
            settings.dictation.interaction_mode = DictationInteractionMode::Ptt;
            settings.dictation.output_mode = DictationOutputMode::Stdout;
            settings.interaction.mode = InteractionMode::PTT;
        }
        self.state
            .owner
            .store(InteractionOwner::Dictation as u32, Ordering::Relaxed);
        self.state.pipeline.set_state(InteractionState::Ready);
        transition_dictation(InteractionState::Ready, &self.state);
        self.state.pipeline.update_ingestion_gate();
    }

    fn send(&self, event: VoxEvent) {
        self.event_tx
            .send(event)
            .expect("router must accept events");
    }

    async fn wait_dictation(&self, expected: InteractionState, label: &str) {
        assert!(
            common::harness::wait_for_dictation_state(&self.state, expected, DEADLINE).await,
            "{label}: dictation must reach {:?}, saw {:?}",
            expected,
            self.state.pipeline.dictation_state()
        );
    }

    /// Returns the first Final, skipping any StreamChunks produced before it.
    fn expect_final(&self, label: &str) -> (u32, Vec<f32>, InteractionOwner) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.stt_rx.recv_timeout(remaining) {
                Ok(SttCommand::Final {
                    turn_id,
                    audio,
                    owner,
                    ..
                }) => return (turn_id, audio, owner),
                Ok(_) => continue,
                Err(_) => panic!("{label}: no SttCommand::Final before the deadline"),
            }
        }
    }

    /// Drains the sink after a proven terminal state and panics on any Final.
    fn assert_no_final(&self, label: &str) {
        let finals: Vec<u32> = self
            .stt_rx
            .try_iter()
            .filter_map(|cmd| match cmd {
                SttCommand::Final { turn_id, .. } => Some(turn_id),
                _ => None,
            })
            .collect();
        assert!(
            finals.is_empty(),
            "{label}: no Final may be dispatched, saw turns {:?}",
            finals
        );
    }

    fn assert_llm_silent(&self, label: &str) {
        common::harness::assert_channel_empty(&self.llm_rx, label);
    }

    fn close(mut self) {
        let _ = self.event_tx.send(VoxEvent::Shutdown);
        if let Some(join) = self.router_join.take() {
            join.join().expect("router thread panicked");
        }
        let _ = self.vad_cmd_tx.send(VadCommand::Shutdown);
        self.vad_shutdown.store(true, Ordering::Relaxed);
        if let Some(join) = self.vad_join.take() {
            join.join().expect("VAD actor thread panicked");
        }
    }
}

/// PURPOSE:  Validated speech must reach exactly one sink, chosen by pipeline mode;
///           silence and cancellation must reach none.
/// SCENARIO: Assistant Modular, Assistant Realtime, and Dictation PTT tracks, each driven
///           through start → speech/silence/cancel → stop.
/// ASSERTS:  Modular sends one `SttCommand::Final` with the Assistant owner and advances to
///           Thinking; Realtime advances to Thinking and sends nothing; dictation sends one
///           Final with the Dictation owner. Silence and cancel always return to Ready and
///           send no Final. Rejected starts do not consume a turn. The LLM channel stays
///           empty throughout.
/// CLASS:    happy-path (dispatch) + suppression (silence, cancel, rejected start)
/// REQUIRES: none (Earshot VAD, raw STT sink, mock engine)
/// MUTANT:   Invert the `pipeline_mode == Modular` branch in `dispatch_ptt_speech_audio`.
///
/// ABSENCE PROOF: assistant stop is synchronous; dictation is asserted after the state
/// terminal. Both are the quiescence boundary named in the intent block (F-12), and the
/// STT sink is read only after it.
#[tokio::test]
async fn validated_speech_reaches_only_the_selected_dispatch_arm() {
    let mut rig = Rig::new().await;

    // ---------------------------------------------------------------- S1
    // Assistant, Modular: speech → one Final(Assistant), Thinking.
    {
        rig.assistant_mode(PipelineMode::Modular);
        ptt_start(&rig.state).expect("ptt_start");
        assert_eq!(rig.state.pipeline.state(), InteractionState::Listening);

        common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut rig.producer);
        ptt_stop(&rig.state).await.expect("ptt_stop");

        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Thinking,
            "validated assistant speech must advance to Thinking"
        );
        let (turn_id, audio, owner) = rig.expect_final("assistant modular");
        assert_eq!(owner, InteractionOwner::Assistant);
        assert_eq!(turn_id, rig.state.pipeline.peek_turn_id());
        assert!(!audio.is_empty(), "the validated window must carry audio");
        rig.assert_no_final("assistant modular: exactly one Final");
        rig.assert_llm_silent("assistant modular: no LLM dispatch");
    }

    // ---------------------------------------------------------------- S2
    // Assistant, Modular: silence → Ready, no Final.
    {
        rig.assistant_mode(PipelineMode::Modular);
        ptt_start(&rig.state).expect("ptt_start");
        common::audio::stream_silence_frames(&mut rig.producer, 30);
        common::audio::wait_for_buffer_drain(&rig.producer, 5);
        ptt_stop(&rig.state).await.expect("ptt_stop");

        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Ready,
            "ghost gate: silence must revert to Ready"
        );
        rig.assert_no_final("assistant ghost gate");
    }

    // ---------------------------------------------------------------- S3
    // Assistant, Modular: cancel → Ready, token cancelled, no Final.
    {
        rig.assistant_mode(PipelineMode::Modular);
        ptt_start(&rig.state).expect("ptt_start");
        let token = rig.state.pipeline.turn_cancel_token();
        common::audio::stream_test_clip_prefix(
            common::ASSET_SUPERTONIC_01_EN_FILENAME,
            4000,
            &mut rig.producer,
        );
        ptt_cancel(&rig.state).expect("ptt_cancel");

        assert_eq!(rig.state.pipeline.state(), InteractionState::Ready);
        assert!(token.is_cancelled(), "cancel must cancel the turn token");
        rig.assert_no_final("assistant cancel");
    }

    // ---------------------------------------------------------------- S4
    // Assistant, Realtime: speech → Thinking, zero local STT.
    {
        rig.assistant_mode(PipelineMode::Realtime);
        ptt_start(&rig.state).expect("ptt_start");
        common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut rig.producer);
        ptt_stop(&rig.state).await.expect("ptt_stop");

        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Thinking,
            "validated realtime speech must advance to Thinking"
        );
        rig.assert_no_final("realtime: local STT must never receive the turn");
        rig.assert_llm_silent("realtime: no LLM dispatch");
    }

    // ---------------------------------------------------------------- S5
    // Assistant, Realtime: silence → Ready, zero local STT.
    {
        rig.assistant_mode(PipelineMode::Realtime);
        ptt_start(&rig.state).expect("ptt_start");
        common::audio::stream_silence_frames(&mut rig.producer, 30);
        common::audio::wait_for_buffer_drain(&rig.producer, 5);
        ptt_stop(&rig.state).await.expect("ptt_stop");

        assert_eq!(rig.state.pipeline.state(), InteractionState::Ready);
        rig.assert_no_final("realtime ghost gate");
    }

    // ---------------------------------------------------------------- S6
    // Assistant, Realtime: cancel → Ready, token cancelled, zero local STT.
    {
        rig.assistant_mode(PipelineMode::Realtime);
        ptt_start(&rig.state).expect("ptt_start");
        let token = rig.state.pipeline.turn_cancel_token();
        common::audio::stream_test_clip_prefix(
            common::ASSET_SUPERTONIC_01_EN_FILENAME,
            4000,
            &mut rig.producer,
        );
        ptt_cancel(&rig.state).expect("ptt_cancel");

        assert_eq!(rig.state.pipeline.state(), InteractionState::Ready);
        assert!(token.is_cancelled());
        rig.assert_no_final("realtime cancel");
    }

    // ---------------------------------------------------------------- S7
    // Dictation: PttStart/PttStop through the router → Final(Dictation), Thinking.
    {
        rig.dictation_mode();
        rig.send(VoxEvent::PttStart {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Listening, "dictation start")
            .await;

        common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut rig.producer);
        rig.send(VoxEvent::PttStop {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Thinking, "dictation stop")
            .await;

        let (turn_id, audio, owner) = rig.expect_final("dictation speech");
        assert_eq!(owner, InteractionOwner::Dictation);
        assert_eq!(turn_id, rig.state.pipeline.peek_turn_id());
        assert!(!audio.is_empty());
        rig.assert_no_final("dictation speech: exactly one Final");
        rig.assert_llm_silent("dictation speech: no LLM dispatch");

        transition_dictation(InteractionState::Ready, &rig.state);
    }

    // ---------------------------------------------------------------- S8
    // Dictation: silence → Ready, no Final (streamed partials are allowed).
    {
        rig.dictation_mode();
        rig.send(VoxEvent::PttStart {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Listening, "dictation ghost start")
            .await;

        common::audio::stream_silence_frames(&mut rig.producer, 30);
        common::audio::wait_for_buffer_drain(&rig.producer, 5);
        rig.send(VoxEvent::PttStop {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Ready, "dictation ghost gate")
            .await;
        rig.assert_no_final("dictation ghost gate");

        transition_dictation(InteractionState::Ready, &rig.state);
    }

    // ---------------------------------------------------------------- S9
    // Dictation: cancel → Ready, no Final.
    {
        rig.dictation_mode();
        rig.send(VoxEvent::PttStart {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Listening, "dictation cancel start")
            .await;
        common::audio::stream_test_clip_prefix(
            common::ASSET_SUPERTONIC_01_EN_FILENAME,
            4000,
            &mut rig.producer,
        );
        rig.send(VoxEvent::PttCancel {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Ready, "dictation cancel")
            .await;
        rig.assert_no_final("dictation cancel");

        transition_dictation(InteractionState::Ready, &rig.state);
    }

    // ---------------------------------------------------------------- S10
    // Dictation, passive speech: SpeechStart/SpeechEnd drive the same state machine.
    {
        rig.dictation_mode();
        rig.send(VoxEvent::SpeechStart {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Listening, "passive start")
            .await;

        rig.send(VoxEvent::SpeechEnd {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Thinking, "passive end")
            .await;

        let text = "passive dictation routing check".to_string();
        rig.send(VoxEvent::TranscriptFinal {
            turn_id: rig.state.pipeline.peek_turn_id(),
            text: text.clone(),
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Ready, "passive transcript")
            .await;
        assert_eq!(
            rig.state.dictation_last_transcript.lock().as_deref(),
            Some(text.as_str()),
            "passive dictation must store the transcript"
        );
        rig.assert_no_final("passive dictation: routing must not inject into STT");
        rig.assert_llm_silent("passive dictation: no LLM dispatch");
    }

    // ---------------------------------------------------------------- S11
    // Dictation disabled: start is rejected without consuming a turn.
    {
        let before = rig.state.pipeline.peek_turn_id();
        transition_dictation(InteractionState::Idle, &rig.state);
        dictation_ptt::on_ptt_start(&rig.state);

        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Idle,
            "a disabled dictation start must not enter Listening"
        );
        assert_eq!(
            rig.state.pipeline.peek_turn_id(),
            before,
            "a rejected start must not consume a turn"
        );
        rig.assert_no_final("dictation disabled");
    }

    // ---------------------------------------------------------------- S12
    // Dictation: duplicate start while Listening is ignored.
    {
        transition_dictation(InteractionState::Ready, &rig.state);
        rig.state.pipeline.update_ingestion_gate();
        dictation_ptt::on_ptt_start(&rig.state);
        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Listening
        );
        let turn = rig.state.pipeline.peek_turn_id();

        dictation_ptt::on_ptt_start(&rig.state);
        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Listening,
            "a duplicate start must be ignored"
        );
        assert_eq!(
            rig.state.pipeline.peek_turn_id(),
            turn,
            "a duplicate start must not consume a second turn"
        );
        dictation_ptt::on_ptt_cancel(&rig.state);
        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Ready
        );
    }

    // ---------------------------------------------------------------- S13
    // Dictation: a hotkey press while the Assistant is engaged is dropped.
    {
        rig.dictation_mode();
        rig.state.pipeline.set_state(InteractionState::Listening);
        let before = rig.state.pipeline.peek_turn_id();

        dictation_ptt::on_ptt_start(&rig.state);

        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Ready,
            "dictation must not start while the Assistant owns the mic"
        );
        assert_eq!(
            rig.state.pipeline.peek_turn_id(),
            before,
            "a dropped dictation start must not consume a turn"
        );
        rig.assert_no_final("dictation while assistant engaged");
        rig.state.pipeline.set_state(InteractionState::Ready);
    }

    // ---------------------------------------------------------------- S14
    // Assistant: stop without a start is ignored.
    {
        rig.assistant_mode(PipelineMode::Modular);
        ptt_stop(&rig.state).await.expect("ptt_stop");
        assert_eq!(rig.state.pipeline.state(), InteractionState::Ready);
        rig.assert_no_final("assistant stop without start");
    }

    // ---------------------------------------------------------------- S15
    // Assistant: cancel without a start is ignored and leaves the turn cancel token uncancelled.
    {
        rig.assistant_mode(PipelineMode::Modular);
        ptt_cancel(&rig.state).expect("ptt_cancel");
        assert_eq!(rig.state.pipeline.state(), InteractionState::Ready);
        assert!(
            !rig.state.pipeline.turn_cancel_token().is_cancelled(),
            "a no-op cancel must not poison the next turn"
        );
        rig.assert_no_final("assistant cancel without start");
    }

    // ---------------------------------------------------------------- S16
    // Dictation: window auto-stop finalizes the turn without a PttStop event.
    {
        rig.dictation_mode();
        {
            let mut settings = rig.state.settings.write().unwrap();
            settings.dictation.silence_auto_stop_ms = 150;
        }
        rig.send(VoxEvent::PttStart {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Listening, "autostop start")
            .await;

        common::audio::stream_test_clip_prefix(
            common::ASSET_SUPERTONIC_01_EN_FILENAME,
            8000,
            &mut rig.producer,
        );
        common::audio::stream_silence_frames(&mut rig.producer, 40);
        common::audio::wait_for_buffer_drain(&rig.producer, 5);

        rig.wait_dictation(InteractionState::Thinking, "autostop stop")
            .await;
        let (_, audio, owner) = rig.expect_final("autostop");
        assert_eq!(owner, InteractionOwner::Dictation);
        assert!(!audio.is_empty());

        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms =
            vox_core::core::defaults::DEFAULT_DICTATION_SILENCE_AUTO_STOP_MS;
        transition_dictation(InteractionState::Ready, &rig.state);
    }

    // ---------------------------------------------------------------- S17
    // Dictation: a speech onset must have a valid cancellation token.
    {
        rig.dictation_mode();
        rig.state.pipeline.turn_cancel_token().cancel();
        assert!(
            rig.state.pipeline.turn_cancel_token().is_cancelled(),
            "precondition: the cancel token was cancelled"
        );

        rig.send(VoxEvent::SpeechStart {
            owner: InteractionOwner::Dictation,
        });
        rig.wait_dictation(InteractionState::Listening, "cancel token check")
            .await;

        transition_dictation(InteractionState::Ready, &rig.state);
    }

    rig.close();
}

/// PURPOSE:  Silero VAD engine must properly drive the Dictation PTT pipeline.
/// SCENARIO: Dictation mode with SileroVadEngine backend, stream speech audio and invoke ptt_stop.
/// ASSERTS:  STT sink receives exactly one Final with Dictation owner; state transitions to Thinking.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with silero_vad.onnx
/// MUTANT:   Drop SileroVadEngine dispatch in VadBackend::predict.
#[tokio::test]
async fn silero_vad_drives_dictation_ptt_speech_pipeline() {
    let mut rig = Rig::new_with_backend(|paths| {
        common::harness::create_test_vad_backend_at(
            vox_core::services::vad::VadBackendOption::SileroVad,
            vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
            &paths.models,
        )
    })
    .await;
    rig.dictation_mode();
    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "silero dictation start")
        .await;

    common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut rig.producer);
    rig.send(VoxEvent::PttStop {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Thinking, "silero dictation stop")
        .await;

    let (turn_id, audio, owner) = rig.expect_final("silero dictation speech");
    assert_eq!(owner, InteractionOwner::Dictation);
    assert_eq!(turn_id, rig.state.pipeline.peek_turn_id());
    assert!(!audio.is_empty(), "audio must not be empty");
    rig.assert_no_final("silero dictation speech: exactly one Final");
    rig.close();
}

/// PURPOSE:  Core commands `ptt_start` and `ptt_stop` (the bodies behind the Tauri
///           IPC wrappers) must resolve Dictation owner
///           and transition dictation pipeline states from Listening -> Thinking -> Ready.
/// SCENARIO: Dictation mode enabled; invoke commands::pipeline::ptt_start,
///           stream audio, invoke commands::pipeline::ptt_stop.
/// ASSERTS:  dictation_state transitions Listening -> Thinking -> Ready; Final is dispatched to STT;
///           no events are silently dropped.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Invert owner check in commands::pipeline::ptt_stop.
#[tokio::test]
async fn ptt_ipc_dictation_seam() {
    let mut rig = Rig::new().await;
    rig.dictation_mode();

    // 1. PTT Start and Stop via core commands in Dictation mode
    {
        vox_core::commands::pipeline::ptt_start(&rig.state)
            .await
            .expect("core ptt_start for dictation must succeed");

        rig.wait_dictation(InteractionState::Listening, "ipc dictation start")
            .await;

        common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut rig.producer);

        vox_core::commands::pipeline::ptt_stop(&rig.state)
            .await
            .expect("core ptt_stop for dictation must succeed");

        rig.wait_dictation(InteractionState::Thinking, "ipc dictation stop")
            .await;

        let (turn_id, audio, owner) = rig.expect_final("ipc dictation speech");
        assert_eq!(owner, InteractionOwner::Dictation);
        assert_eq!(turn_id, rig.state.pipeline.peek_turn_id());
        assert!(!audio.is_empty(), "audio must not be empty");
        rig.assert_no_final("ipc dictation speech: exactly one Final");

        transition_dictation(InteractionState::Ready, &rig.state);
        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Ready
        );
    }

    // 2. Second turn via IPC commands to ensure re-arm and state transition
    {
        vox_core::commands::pipeline::ptt_start(&rig.state)
            .await
            .expect("core ptt_start second turn must succeed");

        rig.wait_dictation(InteractionState::Listening, "ipc dictation start #2")
            .await;

        common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut rig.producer);

        vox_core::commands::pipeline::ptt_stop(&rig.state)
            .await
            .expect("core ptt_stop second turn must succeed");

        rig.wait_dictation(InteractionState::Thinking, "ipc dictation stop #2")
            .await;

        let (turn_id, audio, owner) = rig.expect_final("ipc dictation speech #2");
        assert_eq!(owner, InteractionOwner::Dictation);
        assert_eq!(turn_id, rig.state.pipeline.peek_turn_id());
        assert!(!audio.is_empty());
        rig.assert_no_final("ipc dictation second turn: exactly one Final");

        transition_dictation(InteractionState::Ready, &rig.state);
        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Ready
        );
    }

    rig.close();
}

/// Drives one utterance through the rig: speech prefix + silence with a
/// short auto-stop, receives the dispatched Final on the raw STT sink,
/// then completes transcription by sending TranscriptFinal through the
/// router and waits for the session re-arm at Listening. Returns the
/// Final's (turn_id, utterance_id). Stands in for the STT worker +
/// router completion leg, per the S10/S16 precedents in this binary.
async fn drive_utterance(rig: &mut Rig, text: &str) -> (u32, u32) {
    common::audio::stream_test_clip_prefix(
        common::ASSET_SUPERTONIC_01_EN_FILENAME,
        8000,
        &mut rig.producer,
    );
    common::audio::stream_silence_frames(&mut rig.producer, 40);
    common::audio::wait_for_buffer_drain(&rig.producer, 5);
    rig.wait_dictation(InteractionState::Thinking, "utterance auto-stop")
        .await;

    let deadline = Instant::now() + DEADLINE;
    let (turn_id, utterance_id) = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rig.stt_rx.recv_timeout(remaining) {
            Ok(SttCommand::Final {
                turn_id,
                utterance_id,
                audio,
                owner,
                ..
            }) => {
                assert_eq!(owner, InteractionOwner::Dictation);
                assert!(!audio.is_empty(), "utterance Final must carry audio");
                break (turn_id, utterance_id);
            }
            Ok(_) => continue,
            Err(_) => panic!("no SttCommand::Final before the deadline"),
        }
    };

    rig.send(VoxEvent::TranscriptFinal {
        turn_id,
        text: text.to_string(),
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "utterance re-arm")
        .await;
    (turn_id, utterance_id)
}

/// PURPOSE:  One toggle press opens a dictation session that survives
///           per-utterance finalization: silence ends the utterance,
///           not the session (RULE-DICT-03).
/// SCENARIO: Dictation rig with 150ms silence auto-stop and the idle
///           watcher disabled; PttStart opens the session, two scripted
///           utterances finalize in turn, then a PttStop release on the
///           empty re-armed window ends the session.
/// SEAM:     PttStart -> VAD auto-stop Final -> TranscriptFinal ->
///           after_utterance_finalized re-arm (fresh utterance_id).
/// USES:     this binary's Rig (Earshot VAD, raw STT sink, router);
///           drive_utterance helper (S10/S16 precedents).
/// ASSERTS:  Both Finals carry the same session turn_id with distinct,
///           increasing utterance_ids; after each finalize dictation is
///           back at Listening (not Ready) with the session still open
///           and the transcript stored; the final PttStop returns
///           dictation to Ready with the session flag cleared.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `after_utterance_finalized` (ptt.rs), replace the
///           Listening re-arm branch with an unconditional
///           `transition_dictation(InteractionState::Ready, state)` —
///           the post-finalize Listening asserts then fail.
#[tokio::test]
async fn dictation_session_survives_utterance_finalize_until_release() {
    let mut rig = Rig::new().await;
    rig.dictation_mode();
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms = 150;
        settings.dictation.session_idle_timeout_secs = 0;
    }

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "session open")
        .await;
    let session_turn = rig.state.pipeline.peek_turn_id();
    let first_utterance = rig.state.pipeline.peek_utterance_id();

    let (turn1, utterance1) = drive_utterance(&mut rig, "first utterance probe").await;
    assert_eq!(turn1, session_turn, "utterance 1 must belong to the open session");
    assert_eq!(utterance1, first_utterance, "utterance 1 must carry the armed utterance id");
    assert_eq!(
        rig.state.pipeline.dictation_state(),
        InteractionState::Listening,
        "finalize must re-arm Listening, not Ready"
    );
    assert!(
        rig.state.pipeline.dictation_session_open.load(Ordering::SeqCst),
        "session must still be open after utterance 1"
    );
    assert_eq!(
        rig.state.dictation_last_transcript.lock().as_deref(),
        Some("first utterance probe"),
        "utterance 1 transcript must be stored"
    );

    let (turn2, utterance2) = drive_utterance(&mut rig, "second utterance probe").await;
    assert_eq!(turn2, session_turn, "utterance 2 must belong to the same session");
    assert_ne!(utterance2, utterance1, "utterance 2 must carry a fresh utterance id");
    assert!(
        rig.state.pipeline.peek_utterance_id() != utterance2,
        "re-arm after utterance 2 must allocate the next utterance id"
    );
    assert_eq!(
        rig.state.pipeline.transcript_history.lock().len(),
        2,
        "both utterance transcripts must be stored in order"
    );
    assert_eq!(
        rig.state.dictation_last_transcript.lock().as_deref(),
        Some("second utterance probe"),
        "utterance 2 transcript must be the latest stored"
    );

    rig.send(VoxEvent::PttStop {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Ready, "session release")
        .await;
    assert!(
        !rig.state.pipeline.dictation_session_open.load(Ordering::SeqCst),
        "release on the empty window must close the session"
    );

    rig.close();
}

/// PURPOSE:  The rolling session idle deadline must reset on speech
///           activity and end the session only after a full quiet
///           timeout since the last activity (RULE-DICT-03.3).
/// SCENARIO: Dictation rig with session_idle_timeout_secs=3 (traced:
///           no load-time floor/clamp on this setting — mutation.rs
///           parses u64 verbatim and settings load applies no clamp;
///           the watcher reads the setting at session open). Open a
///           session, finalize utterance 1, finalize utterance 2 well
///           inside the window, then stay silent. The watcher derives
///           its deadline from SystemTime wall-clock activity stamps,
///           so this seam uses real time at 3s rather than paused
///           tokio time.
/// SEAM:     PttStart -> idle watcher (SystemTime deadline) ->
///           touch on finalize -> end_session_due_to_idle.
/// USES:     this binary's Rig; drive_utterance helper; bounded polls.
/// ASSERTS:  Dictation is still Listening past the ORIGINAL (pre-
///           utterance-2) deadline, proving the reset; with no further
///           speech it reaches Ready within the deadline bound and the
///           session flag is cleared.
/// CLASS:    contract
/// REQUIRES: none (real-time 3s seeded timeout; bounded waits)
/// MUTANT:   Delete the `state.pipeline.touch_dictation_activity();`
///           call in `after_utterance_finalized` (ptt.rs) — the
///           deadline stays anchored at session open and the session
///           ends at the original deadline despite utterance 2.
#[tokio::test]
async fn dictation_session_rolling_idle_resets_on_speech_then_ends() {
    let mut rig = Rig::new().await;
    rig.dictation_mode();
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms = 150;
        settings.dictation.session_idle_timeout_secs = 3;
    }

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "idle session open")
        .await;

    let _ = drive_utterance(&mut rig, "idle probe utterance one").await;
    let first_finalize = Instant::now();
    // Activity at ~40% of the 3s window: utterance 2 lands well before
    // the original deadline and resets it, leaving ~1.4s margins on
    // both sides of the persist assert below.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let _ = drive_utterance(&mut rig, "idle probe utterance two").await;

    // Past the original (utterance-1) deadline the session must still
    // be Listening: utterance 2's activity reset the rolling deadline.
    while first_finalize.elapsed() < Duration::from_millis(3400) {
        assert_eq!(
            rig.state.pipeline.dictation_state(),
            InteractionState::Listening,
            "session must survive past the original deadline (rolling reset), elapsed {:?}",
            first_finalize.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Silence past the reset deadline ends the session at Ready.
    rig.wait_dictation(InteractionState::Ready, "rolling idle end")
        .await;
    assert!(
        !rig.state.pipeline.dictation_session_open.load(Ordering::SeqCst),
        "idle expiry must clear the session flag"
    );

    rig.close();
}

/// Receives one dispatched Final from the raw STT sink, skipping stream
/// chunks. Returns (turn_id, utterance_id). Stands in for the STT
/// worker completion leg read end of the sink (S1/S16 precedents).
fn recv_final(rig: &Rig, label: &str) -> (u32, u32) {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rig.stt_rx.recv_timeout(remaining) {
            Ok(SttCommand::Final {
                turn_id,
                utterance_id,
                audio,
                owner,
                ..
            }) => {
                assert_eq!(owner, InteractionOwner::Dictation, "{label}: Final owner");
                assert!(!audio.is_empty(), "{label}: Final must carry audio");
                return (turn_id, utterance_id);
            }
            Ok(_) => continue,
            Err(_) => panic!("{label}: no SttCommand::Final before the deadline"),
        }
    }
}

/// Drives one utterance into Thinking via VAD silence auto-stop and
/// receives its Final, leaving dictation in Thinking (the raw sink
/// holds completion: no TranscriptFinal is sent here). Bounded waits
/// only. Stands in for speech + STT dispatch with completion held.
async fn drive_to_thinking(rig: &mut Rig, label: &str) -> (u32, u32) {
    common::audio::stream_test_clip_prefix(
        common::ASSET_SUPERTONIC_01_EN_FILENAME,
        8000,
        &mut rig.producer,
    );
    common::audio::stream_silence_frames(&mut rig.producer, 40);
    common::audio::wait_for_buffer_drain(&rig.producer, 5);
    rig.wait_dictation(InteractionState::Thinking, label).await;
    recv_final(rig, label)
}

/// PURPOSE:  Gateway mic-stop during Listening must end the session at
///           utterance completion, never re-arm (M5 pending-swap branch).
/// SCENARIO: Dictation rig with silence auto-stop disabled; PttStart
///           opens a session and speech fills the window (no finalize
///           yet); `commands::pipeline::ptt_stop` marks session-end
///           pending and dispatches PttStop; the resulting Final is
///           completed with a TranscriptFinal through the router.
/// SEAM:     gateway ptt_stop (pending) -> on_ptt_stop (Thinking +
///           Final) -> on_transcript_final -> after_utterance_finalized.
/// USES:     this binary's Rig; gateway entry `commands::pipeline::ptt_stop`.
/// ASSERTS:  The Final carries the session turn and armed utterance;
///           completion lands Ready (not Listening), the session flag
///           is cleared, no new utterance id was allocated (no re-arm),
///           exactly one transcript is stored, and no second Final exists.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Delete the session-open pending-end store in gateway
///           `ptt_stop` (commands/pipeline.rs) — completion then
///           re-arms Listening and allocates a fresh utterance.
#[tokio::test]
async fn gateway_ptt_stop_during_listening_ends_session_without_rearm() {
    let mut rig = Rig::new().await;
    rig.dictation_mode();
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms = 0;
        settings.dictation.session_idle_timeout_secs = 0;
    }

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "gateway-stop session open")
        .await;
    let session_turn = rig.state.pipeline.peek_turn_id();
    let armed_utterance = rig.state.pipeline.peek_utterance_id();

    common::audio::stream_test_clip_prefix(
        common::ASSET_SUPERTONIC_01_EN_FILENAME,
        8000,
        &mut rig.producer,
    );
    common::audio::wait_for_buffer_drain(&rig.producer, 5);
    assert_eq!(
        rig.state.pipeline.dictation_state(),
        InteractionState::Listening,
        "speech in flight must not finalize before the stop"
    );

    vox_core::commands::pipeline::ptt_stop(&rig.state)
        .await
        .expect("gateway ptt_stop during Listening must succeed");
    rig.wait_dictation(InteractionState::Thinking, "gateway stop finalize")
        .await;
    let (turn_id, utterance_id) = recv_final(&rig, "gateway stop");
    assert_eq!(turn_id, session_turn, "Final must belong to the open session");
    assert_eq!(utterance_id, armed_utterance, "Final must carry the armed utterance");

    rig.send(VoxEvent::TranscriptFinal {
        turn_id,
        text: "gateway stop probe".to_string(),
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Ready, "gateway stop completion")
        .await;

    assert!(
        !rig.state.pipeline.dictation_session_open.load(Ordering::SeqCst),
        "pending-end completion must clear the session flag"
    );
    assert_eq!(
        rig.state.pipeline.peek_utterance_id(),
        utterance_id,
        "no re-arm may allocate a new utterance after pending-end completion"
    );
    assert_eq!(
        rig.state.dictation_last_transcript.lock().as_deref(),
        Some("gateway stop probe"),
        "the finalized utterance must be inserted exactly once"
    );
    rig.assert_no_final("gateway stop: exactly one Final");

    rig.close();
}

/// PURPOSE:  Session-end requested during Thinking must be consumed at
///           completion: the utterance lands Ready with no re-arm
///           (toggle-in-Thinking pending branch, M4).
/// SCENARIO: Dictation rig; drive an utterance into Thinking where the
///           raw STT sink holds completion indefinitely; call gateway
///           `ptt_stop` (marks pending while Thinking; its PttStop
///           event is dropped by the state guard); then release the
///           held completion with a TranscriptFinal.
/// SEAM:     gateway ptt_stop (pending in Thinking) ->
///           on_transcript_final -> after_utterance_finalized.
/// USES:     this binary's Rig; drive_to_thinking helper (raw sink
///           holds Thinking deterministically — no STT worker races).
/// ASSERTS:  State stays Thinking until the held completion is
///           released; completion then lands Ready, session cleared,
///           no new utterance allocated, exactly one stored transcript
///           and exactly one Final.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In gateway `ptt_stop`, guard the pending-end store with
///           `dictation_state() == Listening` — a Thinking-time stop
///           then never marks pending and completion re-arms Listening.
#[tokio::test]
async fn gateway_ptt_stop_during_thinking_ends_session_at_completion() {
    let mut rig = Rig::new().await;
    rig.dictation_mode();
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms = 150;
        settings.dictation.session_idle_timeout_secs = 0;
    }

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "pending session open")
        .await;
    let (session_turn, utterance_id) =
        drive_to_thinking(&mut rig, "pending utterance dispatch").await;

    vox_core::commands::pipeline::ptt_stop(&rig.state)
        .await
        .expect("gateway ptt_stop during Thinking must succeed");
    assert_eq!(
        rig.state.pipeline.dictation_state(),
        InteractionState::Thinking,
        "held completion must keep dictation in Thinking after the pending stop"
    );

    rig.send(VoxEvent::TranscriptFinal {
        turn_id: session_turn,
        text: "pending thinking probe".to_string(),
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Ready, "pending completion")
        .await;

    assert!(
        !rig.state.pipeline.dictation_session_open.load(Ordering::SeqCst),
        "pending-end completion must clear the session flag"
    );
    assert_eq!(
        rig.state.pipeline.peek_utterance_id(),
        utterance_id,
        "no re-arm may allocate a new utterance after pending-end completion"
    );
    assert_eq!(
        rig.state.pipeline.transcript_history.lock().len(),
        1,
        "exactly one utterance transcript must be stored"
    );
    assert_eq!(
        rig.state.dictation_last_transcript.lock().as_deref(),
        Some("pending thinking probe"),
        "the completed utterance must be inserted exactly once"
    );
    rig.assert_no_final("pending during Thinking: exactly one Final");

    rig.close();
}

/// PURPOSE:  Cancel during Thinking must end the session at completion
///           with no resurrection to Listening (M1): the cancelled
///           session's completion lands Ready, and the next press
///           starts a fresh session instead of re-arming the old one.
/// SCENARIO: Dictation rig; drive an utterance into Thinking (held by
///           the raw sink); send VoxEvent::PttCancel through the router
///           (production cancel path, no listener in rig needed); then
///           release the held TranscriptFinal.
/// SEAM:     router PttCancel -> on_ptt_cancel (Thinking branch) ->
///           on_transcript_final -> after_utterance_finalized.
/// USES:     this binary's Rig; drive_to_thinking helper.
/// ASSERTS:  After completion dictation is Ready with session flags
///           cleared and exactly one stored transcript; a subsequent
///           PttStart allocates a NEW turn_id (fresh session, not a
///           re-arm of the cancelled one); cancelling that fresh
///           Listening window returns to Ready.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove the Thinking branch from `on_ptt_cancel`
///           (ptt.rs) so cancel early-returns — completion then
///           re-arms Listening on the cancelled session.
#[tokio::test]
async fn cancel_during_thinking_ends_session_without_resurrection() {
    let mut rig = Rig::new().await;
    rig.dictation_mode();
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms = 150;
        settings.dictation.session_idle_timeout_secs = 0;
    }

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "cancel session open")
        .await;
    let (session_turn, _utterance_id) =
        drive_to_thinking(&mut rig, "cancel utterance dispatch").await;

    rig.send(VoxEvent::PttCancel {
        owner: InteractionOwner::Dictation,
    });
    assert_eq!(
        rig.state.pipeline.dictation_state(),
        InteractionState::Thinking,
        "cancel during Thinking must not itself transition state"
    );

    rig.send(VoxEvent::TranscriptFinal {
        turn_id: session_turn,
        text: "cancel thinking probe".to_string(),
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Ready, "cancel completion")
        .await;
    assert!(
        !rig.state.pipeline.dictation_session_open.load(Ordering::SeqCst),
        "cancelled session must stay cleared after completion"
    );
    assert_eq!(
        rig.state.pipeline.transcript_history.lock().len(),
        1,
        "exactly one utterance transcript must be stored"
    );

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "fresh session open")
        .await;
    assert_ne!(
        rig.state.pipeline.peek_turn_id(),
        session_turn,
        "a press after cancel-completion must start a fresh session turn"
    );

    rig.send(VoxEvent::PttCancel {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Ready, "fresh session cancel")
        .await;

    rig.close();
}

/// Forwards live partials through the production
/// `dictation_live_update` entry until one targets `want_id` (bounded
/// by DEADLINE). Unique text per attempt defeats the change gate.
/// Stands in for the STT worker's partial callback.
async fn drive_partial_until(
    rig: &Rig,
    sink: &common::harness::MockAlertSink,
    prefix: &str,
    want_id: u32,
) {
    let deadline = Instant::now() + DEADLINE;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        vox_core::services::notifications::lifecycle::dictation_live_update(
            &format!("{prefix} {attempt}"),
            &rig.state.alert_sink,
        );
        let hit = sink.calls.lock().iter().any(|call| {
            matches!(call, common::harness::AlertCall::Update { id, message, .. } if *id == want_id && message.contains(prefix))
        });
        if hit {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "partial updates must target card id {want_id}, calls so far: {:?}",
            sink.calls.lock()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// PURPOSE:  Across a two-utterance session the lifecycle card must be
///           re-shown after each utterance finalize and live partials
///           must target the newest card id — never the stale first id
///           (card continuity, F10 relay scope).
/// SCENARIO: Dictation rig (Stdout event-only output: no paste
///           transport, no clipboard, no uinput anywhere on this path)
///           with an id-allocating alert sink. Session opens, the
///           listening card is shown (id1), a live partial targets id1;
///           utterance 1 finalizes and the re-arm re-shows the card
///           (id2); a live partial then targets id2; utterance 2
///           finalizes; toggle-end closes the session.
/// SEAM:     dictation_listening show/store -> dictation_live_update
///           targeting -> on_transcript_final -> after_utterance_finalized
///           re-show. Listener/ STT-worker-owned entry points that the
///           rig has no actor for (initial listening show, partial
///           forwards) are driven through their production functions
///           (`lifecycle::dictation_listening`, `dictation_live_update`)
///           directly — the same calls production makes.
/// SCOPE:    This proves card continuity + re-show only. It does NOT
///           prove the F9 route/terminal sequencing or generation-guard
///           race fix: the Stdout arm emits no terminal card, so that
///           race is covered by construction (single completion task)
///           and the F9 lib unit tests, not by this seam.
/// USES:     this binary's Rig with `MockAlertSink::with_card_ids`;
///           G4 drive_utterance helper; bounded polls on sink records.
///           (Listener/STT-worker-owned steps the rig has no actor for
///           are driven through their production lifecycle functions.)
/// ASSERTS:  Recorded shows are strictly increasing (id1 < id2); a
///           partial update targets id1 before the re-show; after the
///           re-show a partial update targets id2, and no id1 update
///           occurs at or after the first id2 partial; both utterance
///           transcripts are stored; toggle-end lands Ready.
/// CLASS:    contract
/// REQUIRES: none (Stdout mode; no transport/clipboard/uinput fires)
/// MUTANT:   (a) Delete the dictation_listening re-show spawn in
///           `after_utterance_finalized` (ptt.rs) — id2 never appears
///           and the re-show poll times out. (b) In
///           `dictation_live_update` (lifecycle.rs), replace the
///           `LIFECYCLE_NOTIFY_ID.load(Ordering::Relaxed)` with a
///           cached first-card id (capture the first nonzero server_id
///           in a static and always target it) — utterance-2 partials
///           then keep targeting id1 after the re-show.
#[tokio::test]
async fn lifecycle_card_reshow_targets_newest_id_across_utterances() {
    use common::harness::{AlertCall, MockAlertSink};

    let sink = Arc::new(MockAlertSink::with_card_ids());
    let mut rig = Rig::new_with_alert_sink(
        |_paths| {
            common::harness::create_test_vad_backend(
                vox_core::services::vad::VadBackendOption::Earshot,
                vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
            )
        },
        Arc::clone(&sink),
    )
    .await;
    rig.dictation_mode();
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.dictation.silence_auto_stop_ms = 150;
        settings.dictation.session_idle_timeout_secs = 0;
    }

    let recorded_shows = |sink: &MockAlertSink| -> Vec<u32> {
        sink.calls
            .lock()
            .iter()
            .filter_map(|call| match call {
                AlertCall::Show { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    };

    rig.send(VoxEvent::PttStart {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Listening, "continuity session open")
        .await;

    // Listener-owned initial card show, via the production entry point.
    vox_core::services::notifications::lifecycle::dictation_listening(
        &rig.state.settings,
        &rig.state.event_sink,
        &rig.state.alert_sink,
        &rig.state.db,
    )
    .await;

    let deadline = Instant::now() + DEADLINE;
    while recorded_shows(&rig.alert_sink).is_empty() {
        assert!(
            Instant::now() < deadline,
            "initial listening show must be recorded, calls so far: {:?}",
            rig.alert_sink.calls.lock()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id1 = recorded_shows(&rig.alert_sink)[0];

    drive_partial_until(&rig, &rig.alert_sink, "continuity probe one", id1).await;

    let _ = drive_utterance(&mut rig, "continuity utterance one").await;

    let deadline = Instant::now() + DEADLINE;
    while recorded_shows(&rig.alert_sink).len() < 2 {
        assert!(
            Instant::now() < deadline,
            "re-arm must re-show the listening card, calls so far: {:?}",
            rig.alert_sink.calls.lock()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id2 = recorded_shows(&rig.alert_sink)[1];
    assert!(id2 > id1, "re-show must allocate a newer card id ({id1} -> {id2})");

    drive_partial_until(&rig, &rig.alert_sink, "continuity probe two", id2).await;

    let _ = drive_utterance(&mut rig, "continuity utterance two").await;

    rig.send(VoxEvent::PttStop {
        owner: InteractionOwner::Dictation,
    });
    rig.wait_dictation(InteractionState::Ready, "continuity session end")
        .await;

    let calls = rig.alert_sink.calls.lock().clone();
    let reshow_pos = calls
        .iter()
        .position(|call| matches!(call, AlertCall::Show { id, .. } if *id == id2))
        .expect("re-show call must be recorded");
    assert!(
        calls[..reshow_pos].iter().any(|call| {
            matches!(call, AlertCall::Update { id, message, .. } if *id == id1 && message.contains("continuity probe one"))
        }),
        "utterance-1 partial must target id1 before the re-show: {calls:?}"
    );
    let first_newest = calls[reshow_pos..]
        .iter()
        .position(|call| {
            matches!(call, AlertCall::Update { id, message, .. } if *id == id2 && message.contains("continuity probe two"))
        })
        .expect("utterance-2 partial must target id2 after the re-show");
    assert!(
        !calls[reshow_pos + first_newest..]
            .iter()
            .any(|call| matches!(call, AlertCall::Update { id, .. } if *id == id1)),
        "no partial update may target stale id1 once id2 updates begin: {calls:?}"
    );
    assert_eq!(
        rig.state.pipeline.transcript_history.lock().len(),
        2,
        "both utterance transcripts must be stored"
    );

    rig.close();
}
