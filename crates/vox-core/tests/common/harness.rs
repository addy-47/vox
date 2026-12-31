//! ============================================================================
//! tests/common/harness.rs — Test Harness Constructors & Actor Lifecycle Helpers
//! ============================================================================

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use ringbuf::{
    traits::{Observer, Split},
    wrap::caching::Caching,
    HeapCons, HeapRb,
};
use vox_core::{
    core::{
        error::DictationError,
        events::{
            AlertSink, DeliveryOutcome, EventSink, HaloWindowAction, HotkeyAction, HotkeyDriver,
            InteractionOwner, IpcEvent, TransientAlert, VoxEvent,
        },
        runtime::{BootError, BootOverride, HostMode, RuntimeProfile, VoxRuntime},
        state::{AppWindow, SyncEngineChannels},
    },
    services::{
        audio::{
            aec::{AecCommand, AecProcessor},
            playback::PlaybackEngineHandles,
            sink::{PlaybackReferenceTap, PlaybackStreamContext},
            spawn_aec_worker, PlaybackEngine, AEC_REFERENCE_BUFFER_SAMPLES,
        },
        llm::actor::{spawn_llm_worker, LlmCommand},
        stt::{
            actor::{
                spawn_stt_worker, PartialEmitter, SttActorChannels, SttActorHandles, SttCommand,
            },
            EmbeddedSttProvider, SttProvider,
        },
        tts::{
            actor::{spawn_tts_worker, TtsCommand, TtsWorkerHandles},
            providers::{kokoro::KokoroEngine, TtsProvider},
        },
        vad::{
            actor::{spawn_vad_actor, VadActorChannels, VadActorConfig, VadActorHandles},
            earshot_vad::EarshotVadEngine,
            providers::{SileroVadEngine, TenVadEngine},
            VadBackend, VadBackendOption, VadCommand, MODEL_DIR_VAD, MODEL_FILE_VAD,
            MODEL_FILE_VAD_SILERO,
        },
    },
};

#[path = "ports.rs"]
pub mod ports;
pub use ports::{make_test_ports, test_runtime_handle, TestPorts};

pub type RbProducer = Caching<Arc<HeapRb<f32>>, true, false>;

/// Creates a mock/headless playback engine and consumer for integration tests without CPAL audio hardware.
pub fn create_mock_playback_engine() -> (Arc<PlaybackEngine>, Arc<Mutex<HeapCons<f32>>>) {
    let (event_tx, _rx) = mpsc::channel();
    create_mock_playback_engine_with_event_tx(event_tx)
}

/// Creates a mock/headless playback engine and consumer with a caller-provided event_tx channel.
pub fn create_mock_playback_engine_with_event_tx(
    event_tx: mpsc::Sender<VoxEvent>,
) -> (Arc<PlaybackEngine>, Arc<Mutex<HeapCons<f32>>>) {
    create_mock_playback_engine_with_handles(
        event_tx,
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
    )
}

/// Creates a mock/headless playback engine and consumer with caller-provided event channel and atomics.
pub fn create_mock_playback_engine_with_handles(
    event_tx: mpsc::Sender<VoxEvent>,
    current_turn_id: Arc<AtomicU32>,
    pending_synthesis_jobs: Arc<AtomicU32>,
) -> (Arc<PlaybackEngine>, Arc<Mutex<HeapCons<f32>>>) {
    let rb = HeapRb::<f32>::new(vox_core::services::audio::PLAYBACK_BUFFER_SAMPLES);
    let (producer, consumer) = rb.split();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let discard_request = Arc::new(AtomicBool::new(false));
    let turn_armed = Arc::new(AtomicBool::new(false));

    let handles = vox_core::services::audio::playback::PlaybackEngineHandles {
        cancel_flag,
        state_atomic: Arc::new(AtomicU32::new(0)),
        current_turn_id,
        pending_synthesis_jobs,
        sink_occupied: Arc::new(AtomicBool::new(false)),
        event_tx,
        is_playback_muted: Arc::new(AtomicBool::new(false)),
        turn_metrics: None,
    };

    let engine = PlaybackEngine::from_parts(
        producer,
        handles,
        discard_request,
        turn_armed,
        None,
        test_runtime_handle(),
    );

    (Arc::new(engine), Arc::new(Mutex::new(consumer)))
}

/// Creates a headless PlaybackEngine + PlaybackStreamContext wired identically
/// to `src/core/engine.rs::create_playback_engine`: the sink feeds a
/// `PlaybackReferenceTap` (48kHz -> Butterworth LPF -> 3:1 decimation -> 16kHz)
/// so AEC tests exercise the real reference path instead of synthetic 16kHz slices.
pub fn create_headless_playback_with_aec_tap(
    state: &vox_core::core::state::AppState,
    event_tx: mpsc::Sender<VoxEvent>,
) -> (
    Arc<PlaybackEngine>,
    vox_core::services::audio::sink::PlaybackStreamContext,
    ringbuf::HeapCons<f32>,
) {
    let rb = HeapRb::<f32>::new(vox_core::services::audio::PLAYBACK_BUFFER_SAMPLES);
    let (producer, consumer) = rb.split();

    let aec_ref_rb = HeapRb::<f32>::new(AEC_REFERENCE_BUFFER_SAMPLES);
    let (ref_prod, ref_cons) = aec_ref_rb.split();
    let reference_tap = PlaybackReferenceTap::new(ref_prod);

    let discard_request = Arc::new(AtomicBool::new(false));
    let turn_armed = Arc::new(AtomicBool::new(false));

    // These atomics are owned by PipelineAtomics in production. Stand-in atomics here
    // disconnect cancel/quiescence state from the router and create false greens.
    let handles = PlaybackEngineHandles {
        cancel_flag: Arc::clone(&state.pipeline.hardware_cancel_flag),
        state_atomic: Arc::clone(&state.pipeline.assistant_state_atomic),
        current_turn_id: Arc::clone(&state.pipeline.turn_id),
        pending_synthesis_jobs: Arc::clone(&state.pipeline.pending_tts_jobs),
        sink_occupied: Arc::clone(&state.pipeline.sink_occupied),
        event_tx,
        is_playback_muted: Arc::clone(&state.pipeline.is_playback_muted),
        turn_metrics: Some(Arc::clone(&state.turn_metrics)),
    };

    let telemetry = vox_core::services::audio::PlaybackTelemetryHandles {
        energy: Arc::clone(&state.telemetry.latest_playback_energy),
        low: Arc::clone(&state.telemetry.latest_playback_low),
        mid: Arc::clone(&state.telemetry.latest_playback_mid),
        high: Arc::clone(&state.telemetry.latest_playback_high),
        underruns: Arc::clone(&state.pipeline.playback_underruns),
    };

    let sink = PlaybackStreamContext::new(
        consumer,
        handles.clone(),
        Arc::clone(&discard_request),
        Arc::clone(&turn_armed),
        Arc::new(AtomicBool::new(false)),
        &telemetry,
        Some(reference_tap),
    );

    let engine = PlaybackEngine::from_parts(
        producer,
        handles,
        discard_request,
        turn_armed,
        None,
        test_runtime_handle(),
    );

    (Arc::new(engine), sink, ref_cons)
}

/// Pumps `PlaybackStreamContext::process_output_buffer` in 10 ms stereo slices
/// (960 f32 samples @ 48 kHz) until the playback buffer drains and the turn is
/// disarmed with no pending synthesis jobs (or `max_frames` elapses).
/// Returns the rendered mono samples (left channel downmix).
pub fn pump_playback_sink_until_finished(
    sink: &mut vox_core::services::audio::sink::PlaybackStreamContext,
    max_frames: usize,
) -> Vec<f32> {
    let mut stereo_out = [0.0f32; 960];
    let mut rendered_mono = Vec::new();

    for _ in 0..max_frames {
        sink.process_output_buffer(&mut stereo_out);
        for pair in stereo_out.as_chunks::<2>().0.iter() {
            rendered_mono.push(pair[0]);
        }
        if !sink.turn_armed.load(std::sync::atomic::Ordering::Relaxed)
            && sink.consumer.occupied_len() == 0
            && sink
                .handles
                .pending_synthesis_jobs
                .load(std::sync::atomic::Ordering::Relaxed)
                == 0
        {
            break;
        }
    }

    rendered_mono
}

// ============================================================================
// Mock host ports (Phase 15 Layer 1 B5)
// ============================================================================
//
// Core-bound production code no longer accepts a shell app handle: it is
// constructed against injected ports (`EventSink`, `AlertSink`,
// `HotkeyDriver`, a `tokio` runtime handle, and a paths root). The mocks
// below are the test-side replacements for the deleted production
// `MockIpcEmitter`: `MockEventSink` captures every emitted event so seam
// assertions on the IPC boundary keep their original evidence, and
// `value_capture` reproduces the payloads a webview listener on the Tauri
// event bus used to receive (same `serde_json::to_value` serialization the
// shell adapter applies).

/// Named serialized-payload capture vectors held by `MockEventSink`.
type ValueCaptures =
    Arc<Mutex<std::collections::HashMap<String, Arc<Mutex<Vec<serde_json::Value>>>>>>;

/// Capturing `EventSink` double: records broadcast and targeted events,
/// halo-window actions, and serialized payloads for named events.
pub struct MockEventSink {
    pub broadcast: Arc<Mutex<Vec<IpcEvent>>>,
    pub targeted: Arc<Mutex<Vec<(AppWindow, IpcEvent)>>>,
    pub halo_actions: Arc<Mutex<Vec<HaloWindowAction>>>,
    captures: ValueCaptures,
    notify: Arc<tokio::sync::Notify>,
}

impl Default for MockEventSink {
    fn default() -> Self {
        Self::new()
    }
}

impl MockEventSink {
    pub fn new() -> Self {
        Self {
            broadcast: Arc::new(Mutex::new(Vec::new())),
            targeted: Arc::new(Mutex::new(Vec::new())),
            halo_actions: Arc::new(Mutex::new(Vec::new())),
            captures: Arc::new(Mutex::new(std::collections::HashMap::new())),
            notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// Fired on every recorded event; waiters re-scan the capture vectors.
    pub fn notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.notify)
    }

    /// Registers (or returns) the live payload vector for one IPC event name.
    /// Register before production traffic runs: earlier events are not replayed.
    pub fn value_capture(&self, event_name: &str) -> Arc<Mutex<Vec<serde_json::Value>>> {
        let mut captures = self.captures.lock();
        captures
            .entry(event_name.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(Vec::new())))
            .clone()
    }

    pub fn broadcast_snapshot(&self) -> Vec<IpcEvent> {
        self.broadcast.lock().clone()
    }

    pub fn targeted_snapshot(&self) -> Vec<(AppWindow, IpcEvent)> {
        self.targeted.lock().clone()
    }

    fn record(&self, event: &IpcEvent) {
        let value = match serde_json::to_value(event) {
            Ok(value) if !value.is_null() => value,
            _ => serde_json::json!({}),
        };
        let captures = self.captures.lock();
        if let Some(vector) = captures.get(event.name()) {
            vector.lock().push(value);
        }
        drop(captures);
        self.notify.notify_waiters();
    }
}

impl EventSink for MockEventSink {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        self.record(&event);
        self.broadcast.lock().push(event);
        Ok(())
    }

    fn emit_to(&self, target: AppWindow, event: IpcEvent) -> Result<(), String> {
        self.record(&event);
        self.targeted.lock().push((target, event));
        Ok(())
    }

    fn halo_window_action(&self, action: HaloWindowAction) {
        self.halo_actions.lock().push(action);
    }
}

/// One recorded `AlertSink` call, in arrival order. `Show` carries the
/// id returned to the caller (0 in legacy mode); `Update` carries the
/// targeted card id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertCall {
    Show {
        id: u32,
        title: String,
        message: String,
    },
    Update {
        id: u32,
        title: String,
        message: String,
    },
    Deliver {
        title: String,
        message: String,
    },
}

/// Recording `AlertSink` double: keeps every transient alert it is handed
/// and records every show/update/deliver call in `calls` in order.
/// Legacy mode (`new`) is byte-identical to the historical double:
/// `show_replaceable` returns 0 so callers take their fallback paths.
/// Id-allocating mode (`with_card_ids`) returns incrementing nonzero
/// ids so lifecycle-card seams can assert id targeting/sequence.
pub struct MockAlertSink {
    pub delivered: Arc<Mutex<Vec<(String, String)>>>,
    pub calls: Arc<Mutex<Vec<AlertCall>>>,
    assign_ids: bool,
    next_id: AtomicU32,
}

impl Default for MockAlertSink {
    fn default() -> Self {
        Self::new()
    }
}

impl MockAlertSink {
    pub fn new() -> Self {
        Self {
            delivered: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::new(Mutex::new(Vec::new())),
            assign_ids: false,
            next_id: AtomicU32::new(0),
        }
    }

    /// Opt-in id-allocating mode for lifecycle-card ordering seams.
    pub fn with_card_ids() -> Self {
        Self {
            assign_ids: true,
            ..Self::new()
        }
    }
}

impl AlertSink for MockAlertSink {
    fn show_replaceable(
        &self,
        title: &str,
        message: &str,
        _severity: vox_core::core::events::Severity,
        _duration_ms: u64,
    ) -> u32 {
        let id = if self.assign_ids {
            self.next_id.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            0
        };
        self.calls.lock().push(AlertCall::Show {
            id,
            title: title.to_string(),
            message: message.to_string(),
        });
        id
    }

    fn update_replaceable(
        &self,
        server_id: u32,
        title: &str,
        message: &str,
        _severity: vox_core::core::events::Severity,
        _duration_ms: u64,
    ) {
        self.calls.lock().push(AlertCall::Update {
            id: server_id,
            title: title.to_string(),
            message: message.to_string(),
        });
    }

    fn deliver_transient(&self, alert: &TransientAlert<'_>) -> DeliveryOutcome {
        self.calls.lock().push(AlertCall::Deliver {
            title: alert.title.to_string(),
            message: alert.message.to_string(),
        });
        self.delivered
            .lock()
            .push((alert.title.to_string(), alert.message.to_string()));
        DeliveryOutcome::Shown
    }
}

/// Recording `HotkeyDriver` double: accepts registration without touching
/// the OS shortcut registry, and remembers the requested shortcuts.
pub struct MockHotkeyDriver {
    pub registered: Arc<Mutex<Vec<String>>>,
    /// Action senders handed to `register`, in registration order. Lets a
    /// seam press the hotkey through the exact channel production wired,
    /// instead of injecting pipeline events directly.
    pub senders: Arc<Mutex<Vec<tokio::sync::mpsc::UnboundedSender<HotkeyAction>>>>,
}

impl Default for MockHotkeyDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl MockHotkeyDriver {
    pub fn new() -> Self {
        Self {
            registered: Arc::new(Mutex::new(Vec::new())),
            senders: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// The most recently captured action sender, if registration happened.
    pub fn captured_sender(&self) -> Option<tokio::sync::mpsc::UnboundedSender<HotkeyAction>> {
        self.senders.lock().last().cloned()
    }
}

impl HotkeyDriver for MockHotkeyDriver {
    fn register(
        &self,
        shortcut_str: &str,
        hotkey_tx: tokio::sync::mpsc::UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        self.registered.lock().push(shortcut_str.to_string());
        self.senders.lock().push(hotkey_tx);
        Ok(())
    }
}

/// Boots a real `VoxRuntime` with explicit profile/mode on the shared test
/// runtime, on a blocking thread (boot `block_on`s its DB open/migrations,
/// which panics inside an async test body). The caller owns the returned
/// runtime and must keep it alive for the test scope; `ports` should stay
/// bound too so mock recordings remain reachable for assertions.
pub async fn boot_runtime_test(
    profile: RuntimeProfile,
    mode: HostMode,
    ports: &TestPorts,
    paths: Arc<vox_core::utils::paths::VoxPaths>,
) -> Result<VoxRuntime, BootError> {
    let vox_ports = ports.to_vox_ports(paths);
    tokio::task::spawn_blocking(move || {
        VoxRuntime::boot(profile, mode, vox_ports, BootOverride::default())
    })
    .await
    .expect("runtime boot task panicked")
}

/// Boots a real `VoxRuntime` with an explicit ephemeral `BootOverride`,
/// standing in for the CLI shell passing `--mode`/`--output` overrides that
/// must arm dictation for one run without ever being persisted
/// (RULE-CLI-07). Additive sibling of `boot_runtime_test`; same blocking
/// thread and ownership contract.
pub async fn boot_runtime_test_with_override(
    profile: RuntimeProfile,
    mode: HostMode,
    ports: &TestPorts,
    paths: Arc<vox_core::utils::paths::VoxPaths>,
    boot_override: BootOverride,
) -> Result<VoxRuntime, BootError> {
    let vox_ports = ports.to_vox_ports(paths);
    tokio::task::spawn_blocking(move || VoxRuntime::boot(profile, mode, vox_ports, boot_override))
        .await
        .expect("runtime boot task panicked")
}

/// Spawns the production STT worker with local Nemotron model.
pub fn setup_stt_worker() -> (
    Sender<SttCommand>,
    Receiver<VoxEvent>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let nemotron_dir = super::paths::get_nemotron_model_dir();
    let provider = Box::new(
        EmbeddedSttProvider::new(&nemotron_dir, "nemotron", 2)
            .expect("Failed to instantiate EmbeddedSttProvider with Nemotron"),
    ) as Box<dyn SttProvider>;

    let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
    let (pipeline_event_tx, pipeline_event_rx) = mpsc::channel::<VoxEvent>();

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let engine_shutdown = Arc::new(AtomicBool::new(false));

    let channels = SttActorChannels {
        rx: stt_rx,
        pipeline_event_tx: Some(pipeline_event_tx),
        partial_emitter: None,
        diagnostics_audio_dir: None,
    };

    let handles = SttActorHandles {
        cancel_flag,
        engine_shutdown: engine_shutdown.clone(),
    };

    let join_handle =
        spawn_stt_worker(channels, provider, handles).expect("Failed to spawn STT worker");

    (stt_tx, pipeline_event_rx, engine_shutdown, join_handle)
}

/// Spawns the production VAD actor wired like src/core/engine.rs.
/// The caller provides `vox_event_tx` (the router's event channel) so VAD
/// events flow straight into `spawn_router`; the returned tuple carries the
/// VAD command channel, capture ring-buffer producer, and worker thread.
#[allow(clippy::too_many_arguments)]
pub fn setup_vad_actor(
    vad_backend: VadBackend,
    stt_tx: Sender<SttCommand>,
    config: VadActorConfig,
    state_atomic: Arc<AtomicU32>,
    turn_id_atomic: Arc<AtomicU32>,
    audio_suppressed: Arc<AtomicBool>,
    ingestion_gate: Arc<AtomicBool>,
    engine_shutdown: Arc<AtomicBool>,
    vox_event_tx: Sender<VoxEvent>,
) -> (Sender<VadCommand>, RbProducer, std::thread::JoinHandle<()>) {
    let rb = HeapRb::<f32>::new(65536);
    let (producer, consumer) = rb.split();

    let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();
    let (telemetry_tx, _telemetry_rx) = crossbeam_channel::unbounded();

    let vad_channels = VadActorChannels {
        stt_tx,
        vad_rx: vad_cmd_rx,
        telemetry_tx,
        vox_event_tx: Some(vox_event_tx),
    };

    let vad_handles = VadActorHandles {
        state_atomic,
        turn_id_atomic,
        audio_suppressed,
        engine_shutdown,
        dropped_counter: Arc::new(AtomicU64::new(0)),
        purged_frames_counter: Arc::new(AtomicU64::new(0)),
        ingestion_gate,
        owner_atomic: Arc::new(AtomicU32::new(InteractionOwner::Assistant as u32)),
    };

    let join_handle = std::thread::Builder::new()
        .name("test-vad-actor".to_string())
        .spawn(move || {
            spawn_vad_actor(vad_backend, consumer, vad_channels, vad_handles, config)
                .expect("VAD actor failed");
        })
        .expect("Failed to spawn VAD actor thread");

    (vad_cmd_tx, producer, join_handle)
}

/// Helper creating a concrete VAD backend instance for testing.
pub fn create_test_vad_backend(option: VadBackendOption, threshold: f32) -> VadBackend {
    match option {
        VadBackendOption::Earshot => {
            let engine =
                EarshotVadEngine::new(threshold).expect("Failed to initialize Earshot VAD engine");
            VadBackend::Earshot(engine)
        }
        VadBackendOption::SileroVad => {
            let model_path = super::paths::get_silero_vad_model_path();
            let engine = SileroVadEngine::new(&model_path, threshold, 0.064, 0.032, 30.0)
                .expect("Failed to initialize Silero VAD engine");
            VadBackend::Silero(engine)
        }
        VadBackendOption::TenVad => {
            let model_path = super::paths::get_ten_vad_model_path();
            let engine = TenVadEngine::new(&model_path, threshold, 0.064, 0.032, 30.0)
                .expect("Failed to initialize Ten VAD engine");
            VadBackend::Ten(engine)
        }
    }
}

/// Explicit-models-root variant of `create_test_vad_backend`: resolves
/// model files under the caller's models dir instead of the ambient
/// env-resolved root, so rigs that boot a TempPathsGuard first are not
/// exposed to env state left by a previous rig's guard drop.
pub fn create_test_vad_backend_at(
    option: VadBackendOption,
    threshold: f32,
    models_dir: &std::path::Path,
) -> VadBackend {
    match option {
        VadBackendOption::Earshot => {
            let engine =
                EarshotVadEngine::new(threshold).expect("Failed to initialize Earshot VAD engine");
            VadBackend::Earshot(engine)
        }
        VadBackendOption::SileroVad => {
            let model_path = models_dir.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD_SILERO);
            let engine = SileroVadEngine::new(&model_path, threshold, 0.064, 0.032, 30.0)
                .expect("Failed to initialize Silero VAD engine");
            VadBackend::Silero(engine)
        }
        VadBackendOption::TenVad => {
            let model_path = models_dir.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD);
            let engine = TenVadEngine::new(&model_path, threshold, 0.064, 0.032, 30.0)
                .expect("Failed to initialize Ten VAD engine");
            VadBackend::Ten(engine)
        }
    }
}

/// Drains pipeline events until TranscriptFinal for expected turn_id is received.
pub fn drain_for_final_transcript(
    rx: &Receiver<VoxEvent>,
    expected_turn_id: u32,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(VoxEvent::TranscriptFinal { turn_id, text, .. }) => {
                if turn_id == expected_turn_id {
                    return Ok(text);
                }
            }
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Channel disconnected before TranscriptFinal".to_string());
            }
        }
    }
    Err("Timed out waiting for TranscriptFinal".to_string())
}

/// Collects and concatenates all final turn transcripts across streaming sessions.
pub fn collect_all_final_transcripts(
    rx: &Receiver<VoxEvent>,
    expected_turns: usize,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    let mut finals = Vec::new();

    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(VoxEvent::TranscriptFinal { text, .. }) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    finals.push(trimmed.to_string());
                }
                if finals.len() >= expected_turns {
                    while let Ok(ev) = rx.try_recv() {
                        if let VoxEvent::TranscriptFinal { text: rem_text, .. } = ev {
                            let rem_trimmed = rem_text.trim();
                            if !rem_trimmed.is_empty() {
                                finals.push(rem_trimmed.to_string());
                            }
                        }
                    }
                    break;
                }
            }
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if finals.len() >= expected_turns {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    finals.join(" ")
}

/// Asserts that `rx` holds no buffered item.
///
/// This function never waits. Call it only after quiescence is proven, by one of:
/// - the turn's terminal state transition has been observed;
/// - a synchronous handler has returned;
/// - every producer has been shut down and joined;
/// - the sender was dropped.
///
/// Waiting here would convert "the producer has not run yet" into a false pass.
pub fn assert_channel_empty<T>(rx: &Receiver<T>, label: &str) {
    let mut count = 0usize;
    while rx.try_recv().is_ok() {
        count += 1;
    }
    if count > 0 {
        panic!(
            "[{}] expected no messages after quiescence, found {}",
            label, count
        );
    }
}

/// Blocks until the VAD actor has consumed every audio frame queued before the
/// barrier. The actor polls commands at the top of each loop iteration, so a
/// `StopWindowValidation` round-trip proves all earlier chunks were processed.
/// Use before a negative assertion instead of a wall-clock sleep.
pub fn vad_quiescence_barrier(cmd_tx: &Sender<VadCommand>) {
    let (response_tx, response_rx) = mpsc::channel();
    cmd_tx
        .send(VadCommand::StopWindowValidation { response_tx })
        .expect("VAD actor must accept the quiescence barrier");
    response_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("VAD actor did not acknowledge the quiescence barrier");
}

/// Drains everything currently buffered and returns it.
///
/// Use at a scenario boundary, never to make a negative assertion pass. The caller
/// must assert that the returned items belong to the scenario that just ended.
#[must_use]
pub fn drain_pending<T>(rx: &Receiver<T>) -> Vec<T> {
    let mut items = Vec::new();
    while let Ok(item) = rx.try_recv() {
        items.push(item);
    }
    items
}

/// Bundled channels for pipeline seam tests (STT/VAD/LLM/TTS/pipeline).
/// Single home for the 4–5 line tuple previously duplicated across
/// `transcript_to_llm`, `llm_to_tts`, `tts_to_playback` and `tts_transition`.
/// Destructure at the call site to keep existing variable names:
/// `let PipelineTestChannels { stt_tx, vad_tx, tts_tx, tts_rx, llm_tx, pipeline_tx, pipeline_rx, .. } = setup_pipeline_channels();`
pub struct PipelineTestChannels {
    pub stt_tx: Sender<SttCommand>,
    pub vad_tx: Sender<VadCommand>,
    pub llm_tx: Sender<LlmCommand>,
    pub llm_rx: Receiver<LlmCommand>,
    pub tts_tx: Sender<TtsCommand>,
    pub tts_rx: Receiver<TtsCommand>,
    pub pipeline_tx: Sender<VoxEvent>,
    pub pipeline_rx: Receiver<VoxEvent>,
}

/// Creates a fresh set of pipeline test channels.
pub fn setup_pipeline_channels() -> PipelineTestChannels {
    let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
    // Keep a lightweight mock STT receiver alive so `SttCommand::Warmup { done }`
    // acknowledgements succeed on `SessionStart`/`ResumeSession` in rig tests.
    let _ = std::thread::Builder::new()
        .name("test-mock-stt-rx".to_string())
        .spawn(move || {
            while let Ok(cmd) = stt_rx.recv() {
                if let SttCommand::Warmup { done: Some(tx) } = cmd {
                    let _ = tx.send(Ok(()));
                }
            }
        });
    let (vad_tx, _vad_rx) = mpsc::channel();
    let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
    let (llm_tx, llm_rx) = mpsc::channel::<LlmCommand>();
    let (pipeline_tx, pipeline_rx) = mpsc::channel::<VoxEvent>();
    PipelineTestChannels {
        stt_tx,
        vad_tx,
        llm_tx,
        llm_rx,
        tts_tx,
        tts_rx,
        pipeline_tx,
        pipeline_rx,
    }
}

/// Isolated app-state setup: fresh `TempPathsGuard` + env-resolved paths + mock
/// host ports + `AppState`. The guard is returned first so it stays alive for
/// the whole test scope: `let (_guard, ports, state) = setup_isolated_app_state().await;`
pub async fn setup_isolated_app_state() -> (
    super::paths::TempPathsGuard,
    TestPorts,
    Arc<vox_core::core::state::AppState>,
) {
    let guard = super::paths::TempPathsGuard::new();
    let (ports, state) = get_test_app_and_state().await;
    (guard, ports, state)
}

/// Synchronous variant for plain `#[test]` functions.
pub fn setup_isolated_app_state_sync() -> (
    super::paths::TempPathsGuard,
    TestPorts,
    Arc<vox_core::core::state::AppState>,
) {
    let guard = super::paths::TempPathsGuard::new();
    let (ports, state) = get_test_app_and_state_sync();
    (guard, ports, state)
}

/// Polls `dictation_state()` until it equals `expected` or `timeout` elapses.
/// Returns true on match. Replaces bare `sleep Nms → assert state` with a
/// deadline poll so slow CI routers still converge instead of flaking.
pub async fn wait_for_dictation_state(
    state: &vox_core::core::state::AppState,
    expected: vox_core::core::state::InteractionState,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if state.pipeline.dictation_state() == expected {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    state.pipeline.dictation_state() == expected
}

/// Suppression invariant: polls `get_state` for the whole `watch` window and
/// panics the moment it deviates from `expected`. Stronger than a single
/// `sleep → assert still X`, which only samples the endpoint and misses
/// transient premature transitions.
pub async fn assert_pipeline_state_stable<F>(
    get_state: F,
    expected: vox_core::core::state::InteractionState,
    watch: Duration,
    label: &str,
) where
    F: Fn() -> vox_core::core::state::InteractionState,
{
    let deadline = Instant::now() + watch;
    while Instant::now() < deadline {
        let current = get_state();
        if current != expected {
            panic!(
                "[{}] Suppression invariant violated: expected stable {:?}, saw {:?} inside watch window",
                label, expected, current
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Synchronous variant for plain `#[test]` functions.
pub fn assert_pipeline_state_stable_sync<F>(
    get_state: F,
    expected: vox_core::core::state::InteractionState,
    watch: Duration,
    label: &str,
) where
    F: Fn() -> vox_core::core::state::InteractionState,
{
    let deadline = Instant::now() + watch;
    while Instant::now() < deadline {
        let current = get_state();
        if current != expected {
            panic!(
                "[{}] Suppression invariant violated: expected stable {:?}, saw {:?} inside watch window",
                label, expected, current
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Negative-assertion helper for flags: watches `flag` for the whole `watch`
/// window, failing fast if it is ever set. Replaces `sleep 200ms → assert !flag`.
pub async fn assert_flag_remains_false(
    flag: &std::sync::atomic::AtomicBool,
    watch: Duration,
    label: &str,
) {
    let deadline = Instant::now() + watch;
    while Instant::now() < deadline {
        if flag.load(std::sync::atomic::Ordering::SeqCst) {
            panic!(
                "[{}] Negative assertion failed: flag was set inside watch window",
                label
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Synchronous wrapper around `get_test_app_and_state` for plain `#[test]` functions.
/// Builds a throwaway current-thread runtime for setup only; test bodies stay runtime-free.
pub fn get_test_app_and_state_sync() -> (TestPorts, Arc<vox_core::core::state::AppState>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build sync test runtime")
        .block_on(get_test_app_and_state())
}

/// Constructs mock host ports and an `AppState` tailored for testing
/// environments. The ports carry the capturing `MockEventSink` that seam
/// assertions read; the returned `TestPorts` must stay alive for the test
/// scope so its doubles remain reachable (the state also holds clones).
pub async fn get_test_app_and_state() -> (TestPorts, Arc<vox_core::core::state::AppState>) {
    let mut ports = make_test_ports();
    let paths = super::paths::resolve_env_paths();
    if let Some(home) = dirs::home_dir() {
        let live_vox = home.join(".vox");
        assert!(
            !paths.db.starts_with(&live_vox),
            "[FATAL] Test attempted to open production database at {:?}! All tests must run inside TempPathsGuard or an isolated VOX_HOME sandbox.",
            paths.db
        );
    }
    let vox_ports = ports.to_vox_ports(paths);
    // Install the capture logger BEFORE boot: boot's tracing init also
    // installs the tracing-log bridge as the global `log` logger, which
    // would starve `log_capture` (the failure is silent there). With the
    // capture logger installed first, the bridge init no-ops and log
    // records keep reaching the capture buffer tests assert on.
    super::log_capture::install();
    // Boot on a blocking thread: `VoxRuntime::boot` block_on's its DB
    // open/migrations on the injected handle, which panics when called
    // from within an async test body.
    let runtime = tokio::task::spawn_blocking(move || {
        VoxRuntime::boot(
            RuntimeProfile::HeadlessTextAgent,
            HostMode::Client,
            vox_ports,
            BootOverride::default(),
        )
    })
    .await
    .expect("runtime boot task panicked")
    .expect("VoxRuntime::boot failed in test harness");
    let state = Arc::clone(runtime.state());
    ports.runtime = Some(runtime);
    (ports, state)
}

/// `get_test_app_and_state` variant booting with a caller-supplied
/// alert sink double (e.g. id-allocating `MockAlertSink::with_card_ids`
/// for lifecycle-card seams). Additive sibling; same boot order and
/// ownership contract as `get_test_app_and_state`.
pub async fn get_test_app_and_state_with_alert_sink(
    alert_sink: Arc<MockAlertSink>,
) -> (TestPorts, Arc<vox_core::core::state::AppState>) {
    let mut ports = make_test_ports();
    ports.alert_sink = alert_sink;
    let paths = super::paths::resolve_env_paths();
    if let Some(home) = dirs::home_dir() {
        let live_vox = home.join(".vox");
        assert!(
            !paths.db.starts_with(&live_vox),
            "[FATAL] Test attempted to open production database at {:?}! All tests must run inside TempPathsGuard or an isolated VOX_HOME sandbox.",
            paths.db
        );
    }
    let vox_ports = ports.to_vox_ports(paths);
    super::log_capture::install();
    let runtime = tokio::task::spawn_blocking(move || {
        VoxRuntime::boot(
            RuntimeProfile::HeadlessTextAgent,
            HostMode::Client,
            vox_ports,
            BootOverride::default(),
        )
    })
    .await
    .expect("runtime boot task panicked")
    .expect("VoxRuntime::boot failed in test harness");
    let state = Arc::clone(runtime.state());
    ports.runtime = Some(runtime);
    (ports, state)
}

/// Publishes the synchronous engine channels exactly as production
/// `start_audio_engine` does, so router-owned dictation can arm VAD and
/// dispatch STT without touching the async engine lock (RULE-DICT-04A).
fn publish_sync_engine_channels(
    state: &vox_core::core::state::AppState,
    stt_tx: &mpsc::Sender<SttCommand>,
    vad_tx: &mpsc::Sender<VadCommand>,
) {
    *state.sync_engine_channels.lock() = Some(SyncEngineChannels {
        vad_tx: vad_tx.clone(),
        stt_tx: stt_tx.clone(),
    });
}

fn assign_mock_engine(
    state: &vox_core::core::state::AppState,
    engine: vox_core::core::engine::VoxEngine,
) {
    if let Ok(mut guard) = state.engine.try_lock() {
        *guard = Some(engine);
    } else if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| {
            *state.engine.blocking_lock() = Some(engine);
        });
    } else {
        *state.engine.blocking_lock() = Some(engine);
    }
}

/// Attaches a mock VoxEngine with a specified VAD command sender to the managed AppState.
pub fn attach_mock_engine_with_vad_to_state(
    state: &vox_core::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
) {
    let (pipeline_tx, _) = mpsc::channel();
    let (telemetry_tx, _) = crossbeam_channel::unbounded();
    let (playback_engine, _) = create_mock_playback_engine();

    publish_sync_engine_channels(state, &stt_tx, &vad_tx);
    let engine = vox_core::core::engine::VoxEngine {
        audio_stream: vox_core::services::audio::AudioStream::mock(),
        stt_tx,
        vad_tx,
        aec_tx: None,
        llm_tx: None,
        tts_tx: None,
        telemetry_tx,
        pipeline_tx,
        playback_engine,
        aec_handle: None,
        stt_handle: None,
        vad_handle: None,
        route_watcher_handle: None,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: None,
    };
    assign_mock_engine(state, engine);
    state
        .pipeline
        .set_state(vox_core::core::state::InteractionState::Ready);
}

/// Attaches a mock VoxEngine to the managed AppState for testing full production pipeline flows.
pub fn attach_mock_engine_to_state(
    state: &vox_core::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
) {
    let (vad_tx, _) = mpsc::channel();
    attach_mock_engine_with_vad_to_state(state, stt_tx, vad_tx);
}

/// Attaches a mock VoxEngine with VAD, STT, and LLM capture channels for verifying LLM-zero invariants.
pub fn attach_mock_engine_with_llm_vad_to_state(
    state: &vox_core::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
    llm_tx: Option<mpsc::Sender<vox_core::services::llm::LlmCommand>>,
) {
    attach_mock_engine_with_llm_tts_to_state(state, stt_tx, vad_tx, llm_tx, None);
}

/// Attaches a mock VoxEngine with VAD, STT, LLM, and TTS capture channels for pipeline orchestration tests.
pub fn attach_mock_engine_with_llm_tts_to_state(
    state: &vox_core::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
    llm_tx: Option<mpsc::Sender<vox_core::services::llm::LlmCommand>>,
    tts_tx: Option<mpsc::Sender<vox_core::services::tts::TtsCommand>>,
) {
    let (pipeline_tx, _) = mpsc::channel();
    let (telemetry_tx, _) = crossbeam_channel::unbounded();
    let (playback_engine, _) = create_mock_playback_engine();

    publish_sync_engine_channels(state, &stt_tx, &vad_tx);
    let engine = vox_core::core::engine::VoxEngine {
        audio_stream: vox_core::services::audio::AudioStream::mock(),
        stt_tx,
        vad_tx,
        aec_tx: None,
        llm_tx,
        tts_tx,
        telemetry_tx,
        pipeline_tx,
        playback_engine,
        aec_handle: None,
        stt_handle: None,
        vad_handle: None,
        route_watcher_handle: None,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: None,
    };
    assign_mock_engine(state, engine);
    state
        .pipeline
        .set_state(vox_core::core::state::InteractionState::Ready);
}

/// Attaches a mock VoxEngine with VAD, STT, LLM, TTS, and pipeline event capture channels.
pub fn attach_mock_engine_with_pipeline_tx_to_state(
    state: &vox_core::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
    llm_tx: Option<mpsc::Sender<vox_core::services::llm::LlmCommand>>,
    tts_tx: Option<mpsc::Sender<vox_core::services::tts::TtsCommand>>,
    pipeline_tx: mpsc::Sender<VoxEvent>,
) {
    let (telemetry_tx, _) = crossbeam_channel::unbounded();
    let (playback_engine, _) = create_mock_playback_engine();

    publish_sync_engine_channels(state, &stt_tx, &vad_tx);
    let engine = vox_core::core::engine::VoxEngine {
        audio_stream: vox_core::services::audio::AudioStream::mock(),
        stt_tx,
        vad_tx,
        aec_tx: None,
        llm_tx,
        tts_tx,
        telemetry_tx,
        pipeline_tx,
        playback_engine,
        aec_handle: None,
        stt_handle: None,
        vad_handle: None,
        route_watcher_handle: None,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: None,
    };
    assign_mock_engine(state, engine);
    state
        .pipeline
        .set_state(vox_core::core::state::InteractionState::Ready);
}

/// Attaches an engine with pre-populated dummy LLM and TTS channels so that
/// `ensure_modular_workers_sync` sees `needs_llm == false` and `needs_tts == false`,
/// allowing pure lifecycle testing without model weight I/O contention.
pub fn attach_lifecycle_mock_engine(
    state: &vox_core::core::state::AppState,
    vad_tx: mpsc::Sender<VadCommand>,
) -> (
    mpsc::Sender<SttCommand>,
    mpsc::Receiver<VoxEvent>,
    mpsc::Sender<VoxEvent>,
) {
    let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
    // Simulate a live STT worker responding to SessionStart's warmup gate
    // until `stt_tx` is dropped at test teardown.
    std::thread::Builder::new()
        .name("mock-lifecycle-stt".to_string())
        .spawn(move || {
            while let Ok(cmd) = stt_rx.recv() {
                if let SttCommand::Warmup { done: Some(tx) } = cmd {
                    let _ = tx.try_send(Ok(()));
                }
            }
        })
        .expect("spawn mock lifecycle STT ack thread");
    let (pipeline_tx, pipeline_rx) = mpsc::channel::<VoxEvent>();
    let (telemetry_tx, _telemetry_rx) = crossbeam_channel::unbounded();
    let (playback_engine, _consumer) = create_mock_playback_engine();
    let (llm_tx, _llm_rx) = mpsc::channel();
    let (tts_tx, _tts_rx) = mpsc::channel();

    publish_sync_engine_channels(state, &stt_tx, &vad_tx);
    let engine = vox_core::core::engine::VoxEngine {
        audio_stream: vox_core::services::audio::AudioStream::mock(),
        stt_tx: stt_tx.clone(),
        vad_tx,
        aec_tx: None,
        llm_tx: Some(llm_tx),
        tts_tx: Some(tts_tx),
        telemetry_tx,
        pipeline_tx: pipeline_tx.clone(),
        playback_engine,
        aec_handle: None,
        stt_handle: None,
        vad_handle: None,
        route_watcher_handle: None,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: None,
    };

    let mut guard = state
        .engine
        .try_lock()
        .expect("state.engine mutex must be uncontended in test setup");
    *guard = Some(engine);

    (stt_tx, pipeline_rx, pipeline_tx)
}

// ============================================================================
// Production-parity scene rigs (capture -> AEC -> VAD -> router)
// ============================================================================

const SCENE_RING_BUFFER_SAMPLES: usize = 65536;

/// Attaches a VoxEngine built from the rig's real components so the production
/// interrupt path (`state.engine` -> `aec_tx` -> `AecCommand::ClearRenderQueue`)
/// and harness dispatch see the same engine the test drives.
#[allow(clippy::too_many_arguments)]
pub fn attach_rig_engine(
    state: &vox_core::core::state::AppState,
    stt_tx: Sender<SttCommand>,
    vad_tx: Sender<VadCommand>,
    tts_tx: Option<Sender<TtsCommand>>,
    llm_tx: Option<Sender<LlmCommand>>,
    pipeline_tx: mpsc::Sender<VoxEvent>,
    aec_tx: mpsc::Sender<AecCommand>,
    playback_engine: Arc<PlaybackEngine>,
    aec_handle: Option<std::thread::JoinHandle<()>>,
    vad_handle: Option<std::thread::JoinHandle<()>>,
) {
    let (telemetry_tx, _telemetry_rx) = crossbeam_channel::unbounded();
    publish_sync_engine_channels(state, &stt_tx, &vad_tx);
    let engine = vox_core::core::engine::VoxEngine {
        audio_stream: vox_core::services::audio::AudioStream::mock(),
        stt_tx,
        vad_tx,
        aec_tx: Some(aec_tx),
        llm_tx,
        tts_tx,
        telemetry_tx,
        pipeline_tx,
        playback_engine,
        aec_handle,
        stt_handle: None,
        vad_handle,
        route_watcher_handle: None,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: None,
    };
    assign_mock_engine(state, engine);
}

/// Capture→AEC→VAD chain, wired identically to src/core/engine.rs.
/// Bundles the capture ring producer, VAD command channel, the AEC interrupt
/// sender, and the worker handles needed to attach a matching VoxEngine.
#[allow(clippy::too_many_arguments)]
struct WiredAudioScene {
    cap_prod: RbProducer,
    vad_tx: Sender<VadCommand>,
    aec_tx: mpsc::Sender<AecCommand>,
    aec_handle: std::thread::JoinHandle<()>,
    vad_handle: std::thread::JoinHandle<()>,
    audio_suppressed: Arc<AtomicBool>,
}

fn wire_audio_scene(
    state: &Arc<vox_core::core::state::AppState>,
    ref_cons: ringbuf::HeapCons<f32>,
    stt_tx: Sender<SttCommand>,
    vox_event_tx: Sender<VoxEvent>,
    vad_config: VadActorConfig,
    vad_backend: VadBackend,
) -> WiredAudioScene {
    let cap_rb = HeapRb::<f32>::new(SCENE_RING_BUFFER_SAMPLES);
    let (cap_prod, cap_cons) = cap_rb.split();

    let clean_rb = HeapRb::<f32>::new(SCENE_RING_BUFFER_SAMPLES);
    let (clean_prod, clean_cons) = clean_rb.split();

    let (aec_tx, aec_rx) = mpsc::channel::<AecCommand>();
    let aec = AecProcessor::new(Some(ref_cons)).expect("Failed to create AecProcessor");
    let aec_handle = spawn_aec_worker(
        aec,
        cap_cons,
        clean_prod,
        Arc::clone(&state.pipeline.engine_shutdown),
        Some(aec_rx),
    )
    .expect("Failed to spawn AEC worker");

    let audio_suppressed = Arc::new(AtomicBool::new(false));
    let vad_handles = VadActorHandles {
        state_atomic: Arc::clone(&state.pipeline.assistant_state_atomic),
        turn_id_atomic: Arc::clone(&state.pipeline.turn_id),
        audio_suppressed: Arc::clone(&audio_suppressed),
        engine_shutdown: Arc::clone(&state.pipeline.engine_shutdown),
        dropped_counter: Arc::clone(&state.telemetry.dropped_telemetry_events),
        purged_frames_counter: Arc::new(AtomicU64::new(0)),
        ingestion_gate: Arc::clone(&state.pipeline.ingestion_gate),
        owner_atomic: Arc::clone(&state.owner),
    };

    let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();
    let (telemetry_tx, _telemetry_rx) = crossbeam_channel::unbounded();
    let vad_channels = VadActorChannels {
        stt_tx,
        vad_rx: vad_cmd_rx,
        telemetry_tx,
        vox_event_tx: Some(vox_event_tx),
    };
    let vad_handle = std::thread::Builder::new()
        .name("scene-vad-actor".to_string())
        .spawn(move || {
            spawn_vad_actor(
                vad_backend,
                clean_cons,
                vad_channels,
                vad_handles,
                vad_config,
            )
            .expect("VAD actor failed");
        })
        .expect("Failed to spawn VAD actor thread");

    WiredAudioScene {
        cap_prod,
        vad_tx: vad_cmd_tx,
        aec_tx,
        aec_handle,
        vad_handle,
        audio_suppressed,
    }
}

/// Headless scene rig for capture->AEC->VAD->STT(chan)->router tests.
/// Everything on the test's path is a real production component; the STT
/// worker is not spawned so tests can inspect raw `SttCommand`s.
pub struct AudioSceneRig {
    pub cap_prod: RbProducer,
    pub stt_rx: Receiver<SttCommand>,
    pub vad_tx: Sender<VadCommand>,
    pub engine: Arc<PlaybackEngine>,
    pub sink: vox_core::services::audio::sink::PlaybackStreamContext,
    pub router_join: Option<std::thread::JoinHandle<()>>,
    pub audio_suppressed: Arc<AtomicBool>,
    pub vox_event_tx: Sender<VoxEvent>,
    pub state: Arc<vox_core::core::state::AppState>,
}

impl Drop for AudioSceneRig {
    fn drop(&mut self) {
        self.state
            .pipeline
            .engine_shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = self.vox_event_tx.send(VoxEvent::Shutdown);
        let _ = self.vad_tx.send(VadCommand::Shutdown);
        if let Ok(mut guard) = self.state.engine.try_lock() {
            if let Some(ref mut engine) = *guard {
                if let Some(handle) = engine.aec_handle.take() {
                    let res = handle.join();
                    if !std::thread::panicking() {
                        assert!(res.is_ok(), "aec worker thread panicked: {:?}", res.err());
                    }
                }
                if let Some(handle) = engine.vad_handle.take() {
                    let res = handle.join();
                    if !std::thread::panicking() {
                        assert!(res.is_ok(), "vad worker thread panicked: {:?}", res.err());
                    }
                }
            }
        }
        if let Some(handle) = self.router_join.take() {
            let res = handle.join();
            if !std::thread::panicking() {
                assert!(res.is_ok(), "router thread panicked: {:?}", res.err());
            }
        }
    }
}

impl AudioSceneRig {
    pub fn new(
        state: Arc<vox_core::core::state::AppState>,
        vad_config: VadActorConfig,
        vad_backend: VadBackend,
    ) -> Self {
        let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();

        let (engine, sink, ref_cons) =
            create_headless_playback_with_aec_tap(&state, vox_event_tx.clone());

        let wired = wire_audio_scene(
            &state,
            ref_cons,
            stt_tx.clone(),
            vox_event_tx.clone(),
            vad_config,
            vad_backend,
        );

        attach_rig_engine(
            &state,
            stt_tx,
            wired.vad_tx.clone(),
            None,
            None,
            vox_event_tx.clone(),
            wired.aec_tx,
            Arc::clone(&engine),
            Some(wired.aec_handle),
            Some(wired.vad_handle),
        );

        let router_join =
            vox_core::pipeline::router::spawn_router(Arc::clone(&state), vox_event_rx)
                .expect("Failed to spawn router thread");

        Self {
            cap_prod: wired.cap_prod,
            stt_rx,
            vad_tx: wired.vad_tx,
            engine,
            sink,
            router_join: Some(router_join),
            audio_suppressed: wired.audio_suppressed,
            vox_event_tx,
            state,
        }
    }
}

/// End-to-end scene rig for full audio-in -> audio-out scenes.
/// Real AEC, real Nemotron STT, real Kokoro TTS, real VAD, real router, real
/// production PlaybackStreamContext. Nothing in the audio/router path is mocked.
pub struct E2eVoiceRig {
    pub cap_prod: RbProducer,
    pub vad_tx: Sender<VadCommand>,
    pub tts_tx: Sender<TtsCommand>,
    pub engine: Arc<PlaybackEngine>,
    pub sink: vox_core::services::audio::sink::PlaybackStreamContext,
    pub router_join: std::thread::JoinHandle<()>,
    pub event_tx: mpsc::Sender<VoxEvent>,
}

impl E2eVoiceRig {
    /// Builds the rig with Kokoro synthesis enabled (full fidelity scenes).
    pub fn new(
        state: Arc<vox_core::core::state::AppState>,
        vad_config: VadActorConfig,
        vad_backend: VadBackend,
    ) -> Self {
        Self::new_with_kokoro(state, vad_config, vad_backend, true)
    }

    /// Real LLM provider supplied by the caller (e.g. SidecarLlmProvider with Qwen).
    /// Kokoro synthesis runs so clause dispatch and playback are exercised with
    /// the provider's real output.
    pub fn new_with_external_llm(
        state: Arc<vox_core::core::state::AppState>,
        vad_config: VadActorConfig,
        vad_backend: VadBackend,
        llm_provider: Arc<dyn vox_core::services::llm::LlmProvider>,
    ) -> Self {
        Self::new_with_kokoro_override(state, vad_config, vad_backend, true, Some(llm_provider))
    }

    /// Builds the rig with Kokoro synthesis disabled. Clauses still dispatch to the
    /// TTS channel (and accumulate job counts), but no Kokoro worker consumes them —
    /// `PlaybackStarted` never fires, so `Thinking` persists deterministically.
    /// Used by the mid-thought continuation scene.
    pub fn new_without_kokoro(
        state: Arc<vox_core::core::state::AppState>,
        vad_config: VadActorConfig,
        vad_backend: VadBackend,
    ) -> Self {
        Self::new_with_kokoro(state, vad_config, vad_backend, false)
    }

    fn new_with_kokoro(
        state: Arc<vox_core::core::state::AppState>,
        vad_config: VadActorConfig,
        vad_backend: VadBackend,
        with_kokoro: bool,
    ) -> Self {
        Self::new_with_kokoro_override(state, vad_config, vad_backend, with_kokoro, None)
    }

    fn new_with_kokoro_override(
        state: Arc<vox_core::core::state::AppState>,
        vad_config: VadActorConfig,
        vad_backend: VadBackend,
        with_kokoro: bool,
        llm_override: Option<Arc<dyn vox_core::services::llm::LlmProvider>>,
    ) -> Self {
        let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
        let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
        let (vox_event_tx, vox_event_rx) = mpsc::channel::<VoxEvent>();

        let (engine, sink, ref_cons) =
            create_headless_playback_with_aec_tap(&state, vox_event_tx.clone());

        let partial_emitter: Option<PartialEmitter> = None;
        let hardware_cancel_flag = Arc::new(AtomicBool::new(false));

        let nemotron_dir = super::paths::get_nemotron_model_dir();
        let stt_provider = Box::new(
            EmbeddedSttProvider::new(&nemotron_dir, "nemotron", 2)
                .expect("Failed to instantiate EmbeddedSttProvider with Nemotron"),
        ) as Box<dyn SttProvider>;
        let stt_channels = SttActorChannels {
            rx: stt_rx,
            pipeline_event_tx: Some(vox_event_tx.clone()),
            partial_emitter,
            diagnostics_audio_dir: None,
        };
        let stt_handles = SttActorHandles {
            cancel_flag: Arc::clone(&hardware_cancel_flag),
            engine_shutdown: Arc::clone(&state.pipeline.engine_shutdown),
        };
        spawn_stt_worker(stt_channels, stt_provider, stt_handles)
            .expect("Failed to spawn STT worker");

        let (llm_tx, llm_rx) = mpsc::channel::<LlmCommand>();
        let scripted_text = "Hello! How can I help you today?".to_string();
        let llm_provider = match llm_override {
            Some(provider) => provider,
            None => Arc::new(ScriptedLlmProvider::tokens(&scripted_text))
                as Arc<dyn vox_core::services::llm::LlmProvider>,
        };
        let llm_worker = std::thread::Builder::new()
            .name("e2e-scripted-llm".to_string())
            .spawn(move || {
                spawn_llm_worker(llm_rx, llm_provider);
            })
            .expect("Failed to spawn scripted LLM worker");
        let _ = llm_worker;

        if with_kokoro {
            let kokoro_dir = super::paths::get_kokoro_model_dir();
            let voice = vox_core::services::tts::voice::resolve_voice_index_for_provider(
                "kokoro",
                vox_core::core::defaults::DEFAULT_TTS_KOKORO_VOICE_ID,
            )
            .expect("default Kokoro voice must resolve");
            let tts_provider = Box::new(
                KokoroEngine::new(&kokoro_dir, voice, 1.0, 4)
                    .expect("Failed to initialize Kokoro ONNX engine"),
            ) as Box<dyn TtsProvider>;
            let tts_handles = TtsWorkerHandles {
                playback: Arc::clone(&engine),
                event_tx: vox_event_tx.clone(),
                cancel_flag: Arc::clone(&hardware_cancel_flag),
                engine_shutdown: Arc::new(AtomicBool::new(false)),
                pending_synthesis_jobs: Some(Arc::clone(&state.pipeline.pending_tts_jobs)),
                telemetry_rtf: None,
                turn_metrics: Some(Arc::clone(&state.turn_metrics)),
            };
            std::thread::Builder::new()
                .name("e2e-kokoro-tts".to_string())
                .spawn(move || {
                    spawn_tts_worker(tts_rx, tts_provider, tts_handles);
                })
                .expect("Failed to spawn Kokoro TTS worker");
        }

        let wired = wire_audio_scene(
            &state,
            ref_cons,
            stt_tx.clone(),
            vox_event_tx.clone(),
            vad_config,
            vad_backend,
        );

        attach_rig_engine(
            &state,
            stt_tx,
            wired.vad_tx.clone(),
            Some(tts_tx.clone()),
            Some(llm_tx.clone()),
            vox_event_tx.clone(),
            wired.aec_tx,
            Arc::clone(&engine),
            Some(wired.aec_handle),
            Some(wired.vad_handle),
        );

        let router_join =
            vox_core::pipeline::router::spawn_router(Arc::clone(&state), vox_event_rx)
                .expect("Failed to spawn router thread");

        Self {
            cap_prod: wired.cap_prod,
            vad_tx: wired.vad_tx,
            tts_tx,
            engine,
            sink,
            router_join,
            event_tx: vox_event_tx,
        }
    }
}

// ============================================================================
// ScriptedLlmProvider — deterministic LlmProvider for tests (no model weights)
// ============================================================================

#[derive(Debug, Clone)]
pub enum ScriptedEvent {
    Token(String),
    ToolCall(vox_core::services::llm::CanonicalToolCall),
}

/// Deterministic, scripted LLM provider: replays a fixed list of passes, one event
/// batch per `generate` call, exactly like a real engine streaming a multi-pass turn.
/// Tests script each pass explicitly so tool-call-then-answer flows stay deterministic.
pub struct ScriptedLlmProvider {
    passes: parking_lot::Mutex<Vec<Vec<ScriptedEvent>>>,
    capabilities: vox_core::services::llm::ProviderCapabilities,
    name: String,
}

impl ScriptedLlmProvider {
    /// Replays one Token per word (word-splitting keeps clause boundaries natural).
    pub fn tokens(text: &str) -> Self {
        let pass: Vec<ScriptedEvent> = text
            .split_inclusive(' ')
            .map(|word| ScriptedEvent::Token(word.to_string()))
            .collect();
        Self::from_passes(vec![pass], "scripted-tokens")
    }

    /// Replays a flat sequence of events in a single pass.
    pub fn from_script(script: Vec<ScriptedEvent>, name: &str) -> Self {
        Self::from_passes(vec![script], name)
    }

    /// Replays events batched into successive passes, consumed in order.
    pub fn from_passes(passes: Vec<Vec<ScriptedEvent>>, name: &str) -> Self {
        Self {
            passes: parking_lot::Mutex::new(passes),
            capabilities: vox_core::services::llm::ProviderCapabilities::default(),
            name: name.to_string(),
        }
    }

    /// A provider that never streams anything (stream completes empty).
    pub fn empty() -> Self {
        Self::from_passes(Vec::new(), "scripted-empty")
    }

    pub fn tool_call(
        name: &str,
        arguments: serde_json::Value,
    ) -> vox_core::services::llm::CanonicalToolCall {
        vox_core::services::llm::CanonicalToolCall {
            id: format!("call-{name}"),
            name: name.to_string(),
            arguments,
        }
    }
}

impl vox_core::services::llm::LlmProvider for ScriptedLlmProvider {
    fn generate<'a>(
        &'a self,
        _request: vox_core::services::llm::GenerationRequest,
        _turn_id: u32,
        cancel: &'a tokio_util::sync::CancellationToken,
        tx: &'a mpsc::Sender<vox_core::services::llm::LlmStreamEvent>,
    ) -> futures_util::future::BoxFuture<'a, Result<(), vox_core::services::llm::LlmError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                eprintln!("[scripted-llm] generate: cancelled before start");
                return Err(vox_core::services::llm::LlmError::Cancelled);
            }
            let pass = {
                let mut passes = self.passes.lock();
                if passes.is_empty() {
                    Vec::new()
                } else {
                    passes.remove(0)
                }
            };
            for event in &pass {
                let out = match event {
                    ScriptedEvent::Token(token) => {
                        vox_core::services::llm::LlmStreamEvent::Token(token.clone())
                    }
                    ScriptedEvent::ToolCall(call) => {
                        vox_core::services::llm::LlmStreamEvent::ToolCall(call.clone())
                    }
                };
                if tx.send(out).is_err() {
                    return Err(vox_core::services::llm::LlmError::Other(anyhow::anyhow!(
                        "stream receiver dropped during {}",
                        self.name
                    )));
                }
            }
            let _ = tx.send(vox_core::services::llm::LlmStreamEvent::Finished);
            Ok(())
        })
    }

    fn capabilities(&self) -> &vox_core::services::llm::ProviderCapabilities {
        &self.capabilities
    }

    fn health_check<'a>(
        &'a self,
    ) -> futures_util::future::BoxFuture<'a, Result<(), vox_core::services::llm::LlmError>> {
        Box::pin(async { Ok(()) })
    }

    fn list_models<'a>(
        &'a self,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Vec<vox_core::services::llm::LlmModelInfo>, vox_core::services::llm::LlmError>,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn kind(&self) -> vox_core::services::llm::ProviderKind {
        // Warmup is skipped for non-Embedded providers (see services/llm/actor.rs),
        // which keeps the scripted script intact for the actual turn.
        vox_core::services::llm::ProviderKind::OpenAiCompat
    }
}

// ============================================================================
// Shared scene helpers (E2E crowd scenes)
// ============================================================================

/// Simulated render→capture hardware skew (PipeWire/ALSA vs the 40 ms production default).
pub const PIPELINE_DELAY_SAMPLES: usize = 1920; // 120 ms @ 16 kHz
/// Microphone attenuation applied to the simulated speaker output.
pub const PIPELINE_ATTENUATION: f32 = 0.5;

/// Mic timeline: playback echo arriving 120 ms late (hardware skew) plus the
/// user's simultaneous voice. Shared by the E2E crowd scenes.
pub fn scene_mic(echo_source: &[f32], user: Option<&[f32]>) -> Vec<f32> {
    let mut mic = vec![0.0f32; PIPELINE_DELAY_SAMPLES];
    mic.extend(echo_source.iter().map(|s| s * PIPELINE_ATTENUATION));
    if let Some(u) = user {
        for (i, s) in u.iter().enumerate() {
            if i < mic.len() {
                mic[i] += *s;
            } else {
                mic.push(*s);
            }
        }
    }
    mic
}

/// Watches InteractionState transitions across a bounded window and records which
/// states were observed (bits: 1=Listening, 2=Thinking, 4=Speaking, 8=Ready).
/// Spawn before feeding audio to capture transient states.
pub fn spawn_state_watcher(
    state: &Arc<vox_core::core::state::AppState>,
    window: core::time::Duration,
) -> (
    Arc<std::sync::atomic::AtomicU32>,
    std::thread::JoinHandle<()>,
) {
    let seen = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let seen_clone = Arc::clone(&seen);
    let state = Arc::clone(state);
    let handle = std::thread::Builder::new()
        .name("e2e-state-watcher".to_string())
        .spawn(move || {
            let deadline = std::time::Instant::now() + window;
            while std::time::Instant::now() < deadline {
                let current = state.pipeline.state();
                let bits = match current {
                    vox_core::core::state::InteractionState::Listening => 0b001,
                    vox_core::core::state::InteractionState::Thinking => 0b010,
                    vox_core::core::state::InteractionState::Speaking => 0b100,
                    vox_core::core::state::InteractionState::Ready => 0b1000,
                    _ => 0,
                };
                if bits != 0 {
                    seen_clone.fetch_or(bits, std::sync::atomic::Ordering::SeqCst);
                }
                if seen_clone.load(std::sync::atomic::Ordering::SeqCst) == 0b1111 {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
        .expect("spawn state watcher");
    (seen, handle)
}

// ============================================================================
// Shared Harness Test Infrastructure & Production Router Rig
// ============================================================================

pub type ScriptStep =
    Box<dyn FnOnce(mpsc::Sender<vox_core::services::llm::actor::LlmResponse>) + Send + 'static>;

pub struct ScriptedLlmWorker {
    pub queue: parking_lot::Mutex<Vec<ScriptStep>>,
    pub requests: parking_lot::Mutex<Vec<(u32, bool)>>,
    /// Staged user text of every dispatch, captured from the real GenerationRequest.
    pub prompts: parking_lot::Mutex<Vec<String>>,
}

impl ScriptedLlmWorker {
    pub fn new() -> Self {
        Self {
            queue: parking_lot::Mutex::new(Vec::new()),
            requests: parking_lot::Mutex::new(Vec::new()),
            prompts: parking_lot::Mutex::new(Vec::new()),
        }
    }

    pub fn push_step<F>(&self, step: F)
    where
        F: FnOnce(mpsc::Sender<vox_core::services::llm::actor::LlmResponse>) + Send + 'static,
    {
        self.queue.lock().push(Box::new(step));
    }

    pub fn requests(&self) -> Vec<(u32, bool)> {
        self.requests.lock().clone()
    }

    pub fn dispatch_count(&self) -> usize {
        self.requests.lock().len()
    }

    /// Returns the staged user text of every LLM dispatch in arrival order.
    pub fn prompts(&self) -> Vec<String> {
        self.prompts.lock().clone()
    }
}

pub fn run_scripted_worker(llm_rx: mpsc::Receiver<LlmCommand>, scripted: Arc<ScriptedLlmWorker>) {
    while let Ok(cmd) = llm_rx.recv() {
        match cmd {
            LlmCommand::Generate {
                request,
                turn_id,
                cancel,
                response_tx,
            } => {
                let user_text = request
                    .input
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == vox_core::harness::Role::User)
                    .map(|m| m.content.clone())
                    .unwrap_or_default();
                scripted.prompts.lock().push(user_text);
                let offers_tools = request
                    .tools
                    .as_ref()
                    .map(|t| !t.is_empty())
                    .unwrap_or(false);
                scripted.requests.lock().push((turn_id, offers_tools));

                if cancel.is_cancelled() {
                    let _ =
                        response_tx.send(vox_core::services::llm::actor::LlmResponse::Cancelled);
                    continue;
                }

                let next_step = {
                    let mut q = scripted.queue.lock();
                    if !q.is_empty() {
                        Some(q.remove(0))
                    } else {
                        None
                    }
                };

                if let Some(step) = next_step {
                    step(response_tx);
                } else if offers_tools {
                    let dispatch_idx = scripted.requests.lock().len();
                    let _ = response_tx.send(vox_core::services::llm::actor::LlmResponse::ToolCall(
                        vox_core::services::llm::CanonicalToolCall {
                            id: format!("call-{}-{}", turn_id, dispatch_idx),
                            name: "search_memory".to_string(),
                            arguments: serde_json::json!({ "query": format!("default query {}", dispatch_idx) }),
                        },
                    ));
                    let _ = response_tx.send(vox_core::services::llm::actor::LlmResponse::Finished);
                } else {
                    let _ = response_tx.send(vox_core::services::llm::actor::LlmResponse::Token(
                        "done".to_string(),
                    ));
                    let _ = response_tx.send(vox_core::services::llm::actor::LlmResponse::Finished);
                }
            }
            LlmCommand::Shutdown => break,
            LlmCommand::Warmup { .. } => {}
        }
    }
}

pub struct HarnessRig {
    /// Capturing event sink injected into the rig's `AppState`. Seam tests
    /// read captured IPC payloads from here (the core-bound replacement for
    /// the former MockRuntime app handle).
    pub sink: Arc<MockEventSink>,
    pub state: Arc<vox_core::core::state::AppState>,
    pub scripted_llm: Arc<ScriptedLlmWorker>,
    pub llm_tx: mpsc::Sender<LlmCommand>,
    pub tts_tx: mpsc::Sender<TtsCommand>,
    pub tts_rx: Arc<parking_lot::Mutex<mpsc::Receiver<TtsCommand>>>,
    pub pipeline_tx: mpsc::Sender<VoxEvent>,
    pub recorded_events: Arc<parking_lot::Mutex<Vec<VoxEvent>>>,
    pub event_notify: Arc<tokio::sync::Notify>,
    /// Canonical IPC notification payloads captured at the production `app.emit` boundary.
    pub recorded_ipc_events: Arc<parking_lot::Mutex<Vec<serde_json::Value>>>,
    pub ipc_event_notify: Arc<tokio::sync::Notify>,
    pub persist_notify: Arc<tokio::sync::Notify>,
    /// Every persistence event observed at the proxy seam, in arrival order.
    /// Lets tests count emissions (e.g. one `TurnCompleted` per turn) instead
    /// of only observing the idempotent worker's final row state.
    pub recorded_persist_events: Arc<parking_lot::Mutex<Vec<vox_core::persistence::PersistenceEvent>>>,
    pub session_id: i64,
    router_join: Option<std::thread::JoinHandle<()>>,
    event_tap_join: Option<std::thread::JoinHandle<()>>,
    llm_join: Option<std::thread::JoinHandle<()>>,
    persist_forwarder_join: Option<std::thread::JoinHandle<()>>,
    // Declared before `_paths` so the booted runtime (log guard +
    // persistence worker) drops before the temp root is deleted.
    runtime: Option<VoxRuntime>,
    _paths: super::paths::TempPathsGuard,
}

#[allow(unused_imports)]
pub use HarnessRig as Rig;

impl HarnessRig {
    pub async fn new() -> Self {
        let paths = super::paths::TempPathsGuard::new();
        let (mut ports, state) = get_test_app_and_state().await;
        let runtime = ports.runtime.take();
        let sink = Arc::clone(&ports.event_sink);

        let session_id = 10001i64;
        let now = 1700000000000i64;
        {
            let conn = state.db.connect().expect("db connect");
            conn.execute(
                "INSERT OR IGNORE INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
                (session_id, now, now),
            )
            .await
            .expect("seed session");
        }
        state
            .conversation_id
            .store(session_id as u64, std::sync::atomic::Ordering::Relaxed);

        let real_persist_tx = vox_core::persistence::worker::spawn_persistence_worker(
            state.runtime_handle.clone(),
            state.paths.clone(),
            Arc::clone(&state.db),
            state.telemetry.is_db_healthy.clone(),
            state.telemetry.latest_persistence_rate.clone(),
            state.telemetry.is_private_mode.clone(),
        );

        let (proxy_persist_tx, proxy_persist_rx) =
            crossbeam_channel::unbounded::<vox_core::persistence::PersistenceEvent>();
        *state.persist_tx.lock() = Some(proxy_persist_tx);

        let persist_notify = Arc::new(tokio::sync::Notify::new());
        let persist_notify_clone = Arc::clone(&persist_notify);
        let recorded_persist_events =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        let recorded_persist_events_clone = Arc::clone(&recorded_persist_events);
        let real_persist_tx_clone = real_persist_tx.clone();

        let persist_forwarder_join = std::thread::Builder::new()
            .name("test-persist-forwarder".to_string())
            .spawn(move || {
                while let Ok(event) = proxy_persist_rx.recv() {
                    let is_shutdown =
                        matches!(event, vox_core::persistence::PersistenceEvent::Shutdown);
                    recorded_persist_events_clone.lock().push(event.clone());
                    let _ = real_persist_tx_clone.send(event);
                    persist_notify_clone.notify_waiters();
                    if is_shutdown {
                        break;
                    }
                }
            })
            .expect("spawn persist forwarder");

        {
            let mut settings = state.settings.write().unwrap();
            settings.interaction.mode = vox_core::core::events::InteractionMode::Passive;
            settings.interaction.pipeline_mode = vox_core::core::events::PipelineMode::Modular;
            settings.memory.auto_compaction = false;
            settings.memory.context_retrieval_enabled = true;
        }
        state.owner.store(
            vox_core::core::state::InteractionOwner::Assistant as u32,
            std::sync::atomic::Ordering::Relaxed,
        );
        state
            .pipeline
            .set_state(vox_core::core::state::InteractionState::Ready);
        state
            .pipeline
            .pending_tts_jobs
            .store(0, std::sync::atomic::Ordering::Relaxed);

        let PipelineTestChannels {
            stt_tx,
            vad_tx,
            tts_tx,
            tts_rx,
            llm_tx,
            llm_rx,
            pipeline_tx: _unused_pipeline_tx,
            pipeline_rx: _unused_pipeline_rx,
        } = setup_pipeline_channels();

        let (pipeline_tx, tap_rx) = mpsc::channel::<VoxEvent>();
        state.tasks.set_event_tx(pipeline_tx.clone());
        let (router_tx, router_rx) = mpsc::channel::<VoxEvent>();

        let recorded_events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let event_notify = Arc::new(tokio::sync::Notify::new());

        // Capture sink installed before any production emit. Core emits
        // `notification_created` through the injected `EventSink`; the mock
        // sink records the same serialized payload a webview listener on
        // the Tauri event bus received.
        let recorded_ipc_events = sink.value_capture("notification_created");
        let ipc_event_notify = sink.notify();

        let rec_clone = Arc::clone(&recorded_events);
        let notify_clone = Arc::clone(&event_notify);
        let router_tx_clone = router_tx.clone();

        let event_tap_join = std::thread::Builder::new()
            .name("test-event-tap".to_string())
            .spawn(move || {
                while let Ok(event) = tap_rx.recv() {
                    let is_shutdown = matches!(event, VoxEvent::Shutdown);
                    rec_clone.lock().push(event.clone());
                    notify_clone.notify_waiters();
                    let _ = router_tx_clone.send(event);
                    if is_shutdown {
                        break;
                    }
                }
            })
            .expect("spawn test-event-tap");

        let router_join = vox_core::pipeline::spawn_router(Arc::clone(&state), router_rx)
            .expect("spawn production router");

        attach_mock_engine_with_pipeline_tx_to_state(
            &state,
            stt_tx,
            vad_tx,
            Some(llm_tx.clone()),
            Some(tts_tx.clone()),
            pipeline_tx.clone(),
        );

        {
            let settings = state.settings.read().unwrap().clone();
            let prompt = state.resolve_base_prompt();
            *state.harness.lock() = Some(vox_core::harness::Harness::new_modular(
                Some(session_id),
                prompt,
                None,
                &settings,
                vox_core::harness::LlmExecutionParams {
                    context_window: 8192,
                    wire_context_window: Some(8192),
                    max_output_tokens: Some(512),
                    reasoning_enabled: true,
                    temperature: 0.7,
                },
                llm_tx.clone(),
                true,
            ));
        }

        let scripted_llm = Arc::new(ScriptedLlmWorker::new());
        let worker_scripted = Arc::clone(&scripted_llm);
        let llm_join = std::thread::Builder::new()
            .name("scripted-llm-worker".into())
            .spawn(move || {
                run_scripted_worker(llm_rx, worker_scripted);
            })
            .expect("spawn scripted llm worker");

        Self {
            sink,
            state,
            scripted_llm,
            llm_tx,
            tts_tx,
            tts_rx: Arc::new(parking_lot::Mutex::new(tts_rx)),
            pipeline_tx,
            recorded_events,
            event_notify,
            recorded_ipc_events,
            ipc_event_notify,
            persist_notify,
            recorded_persist_events,
            session_id,
            router_join: Some(router_join),
            event_tap_join: Some(event_tap_join),
            llm_join: Some(llm_join),
            persist_forwarder_join: Some(persist_forwarder_join),
            runtime,
            _paths: paths,
        }
    }

    pub fn turn_request(
        &self,
        query: &str,
        turn_id: u32,
    ) -> vox_core::harness::TurnExecutionRequest {
        self.state
            .pipeline
            .turn_id
            .store(turn_id, std::sync::atomic::Ordering::Relaxed);
        vox_core::harness::TurnExecutionRequest {
            query: query.to_string(),
            turn_id,
            workspace_root: None,
            cancel: self.state.pipeline.turn_cancel_token(),
            stream_cancel: self.state.pipeline.stream_cancel_token(),
            owner: vox_core::core::state::InteractionOwner::Assistant,
            llm_tx: Some(self.llm_tx.clone()),
            tts_tx: Some(self.tts_tx.clone()),
            provider: None,
            db: Arc::clone(&self.state.db),
            pipeline_tx: Some(self.pipeline_tx.clone()),
            accumulator: Arc::clone(&self.state.pipeline_accumulator),
            pending_synthesis_jobs: Arc::clone(&self.state.pipeline.pending_tts_jobs),
            emitter: Arc::clone(&self.sink) as Arc<dyn EventSink>,
            routing_ctx: vox_core::pipeline::RoutingContext::from_app_state(&self.state),
            app_state: Arc::clone(&self.state),
        }
    }

    pub fn requests(&self) -> Vec<(u32, bool)> {
        self.scripted_llm.requests()
    }

    pub fn dispatch_count(&self) -> usize {
        self.scripted_llm.dispatch_count()
    }

    pub fn drain_tts_commands(&self) -> Vec<TtsCommand> {
        let rx = self.tts_rx.lock();
        let mut cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
        cmds
    }

    pub fn send_event(&self, event: VoxEvent) {
        let _ = self.pipeline_tx.send(event);
    }

    pub async fn wait_for_event<F>(&self, predicate: F, timeout: Duration) -> Option<VoxEvent>
    where
        F: Fn(&VoxEvent) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let events = self.recorded_events.lock();
                if let Some(ev) = events.iter().find(|e| predicate(e)) {
                    return Some((*ev).clone());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            let remaining = deadline - tokio::time::Instant::now();
            let _ = tokio::time::timeout(
                remaining.min(Duration::from_millis(50)),
                self.event_notify.notified(),
            )
            .await;
        }
    }

    /// Waits for a canonical IPC notification payload captured at the emit boundary.
    pub async fn wait_for_ipc_event<F>(
        &self,
        predicate: F,
        timeout: Duration,
    ) -> Option<serde_json::Value>
    where
        F: Fn(&serde_json::Value) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let events = self.recorded_ipc_events.lock();
                if let Some(ev) = events.iter().find(|e| predicate(e)) {
                    return Some((*ev).clone());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            let remaining = deadline - tokio::time::Instant::now();
            let _ = tokio::time::timeout(
                remaining.min(Duration::from_millis(50)),
                self.ipc_event_notify.notified(),
            )
            .await;
        }
    }

    pub async fn wait_for_state(
        &self,
        expected: vox_core::core::state::InteractionState,
        timeout: Duration,
    ) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.state.pipeline.state() == expected {
                return true;
            }
            let remaining = deadline - tokio::time::Instant::now();
            let _ = tokio::time::timeout(
                remaining.min(Duration::from_millis(20)),
                self.event_notify.notified(),
            )
            .await;
        }
        self.state.pipeline.state() == expected
    }

    pub async fn wait_for_session_title(
        &self,
        expected: &str,
        timeout: Duration,
    ) -> Option<String> {
        let conn = self.state.db.connect().expect("db connect");
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if let Ok(mut rows) = conn
                .query(
                    "SELECT title FROM sessions WHERE id = ?;",
                    (self.session_id,),
                )
                .await
            {
                if let Ok(Some(row)) = rows.next().await {
                    if let Ok(Some(t)) = row.get::<Option<String>>(0) {
                        if t == expected {
                            return Some(t);
                        }
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(
                remaining.min(Duration::from_millis(50)),
                self.persist_notify.notified(),
            )
            .await;
        }
        None
    }

    pub async fn wait_for_turn_assistant_text(&self, timeout: Duration) -> Option<String> {
        let conn = self.state.db.connect().expect("db connect");
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if let Ok(mut rows) = conn.query("SELECT assistant_text FROM turns WHERE session_id = ? ORDER BY id DESC LIMIT 1;", (self.session_id,)).await {
                if let Ok(Some(row)) = rows.next().await {
                    if let Ok(Some(text)) = row.get::<Option<String>>(0) {
                        if !text.is_empty() {
                            return Some(text);
                        }
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(
                remaining.min(Duration::from_millis(50)),
                self.persist_notify.notified(),
            )
            .await;
        }
        None
    }
}

impl Drop for HarnessRig {
    fn drop(&mut self) {
        let _ = self.pipeline_tx.send(VoxEvent::Shutdown);
        let _ = self.llm_tx.send(LlmCommand::Shutdown);
        if let Some(join) = self.event_tap_join.take() {
            join.join().expect("event_tap worker thread panicked");
        }
        if let Some(join) = self.router_join.take() {
            join.join().expect("router worker thread panicked");
        }
        if let Some(join) = self.llm_join.take() {
            join.join().expect("llm worker thread panicked");
        }
        if let Some(tx) = self.state.persist_tx.lock().take() {
            let _ = tx.send(vox_core::persistence::PersistenceEvent::Shutdown);
        }
        if let Some(join) = self.persist_forwarder_join.take() {
            join.join()
                .expect("persist_forwarder worker thread panicked");
        }
    }
}

// ============================================================================
// Deterministic Concurrency Seam: BarrierTraceTool
// ============================================================================

pub struct BarrierTraceTool {
    pub name: String,
    pub barrier: Option<Arc<tokio::sync::Barrier>>,
    pub trace: Arc<parking_lot::Mutex<Vec<String>>>,
    pub post_barrier_yields: usize,
}

impl BarrierTraceTool {
    pub fn new(
        name: impl Into<String>,
        barrier: Option<Arc<tokio::sync::Barrier>>,
        trace: Arc<parking_lot::Mutex<Vec<String>>>,
    ) -> Self {
        Self {
            name: name.into(),
            barrier,
            trace,
            post_barrier_yields: 0,
        }
    }

    pub fn with_yields(mut self, yields: usize) -> Self {
        self.post_barrier_yields = yields;
        self
    }
}

impl vox_core::harness::ToolDefinition for BarrierTraceTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self, _: vox_core::core::events::PipelineMode) -> &str {
        "Deterministic test barrier tool"
    }

    fn parameters_schema(&self, _: vox_core::core::events::PipelineMode) -> serde_json::Value {
        serde_json::json!({})
    }

    fn execute<'a>(
        &'a self,
        _mode: vox_core::core::events::PipelineMode,
        _args: serde_json::Value,
        _ctx: &'a vox_core::harness::ToolExecutionContext,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<vox_core::harness::ToolResult, vox_core::harness::ToolError>,
    > {
        use futures_util::future::FutureExt;
        async move {
            self.trace.lock().push(format!("start:{}", self.name));
            if let Some(ref b) = self.barrier {
                tokio::time::timeout(std::time::Duration::from_secs(2), b.wait())
                    .await
                    .map_err(|_| vox_core::harness::ToolError::Timeout)?;
            }
            for _ in 0..self.post_barrier_yields {
                tokio::task::yield_now().await;
            }
            self.trace.lock().push(format!("end:{}", self.name));
            Ok(vox_core::harness::ToolResult::new(format!(
                "done:{}",
                self.name
            )))
        }
        .boxed()
    }
}
