//! ============================================================================
//! barge_in.rs — full duplex AEC and double talk barge-in
//! ============================================================================
//! Category  : Integration (Seam 11 — echo suppression → VAD → barge-in)
//! Component : services/audio/aec.rs + services/vad/actor.rs
//!             + pipeline/assistant/interrupt.rs
//! Binary    : audio_capture_aec_test
//! Prereqs   : the test audio assets
//! Run       : cargo nextest run --test audio_capture_aec_test --release --test-threads=1
//! ============================================================================

use std::{
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use ringbuf::traits::{Observer, Producer};
use vox_core::{
    config::AudioOutputMode,
    core::{
        defaults::{
            DEFAULT_VAD_SILENCE_DURATION_MS, DEFAULT_VAD_SPEECH_ONSET_MS, DEFAULT_VAD_THRESHOLD,
        },
        events::InteractionMode,
        state::{AppState, InteractionOwner, InteractionState},
    },
    services::{
        audio::{aec::AecCommand, AEC_FRAME_SAMPLES},
        stt::SttCommand,
        vad::actor::VadActorConfig,
    },
};

use crate::common;

/// Horizon comfortably past the ~6.0 s WebRTC AEC3 TransparentMode transition.
const MIN_TEST_SAMPLES_16K: usize = 104_320;

/// A Speaking-state scene with the real capture→AEC→VAD→router chain wired by
/// `AudioSceneRig`. Playback renders through the real PlaybackStreamContext so
/// the AEC reference tap feeds the same path as production.
struct EchoScene {
    _guard: common::paths::TempPathsGuard,
    state: Arc<AppState>,
    rig: common::harness::AudioSceneRig,
    tts_16k: Vec<f32>,
}

impl EchoScene {
    async fn start(tts_path: &Path, turn_id: u32) -> Self {
        let guard = common::paths::TempPathsGuard::new();
        let (_app, state) = common::harness::get_test_app_and_state().await;
        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
        state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);
        state.pipeline.pending_tts_jobs.store(0, Ordering::Relaxed);
        state.pipeline.set_state(InteractionState::Speaking);

        let tts_16k = common::audio::decode_wav_to_mono_16k(tts_path)
            .expect("Failed to load TTS briefing WAV");
        assert!(
            tts_16k.len() >= MIN_TEST_SAMPLES_16K,
            "edgetts_01 must cover >6.5 s @16kHz for the AEC3 TransparentMode horizon"
        );
        let (tts_24k, rate) = common::audio::decode_wav_to_mono_native(tts_path)
            .expect("Failed to load native-rate TTS briefing WAV");
        assert_eq!(rate, 24_000, "edgetts_01 is a native 24 kHz asset");

        let vad_cfg = VadActorConfig {
            paths: state.paths.clone(),
            initial_threshold: DEFAULT_VAD_THRESHOLD,
            initial_silence_duration_ms: DEFAULT_VAD_SILENCE_DURATION_MS,
            initial_speech_onset_ms: DEFAULT_VAD_SPEECH_ONSET_MS,
            initial_mode: InteractionMode::Passive,
            initial_audio_mode: AudioOutputMode::Speaker,
        };
        let vad_backend = common::harness::create_test_vad_backend(
            vox_core::services::vad::VadBackendOption::SileroVad,
            DEFAULT_VAD_THRESHOLD,
        );
        let rig = common::harness::AudioSceneRig::new(Arc::clone(&state), vad_cfg, vad_backend);

        // Queue the whole clip into the playback buffer; it drains while the mic is fed.
        rig.engine.ingest_chunk(&tts_24k);

        Self {
            _guard: guard,
            state,
            rig,
            tts_16k,
        }
    }

    /// Streams mic samples in 10ms frames; the playback sink is pumped one
    /// 480-frame stereo slice per 10 ms so the reference tap stays in step.
    fn feed_mixed(&mut self, samples: &[f32]) {
        let frame = AEC_FRAME_SAMPLES;
        let mut stereo_out = [0.0f32; 960];
        let mut off = 0;
        while off < samples.len() {
            let chunk = &samples[off..(off + frame).min(samples.len())];
            let mut padded = chunk.to_vec();
            padded.resize(frame, 0.0);
            while self.rig.cap_prod.occupied_len() >= frame * 4 {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.rig.sink.process_output_buffer(&mut stereo_out);
            self.rig.cap_prod.push_slice(&padded);
            off += frame;
        }
    }

    /// Pumps the sink until the buffered playback drains and PlaybackFinished
    /// is emitted (turn disarmed, no pending synthesis jobs).
    fn drain_sink(&mut self, max_frames: usize) -> Vec<f32> {
        common::harness::pump_playback_sink_until_finished(&mut self.rig.sink, max_frames)
    }

    fn interrupt_aec_via_engine_channel(&self, command: AecCommand) {
        if let Ok(guard) = self.state.engine.try_lock() {
            if let Some(ref e) = *guard {
                if let Some(ref tx) = e.aec_tx {
                    tx.send(command).expect("AEC worker must accept commands");
                    return;
                }
            }
        }
        panic!("attached engine must hold an AecCommand sender");
    }
}

/// PURPOSE:  The assistant's own echo must never interrupt the assistant.
/// SCENARIO: Only the playback reference reaches the capture, at 120 ms hardware skew,
///           for the full duration of a >6.5 s utterance.
/// ASSERTS:  No SpeechStart fires (turn_id is never incremented and the machine never
///           reaches Listening), and no STT commands are emitted.
/// CLASS:    suppression
/// REQUIRES: the test audio assets
/// MUTANT:   Let the echo reach the VAD unattenuated.
#[tokio::test]
async fn solo_playback_over_six_seconds_never_interrupts_with_pipewire_delay() {
    let test_timeout = Duration::from_secs(60);
    tokio::time::timeout(test_timeout, async {
        let mut scene = EchoScene::start(
            &common::paths::get_asset_path("edgetts_01_en_briefing.wav"),
            1201,
        )
        .await;

        let mic = common::harness::scene_mic(&scene.tts_16k, None);
        scene.feed_mixed(&mic);
        // Let the remaining playback tail flush and settle before judging suppression.
        let trailing_silence = vec![0.0f32; 32_000];
        scene.feed_mixed(&trailing_silence);
        let _ = scene.drain_sink(3_000);
        // Quiescence barrier: ensure VAD pipeline has completely processed all audio frames.
        common::harness::vad_quiescence_barrier(&scene.rig.vad_tx);

        assert_eq!(
            scene.state.pipeline.turn_id.load(Ordering::Relaxed),
            1201,
            "echo must not increment the turn identifier"
        );
        assert_ne!(
            scene.state.pipeline.state(),
            InteractionState::Listening,
            "echo alone must not trigger barge-in"
        );
        common::harness::assert_channel_empty(
            &scene.rig.stt_rx,
            "echo-only playback must not emit STT commands",
        );
    })
    .await
    .expect("Test timed out");
}

/// PURPOSE:  Real user speech during Speaking must interrupt the assistant without discarding the buffered playback at Stage 1.
/// SCENARIO: After 2.5 s of clean reference, the mic hears double talk (user speech
///           over the speaker's playback).
/// ASSERTS:  Speaking -> Listening; turn_id stays at TURN on Stage 1 (RULE-EVT-01A); the
///           buffered PCM is preserved across sink pumps while Stage-1 disarmed;
///           an explicit `cancel()` (real barge-in resolution) then discards it;
///           the user's speech binds to the active turn and is flushed to STT as StreamChunks.
/// CLASS:    happy-path
/// REQUIRES: the test audio assets
/// MUTANT:   Stage-1 calls `cancel()` instead of `stage1_pause_preserving_buffer()` (false barge-in can no longer resume).
#[tokio::test]
async fn double_talk_barge_in_preserves_buffer_until_real_cancel_discards_it() {
    let test_timeout = Duration::from_secs(60);
    tokio::time::timeout(test_timeout, async {
        const TURN: u32 = 1202;
        let mut scene = EchoScene::start(
            &common::paths::get_asset_path("edgetts_01_en_briefing.wav"),
            TURN,
        )
        .await;

        // Phase A: pure echo for 2.5 s — AEC locks onto the render reference.
        let phase_a = common::harness::scene_mic(&scene.tts_16k[..40_000], None);
        scene.feed_mixed(&phase_a);

        // Phase B: double talk — the same window again, but the mic now carries
        // real user speech concurrently with the speaker's echo.
        let user = common::audio::decode_wav_to_mono_16k(&common::paths::get_asset_path(
            "supertonic_01_en_briefing.wav",
        ))
        .expect("Failed to load user speech WAV");
        let phase_b = common::harness::scene_mic(&scene.tts_16k[..40_000], Some(&user[..40_000]));
        scene.feed_mixed(&phase_b);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if scene.state.pipeline.state() == InteractionState::Listening {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            scene.state.pipeline.state(),
            InteractionState::Listening,
            "double-talk during Speaking must barge in and switch to Listening"
        );
        assert!(
            scene.state.pipeline.utterance_id.load(Ordering::Relaxed) >= 1,
            "barge-in must allocate an utterance_id on SpeechStart"
        );
        assert_eq!(
            scene.state.pipeline.turn_id.load(Ordering::Relaxed),
            TURN,
            "barge-in on SpeechStart must NOT advance turn_id before semantic resolution"
        );

        // Stage 1 preserves buffered PCM: while disarmed the sink silences
        // output without draining the ring buffer, so a false barge-in can
        // resume (`resume_after_false_barge_in`) instead of losing the turn.
        let buffered_at_interrupt = scene.rig.sink.consumer.occupied_len();
        for _ in 0..100 {
            scene.rig.sink.process_output_buffer(&mut [0.0f32; 960]);
        }
        assert_eq!(
            scene.rig.sink.consumer.occupied_len(),
            buffered_at_interrupt,
            "Stage-1 pause must preserve buffered PCM across sink pumps (no discard yet)"
        );

        // Resolving as a real barge-in discards via `cancel()` only.
        scene.rig.engine.cancel();
        for _ in 0..100 {
            scene.rig.sink.process_output_buffer(&mut [0.0f32; 960]);
        }
        assert_eq!(
            scene.rig.sink.consumer.occupied_len(),
            0,
            "cancel() must discard the preserved playback buffer via the discard path"
        );

        // The user's speech must reach STT with the active turn_id (TURN per RULE-EVT-01A).
        let uid = scene.state.pipeline.utterance_id.load(Ordering::Relaxed);
        let _ = scene
            .rig
            .vad_tx
            .send(vox_core::services::vad::VadCommand::BindUtterance {
                turn_id: TURN,
                utterance_id: uid,
            });

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_stream_chunk = false;
        while Instant::now() < deadline && !saw_stream_chunk {
            match scene.rig.stt_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(SttCommand::StreamChunk { turn_id, .. }) => {
                    if turn_id == TURN {
                        saw_stream_chunk = true;
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(
            saw_stream_chunk,
            "barge-in must flush pre-roll + body StreamChunks to STT with active turn_id"
        );
    })
    .await
    .expect("Test timed out");
}

/// PURPOSE:  With AEC bypassed, the same echo must interrupt the assistant.
/// SCENARIO: The production AecCommand::SetEnabled(false) is delivered to the worker.
/// ASSERTS:  The echo-only mic triggers the SpeechStart interrupt path.
/// CLASS:    happy-path (positive control)
/// REQUIRES: the test audio assets
/// MUTANT:   Disable the bypass command handling.
#[tokio::test]
async fn bypass_reproduces_the_echo_interruption() {
    let test_timeout = Duration::from_secs(45);
    tokio::time::timeout(test_timeout, async {
        const TURN: u32 = 1203;
        let mut scene = EchoScene::start(
            &common::paths::get_asset_path("edgetts_01_en_briefing.wav"),
            TURN,
        )
        .await;

        scene.interrupt_aec_via_engine_channel(AecCommand::SetEnabled(false));
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (seen, _watcher) =
            common::harness::spawn_state_watcher(&scene.state, Duration::from_secs(5));

        let mic = common::harness::scene_mic(&scene.tts_16k[..40_000], None);
        scene.feed_mixed(&mic);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if seen.load(Ordering::Relaxed) & 1 != 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            seen.load(Ordering::Relaxed) & 1 != 0,
            "unsuppressed echo must reach the VAD and interrupt the assistant into Listening"
        );
        assert!(
            scene.state.pipeline.utterance_id.load(Ordering::Relaxed) >= 1,
            "barge-in must allocate utterance_id on SpeechStart"
        );
        assert_eq!(
            scene.state.pipeline.turn_id.load(Ordering::Relaxed),
            TURN,
            "unsuppressed echo on SpeechStart must NOT increment turn_id before semantic resolution"
        );
    })
    .await
    .expect("Test timed out");
}
