//! ============================================================================
//! tests/common/harness.rs — Test Harness Constructors & Actor Lifecycle Helpers
//! ============================================================================

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use ringbuf::{traits::Split, wrap::caching::Caching, HeapCons, HeapRb};
use vox_lib::{
    core::{
        error::DictationError,
        events::{
            AlertSink, DeliveryOutcome, EventSink, HotkeyAction, HotkeyDriver, InteractionOwner,
            IpcEvent, TransientAlert, TrayWindowAction, VoxEvent,
        },
        runtime::{HostMode, RuntimeProfile, VoxPorts, VoxRuntime},
        state::AppWindow,
    },
    services::{
        audio::{playback::PlaybackEngineHandles, PlaybackEngine},
        llm::actor::LlmCommand,
        stt::actor::SttCommand,
        tts::actor::TtsCommand,
        vad::{
            actor::{spawn_vad_actor, VadActorChannels, VadActorConfig, VadActorHandles},
            earshot_vad::EarshotVadEngine,
            providers::{SileroVadEngine, TenVadEngine},
            VadBackend, VadBackendOption, VadCommand,
        },
    },
};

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
    let rb = HeapRb::<f32>::new(vox_lib::services::audio::PLAYBACK_BUFFER_SAMPLES);
    let (producer, consumer) = rb.split();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let discard_request = Arc::new(AtomicBool::new(false));
    let turn_armed = Arc::new(AtomicBool::new(false));

    let handles = vox_lib::services::audio::playback::PlaybackEngineHandles {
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

/// Named serialized-payload capture vectors held by `MockEventSink`.
type ValueCaptures =
    Arc<Mutex<std::collections::HashMap<String, Arc<Mutex<Vec<serde_json::Value>>>>>>;

/// Capturing `EventSink` double: records broadcast and targeted events,
/// tray-window actions, and serialized payloads for named events.
pub struct MockEventSink {
    pub broadcast: Arc<Mutex<Vec<IpcEvent>>>,
    pub targeted: Arc<Mutex<Vec<(AppWindow, IpcEvent)>>>,
    pub tray_actions: Arc<Mutex<Vec<TrayWindowAction>>>,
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
            tray_actions: Arc::new(Mutex::new(Vec::new())),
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

    fn tray_window_action(&self, action: TrayWindowAction) {
        self.tray_actions.lock().push(action);
    }
}

/// Recording `AlertSink` double: keeps every transient alert it is handed.
pub struct MockAlertSink {
    pub delivered: Arc<Mutex<Vec<(String, String)>>>,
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
        }
    }
}

impl AlertSink for MockAlertSink {
    fn show_replaceable(
        &self,
        _title: &str,
        _message: &str,
        _severity: vox_lib::core::events::Severity,
        _duration_ms: u64,
    ) -> u32 {
        0
    }

    fn update_replaceable(
        &self,
        _server_id: u32,
        _title: &str,
        _message: &str,
        _severity: vox_lib::core::events::Severity,
        _duration_ms: u64,
    ) {
    }

    fn deliver_transient(&self, alert: &TransientAlert<'_>) -> DeliveryOutcome {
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
        }
    }
}

impl HotkeyDriver for MockHotkeyDriver {
    fn register(
        &self,
        shortcut_str: &str,
        _hotkey_tx: tokio::sync::mpsc::UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        self.registered.lock().push(shortcut_str.to_string());
        Ok(())
    }
}

/// Shared multi-thread test runtime. The handle handed to `AppState` must
/// stay valid for the whole test, so the runtime is leaked for the process
/// lifetime instead of being rebuilt (and dropped) per fixture.
pub fn test_runtime_handle() -> tokio::runtime::Handle {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("Failed to build shared test runtime")
        })
        .handle()
        .clone()
}

/// The mock host ports handed to `VoxRuntime::boot` by every core-bound
/// fixture. After boot the returned `VoxRuntime` is stored here so it stays
/// alive for the whole test scope and drops before the `TempPathsGuard`
/// (locals drop in reverse declaration order at scope end).
pub struct TestPorts {
    pub event_sink: Arc<MockEventSink>,
    pub alert_sink: Arc<MockAlertSink>,
    pub hotkey_driver: Arc<MockHotkeyDriver>,
    pub runtime_handle: tokio::runtime::Handle,
    pub runtime: Option<VoxRuntime>,
}

impl TestPorts {
    pub fn new() -> Self {
        Self {
            event_sink: Arc::new(MockEventSink::new()),
            alert_sink: Arc::new(MockAlertSink::new()),
            hotkey_driver: Arc::new(MockHotkeyDriver::new()),
            runtime_handle: test_runtime_handle(),
            runtime: None,
        }
    }

    /// Builds the production `VoxPorts` value from these test doubles.
    pub fn to_vox_ports(
        &self,
        paths: Arc<vox_lib::utils::paths::VoxPaths>,
    ) -> VoxPorts {
        VoxPorts {
            event_sink: Arc::clone(&self.event_sink) as Arc<dyn EventSink>,
            alert_sink: Arc::clone(&self.alert_sink) as Arc<dyn AlertSink>,
            runtime_handle: self.runtime_handle.clone(),
            hotkey_driver: Arc::clone(&self.hotkey_driver) as Arc<dyn HotkeyDriver>,
            paths,
        }
    }
}

impl Default for TestPorts {
    fn default() -> Self {
        Self::new()
    }
}

/// Mock-ports factory for core-bound fixtures: fresh capturing/recording
/// doubles on the shared test runtime. Replaces the deleted
/// `get_test_app_handle()` MockRuntime fixture.
pub fn make_test_ports() -> TestPorts {
    TestPorts::new()
}

/// Retained shell seam: a real mock Tauri app managing `state`, for the few
/// tests whose entry point is a shell `#[tauri::command]` wrapper or the
/// IPC dispatcher. Those wrappers receive `tauri::State` guards, which
/// cannot be fabricated from an `Arc<AppState>` (no public constructor);
/// the only way to obtain one is `Manager::state` on a managed app.
/// Core-bound fixtures must use `make_test_ports()` instead.
pub fn get_test_shell_app(
    state: &Arc<vox_lib::core::state::AppState>,
) -> tauri::AppHandle<tauri::test::MockRuntime> {
    use tauri::Manager;
    let app = tauri::test::mock_app();
    let handle = app.handle().clone();
    handle.manage(Arc::clone(state));
    // Mirror production boot (`lib.rs` manage of ShellState): shell command
    // wrappers resolve it via `app.state::<ShellState>()` for tray sync.
    handle.manage(vox_lib::ShellState::default());
    handle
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
    let (stt_tx, _stt_rx) = mpsc::channel();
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
    Arc<vox_lib::core::state::AppState>,
) {
    let guard = super::paths::TempPathsGuard::new();
    let (ports, state) = get_test_app_and_state().await;
    (guard, ports, state)
}

/// Suppression invariant: polls `get_state` for the whole `watch` window and
/// panics the moment it deviates from `expected`. Stronger than a single
/// `sleep → assert still X`, which only samples the endpoint and misses
/// transient premature transitions.
pub async fn assert_pipeline_state_stable<F>(
    get_state: F,
    expected: vox_lib::core::state::InteractionState,
    watch: Duration,
    label: &str,
) where
    F: Fn() -> vox_lib::core::state::InteractionState,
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

/// Constructs mock host ports and an `AppState` tailored for testing
/// environments. The ports carry the capturing `MockEventSink` that seam
/// assertions read; the returned `TestPorts` must stay alive for the test
/// scope so its doubles remain reachable (the state also holds clones).
pub async fn get_test_app_and_state() -> (
    TestPorts,
    Arc<vox_lib::core::state::AppState>,
) {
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
        )
    })
    .await
    .expect("runtime boot task panicked")
    .expect("VoxRuntime::boot failed in test harness");
    let state = Arc::clone(runtime.state());
    ports.runtime = Some(runtime);
    (ports, state)
}

fn assign_mock_engine(
    state: &vox_lib::core::state::AppState,
    engine: vox_lib::core::engine::VoxEngine,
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

/// Attaches a mock VoxEngine with VAD, STT, and LLM capture channels for verifying LLM-zero invariants.
pub fn attach_mock_engine_with_llm_vad_to_state(
    state: &vox_lib::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
    llm_tx: Option<mpsc::Sender<vox_lib::services::llm::LlmCommand>>,
) {
    attach_mock_engine_with_llm_tts_to_state(state, stt_tx, vad_tx, llm_tx, None);
}

/// Attaches a mock VoxEngine with VAD, STT, LLM, and TTS capture channels for pipeline orchestration tests.
pub fn attach_mock_engine_with_llm_tts_to_state(
    state: &vox_lib::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
    llm_tx: Option<mpsc::Sender<vox_lib::services::llm::LlmCommand>>,
    tts_tx: Option<mpsc::Sender<vox_lib::services::tts::TtsCommand>>,
) {
    let (pipeline_tx, _) = mpsc::channel();
    let (telemetry_tx, _) = crossbeam_channel::unbounded();
    let (playback_engine, _) = create_mock_playback_engine();

    let engine = vox_lib::core::engine::VoxEngine {
        audio_stream: vox_lib::services::audio::AudioStream::mock(),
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
        .set_state(vox_lib::core::state::InteractionState::Ready);
}

/// Attaches a mock VoxEngine with VAD, STT, LLM, TTS, and pipeline event capture channels.
pub fn attach_mock_engine_with_pipeline_tx_to_state(
    state: &vox_lib::core::state::AppState,
    stt_tx: mpsc::Sender<SttCommand>,
    vad_tx: mpsc::Sender<VadCommand>,
    llm_tx: Option<mpsc::Sender<vox_lib::services::llm::LlmCommand>>,
    tts_tx: Option<mpsc::Sender<vox_lib::services::tts::TtsCommand>>,
    pipeline_tx: mpsc::Sender<VoxEvent>,
) {
    let (telemetry_tx, _) = crossbeam_channel::unbounded();
    let (playback_engine, _) = create_mock_playback_engine();

    let engine = vox_lib::core::engine::VoxEngine {
        audio_stream: vox_lib::services::audio::AudioStream::mock(),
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
        .set_state(vox_lib::core::state::InteractionState::Ready);
}

pub type ScriptStep =
    Box<dyn FnOnce(mpsc::Sender<vox_lib::services::llm::actor::LlmResponse>) + Send + 'static>;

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
        F: FnOnce(mpsc::Sender<vox_lib::services::llm::actor::LlmResponse>) + Send + 'static,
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
                    .find(|m| m.role == vox_lib::harness::Role::User)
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
                    let _ = response_tx.send(vox_lib::services::llm::actor::LlmResponse::Cancelled);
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
                    let _ = response_tx.send(vox_lib::services::llm::actor::LlmResponse::ToolCall(
                        vox_lib::services::llm::CanonicalToolCall {
                            id: format!("call-{}-{}", turn_id, dispatch_idx),
                            name: "search_memory".to_string(),
                            arguments: serde_json::json!({ "query": format!("default query {}", dispatch_idx) }),
                        },
                    ));
                    let _ = response_tx.send(vox_lib::services::llm::actor::LlmResponse::Finished);
                } else {
                    let _ = response_tx.send(vox_lib::services::llm::actor::LlmResponse::Token(
                        "done".to_string(),
                    ));
                    let _ = response_tx.send(vox_lib::services::llm::actor::LlmResponse::Finished);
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
    /// Retained shell handle managing the same state, for the few harness
    /// subtests whose entry point is a shell `#[tauri::command]` wrapper
    /// (`ipc::pipeline`/`ipc::persistence`): those receive a `tauri::State`
    /// guard unobtainable from `Arc<AppState>`. Core-bound rig traffic uses
    /// `state`/`sink` only.
    pub shell_app: tauri::AppHandle<tauri::test::MockRuntime>,
    pub state: Arc<vox_lib::core::state::AppState>,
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

        let real_persist_tx = vox_lib::persistence::worker::spawn_persistence_worker(
            state.runtime_handle.clone(),
            state.paths.clone(),
            Arc::clone(&state.db),
            state.telemetry.is_db_healthy.clone(),
            state.telemetry.latest_persistence_rate.clone(),
            state.telemetry.is_private_mode.clone(),
        );

        let (proxy_persist_tx, proxy_persist_rx) =
            crossbeam_channel::unbounded::<vox_lib::persistence::PersistenceEvent>();
        *state.persist_tx.lock() = Some(proxy_persist_tx);

        let persist_notify = Arc::new(tokio::sync::Notify::new());
        let persist_notify_clone = Arc::clone(&persist_notify);
        let real_persist_tx_clone = real_persist_tx.clone();

        let persist_forwarder_join = std::thread::Builder::new()
            .name("test-persist-forwarder".to_string())
            .spawn(move || {
                while let Ok(event) = proxy_persist_rx.recv() {
                    let is_shutdown =
                        matches!(event, vox_lib::persistence::PersistenceEvent::Shutdown);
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
            settings.interaction.mode = vox_lib::core::events::InteractionMode::Passive;
            settings.interaction.pipeline_mode = vox_lib::core::events::PipelineMode::Modular;
            settings.memory.auto_compaction = false;
            settings.memory.context_retrieval_enabled = true;
        }
        state.owner.store(
            vox_lib::core::state::InteractionOwner::Assistant as u32,
            std::sync::atomic::Ordering::Relaxed,
        );
        state
            .pipeline
            .set_state(vox_lib::core::state::InteractionState::Ready);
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

        let router_join = vox_lib::pipeline::spawn_router(Arc::clone(&state), router_rx)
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
            *state.harness.lock() = Some(vox_lib::harness::Harness::new_modular(
                Some(session_id),
                prompt,
                None,
                &settings,
                vox_lib::harness::LlmExecutionParams {
                    context_window: 8192,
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
            shell_app: get_test_shell_app(&state),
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
    ) -> vox_lib::harness::TurnExecutionRequest {
        self.state
            .pipeline
            .turn_id
            .store(turn_id, std::sync::atomic::Ordering::Relaxed);
        vox_lib::harness::TurnExecutionRequest {
            query: query.to_string(),
            turn_id,
            cancel: self.state.pipeline.turn_cancel_token(),
            stream_cancel: self.state.pipeline.stream_cancel_token(),
            owner: vox_lib::core::state::InteractionOwner::Assistant,
            llm_tx: Some(self.llm_tx.clone()),
            tts_tx: Some(self.tts_tx.clone()),
            provider: None,
            db: Arc::clone(&self.state.db),
            pipeline_tx: Some(self.pipeline_tx.clone()),
            accumulator: Arc::clone(&self.state.pipeline_accumulator),
            pending_synthesis_jobs: Arc::clone(&self.state.pipeline.pending_tts_jobs),
            emitter: Arc::clone(&self.sink) as Arc<dyn EventSink>,
            routing_ctx: vox_lib::pipeline::RoutingContext::from_app_state(&self.state),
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
        expected: vox_lib::core::state::InteractionState,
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
            let _ = tx.send(vox_lib::persistence::PersistenceEvent::Shutdown);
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

impl vox_lib::harness::ToolDefinition for BarrierTraceTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self, _: vox_lib::core::events::PipelineMode) -> &str {
        "Deterministic test barrier tool"
    }

    fn parameters_schema(&self, _: vox_lib::core::events::PipelineMode) -> serde_json::Value {
        serde_json::json!({})
    }

    fn execute<'a>(
        &'a self,
        _mode: vox_lib::core::events::PipelineMode,
        _args: serde_json::Value,
        _ctx: &'a vox_lib::harness::ToolExecutionContext,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<vox_lib::harness::ToolResult, vox_lib::harness::ToolError>,
    > {
        use futures_util::future::FutureExt;
        async move {
            self.trace.lock().push(format!("start:{}", self.name));
            if let Some(ref b) = self.barrier {
                tokio::time::timeout(std::time::Duration::from_secs(2), b.wait())
                    .await
                    .map_err(|_| vox_lib::harness::ToolError::Timeout)?;
            }
            for _ in 0..self.post_barrier_yields {
                tokio::task::yield_now().await;
            }
            self.trace.lock().push(format!("end:{}", self.name));
            Ok(vox_lib::harness::ToolResult::new(format!(
                "done:{}",
                self.name
            )))
        }
        .boxed()
    }
}
