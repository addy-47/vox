//! ============================================================================
//! tts_to_playback.rs — real synthesis to playback ingest and pre-roll gates
//! ============================================================================
//! Category  : Integration (Seam 10 — TTS synthesis → playback ingest)
//! Component : services/tts/actor.rs + services/tts/providers/supertonic.rs
//!             + services/audio/playback.rs + pipeline/assistant/playback.rs
//! Binary    : playback_test
//! Prereqs   : the Supertonic ONNX model
//! Run       : cargo nextest run --test playback_test --release --test-threads=1
//! ============================================================================

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

use vox_core::{
    core::{events::VoxEvent, state::InteractionState},
    services::tts::{
        actor::{spawn_tts_worker, TtsCommand, TtsWorkerHandles},
        providers::{supertonic::TtsEngine as SupertonicEngine, SynthesisContext, TtsProvider},
        ProviderCaps,
    },
};

use crate::common;

/// PURPOSE:  Synthesised audio must reach the playback sink and arm the pre-roll.
/// SCENARIO: The real Supertonic engine synthesises a phrase and the samples are ingested.
/// ASSERTS:  The samples are not silent, the sink received them, and the pre-roll armed
///           once the cushion threshold was reached.
/// CLASS:    happy-path
/// REQUIRES: the Supertonic ONNX model
/// MUTANT:   Drop the ingested samples before the sink.
#[tokio::test]
async fn real_synthesis_is_ingested_and_arms_the_pre_roll() {
    let test_timeout = Duration::from_secs(60);
    tokio::time::timeout(test_timeout, async {
        let _guard = common::paths::TempPathsGuard::new();
        let (_app, state) = common::harness::get_test_app_and_state().await;

        let supertonic_model_dir = common::paths::get_supertonic_model_dir();
        assert!(
            supertonic_model_dir.exists(),
            "Supertonic model directory must exist at {:?}",
            supertonic_model_dir
        );

        // 1. Create real Supertonic ONNX engine (voice 0, speed 1.0, 4 threads; steps are a fixed 12)
        let provider = Box::new(
            SupertonicEngine::new(&supertonic_model_dir, 0, 1.0, 4)
                .expect("Failed to initialize Supertonic ONNX engine"),
        ) as Box<dyn TtsProvider>;

        // 2. Headless playback wired like production (48kHz -> ref tap -> sink)
        let turn_id = 301;
        state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);
        state.pipeline.set_state(vox_core::core::state::InteractionState::Thinking);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let pending_jobs = Arc::clone(&state.pipeline.pending_tts_jobs);
        pending_jobs.store(1, Ordering::Relaxed);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let (playback_engine, mut sink_ctx, _ref_cons) =
            common::harness::create_headless_playback_with_aec_tap(&state, event_tx.clone());

        // 3. Configure state and worker handles
        let common::harness::PipelineTestChannels {
            stt_tx,
            vad_tx,
            tts_tx,
            tts_rx,
            llm_tx,
            ..
        } = common::harness::setup_pipeline_channels();

        common::harness::attach_mock_engine_with_llm_tts_to_state(

            &state,
            stt_tx,
            vad_tx,
            Some(llm_tx),
            Some(tts_tx.clone()),
        );

        state.pipeline.set_state(InteractionState::Thinking);

        // Spawn central pipeline router pump to consume VoxEvent::PlaybackStarted and transition state
        let router_handle = vox_core::pipeline::router::spawn_router(Arc::clone(&state), event_rx)
            .expect("Failed to spawn router thread");

        let worker_handles = TtsWorkerHandles {
            playback: Arc::clone(&playback_engine),
            event_tx: event_tx.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
            engine_shutdown: Arc::new(AtomicBool::new(false)),
            pending_synthesis_jobs: Some(Arc::clone(&pending_jobs)),
            telemetry_rtf: None,
            turn_metrics: None,
        };

        // 4. Spawn persistent TTS worker thread
        let worker_handle = std::thread::Builder::new()
            .name("test-tts-worker".into())
            .spawn(move || {
                spawn_tts_worker(tts_rx, provider, worker_handles);
            })
            .expect("spawn test-tts-worker");

        // ---------------------------------------------------------------------
        // Entry Seam: Send TtsCommand::Generate with realistic clause
        // ---------------------------------------------------------------------
        tts_tx
            .send(TtsCommand::Generate {
                turn_id,
                text: "Hello! Welcome to Vox voice assistant.".to_string(),
            })
            .expect("Failed to send Generate to TTS worker");

        // ---------------------------------------------------------------------
        // Observable Exit 1 & 3: Central router transitions Thinking -> Speaking upon PlaybackStarted
        // ---------------------------------------------------------------------
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut transitioned_to_speaking = false;

        while std::time::Instant::now() < deadline {
            if state.pipeline.state() == InteractionState::Speaking {
                transitioned_to_speaking = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            transitioned_to_speaking,
            "Central pipeline router must receive VoxEvent::PlaybackStarted and transition state from Thinking to Speaking within 30s"
        );

        // ---------------------------------------------------------------------
        // Observable Exit 2: Playback buffer contains valid non-empty audio
        // ---------------------------------------------------------------------
        let occupied = playback_engine.buffer_len();
        assert!(
            occupied > 0,
            "Playback ring buffer must have occupied samples (got {})",
            occupied
        );

        // Observable Exit 5: Audio completes the full lifecycle through the real sink —
        // PlaybackStarted arms Speaking on the router, PlaybackFinished returns it to Ready
        // when llm_done == true per Duplex Quiescence Law (RULE-EVT-09).
        let _ = event_tx.send(VoxEvent::LlmFinished { turn_id });
        let drained = common::harness::pump_playback_sink_until_finished(&mut sink_ctx, 100_000);
        assert!(
            !drained.is_empty(),
            "Sink must drain audio samples generated by Supertonic"
        );
        let sum_sq: f32 = drained.iter().map(|&s| s * s).sum();
        let rms = (sum_sq / drained.len() as f32).sqrt();
        assert!(
            rms > 0.001,
            "Synthesized audio must not be pure silence (RMS: {:.5})",
            rms
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if state.pipeline.state() == vox_core::core::state::InteractionState::Ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            state.pipeline.state(),
            vox_core::core::state::InteractionState::Ready,
            "Router must transition Speaking -> Ready upon PlaybackFinished"
        );

        // ---------------------------------------------------------------------
        // Observable Exit 4: Pending jobs decrements to 0 after chunk completion
        // ---------------------------------------------------------------------
        let poll_deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < poll_deadline {
            if pending_jobs.load(Ordering::Relaxed) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            pending_jobs.load(Ordering::Relaxed),
            0,
            "pending_synthesis_jobs must decrement to 0 upon chunk synthesis completion"
        );

        // Teardown with bounded joins
        let _ = tts_tx.send(TtsCommand::Shutdown);
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || worker_handle.join()),
        )
        .await
        .expect("TTS worker thread join timed out");

        let _ = event_tx.send(VoxEvent::Shutdown);
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || router_handle.join()),
        )
        .await
        .expect("Router thread join timed out");
    })
    .await
    .expect("test_real_tts_to_playback_synthesis_and_preroll timed out");
}

/// PURPOSE:  A short utterance must not arm the pre-roll on its own.
/// SCENARIO: A short phrase is synthesised and ingested.
/// ASSERTS:  The pre-roll stays unarmed until the flush.
/// CLASS:    edge-case
/// REQUIRES: the Supertonic ONNX model
/// MUTANT:   Arm the pre-roll on the first ingested sample.
#[tokio::test]
async fn short_utterance_needs_a_flush_to_arm_the_pre_roll() {
    let test_timeout = Duration::from_secs(30);
    tokio::time::timeout(test_timeout, async {
        let _guard = common::paths::TempPathsGuard::new();
        let (_app, state) = common::harness::get_test_app_and_state().await;

        let turn_id = 302;
        state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);

        let rb = ringbuf::HeapRb::<f32>::new(vox_core::services::audio::PLAYBACK_BUFFER_SAMPLES);
        let (producer, _consumer) = ringbuf::traits::Split::split(rb);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let discard_request = Arc::new(AtomicBool::new(false));
        let turn_armed = Arc::new(AtomicBool::new(false));
        let current_turn_id = Arc::new(AtomicU32::new(turn_id));
        let pending_jobs = Arc::new(AtomicU32::new(1));
        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();

        let playback_handles = vox_core::services::audio::playback::PlaybackEngineHandles {
            cancel_flag: Arc::clone(&cancel_flag),
            state_atomic: Arc::new(AtomicU32::new(0)),
            current_turn_id: Arc::clone(&current_turn_id),
            pending_synthesis_jobs: Arc::clone(&pending_jobs),
            sink_occupied: Arc::new(AtomicBool::new(false)),
            event_tx: event_tx.clone(),
            is_playback_muted: Arc::new(AtomicBool::new(false)),
            turn_metrics: None,
        };

        let playback_engine = Arc::new(vox_core::services::audio::PlaybackEngine::from_parts(
            producer,
            playback_handles,
            discard_request,
            Arc::clone(&turn_armed),
            None,
            common::harness::test_runtime_handle(),
        ));

        // Short utterance provider: synthesizes 2,000 samples (< 12,000 MODULAR_PREROLL_THRESHOLD_SAMPLES).
        // Verifies that during ingestion the cushion is NOT armed prematurely, and only the worker loop's
        // automatic flush_pre_roll() arms playback upon job completion.
        // NOTE (false-green audit): this stub provider is intentional, not mock orchestration.
        // The entry seam is the real `spawn_tts_worker` and assertions read production worker
        // outputs (`pending_synthesis_jobs`, `turn_armed`, `PlaybackStarted`). The real-model
        // counterpart is subtest 1 above (Supertonic ONNX → RMS > 0 → 12k pre-roll arming).
        struct ShortUtteranceProvider {
            samples: Vec<f32>,
            turn_armed: Arc<AtomicBool>,
            pushed_flag: Arc<AtomicBool>,
        }

        impl TtsProvider for ShortUtteranceProvider {
            fn caps() -> ProviderCaps {
                SupertonicEngine::caps()
            }

            fn synthesize_chunk(
                &self,
                _text: &str,
                ctx: &SynthesisContext<'_>,
            ) -> anyhow::Result<()> {
                ctx.playback.ingest_synthesis_chunk(&self.samples);

                // Pre-roll Cushion Invariant:
                // 2,000 samples @ 24kHz upsamples to 4,000 samples @ 48kHz.
                // 4,000 < 12,000 threshold, so playback MUST NOT arm during ingest_chunk.
                assert!(
                    !self.turn_armed.load(Ordering::Relaxed),
                    "Short chunk (< 12,000 samples) must NOT arm playback before worker flush_pre_roll"
                );
                self.pushed_flag.store(true, Ordering::Relaxed);
                Ok(())
            }

            fn health_check(&self) -> bool {
                true
            }
        }

        let pushed_flag = Arc::new(AtomicBool::new(false));
        let provider = Box::new(ShortUtteranceProvider {
            samples: vec![0.05f32; 2000],
            turn_armed: Arc::clone(&turn_armed),
            pushed_flag: Arc::clone(&pushed_flag),
        }) as Box<dyn TtsProvider>;

        let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
        let worker_handles = TtsWorkerHandles {
            playback: Arc::clone(&playback_engine),
            event_tx: event_tx.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
            engine_shutdown: Arc::new(AtomicBool::new(false)),
            pending_synthesis_jobs: Some(Arc::clone(&pending_jobs)),
            telemetry_rtf: None,
            turn_metrics: None,
        };

        // Spawn dedicated TTS worker thread
        let worker_handle = std::thread::Builder::new()
            .name("test-tts-worker-deferred".into())
            .spawn(move || {
                spawn_tts_worker(tts_rx, provider, worker_handles);
            })
            .expect("spawn test-tts-worker-deferred");

        // Send short utterance generation request
        tts_tx
            .send(TtsCommand::Generate {
                turn_id,
                text: "OK.".to_string(),
            })
            .expect("Failed to send Generate to TTS worker");

        // Wait until synthesis finishes (pending_jobs reaches 0)
        let poll_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < poll_deadline {
            if pending_jobs.load(Ordering::Relaxed) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Verify:
        // 1. Audio was ingested
        assert!(
            pushed_flag.load(Ordering::Relaxed),
            "Synthesis chunk must have been ingested"
        );
        // 2. Pending jobs was decremented by worker loop
        assert_eq!(
            pending_jobs.load(Ordering::Relaxed),
            0,
            "spawn_tts_worker must decrement pending_synthesis_jobs to 0"
        );
        // 3. flush_pre_roll was automatically called by worker loop when remaining <= 1
        assert!(
            turn_armed.load(Ordering::Relaxed),
            "flush_pre_roll must immediately arm playback when unplayed samples exist"
        );

        // 4. PlaybackStarted event was emitted upon flush
        match event_rx.try_recv() {
            Ok(VoxEvent::PlaybackStarted { turn_id: tid, .. }) => {
                assert_eq!(tid, turn_id, "PlaybackStarted turn_id must match");
            }
            other => panic!(
                "Expected PlaybackStarted after worker-driven flush_pre_roll, got {:?}",
                other
            ),
        }

        // Teardown with bounded join
        let _ = tts_tx.send(TtsCommand::Shutdown);
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || worker_handle.join()),
        )
        .await
        .expect("TTS worker thread join timed out");
    })
    .await
    .expect("test_tts_to_playback_short_utterance_flush timed out");
}

/// PURPOSE:  Catch the TTS worker speaking raw Markdown link targets and local paths aloud; the single-source strip must run before any provider sees the text (RULE-HARN-20).
/// SCENARIO: A `Generate` command carries a Markdown link to a local `.md` file plus a bare local path.
/// ASSERTS:  The text handed to the provider is exactly the stripped prose: link title only, bare path removed.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `services/tts/actor.rs`, delete the `let text = strip_link_targets_and_paths(&text);` line — the captured-text assertion would fail.
#[tokio::test]
async fn tts_worker_strips_link_targets_and_paths_before_the_provider_sees_the_text() {
    let test_timeout = Duration::from_secs(30);
    tokio::time::timeout(test_timeout, async {
        let turn_id = 303u32;

        // Capturing provider: records the exact text the worker hands to synthesis.
        // The entry seam is the real `spawn_tts_worker`; only the model is faked.
        struct TextCapturingProvider {
            captured: Arc<Mutex<String>>,
        }

        impl TtsProvider for TextCapturingProvider {
            fn caps() -> ProviderCaps {
                SupertonicEngine::caps()
            }

            fn synthesize_chunk(
                &self,
                text: &str,
                ctx: &SynthesisContext<'_>,
            ) -> anyhow::Result<()> {
                *self.captured.lock().expect("capture lock") = text.to_string();
                ctx.playback.ingest_synthesis_chunk(&[0.05f32; 64]);
                Ok(())
            }

            fn health_check(&self) -> bool {
                true
            }
        }

        let captured = Arc::new(Mutex::new(String::new()));
        let provider = Box::new(TextCapturingProvider {
            captured: Arc::clone(&captured),
        }) as Box<dyn TtsProvider>;

        let rb = ringbuf::HeapRb::<f32>::new(vox_core::services::audio::PLAYBACK_BUFFER_SAMPLES);
        let (producer, _consumer) = ringbuf::traits::Split::split(rb);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let discard_request = Arc::new(AtomicBool::new(false));
        let turn_armed = Arc::new(AtomicBool::new(false));
        let current_turn_id = Arc::new(AtomicU32::new(turn_id));
        let pending_jobs = Arc::new(AtomicU32::new(1));
        let (event_tx, _event_rx) = mpsc::channel::<VoxEvent>();

        let playback_handles = vox_core::services::audio::playback::PlaybackEngineHandles {
            cancel_flag: Arc::clone(&cancel_flag),
            state_atomic: Arc::new(AtomicU32::new(0)),
            current_turn_id: Arc::clone(&current_turn_id),
            pending_synthesis_jobs: Arc::clone(&pending_jobs),
            sink_occupied: Arc::new(AtomicBool::new(false)),
            event_tx: event_tx.clone(),
            is_playback_muted: Arc::new(AtomicBool::new(false)),
            turn_metrics: None,
        };

        let playback_engine = Arc::new(vox_core::services::audio::PlaybackEngine::from_parts(
            producer,
            playback_handles,
            discard_request,
            Arc::clone(&turn_armed),
            None,
            common::harness::test_runtime_handle(),
        ));

        let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
        let worker_handles = TtsWorkerHandles {
            playback: Arc::clone(&playback_engine),
            event_tx: event_tx.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
            engine_shutdown: Arc::new(AtomicBool::new(false)),
            pending_synthesis_jobs: Some(Arc::clone(&pending_jobs)),
            telemetry_rtf: None,
            turn_metrics: None,
        };

        let worker_handle = std::thread::Builder::new()
            .name("test-tts-worker-strip".into())
            .spawn(move || {
                spawn_tts_worker(tts_rx, provider, worker_handles);
            })
            .expect("spawn test-tts-worker-strip");

        tts_tx
            .send(TtsCommand::Generate {
                turn_id,
                text: "See [the report](/home/addy/notes/x.md) today. Read /home/addy/.vox/brain/x.md, then reply."
                    .to_string(),
            })
            .expect("Failed to send Generate to TTS worker");

        let poll_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < poll_deadline {
            if pending_jobs.load(Ordering::Relaxed) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            pending_jobs.load(Ordering::Relaxed),
            0,
            "spawn_tts_worker must decrement pending_synthesis_jobs to 0"
        );

        let seen = captured.lock().expect("capture lock").clone();
        assert_eq!(
            seen, "See the report today. Read , then reply.",
            "the provider must receive stripped prose only (RULE-HARN-20)"
        );

        let _ = tts_tx.send(TtsCommand::Shutdown);
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || worker_handle.join()),
        )
        .await
        .expect("TTS worker thread join timed out");
    })
    .await
    .expect("tts_worker_strips_link_targets_and_paths_before_the_provider_sees_the_text timed out");
}
