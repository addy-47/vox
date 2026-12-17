use std::{
    fmt::{Display, Formatter, Result},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::Sender,
        Arc, RwLock,
    },
};

use crossbeam_channel::Sender as CrossbeamSender;
use parking_lot::{Mutex as ParkingMutex, RwLock as ParkingRwLock};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as TokioMutex, RwLock as TokioRwLock};
use tracing_appender::non_blocking::WorkerGuard;

use crate::{
    config::VoxSettings,
    core::{
        events::{AlertSink, EventSink, HotkeyDriver, IpcEvent, PipelineMode, VoxEvent},
        metrics::TurnMetricsCollector,
    },
    harness::{
        tools::{
            file_lock::FileLockRegistry,
            web_search::{default_engines, VoxEmbedder, DEFAULT_MIN_SCORE},
        },
        Harness,
    },
    monitoring::snapshots::MonitoringState,
    persistence::{PersistenceEvent, VoxDb},
    pipeline::{
        assistant::TurnAccumulator,
        dictation::{DictationInteractionMode, DictationOutputMode},
    },
    services::{
        llm::LlmProvider,
        notifications::lifecycle::DictationFeedbackActor,
        realtime::RealtimeActor,
        remote::{
            audio::{NetworkAudioIngestor, NetworkAudioSink},
            security::{PairingCoordinator, PairingPrompt, TrustStore},
            session::{RemoteLinkState, RemoteSessionManager, SessionRole, StateChangeCallback},
        },
        tasks::BackgroundTaskManager,
    },
    setup::{manifest::VoxManifest, model_manager::ModelManager},
};
pub use crate::{
    core::engine::VoxEngine, monitoring::telemetry::TelemetryState, pipeline::PipelineAtomics,
    services::memory::MemoryAppState,
};

/// Pending inbound pairing request awaiting host user approval.
pub struct PendingPairingState {
    pub device_id: String,
    pub display_name: String,
    pub prompt: PairingPrompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppWindow {
    Main,
    Halo,
    Wizard,
}

impl AppWindow {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Halo => "halo",
            Self::Wizard => "wizard",
        }
    }
}

impl AsRef<str> for AppWindow {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Display for AppWindow {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum InteractionOwner {
    Dictation = 0,
    Assistant = 1,
}

impl From<u32> for InteractionOwner {
    fn from(v: u32) -> Self {
        match v {
            1 => InteractionOwner::Assistant,
            _ => InteractionOwner::Dictation,
        }
    }
}

impl From<InteractionOwner> for u32 {
    fn from(owner: InteractionOwner) -> Self {
        owner as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum RuntimeStatus {
    Initializing,
    Ready,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u32)]
pub enum InteractionState {
    Idle = 0,
    Ready = 1,
    Listening = 2,
    Thinking = 3,
    Speaking = 4,
    Paused = 5,
    Error = 6,
    Sleeping = 7,
    Working = 8,
    AwaitingInput = 9,
}

impl InteractionState {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Ready => "Ready",
            Self::Listening => "Listening",
            Self::Thinking => "Thinking",
            Self::Speaking => "Speaking",
            Self::Paused => "Paused",
            Self::Error => "Error",
            Self::Sleeping => "Sleeping",
            Self::Working => "Working",
            Self::AwaitingInput => "AwaitingInput",
        }
    }
}
impl From<u32> for InteractionState {
    fn from(v: u32) -> Self {
        match v {
            1 => InteractionState::Ready,
            2 => InteractionState::Listening,
            3 => InteractionState::Thinking,
            4 => InteractionState::Speaking,
            5 => InteractionState::Paused,
            6 => InteractionState::Error,
            7 => InteractionState::Sleeping,
            8 => InteractionState::Working,
            9 => InteractionState::AwaitingInput,
            _ => InteractionState::Idle,
        }
    }
}

impl From<InteractionState> for u32 {
    fn from(state: InteractionState) -> Self {
        state as u32
    }
}

/// Non-blocking synchronous engine channel handles reachable from the router
/// thread without acquiring the async engine mutex (RULE-DICT-04A).
#[derive(Clone)]
pub struct SyncEngineChannels {
    pub vad_tx: Sender<crate::services::vad::VadCommand>,
    pub stt_tx: Sender<crate::services::stt::SttCommand>,
}

/// Host ports and boot plumbing injected into `AppState` by the shell.
pub struct AppStatePorts {
    pub event_sink: Arc<dyn EventSink>,
    pub alert_sink: Arc<dyn AlertSink>,
    pub runtime_handle: tokio::runtime::Handle,
    pub hotkey_driver: Arc<dyn HotkeyDriver>,
    pub paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    pub dictation_surface: crate::core::runtime::DictationFeedbackSurface,
}

pub struct AppState {
    pub engine: Arc<TokioMutex<Option<VoxEngine>>>,
    pub sync_engine_channels: ParkingMutex<Option<SyncEngineChannels>>,
    pub dictation_feedback: Arc<DictationFeedbackActor>,
    pub realtime_engine: TokioMutex<Option<RealtimeActor>>,
    pub owner: Arc<AtomicU32>,
    pub hud_visible: Arc<AtomicBool>,
    /// True when the user manually paused the mic via the pill's Mic button so
    /// `PttStop` keeps the pill open until `PttToggle` or explicit close.
    pub hud_pinned_by_pill: Arc<AtomicBool>,
    pub local_agreement:
        Arc<ParkingMutex<crate::services::dictation::local_agreement::LocalAgreementTracker>>,
    pub memory: MemoryAppState,
    pub settings: Arc<std::sync::RwLock<VoxSettings>>,
    pub pipeline: PipelineAtomics,
    pub save_debounce: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    pub _log_guard: Option<WorkerGuard>,
    pub telemetry: Arc<TelemetryState>,
    pub dictation_last_transcript: ParkingMutex<Option<String>>,
    /// Pre-override dictation trio (enabled, interaction mode, output
    /// mode) recorded by boot when an ephemeral `BootOverride` is
    /// applied; `None` when no override was applied. Persisted settings
    /// snapshots scrub the trio back to these values (RULE-CLI-07).
    pub pre_override_dictation:
        ParkingMutex<Option<(bool, DictationInteractionMode, DictationOutputMode)>>,
    pub conversation_id: Arc<AtomicU64>,
    pub runtime_status: Arc<AtomicU32>,
    pub main_window_destroyed: Arc<AtomicBool>,
    pub main_visible: Arc<AtomicBool>,
    pub wizard_visible: Arc<AtomicBool>,
    pub persist_tx: ParkingMutex<Option<CrossbeamSender<PersistenceEvent>>>,
    pub dropped_persistence_events: Arc<AtomicU64>,
    pub monitoring: Arc<MonitoringState>,
    pub model_manager: Arc<ModelManager>,
    pub manifest: Arc<TokioRwLock<Option<VoxManifest>>>,
    pub cpu_governor: ParkingMutex<String>,
    pub cpu_governor_optimal: Arc<AtomicBool>,
    pub setup_running: Arc<TokioMutex<bool>>,
    pub harness: Arc<ParkingMutex<Option<Harness>>>,
    pub llm_provider: Arc<ParkingRwLock<Option<Arc<dyn LlmProvider>>>>,
    pub event_tx: ParkingMutex<Option<Sender<VoxEvent>>>,
    pub pipeline_accumulator: Arc<ParkingMutex<TurnAccumulator>>,
    pub turn_metrics: Arc<TurnMetricsCollector>,
    pub db: Arc<VoxDb>,
    pub restart_requested: Arc<AtomicBool>,
    pub restart_runner: Arc<AtomicBool>,
    pub worker_warmup_claimed: Arc<AtomicBool>,
    pub restart_in_flight: Arc<AtomicBool>,
    pub ingestion_cancel: Arc<ParkingMutex<Option<tokio_util::sync::CancellationToken>>>,
    pub compaction_lock: Arc<TokioMutex<()>>,
    pub nexus_search: Arc<nexus::NexusSearch>,
    pub remote_manager: Arc<RemoteSessionManager>,
    pub remote_audio_ingestor:
        Arc<ParkingMutex<Option<Arc<dyn NetworkAudioIngestor + Send + Sync>>>>,
    pub pairing_coordinator: Arc<PairingCoordinator>,
    pub pending_pairing: Arc<ParkingMutex<Option<PendingPairingState>>>,
    pub trust_store: Arc<TrustStore>,
    pub tasks: Arc<BackgroundTaskManager>,
    pub file_locks: Arc<FileLockRegistry>,
    pub event_sink: Arc<dyn EventSink>,
    pub alert_sink: Arc<dyn AlertSink>,
    pub runtime_handle: tokio::runtime::Handle,
    pub hotkey_driver: Arc<dyn HotkeyDriver>,
    pub paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
}

impl AppState {
    pub(crate) fn new(
        ports: AppStatePorts,
        remote_manager: Arc<RemoteSessionManager>,
        trust_store: Arc<TrustStore>,
        engine: Arc<TokioMutex<Option<VoxEngine>>>,
        log_guard: Option<WorkerGuard>,
        telemetry: Arc<TelemetryState>,
        db: Arc<VoxDb>,
    ) -> Self {
        let AppStatePorts {
            event_sink,
            alert_sink,
            runtime_handle,
            hotkey_driver,
            paths,
            dictation_surface,
        } = ports;
        let settings = VoxSettings::load(&paths);
        telemetry
            .is_private_mode
            .store(settings.memory.private_mode, Ordering::Relaxed);

        let model_manager = Arc::new(ModelManager::new(
            Arc::clone(&event_sink),
            runtime_handle.clone(),
        ));
        let manifest = Arc::new(TokioRwLock::new(None));
        let settings_arc = Arc::new(RwLock::new(settings.clone()));
        let dictation_feedback = DictationFeedbackActor::spawn(
            Arc::clone(&settings_arc),
            Arc::clone(&event_sink),
            Arc::clone(&alert_sink),
            Arc::clone(&db),
            dictation_surface,
            runtime_handle.clone(),
        );

        Self {
            engine,
            sync_engine_channels: ParkingMutex::new(None),
            dictation_feedback,
            realtime_engine: TokioMutex::new(None),
            owner: Arc::new(AtomicU32::new(InteractionOwner::Dictation as u32)),
            hud_visible: Arc::new(AtomicBool::new(false)),
            hud_pinned_by_pill: Arc::new(AtomicBool::new(false)),
            local_agreement: Arc::new(ParkingMutex::new(
                crate::services::dictation::local_agreement::LocalAgreementTracker::default(),
            )),
            memory: MemoryAppState::new(),
            settings: settings_arc,
            pipeline: PipelineAtomics::new(settings.dictation.enabled),
            save_debounce: TokioMutex::new(None),
            _log_guard: log_guard,
            telemetry: Arc::clone(&telemetry),
            dictation_last_transcript: ParkingMutex::new(None),
            pre_override_dictation: ParkingMutex::new(None),
            conversation_id: Arc::new(AtomicU64::new(0)),
            runtime_status: Arc::new(AtomicU32::new(RuntimeStatus::Initializing as u32)),
            main_window_destroyed: Arc::new(AtomicBool::new(false)),
            main_visible: Arc::new(AtomicBool::new(false)),
            wizard_visible: Arc::new(AtomicBool::new(false)),
            persist_tx: ParkingMutex::new(None),
            dropped_persistence_events: Arc::new(AtomicU64::new(0)),
            monitoring: Arc::new(MonitoringState::new()),
            model_manager,
            manifest,
            cpu_governor: ParkingMutex::new("ondemand".into()),
            cpu_governor_optimal: Arc::new(AtomicBool::new(true)),
            setup_running: Arc::new(TokioMutex::new(false)),
            harness: Arc::new(ParkingMutex::new(None)),
            llm_provider: Arc::new(ParkingRwLock::new(None)),
            event_tx: ParkingMutex::new(None),
            pipeline_accumulator: Arc::new(ParkingMutex::new(TurnAccumulator::new())),
            turn_metrics: Arc::new(TurnMetricsCollector::new()),
            db: db.clone(),
            restart_requested: Arc::new(AtomicBool::new(false)),
            restart_runner: Arc::new(AtomicBool::new(false)),
            worker_warmup_claimed: Arc::new(AtomicBool::new(false)),
            restart_in_flight: Arc::new(AtomicBool::new(false)),
            ingestion_cancel: Arc::new(ParkingMutex::new(None)),
            compaction_lock: Arc::new(TokioMutex::new(())),
            nexus_search: {
                let fanout_policy = nexus::model::FanoutPolicy {
                    min_reporting_engines: 2,
                    min_distinct_domains: 2,
                    min_candidate_hits: 4,
                    max_fanout_deadline_ms: 2200,
                };
                // B1: min_score must be explicit here — WebSearchState::new is no
                // longer on the execution path, so the AppState singleton is the
                // only live RankingPolicy. Relying on ..Default::default() would
                // silently disable the relevance floor if the crate default moves.
                let ranking_policy = nexus::model::RankingPolicy {
                    two_stage_reranking: true,
                    min_score: DEFAULT_MIN_SCORE,
                    ..Default::default()
                };
                Arc::new(
                    nexus::NexusSearch::builder()
                        .with_engines(default_engines())
                        .with_fanout_policy(fanout_policy)
                        .with_ranking_policy(ranking_policy)
                        .with_fetch_concurrency(5)
                        .with_embedder(Arc::new(VoxEmbedder::new(Arc::clone(&paths))))
                        .build()
                        .expect("Failed to initialize NexusSearch client"),
                )
            },
            remote_manager,
            remote_audio_ingestor: Arc::new(ParkingMutex::new(None)),
            pairing_coordinator: Arc::new(PairingCoordinator::new()),
            pending_pairing: Arc::new(ParkingMutex::new(None)),
            trust_store,
            tasks: Arc::new(BackgroundTaskManager::new(db.clone(), None)),
            file_locks: Arc::new(FileLockRegistry::new()),
            event_sink,
            alert_sink,
            runtime_handle,
            hotkey_driver,
            paths,
        }
    }

    /// Returns cloned synchronous engine channels when the engine is running.
    pub fn sync_engine_channels(&self) -> Option<SyncEngineChannels> {
        self.sync_engine_channels.lock().clone()
    }

    /// Live settings snapshot safe to persist: when a boot override was
    /// recorded, the ephemeral dictation trio is restored to its
    /// pre-override values so it can never reach `settings.jsonc`
    /// (RULE-CLI-07). No record means a plain live clone — GUI dictation
    /// changes persist exactly as before.
    pub fn scrubbed_settings_snapshot(&self) -> VoxSettings {
        let mut snapshot = self
            .settings
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some((enabled, interaction_mode, output_mode)) = *self.pre_override_dictation.lock()
        {
            snapshot.dictation.enabled = enabled;
            snapshot.dictation.interaction_mode = interaction_mode;
            snapshot.dictation.output_mode = output_mode;
        }
        snapshot
    }

    /// Dynamically resolves the base system prompt according to active pipeline mode.
    pub fn resolve_base_prompt(&self) -> String {
        let settings = self.settings.read().unwrap_or_else(|p| p.into_inner());
        match settings.interaction.pipeline_mode {
            PipelineMode::Modular => settings.persona.modular_prompt.clone(),
            PipelineMode::Realtime => settings.persona.realtime_prompt.clone(),
        }
    }
}

/// Builds the remote session manager with its state-change callback wired
/// to the injected ports. Extracted from `AppState::new` in E4 so boot owns
/// construction order (E5 wraps this with the CoreEventBus).
pub(crate) fn build_remote_manager(
    trust_store: Arc<TrustStore>,
    db: Arc<VoxDb>,
    event_sink: Arc<dyn EventSink>,
    runtime_handle: tokio::runtime::Handle,
    engine: Arc<TokioMutex<Option<VoxEngine>>>,
    accepts_controllers: bool,
) -> Arc<RemoteSessionManager> {
    // The engine slot and the manager's audio-link slot are pre-built
    // shared Arcs: the state-change callback captures clones of both
    // before the manager exists in shared form, so no handle
    // re-resolution is needed (B0-P4 two-step wiring).
    let session_role = if cfg!(desktop) {
        SessionRole::Host
    } else {
        SessionRole::Controller
    };

    let mut manager = RemoteSessionManager::new(session_role);
    manager.set_db(Arc::clone(&db));
    let audio_link_slot = manager.audio_link_slot();
    {
        let event_sink_cb = Arc::clone(&event_sink);
        let handle_cb = runtime_handle.clone();
        let engine_cb = Arc::clone(&engine);
        let on_state_change: StateChangeCallback = Arc::new(move |state, peer| {
            let dto = state.to_dto(
                peer.map(|p| p.device_id.as_str()),
                peer.map(|p| p.display_name.as_str()),
            );
            let _ = event_sink_cb.emit(IpcEvent::RemoteStateChanged(dto));

            // Hot-swap audio capture and sink on remote connect/disconnect (US-RC-02).
            let new_state = state.clone();
            let engine_cb_spawn = Arc::clone(&engine_cb);
            let audio_link_slot_spawn = Arc::clone(&audio_link_slot);
            handle_cb.spawn(async move {
                let mut lock = engine_cb_spawn.lock().await;
                if let Some(ref mut engine) = *lock {
                    if new_state == RemoteLinkState::Connected {
                        let sink = Arc::new(NetworkAudioSink::new(
                            audio_link_slot_spawn,
                            Arc::new(std::sync::atomic::AtomicU64::new(1)),
                        ));
                        engine.playback_engine.set_remote_sink(Some(sink));
                        let _ = engine.audio_stream.pause();
                    } else if new_state == RemoteLinkState::Paired
                        || new_state == RemoteLinkState::Unpaired
                    {
                        engine.playback_engine.set_remote_sink(None);
                        let _ = engine.audio_stream.start();
                    }
                }
            });
        });
        manager.on_state_change = Some(on_state_change);
    }

    let manager = Arc::new(manager);
    manager.set_trust_store(Arc::clone(&trust_store));

    if session_role == SessionRole::Host && !accepts_controllers {
        manager.set_state(RemoteLinkState::Disabled);
    }

    manager
}
