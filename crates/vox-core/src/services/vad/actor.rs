use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread::sleep,
    time::Duration,
};

use anyhow::Result;
use ringbuf::traits::Consumer;
use thread_priority::{set_current_thread_priority, ThreadPriority};

use super::{
    segmenter::{
        process_and_emit_telemetry, process_continuous_segmentation, process_stream_passthrough,
        process_windowed_validation, PreRollBuffer,
    },
    VadBackend, VAD_ACTOR_IDLE_SLEEP_MS, VAD_CHUNK_SIZE, VAD_INPUT_SAMPLE_RATE,
    VAD_MIN_UTTERANCE_SAMPLES, VAD_PARTIAL_INTERVAL_SAMPLES, VAD_PRE_ROLL_CAPACITY,
    VAD_TRAILING_PAD_SAMPLES,
};
use crate::{
    config::AudioOutputMode,
    core::events::{InteractionMode, InteractionOwner, VoxEvent},
    monitoring::TelemetryEvent,
    services::stt::SttCommand,
    utils::audio_filters::FilterBank,
};

/// Generic operational modes supported by the decoupled VAD actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadOperationalMode {
    /// Autonomous neural speech onset/offset segmentation with utterance dispatch.
    ContinuousSegmentation,
    /// Caller-gated window evaluation (evaluates voice presence for caller-owned recording windows).
    WindowedValidation,
    /// Low-latency direct audio chunk forwarding to a configured realtime sender.
    StreamPassthrough,
}

/// Commands dispatched to the dedicated VAD OS thread via `mpsc::Sender<VadCommand>`.
pub enum VadCommand {
    UpdateThreshold(f32),
    UpdateSilenceDuration(u32),
    UpdateSpeechOnset(u32),
    UpdateMode(InteractionMode),
    UpdateAudioMode(AudioOutputMode),
    SetOperationalMode(VadOperationalMode),
    /// Binds the buffered pre-roll to the router-allocated utterance identity.
    BindUtterance {
        turn_id: u32,
        utterance_id: u32,
    },
    StartWindowValidation {
        turn_id: u32,
        utterance_id: u32,
        auto_stop_silence_ms: Option<u64>,
        stream_partials: bool,
        owner: InteractionOwner,
    },
    StopWindowValidation {
        response_tx: mpsc::Sender<VadValidationResult>,
    },
    Shutdown,
    StartRealtime {
        tx: tokio::sync::mpsc::Sender<Vec<i16>>,
        is_ptt: bool,
    },
    StopRealtime,
}

/// Result returned from windowed speech validation.
#[derive(Debug, Clone)]
pub struct VadValidationResult {
    pub is_speech_detected: bool,
    pub audio: Vec<f32>,
}

/// Internal mutable state maintained by the synchronous VAD actor loop.
pub struct VadActorState {
    pub threshold: f32,
    pub speech_end_frames: usize,
    pub speech_start_frames: usize,
    pub mode: InteractionMode,
    pub operational_mode: VadOperationalMode,
    pub audio_mode: AudioOutputMode,
    pub in_speech: bool,
    pub current_turn_id: u32,
    pub awaiting_utterance_binding: bool,
    pub bound_utterance_id: Option<u32>,
    pub active_frames: usize,
    pub inactive_frames: usize,
    pub samples_since_partial: usize,
    pub utterance_buffer: Vec<f32>,
    pub pre_roll_buffer: PreRollBuffer,
    pub realtime_tx: Option<tokio::sync::mpsc::Sender<Vec<i16>>>,
    pub turn_detector: Option<super::turn_detector::SmartTurnDetector>,

    // Onset confirmation state (neural VAD owns speech detection)
    pub onset_score: f32,
    pub voiced_samples: usize,

    // WindowedValidation state tracking
    pub window_active: bool,
    pub window_sample_offset: usize,
    pub window_speech_detected: bool,
    pub window_first_speech_sample: usize,
    pub window_last_speech_sample: usize,
    pub window_buffer: Vec<f32>,
    pub window_autostop_silence_ms: Option<u64>,
    pub window_autostop_fired: bool,
    pub window_stream_partials: bool,
    pub window_owner: InteractionOwner,
}

/// Configuration settings for the VAD actor.
#[derive(Debug, Clone)]
pub struct VadActorConfig {
    pub paths: Arc<crate::utils::paths::VoxPaths>,
    pub initial_threshold: f32,
    pub initial_silence_duration_ms: u32,
    pub initial_speech_onset_ms: u32,
    pub initial_mode: InteractionMode,
    pub initial_audio_mode: AudioOutputMode,
}

/// Shared atomic handles and flags passed to the VAD actor.
#[derive(Clone)]
pub struct VadActorHandles {
    pub state_atomic: Arc<AtomicU32>,
    pub turn_id_atomic: Arc<AtomicU32>,
    pub audio_suppressed: Arc<AtomicBool>,
    pub engine_shutdown: Arc<AtomicBool>,
    pub dropped_counter: Arc<AtomicU64>,
    pub purged_frames_counter: Arc<AtomicU64>,
    pub ingestion_gate: Arc<AtomicBool>,
    pub owner_atomic: Arc<AtomicU32>,
}

/// Communication channels utilized by the VAD actor.
pub struct VadActorChannels {
    pub stt_tx: mpsc::Sender<SttCommand>,
    pub vad_rx: mpsc::Receiver<VadCommand>,
    pub telemetry_tx: crossbeam_channel::Sender<TelemetryEvent>,
    pub vox_event_tx: Option<mpsc::Sender<VoxEvent>>,
}

/// Minimum recommended `silence_duration_ms` when `smart_turn.onnx` is absent.
pub const MIN_SILENCE_WITHOUT_SMART_TURN_MS: u32 = 600;

/// Returns true when configured silence cutoff risks clipping natural pauses without SmartTurn.
pub fn should_warn_short_silence(silence_duration_ms: u32, has_smart_turn: bool) -> bool {
    !has_smart_turn && silence_duration_ms < MIN_SILENCE_WITHOUT_SMART_TURN_MS
}

impl VadActorState {
    /// Initializes actor state with settings snapshots and allocated buffers.
    pub fn new(
        threshold: f32,
        silence_duration_ms: u32,
        speech_onset_ms: u32,
        mode: InteractionMode,
        audio_mode: AudioOutputMode,
        paths: &crate::utils::paths::VoxPaths,
    ) -> Self {
        let operational_mode = match mode {
            InteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
            InteractionMode::PTT => VadOperationalMode::WindowedValidation,
        };

        let speech_end_frames = (silence_duration_ms as usize / 16).max(1);
        let speech_start_frames = (speech_onset_ms as usize / 16).max(1);
        let smart_turn_path = paths
            .models
            .join(super::MODEL_DIR_VAD)
            .join(super::MODEL_FILE_SMART_TURN);
        let turn_detector = super::turn_detector::SmartTurnDetector::new(&smart_turn_path).ok();
        let has_smart_turn = turn_detector
            .as_ref()
            .is_some_and(super::turn_detector::SmartTurnDetector::is_loaded);
        if should_warn_short_silence(silence_duration_ms, has_smart_turn) {
            log::warn!(
                "[VAD Actor] silence_duration_ms={} is below {}ms while {} is absent; natural mid-sentence pauses may split or clip utterances (default is 800ms)",
                silence_duration_ms,
                MIN_SILENCE_WITHOUT_SMART_TURN_MS,
                super::MODEL_FILE_SMART_TURN
            );
        }

        Self {
            threshold,
            speech_end_frames,
            speech_start_frames,
            mode,
            operational_mode,
            audio_mode,
            in_speech: false,
            current_turn_id: 0,
            awaiting_utterance_binding: false,
            bound_utterance_id: None,
            active_frames: 0,
            inactive_frames: 0,
            samples_since_partial: 0,
            utterance_buffer: Vec::with_capacity(
                VAD_PRE_ROLL_CAPACITY + VAD_PARTIAL_INTERVAL_SAMPLES * 2,
            ),
            pre_roll_buffer: PreRollBuffer::new(VAD_PRE_ROLL_CAPACITY),
            realtime_tx: None,
            turn_detector,
            onset_score: 0.0,
            voiced_samples: 0,
            window_active: false,
            window_sample_offset: 0,
            window_speech_detected: false,
            window_first_speech_sample: 0,
            window_last_speech_sample: 0,
            window_buffer: Vec::new(),
            window_autostop_silence_ms: None,
            window_autostop_fired: false,
            window_stream_partials: false,
            window_owner: InteractionOwner::Dictation,
        }
    }
}

/// Drains and applies pending hot-reload commands without acquiring locks.
fn process_vad_commands(
    vad_rx: &mpsc::Receiver<VadCommand>,
    vad: &mut VadBackend,
    state: &mut VadActorState,
    handles: &VadActorHandles,
    stt_tx: &mpsc::Sender<crate::services::stt::SttCommand>,
) -> bool {
    while let Ok(cmd) = vad_rx.try_recv() {
        match cmd {
            VadCommand::UpdateThreshold(v) => {
                log::info!("[VAD Actor] Updating threshold to {}", v);
                state.threshold = v;
                if let Err(e) = vad.update_threshold(state.threshold) {
                    log::error!("[VAD Actor] Failed to update threshold: {}", e);
                }
            }
            VadCommand::UpdateSilenceDuration(ms) => {
                log::info!("[VAD Actor] Updating silence duration to {} ms", ms);
                state.speech_end_frames = (ms as usize / 16).max(1);
                if let Err(e) = vad.update_silence_duration(ms) {
                    log::error!(
                        "[VAD Actor] Failed to update backend silence duration: {}",
                        e
                    );
                }
            }
            VadCommand::UpdateSpeechOnset(ms) => {
                log::info!("[VAD Actor] Updating speech onset to {} ms", ms);
                state.speech_start_frames = (ms as usize / 16).max(1);
                if let Err(e) = vad.update_speech_onset(ms) {
                    log::error!("[VAD Actor] Failed to update backend speech onset: {}", e);
                }
            }
            VadCommand::UpdateMode(m) => {
                log::info!("[VAD Actor] Updating interaction mode to {:?}", m);
                if m == InteractionMode::PTT && state.in_speech {
                    state.in_speech = false;
                    state.utterance_buffer.clear();
                    state.samples_since_partial = 0;
                    state.onset_score = 0.0;
                }
                state.mode = m;
            }
            VadCommand::UpdateAudioMode(m) => {
                log::info!("[VAD Actor] Updating audio output mode to {:?}", m);
                state.audio_mode = m;
            }
            VadCommand::SetOperationalMode(op) => {
                log::info!("[VAD Actor] Setting operational mode to {:?}", op);
                if op == VadOperationalMode::WindowedValidation && state.in_speech {
                    state.in_speech = false;
                    state.utterance_buffer.clear();
                    state.samples_since_partial = 0;
                    state.onset_score = 0.0;
                }
                state.operational_mode = op;
            }
            VadCommand::BindUtterance {
                turn_id,
                utterance_id,
            } => {
                state.current_turn_id = turn_id;
                state.bound_utterance_id = Some(utterance_id);
                state.awaiting_utterance_binding = false;
                if state.realtime_tx.is_none() && !state.utterance_buffer.is_empty() {
                    // Clone instead of taking so `utterance_buffer` stays aligned with
                    // the samples streamed to STT; taking dropped pre-roll/onset from
                    // the final buffer and triggered spurious Nemotron stream discards.
                    let audio = state.utterance_buffer.clone();
                    let owner: InteractionOwner =
                        handles.owner_atomic.load(Ordering::Relaxed).into();
                    if let Err(e) = stt_tx.send(crate::services::stt::SttCommand::StreamChunk {
                        turn_id,
                        utterance_id,
                        audio,
                        owner,
                    }) {
                        log::warn!("[VAD Actor] Failed to flush bound pre-roll to STT: {}", e);
                    }
                }
            }
            VadCommand::StartWindowValidation {
                turn_id,
                utterance_id,
                auto_stop_silence_ms,
                stream_partials,
                owner,
            } => {
                vad.flush();
                log::info!(
                    "[VAD Actor] Windowed validation started (turn {}, utterance {}, owner {:?})",
                    turn_id,
                    utterance_id,
                    owner
                );
                state.operational_mode = VadOperationalMode::WindowedValidation;
                state.current_turn_id = turn_id;
                state.bound_utterance_id = Some(utterance_id);
                state.window_owner = owner;
                state.window_active = true;
                state.window_buffer.clear();
                state.pre_roll_buffer.copy_into(&mut state.window_buffer);
                state.window_sample_offset = state.window_buffer.len();
                state.pre_roll_buffer.clear();
                state.window_speech_detected = false;
                state.window_first_speech_sample = 0;
                state.window_last_speech_sample = 0;
                state.window_autostop_silence_ms = auto_stop_silence_ms;
                state.window_autostop_fired = false;
                state.window_stream_partials = stream_partials;
            }
            VadCommand::StopWindowValidation { response_tx } => {
                state.window_active = false;
                let raw_len = state.window_buffer.len();
                let trimmed_audio = trim_window(state, raw_len);
                let trimmed_len = trimmed_audio.len();
                let turn_id = handles.turn_id_atomic.load(Ordering::Relaxed);
                log::info!(
                    "[VAD Actor] Windowed validation stopped (turn {}, detected={}, start={}, end={}, raw_samples {}, trimmed_samples {}, {:.2}s)",
                    turn_id,
                    state.window_speech_detected,
                    state.window_first_speech_sample,
                    state.window_last_speech_sample,
                    raw_len,
                    trimmed_len,
                    trimmed_len as f32 / VAD_INPUT_SAMPLE_RATE as f32
                );
                state.window_buffer.clear();
                let result = VadValidationResult {
                    is_speech_detected: state.window_speech_detected,
                    audio: trimmed_audio,
                };
                if response_tx.send(result).is_err() {
                    log::warn!("[VAD Actor] Failed to send StopWindowValidation response");
                }
            }
            VadCommand::StartRealtime { tx, is_ptt } => {
                log::info!("[VAD Actor] Starting realtime routing (is_ptt={})", is_ptt);
                state.realtime_tx = Some(tx);
                if !is_ptt {
                    state.operational_mode = VadOperationalMode::StreamPassthrough;
                } else {
                    state.operational_mode = VadOperationalMode::WindowedValidation;
                }
            }
            VadCommand::StopRealtime => {
                log::info!("[VAD Actor] Stopping realtime routing");
                state.realtime_tx = None;
                state.operational_mode = match state.mode {
                    InteractionMode::Passive => VadOperationalMode::ContinuousSegmentation,
                    InteractionMode::PTT => VadOperationalMode::WindowedValidation,
                };
            }
            VadCommand::Shutdown => {
                log::info!("[VAD Actor] Shutdown signal received");
                return true;
            }
        }
    }
    false
}

/// Extracts the speech region from a PTT window buffer for `StopWindowValidation`.
pub fn trim_window(state: &VadActorState, raw_len: usize) -> Vec<f32> {
    let start = state.window_first_speech_sample.min(raw_len);
    let end = (state.window_last_speech_sample + VAD_TRAILING_PAD_SAMPLES).min(raw_len);
    if state.window_speech_detected && start < end && (end - start) >= VAD_MIN_UTTERANCE_SAMPLES {
        state.window_buffer[start..end].to_vec()
    } else if state.window_speech_detected {
        state.window_buffer.clone()
    } else {
        Vec::new()
    }
}

/// Checks whether audio processing should be ducked due to explicit suppression.
fn should_suppress_audio(audio_suppressed: &AtomicBool) -> bool {
    audio_suppressed.load(Ordering::Relaxed)
}

/// Spawns the synchronous, low-latency VAD actor thread.
pub fn spawn_vad_actor<C>(
    mut vad: VadBackend,
    mut consumer: C,
    channels: VadActorChannels,
    handles: VadActorHandles,
    config: VadActorConfig,
) -> Result<()>
where
    C: Consumer<Item = f32>,
{
    if let Err(e) = set_current_thread_priority(ThreadPriority::Max) {
        log::warn!("[VAD Actor] Thread priority elevation failed: {:?}", e);
    }

    log::info!("[VAD Actor] Starting synchronous VAD loop on dedicated thread");

    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut state = VadActorState::new(
            config.initial_threshold,
            config.initial_silence_duration_ms,
            config.initial_speech_onset_ms,
            config.initial_mode,
            config.initial_audio_mode,
            &config.paths,
        );
        let mut filter_bank = FilterBank::new(16000.0);
        let mut chunk = vec![0.0f32; VAD_CHUNK_SIZE];

        loop {
            if handles.engine_shutdown.load(Ordering::Relaxed) {
                log::info!("[VAD Actor] Engine shutdown detected");
                return Ok(());
            }

            if process_vad_commands(
                &channels.vad_rx,
                &mut vad,
                &mut state,
                &handles,
                &channels.stt_tx,
            ) {
                return Ok(());
            }

            if !handles.ingestion_gate.load(Ordering::Relaxed) {
                if !state.pre_roll_buffer.is_empty()
                    || !state.utterance_buffer.is_empty()
                    || !state.window_buffer.is_empty()
                    || state.in_speech
                    || state.window_active
                {
                    state.pre_roll_buffer.clear();
                    state.utterance_buffer.clear();
                    state.window_buffer.clear();
                    state.in_speech = false;
                    state.window_active = false;
                    state.onset_score = 0.0;
                    handles
                        .purged_frames_counter
                        .fetch_add(1, Ordering::Relaxed);
                    log::debug!(
                        "[VAD Actor] Ingestion gate closed — purged in-flight audio buffers"
                    );
                }
                if consumer.occupied_len() >= VAD_CHUNK_SIZE {
                    consumer.pop_slice(&mut chunk);
                    handles
                        .purged_frames_counter
                        .fetch_add(1, Ordering::Relaxed);
                }
                sleep(Duration::from_millis(VAD_ACTOR_IDLE_SLEEP_MS));
                continue;
            }

            if consumer.occupied_len() >= VAD_CHUNK_SIZE {
                consumer.pop_slice(&mut chunk);

                let raw_energy = process_and_emit_telemetry(
                    &chunk,
                    &mut filter_bank,
                    super::VAD_TELEMETRY_ENERGY_FLOOR,
                    &channels.telemetry_tx,
                    &handles.dropped_counter,
                );

                if should_suppress_audio(&handles.audio_suppressed) {
                    continue;
                }

                match state.operational_mode {
                    VadOperationalMode::StreamPassthrough => {
                        process_stream_passthrough(&chunk, &mut state);
                    }
                    VadOperationalMode::ContinuousSegmentation => {
                        process_continuous_segmentation(
                            &chunk,
                            raw_energy,
                            &mut vad,
                            &mut state,
                            &handles,
                            &channels.stt_tx,
                            channels.vox_event_tx.as_ref(),
                        );
                    }
                    VadOperationalMode::WindowedValidation => {
                        process_windowed_validation(
                            &chunk, raw_energy, &mut vad, &mut state, &channels,
                        );
                    }
                }
            } else {
                sleep(Duration::from_millis(VAD_ACTOR_IDLE_SLEEP_MS));
            }
        }
    }));

    match result {
        Ok(res) => res,
        Err(err) => {
            log::error!("[VAD Actor] Panic in VAD loop: {:?}", err);
            Err(anyhow::anyhow!("VAD actor thread panicked"))
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::{config::AudioOutputMode, core::events::InteractionMode};

    fn window_state() -> VadActorState {
        let mut state = VadActorState::new(
            0.5,
            800,
            32,
            InteractionMode::PTT,
            AudioOutputMode::Speaker,
            &crate::utils::paths::VoxPaths::resolve(
                crate::utils::paths::HostPathsConfig::from_app_data_dir(std::env::temp_dir()),
            ),
        );
        state.window_buffer = (0..1000).map(|i| i as f32).collect();
        state
    }

    /// A window long enough that a trimmed span clears the 1600-sample
    /// minimum, so the trim branch (not the short-span fallback) is exercised.
    fn long_window_state() -> VadActorState {
        let mut state = window_state();
        state.window_buffer = (0..10_000).map(|i| i as f32).collect();
        state
    }

    #[test]
    fn audio_suppressed_flag_controls_suppression() {
        let suppressed = Arc::new(AtomicBool::new(false));
        assert!(!should_suppress_audio(&suppressed));
        suppressed.store(true, Ordering::Relaxed);
        assert!(should_suppress_audio(&suppressed));
    }

    #[test]
    fn trim_window_keeps_speech_span_and_appends_trailing_pad() {
        let mut s = long_window_state();
        let raw_len = s.window_buffer.len();
        s.window_speech_detected = true;
        s.window_first_speech_sample = 100;
        s.window_last_speech_sample = 900;

        let sliced = trim_window(&s, raw_len);
        assert_eq!(
            sliced.len(),
            900 + VAD_TRAILING_PAD_SAMPLES - 100,
            "speech span must be kept and padded for the STT boundary"
        );
        assert_eq!(sliced.first().copied(), Some(100.0));
        assert_eq!(
            sliced.last().copied(),
            Some((900 + VAD_TRAILING_PAD_SAMPLES - 1) as f32)
        );
    }

    #[test]
    fn trim_window_falls_back_to_full_buffer_for_short_span() {
        let mut s = window_state();
        let raw_len = s.window_buffer.len();
        s.window_speech_detected = true;
        s.window_first_speech_sample = 10;
        s.window_last_speech_sample = 200;

        assert_eq!(trim_window(&s, raw_len).len(), raw_len);
    }

    #[test]
    fn trim_window_returns_empty_without_speech() {
        let mut s = window_state();
        let raw_len = s.window_buffer.len();
        s.window_speech_detected = false;
        s.window_first_speech_sample = 100;
        s.window_last_speech_sample = 900;

        assert!(trim_window(&s, raw_len).is_empty());
    }

    #[test]
    fn trim_window_clamps_oversized_end_marker() {
        let mut s = long_window_state();
        let raw_len = s.window_buffer.len();
        s.window_speech_detected = true;
        s.window_first_speech_sample = 5;
        s.window_last_speech_sample = 99_999;

        assert_eq!(trim_window(&s, raw_len).len(), raw_len - 5);
    }

    #[test]
    fn short_silence_warns_only_when_smart_turn_is_absent() {
        assert!(should_warn_short_silence(400, false));
        assert!(should_warn_short_silence(599, false));
        assert!(!should_warn_short_silence(600, false));
        assert!(!should_warn_short_silence(800, false));
        assert!(!should_warn_short_silence(400, true));
    }

    #[test]
    fn bind_utterance_preserves_pre_roll_in_utterance_buffer_for_final_parity() {
        let (stt_tx, stt_rx) = mpsc::channel();
        let mut vad = crate::services::vad::providers::VadBackend::Earshot(
            crate::services::vad::providers::EarshotVadEngine::new(0.5)
                .expect("earshot init must succeed"),
        );
        let mut state = window_state();
        let pre_roll = vec![0.1f32, 0.2, 0.3, 0.4];
        state.utterance_buffer = pre_roll.clone();
        state.awaiting_utterance_binding = true;

        let handles = VadActorHandles {
            state_atomic: Arc::new(AtomicU32::new(0)),
            turn_id_atomic: Arc::new(AtomicU32::new(0)),
            audio_suppressed: Arc::new(AtomicBool::new(false)),
            engine_shutdown: Arc::new(AtomicBool::new(false)),
            dropped_counter: Arc::new(AtomicU64::new(0)),
            purged_frames_counter: Arc::new(AtomicU64::new(0)),
            ingestion_gate: Arc::new(AtomicBool::new(true)),
            owner_atomic: Arc::new(AtomicU32::new(InteractionOwner::Assistant as u32)),
        };

        let (cmd_tx, cmd_rx) = mpsc::channel();
        cmd_tx
            .send(VadCommand::BindUtterance {
                turn_id: 7,
                utterance_id: 11,
            })
            .expect("send BindUtterance");
        process_vad_commands(&cmd_rx, &mut vad, &mut state, &handles, &stt_tx);

        assert_eq!(state.utterance_buffer, pre_roll);
        match stt_rx.try_recv().expect("StreamChunk must be emitted") {
            crate::services::stt::SttCommand::StreamChunk {
                turn_id,
                utterance_id,
                audio,
                ..
            } => {
                assert_eq!(turn_id, 7);
                assert_eq!(utterance_id, 11);
                assert_eq!(audio, pre_roll);
            }
            other => panic!("expected StreamChunk, got {:?}", std::mem::discriminant(&other)),
        }
    }
}
