//! ============================================================================
//! vad_segmentation_test.rs — VAD segmentation seam
//! ============================================================================
//! Category  : Integration (Seam 2 — VAD segmentation → STT command stream)
//! Component : services/vad/{actor,segmenter}.rs + services/stt/actor.rs + router
//! Binary    : vad_segmentation_test
//! Prereqs   : Nemotron STT + Silero VAD (VOX_MODELS_DIR)
//! Run       : cargo nextest run --test vad_segmentation_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "vad_segmentation_test/silero_wav_probe.rs"]
mod silero_wav_probe;

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

use vox_core::{
    config::AudioOutputMode,
    core::{
        defaults::{
            DEFAULT_VAD_SILENCE_DURATION_MS, DEFAULT_VAD_SPEECH_ONSET_MS, DEFAULT_VAD_THRESHOLD,
        },
        events::{InteractionMode, PipelineMode, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState},
    },
    pipeline::router::spawn_router,
    services::{
        stt::{
            actor::{spawn_stt_worker, SttActorChannels, SttActorHandles, SttCommand},
            EmbeddedSttProvider, SttProvider,
        },
        vad::{actor::VadActorConfig, VadCommand},
    },
};

/// Spawns a real Nemotron STT worker with a partial sink that records emitted partials.
/// The recording exists so tests can assert that streaming partials flowed.
type PartialLog = Arc<std::sync::Mutex<Vec<(u32, String)>>>;

struct RecordingStt {
    stt_tx: mpsc::Sender<SttCommand>,
    pipeline_event_rx: mpsc::Receiver<VoxEvent>,
    partial_log: PartialLog,
    engine_shutdown: Arc<AtomicBool>,
    join: std::thread::JoinHandle<()>,
}

fn setup_stt_with_partial_recording() -> RecordingStt {
    let nemotron_dir = common::paths::get_nemotron_model_dir();
    let provider = Box::new(
        EmbeddedSttProvider::new(&nemotron_dir, "nemotron", 2)
            .expect("Failed to instantiate EmbeddedSttProvider with Nemotron"),
    ) as Box<dyn SttProvider>;

    let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
    let (pipeline_event_tx, pipeline_event_rx) = mpsc::channel::<VoxEvent>();
    let partials = Arc::new(std::sync::Mutex::new(Vec::<(u32, String)>::new()));

    let partials_for_emitter = Arc::clone(&partials);
    let partial_emitter: Option<vox_core::services::stt::actor::PartialEmitter> =
        Some(Arc::new(move |turn_id: u32, _owner, text: String| {
            if let Ok(mut guard) = partials_for_emitter.lock() {
                guard.push((turn_id, text));
            }
        }));

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let engine_shutdown = Arc::new(AtomicBool::new(false));
    let channels = SttActorChannels {
        rx: stt_rx,
        pipeline_event_tx: Some(pipeline_event_tx),
        partial_emitter,
        diagnostics_audio_dir: None,
    };
    let handles = SttActorHandles {
        cancel_flag,
        engine_shutdown: Arc::clone(&engine_shutdown),
    };
    let join = spawn_stt_worker(channels, provider, handles).expect("Failed to spawn STT worker");

    RecordingStt {
        stt_tx,
        pipeline_event_rx,
        partial_log: partials,
        engine_shutdown,
        join,
    }
}

/// VAD config identical to production defaults (never overridden in tests).
fn production_vad_config(
    paths: std::sync::Arc<vox_core::utils::paths::VoxPaths>,
) -> VadActorConfig {
    VadActorConfig {
        paths,
        initial_threshold: DEFAULT_VAD_THRESHOLD,
        initial_silence_duration_ms: DEFAULT_VAD_SILENCE_DURATION_MS,
        initial_speech_onset_ms: DEFAULT_VAD_SPEECH_ONSET_MS,
        initial_mode: InteractionMode::Passive,
        initial_audio_mode: AudioOutputMode::Headset,
    }
}

fn spawn_vad(
    stt_tx: mpsc::Sender<SttCommand>,
    vox_event_tx: mpsc::Sender<VoxEvent>,
    state_atomic: Arc<AtomicU32>,
    turn_id_atomic: Arc<AtomicU32>,
    audio_suppressed: Arc<AtomicBool>,
    ingestion_gate: Arc<AtomicBool>,
    vad_shutdown: Arc<AtomicBool>,
) -> (
    mpsc::Sender<VadCommand>,
    common::harness::RbProducer,
    std::thread::JoinHandle<()>,
) {
    let vad_backend = common::harness::create_test_vad_backend(
        vox_core::services::vad::VadBackendOption::SileroVad,
        DEFAULT_VAD_THRESHOLD,
    );
    let vad_config = production_vad_config(common::paths::resolve_env_paths());
    common::harness::setup_vad_actor(
        vad_backend,
        stt_tx,
        vad_config,
        state_atomic,
        turn_id_atomic,
        audio_suppressed,
        ingestion_gate,
        vad_shutdown,
        vox_event_tx,
    )
}

/// Sets the interaction to Passive + Realtime so the router never dispatches
/// stale modular LLM work; VAD/STT pathways are unaffected.
fn realtime_passive(state: &AppState) {
    let mut settings = state.settings.write().unwrap();
    settings.interaction.mode = InteractionMode::Passive;
    settings.interaction.pipeline_mode = PipelineMode::Realtime;
}

/// PURPOSE:  Real speech must produce exactly one final transcript per segment under standard silence timing.
/// SCENARIO: EN and HI clips with natural intra-sentence pauses at the
///           production silence-duration default (400ms), plus a composed clip with a
///           250 ms intra-utterance pause within the 400 ms silence window.
/// ASSERTS:  One TranscriptFinal each; similarity >= 0.90 vs ground truth; HI transliterates to ASCII.
/// CLASS:    happy-path (speech)
/// REQUIRES: VOX_MODELS_DIR with Silero + Nemotron.
/// MUTANT:   Lower silence duration frames below 250ms so natural pauses split utterances.
/// NOTE: Scenarios share one VAD/STT worker (re-warming corrupts the ONNX allocator).
#[test]
fn passive_streaming_segments_speech_and_suppresses_silence() {
    let test_deadline = Instant::now() + Duration::from_secs(90);

    let (_guard, _app, state) = common::harness::setup_isolated_app_state_sync();
    state
        .owner
        .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
    realtime_passive(&state);
    state.pipeline.set_state(InteractionState::Ready);

    // STT worker with recording partial emitter
    let RecordingStt {
        stt_tx,
        pipeline_event_rx,
        partial_log,
        engine_shutdown: stt_shutdown,
        join: stt_join,
    } = setup_stt_with_partial_recording();

    let audio_suppressed = Arc::new(AtomicBool::new(false));
    let ingestion_gate = Arc::new(AtomicBool::new(true));
    let vad_shutdown = Arc::new(AtomicBool::new(false));
    let state_atomic = state.pipeline.assistant_state_atomic.clone();
    let turn_id_atomic = state.pipeline.turn_id.clone();

    // ---------- Subtest A: English clip — natural 0.4 s pause, one utterance ----------
    {
        state.pipeline.set_state(InteractionState::Ready);
        state.pipeline.turn_id.store(1, Ordering::Relaxed);

        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();
        let router_join = spawn_router(Arc::clone(&state), vox_event_rx).expect("router");
        let (vad_cmd_tx, mut producer, vad_join) = spawn_vad(
            stt_tx.clone(),
            vox_event_tx,
            state_atomic.clone(),
            turn_id_atomic.clone(),
            Arc::clone(&audio_suppressed),
            Arc::clone(&ingestion_gate),
            Arc::clone(&vad_shutdown),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );

        let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
        let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
            .expect("Failed to decode supertonic_01_en_briefing.wav");

        let (seen_bits, watcher_join) =
            common::harness::spawn_state_watcher(&state, Duration::from_secs(20));
        common::audio::stream_audio_to_ring_buffer(&audio, &mut producer);
        common::audio::stream_silence_frames(&mut producer, 60);
        common::audio::wait_for_buffer_drain(&producer, 5);
        watcher_join.join().expect("state watcher panicked");

        assert!(
            seen_bits.load(Ordering::SeqCst) & 0b001 != 0,
            "VAD SpeechStart must reach the router and switch Ready -> Listening"
        );

        let transcript = common::harness::collect_all_final_transcripts(
            &pipeline_event_rx,
            1,
            Duration::from_secs(30),
        );
        assert!(!transcript.is_empty(), "Transcript was empty for EN clip");

        common::scoring::assert_similarity_above(
            &transcript,
            common::ASSET_SUPERTONIC_01_EN_GROUND_TRUTH,
            0.90,
            "Passive Streaming EN supertonic_01",
        );
        assert_eq!(
            state.pipeline.state(),
            InteractionState::Thinking,
            "router must land on Thinking after TranscriptFinal (Realtime pending)"
        );

        // End of EN turn: Finish the drain, then join VAD before re-arming for HI clip.
        let _ = vad_cmd_tx.send(VadCommand::Shutdown);
        vad_shutdown.store(true, Ordering::SeqCst);
        vad_join.join().expect("VAD join failed");
        let _ = stt_tx.send(SttCommand::ResetStream);
        let _ = router_join;
        state.pipeline.set_state(InteractionState::Ready);
    }

    // ---------- Subtest B: Hindi clip — Devanagari + transliteration ----------
    {
        state.pipeline.set_state(InteractionState::Ready);
        state.pipeline.turn_id.store(2, Ordering::Relaxed);
        vad_shutdown.store(false, Ordering::SeqCst);

        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();
        let _router_join = spawn_router(Arc::clone(&state), vox_event_rx).expect("router");
        let (vad_cmd_tx, mut producer, vad_join) = spawn_vad(
            stt_tx.clone(),
            vox_event_tx,
            state_atomic.clone(),
            turn_id_atomic.clone(),
            Arc::clone(&audio_suppressed),
            Arc::clone(&ingestion_gate),
            Arc::clone(&vad_shutdown),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );

        let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_07_HI_FILENAME);
        let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
            .expect("Failed to decode supertonic_07_hi_weather.wav");

        common::audio::stream_audio_to_ring_buffer(&audio, &mut producer);
        common::audio::stream_silence_frames(&mut producer, 60);
        common::audio::wait_for_buffer_drain(&producer, 5);

        let transcript = common::harness::collect_all_final_transcripts(
            &pipeline_event_rx,
            1,
            Duration::from_secs(30),
        );
        assert!(!transcript.is_empty(), "Transcript was empty for HI clip");

        assert!(
            !transcript.is_ascii(),
            "HI hypothesis contains no Devanagari script: {:?}",
            transcript
        );

        common::scoring::assert_similarity_above(
            &transcript,
            common::ASSET_SUPERTONIC_07_HI_GROUND_TRUTH,
            0.90,
            "Passive Streaming HI supertonic_07",
        );

        let roman = vox_core::services::translit::transliterate_if_hi(
            &transcript,
            true,
            true,
            &common::paths::resolve_env_paths(),
        );
        assert!(!roman.is_empty(), "Transliterated HI transcript is empty");
        assert!(
            roman.is_ascii(),
            "Transliterated HI transcript is not ASCII-only: {:?}",
            roman
        );

        let _ = vad_cmd_tx.send(VadCommand::Shutdown);
        vad_shutdown.store(true, Ordering::SeqCst);
        vad_join.join().expect("VAD join failed");
        let _ = stt_tx.send(SttCommand::ResetStream);
        state.pipeline.set_state(InteractionState::Ready);
    }

    // ---------- Subtest C: 250 ms pause within standard 400 ms silence duration ----------
    // Standard silence duration (DEFAULT_VAD_SILENCE_DURATION_MS = 400 ms / 25 frames)
    // must absorb a composed 250 ms pause and keep the utterance unified as one segment.
    {
        const SPLIT_SAMPLES: usize = 9_600; // 0.6 s of speech
        const GAP_SAMPLES: usize = 4_000; // 250 ms pause (< 400 ms default silence threshold)

        state.pipeline.set_state(InteractionState::Ready);
        state.pipeline.turn_id.store(3, Ordering::Relaxed);
        vad_shutdown.store(false, Ordering::SeqCst);

        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();
        let _router_join = spawn_router(Arc::clone(&state), vox_event_rx).expect("router");
        let (vad_cmd_tx, mut producer, vad_join) = spawn_vad(
            stt_tx.clone(),
            vox_event_tx,
            state_atomic.clone(),
            turn_id_atomic.clone(),
            Arc::clone(&audio_suppressed),
            Arc::clone(&ingestion_gate),
            Arc::clone(&vad_shutdown),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );

        let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
        let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
            .expect("Failed to decode supertonic_01_en_briefing.wav");
        let composed = common::audio::insert_silence(&audio, SPLIT_SAMPLES, GAP_SAMPLES);

        common::audio::stream_audio_to_ring_buffer(&composed, &mut producer);
        common::audio::stream_silence_frames(&mut producer, 60);
        common::audio::wait_for_buffer_drain(&producer, 5);

        let transcript = common::harness::collect_all_final_transcripts(
            &pipeline_event_rx,
            1,
            Duration::from_secs(30),
        );
        assert!(
            !transcript.is_empty(),
            "composed clip must yield a transcript (250 ms pause absorbed by standard silence duration)"
        );

        // Natural pauses inside standard silence duration keep ground truth similarity intact.
        common::scoring::assert_similarity_above(
            &transcript,
            common::ASSET_SUPERTONIC_01_EN_GROUND_TRUTH,
            0.90,
            "Passive Streaming EN supertonic_01 with 250 ms mid-utterance pause",
        );

        let partial_count = partial_log.lock().map(|guard| guard.len()).unwrap_or(0);
        assert!(
            partial_count > 0,
            "Nemotron streaming partials must reach the partial_emitter"
        );

        let _ = vad_cmd_tx.send(VadCommand::Shutdown);
        vad_shutdown.store(true, Ordering::SeqCst);
        vad_join.join().expect("VAD join failed");
        let _ = stt_tx.send(SttCommand::ResetStream);
        state.pipeline.set_state(InteractionState::Ready);
    }

    // ---------- Subtest D: Branch Point 2 / Scenario 2B — sub-300 ms burst ----------
    {
        // 1400 voiced samples (87.5 ms) lifted from the clip's high-energy "Hey Vox" burst —
        // below the unified 1600-sample (100 ms) minimum utterance, but loud enough to confirm onset.
        const BURST_START: usize = 9_200; // 0.575 s @ 16 kHz — first strongly voiced window
        const BURST_END: usize = 10_600; // 0.6625 s — 87.5 ms of voiced energy

        state.pipeline.set_state(InteractionState::Ready);
        state.pipeline.turn_id.store(4, Ordering::Relaxed);
        vad_shutdown.store(false, Ordering::SeqCst);

        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();
        let _router_join = spawn_router(Arc::clone(&state), vox_event_rx).expect("router");
        let (vad_cmd_tx, mut producer, vad_join) = spawn_vad(
            stt_tx.clone(),
            vox_event_tx,
            state_atomic.clone(),
            turn_id_atomic.clone(),
            Arc::clone(&audio_suppressed),
            Arc::clone(&ingestion_gate),
            Arc::clone(&vad_shutdown),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );

        let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
        let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
            .expect("Failed to decode supertonic_01_en_briefing.wav");

        let (seen_bits, watcher_join) =
            common::harness::spawn_state_watcher(&state, Duration::from_secs(25));
        common::audio::stream_audio_to_ring_buffer(&audio[BURST_START..BURST_END], &mut producer);
        common::audio::stream_silence_frames(&mut producer, 60);
        common::audio::wait_for_buffer_drain(&producer, 5);
        watcher_join.join().expect("state watcher panicked");

        // The burst confirms SpeechStart (onset). Thinking -> Ready completes within a
        // single router iteration after the fallback empty TranscriptFinal, so polling
        // cannot reliably sample the intermediate Thinking state. The provable contract:
        // Listening is entered, then the pipeline recovers to Ready without deadlock.
        let bits = seen_bits.load(Ordering::SeqCst);
        assert!(
            bits & 0b001 != 0,
            "sub-threshold burst must still trigger SpeechStart/Listening"
        );
        assert_eq!(
            state.pipeline.state(),
            InteractionState::Ready,
            "fallback empty TranscriptFinal must recover Thinking -> Ready (no deadlock)"
        );

        let _ = vad_cmd_tx.send(VadCommand::Shutdown);
        vad_shutdown.store(true, Ordering::SeqCst);
        vad_join.join().expect("VAD join failed");
        let _ = stt_tx.send(SttCommand::ResetStream);
    }

    // ---------- Subtest E: Silence guard ----------
    {
        assert!(
            Instant::now() < test_deadline,
            "Test exceeded overall deadline"
        );

        state.pipeline.set_state(InteractionState::Ready);
        state.pipeline.turn_id.store(5, Ordering::Relaxed);
        vad_shutdown.store(false, Ordering::SeqCst);

        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();
        let _router_join = spawn_router(Arc::clone(&state), vox_event_rx).expect("router");
        let (vad_cmd_tx, mut producer, vad_join) = spawn_vad(
            stt_tx.clone(),
            vox_event_tx,
            state_atomic.clone(),
            turn_id_atomic.clone(),
            Arc::clone(&audio_suppressed),
            Arc::clone(&ingestion_gate),
            Arc::clone(&vad_shutdown),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );
        common::harness::attach_mock_engine_with_vad_to_state(
            &state,
            stt_tx.clone(),
            vad_cmd_tx.clone(),
        );

        common::audio::stream_silence_frames(&mut producer, 100);
        common::audio::wait_for_buffer_drain(&producer, 5);

        common::harness::vad_quiescence_barrier(&vad_cmd_tx);
        common::harness::assert_channel_empty(
            &pipeline_event_rx,
            "Silence guard — pipeline_event_rx must be empty after silence streaming",
        );
        assert_eq!(
            state.pipeline.state(),
            InteractionState::Ready,
            "silence must not open a turn"
        );

        let _ = vad_cmd_tx.send(VadCommand::Shutdown);
        vad_shutdown.store(true, Ordering::SeqCst);
        vad_join.join().expect("VAD join failed");
    }

    // ---------- Teardown ----------
    assert!(
        Instant::now() < test_deadline,
        "Test exceeded overall deadline"
    );

    let _ = stt_tx.send(SttCommand::Shutdown);
    stt_shutdown.store(true, Ordering::SeqCst);
    stt_join.join().expect("STT worker panicked");

    common::harness::assert_channel_empty(
        &pipeline_event_rx,
        "pipeline_event_rx must be empty after the STT worker joined",
    );
}

/// PURPOSE:  Silero ONNX VAD engine must classify chunk-level speech and trigger SpeechStart/SpeechEnd
///           in the continuous segmentation pipeline.
/// SCENARIO: Stream real audio clip into ring buffer with SileroVadEngine active, follow with silence frames.
/// ASSERTS:  SpeechStart and SpeechEnd events fire, and pure silence produces zero speech events.
/// CLASS:    happy-path (speech) + suppression (silence)
/// REQUIRES: VOX_MODELS_DIR with silero_vad.onnx
/// MUTANT:   Invert prediction return in SileroVadEngine::predict.
#[test]
fn silero_vad_segments_speech_and_triggers_auto_silence_stop() {
    let _guard = common::paths::TempPathsGuard::new();

    let state_atomic = Arc::new(AtomicU32::new(InteractionState::Ready as u32));
    let turn_id_atomic = Arc::new(AtomicU32::new(1));
    let audio_suppressed = Arc::new(AtomicBool::new(false));
    let ingestion_gate = Arc::new(AtomicBool::new(true));
    let vad_shutdown = Arc::new(AtomicBool::new(false));

    let vad_config = production_vad_config(common::paths::resolve_env_paths());

    let silero_backend = common::harness::create_test_vad_backend(
        vox_core::services::vad::VadBackendOption::SileroVad,
        vad_config.initial_threshold,
    );
    let (stt_tx, _stt_rx) = mpsc::channel();

    let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();
    let (vad_cmd_tx, mut producer, vad_join) = common::harness::setup_vad_actor(
        silero_backend,
        stt_tx,
        vad_config,
        state_atomic,
        turn_id_atomic,
        audio_suppressed,
        ingestion_gate,
        vad_shutdown.clone(),
        vox_event_tx,
    );

    // 1. Stream English speech clip
    let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
    let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
        .expect("Failed to decode supertonic_01_en_briefing.wav");

    common::audio::stream_audio_to_ring_buffer(&audio, &mut producer);
    common::audio::stream_silence_frames(&mut producer, 60);
    common::audio::wait_for_buffer_drain(&producer, 5);

    let mut saw_speech_start = false;
    let mut saw_speech_end = false;
    let speech_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < speech_deadline && (!saw_speech_start || !saw_speech_end) {
        if let Ok(ev) = vox_event_rx.recv_timeout(Duration::from_millis(100)) {
            match ev {
                VoxEvent::SpeechStart { .. } => saw_speech_start = true,
                VoxEvent::SpeechEnd { .. } => saw_speech_end = true,
                _ => {}
            }
        }
    }

    assert!(saw_speech_start, "Silero VAD did not emit SpeechStart");
    assert!(saw_speech_end, "Silero VAD did not emit SpeechEnd");

    // 2. Stream silence only and verify negative emission
    common::harness::vad_quiescence_barrier(&vad_cmd_tx);
    common::harness::assert_channel_empty(
        &vox_event_rx,
        "Silero boundary — vox_event_rx must be empty before silence guard",
    );
    common::audio::stream_silence_frames(&mut producer, 80);
    common::audio::wait_for_buffer_drain(&producer, 5);
    common::harness::vad_quiescence_barrier(&vad_cmd_tx);

    let _ = vad_cmd_tx.send(VadCommand::Shutdown);
    vad_shutdown.store(true, Ordering::SeqCst);
    vad_join.join().expect("Silero VAD actor panicked");

    common::harness::assert_channel_empty(
        &vox_event_rx,
        "Silero silence guard — vox_event_rx must remain empty for silence frames",
    );
}

/// PURPOSE:  SmartTurnDetector must gracefully degrade to inactive without errors when model is absent.
/// SCENARIO: Construct SmartTurnDetector with a non-existent path and evaluate predict_eou.
/// ASSERTS:  is_loaded is false, predict_eou returns Ok(None).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Return Err on absent model path in SmartTurnDetector::new.
#[test]
fn smart_turn_detector_gracefully_degrades_when_model_absent() {
    let fake_path = std::path::PathBuf::from("/non/existent/path/smart_turn.onnx");
    let detector = vox_core::services::vad::turn_detector::SmartTurnDetector::new(&fake_path)
        .expect("SmartTurnDetector::new must succeed with graceful fallback on missing model");
    assert!(
        !detector.is_loaded(),
        "Detector must report not loaded when file is missing"
    );
    let dummy_audio = vec![0.0f32; 16000];
    let result = detector
        .predict_eou(&dummy_audio)
        .expect("predict_eou must succeed with None when model is absent");
    assert!(
        result.is_none(),
        "predict_eou must return None for dormant detector"
    );
}

/// PURPOSE:  Feeding 256-sample sequential chunks to `SileroVadEngine::predict`
///           must advance Sherpa's internal clock at real-time (1×) speed rather
///           than duplicating samples via a sliding 512-sample window (2× slow).
/// SCENARIO: Run the same real speech WAV + trailing silence through two fresh
///           `SileroVadEngine` instances: one fed in 256-sample chunks and one
///           fed in native 512-sample chunks.
/// ASSERTS:  Both detect speech, and the detected speech span in samples agrees
///           within 2,048 samples (~128 ms) — a 2× duplication bug diverges by
///           thousands of samples (nearly doubling the active span).
/// CLASS:    regression
/// REQUIRES: VOX_MODELS_DIR with silero_vad.onnx
/// MUTANT:   Re-introduce sliding 512-sample `window_buf` feeding on every 256-sample hop.
#[test]
fn silero_vad_sequential_256_chunks_match_native_512_timing() {
    use vox_core::services::vad::{
        SileroVadEngine, VadEngine, MODEL_DIR_VAD, MODEL_FILE_VAD_SILERO,
    };

    let paths = common::paths::resolve_env_paths();
    let model_path = paths.models.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD_SILERO);
    if !model_path.exists() {
        eprintln!(
            "Skipping silero timing parity test: {:?} not present",
            model_path
        );
        return;
    }

    let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
    let mut audio = common::audio::decode_wav_to_mono_16k(&clip_path)
        .expect("Failed to decode supertonic_01_en_briefing.wav");
    // Append 1.0s of silence so Sherpa's internal silence hangover closes cleanly.
    audio.extend(std::iter::repeat_n(0.0f32, 16_000));

    let measure_span = |chunk_size: usize| -> (usize, usize, usize) {
        let mut engine =
            SileroVadEngine::new(&model_path, 0.45, 0.064, 0.032, 30.0).expect("load silero");
        let mut first_sample = None;
        let mut last_sample = 0usize;
        let mut detected_samples = 0usize;
        for (idx, chunk) in audio.chunks_exact(chunk_size).enumerate() {
            let end_sample = (idx + 1) * chunk_size;
            if engine.predict(chunk) {
                if first_sample.is_none() {
                    first_sample = Some(end_sample);
                }
                last_sample = end_sample;
                detected_samples += chunk_size;
            }
        }
        (
            first_sample.expect("Silero must detect speech"),
            last_sample,
            detected_samples,
        )
    };

    let (first_256, last_256, count_256) = measure_span(256);
    let (first_512, last_512, count_512) = measure_span(512);
    let span_256 = last_256 - first_256;
    let span_512 = last_512 - first_512;
    let drift = span_256.abs_diff(span_512);
    eprintln!(
        "[SileroParity] 256-chunk: first={first_256} last={last_256} span={span_256} voiced={count_256} | \
         512-chunk: first={first_512} last={last_512} span={span_512} voiced={count_512} | drift={drift}"
    );
    assert!(
        drift <= 2048,
        "256-sample chunks must match 512-sample timing within 128ms (drift={drift} samples, span_256={span_256}, span_512={span_512})"
    );
}

/// PURPOSE:  Real `smart-turn-v3` ONNX model must accept `[1, 80, 800]` Whisper
///           log-mel features and return a valid finite probability in `[0, 1]`.
/// SCENARIO: Load `vad/smart_turn_v3.onnx` and evaluate a real speech WAV clip.
/// ASSERTS:  `is_loaded()` is true, empty audio yields `None`, real audio yields
///           `Some(prob)` in `0.0..=1.0`.
/// CLASS:    integration
/// REQUIRES: VOX_MODELS_DIR with vad/smart_turn_v3.onnx
/// MUTANT:   Send raw `waveform` tensor instead of `[1, 80, 800]` `input_features`.
#[test]
fn smart_turn_v3_predicts_eou_probability_from_real_onnx() {
    use vox_core::services::vad::{
        turn_detector::SmartTurnDetector, MODEL_DIR_VAD, MODEL_FILE_SMART_TURN,
    };

    let paths = common::paths::resolve_env_paths();
    let model_path = paths.models.join(MODEL_DIR_VAD).join(MODEL_FILE_SMART_TURN);
    assert!(
        model_path.exists(),
        "smart_turn_v3.onnx must exist at {:?}",
        model_path
    );

    let detector =
        SmartTurnDetector::new(&model_path).expect("SmartTurnDetector::new must load v3 model");
    assert!(detector.is_loaded(), "smart-turn-v3 must report loaded");
    assert_eq!(
        detector.predict_eou(&[]).expect("empty audio"),
        None,
        "empty audio must yield None"
    );

    let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
    let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
        .expect("Failed to decode supertonic_01_en_briefing.wav");
    let start = Instant::now();
    let prob = detector
        .predict_eou(&audio)
        .expect("smart-turn-v3 inference must succeed")
        .expect("non-empty audio must yield probability");
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let incomplete_slice = &audio[..32_000.min(audio.len())];
    let prob_incomplete = detector
        .predict_eou(incomplete_slice)
        .expect("smart-turn-v3 incomplete inference must succeed")
        .expect("non-empty incomplete audio must yield probability");
    let mut padded_complete = audio.clone();
    padded_complete.extend(std::iter::repeat_n(0.0f32, 12_800));
    let prob_with_800ms_silence = detector
        .predict_eou(&padded_complete)
        .expect("smart-turn-v3 trailing-silence inference must succeed")
        .expect("non-empty padded audio must yield probability");
    eprintln!(
        "[SmartTurnV3] clip={} samples={} prob_complete={:.4} prob_2s_cut={:.4} prob_plus_800ms_sil={:.4} latency_ms={:.2}",
        common::ASSET_SUPERTONIC_01_EN_FILENAME,
        audio.len(),
        prob,
        prob_incomplete,
        prob_with_800ms_silence,
        elapsed_ms
    );
    for (label, value) in [
        ("complete", prob),
        ("2s_cut", prob_incomplete),
        ("plus_800ms_sil", prob_with_800ms_silence),
    ] {
        assert!(
            value.is_finite() && (0.0..=1.0).contains(&value),
            "expected finite probability in [0, 1] for {label}, got {value}"
        );
    }
}
