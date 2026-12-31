use std::{
    fs::File,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64},
        Arc,
    },
    time::{Duration, Instant},
};

use tokio::sync::Notify;
use tracing_appender::non_blocking::WorkerGuard;

use crate::{
    core::{
        bus::CoreEventBus,
        events::{AlertSink, EventSink, HotkeyDriver},
        state::{build_remote_manager, AppState, AppStatePorts},
    },
    monitoring::{
        telemetry::{spawn_system_monitor, spawn_telemetry_emitter, TelemetryState},
        TelemetryAggregator, TelemetryAggregatorHandles,
    },
    persistence::{schema, worker::spawn_persistence_worker_with_handle, VoxDb},
    pipeline::dictation::{DictationInteractionMode, DictationOutputMode},
    utils::{logging, paths::VoxPaths},
};

/// Which slice of the runtime to boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeProfile {
    /// Full voice host: engine, hotkeys, monitoring, remote listener.
    VoiceHost,
    /// Text-only agent surface: DB, persistence, memory, tasks. No audio
    /// engine, router, hotkey, catalog, or remote listener threads start;
    /// the telemetry aggregator thread (`build_telemetry_state`) runs in
    /// both profiles. The harness stays `None` until first turn (lazy,
    /// existing AppState semantics).
    HeadlessTextAgent,
}

/// Which surface receives dictation lifecycle feedback. Injected by the
/// shell at boot; never derived from `RuntimeProfile` (GUI and CLI both
/// boot `VoiceHost`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationFeedbackSurface {
    /// GUI: feedback only via the Halo/GNOME pill; zero OS dictation toasts.
    Halo,
    /// Headless CLI: replaceable OS notification cards.
    OsCard,
}

/// Host admission mode (RULE-ARCH-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMode {
    /// Own the machine: instance lock, stale-socket sweep, `vox.sock`.
    Exclusive,
    /// Attach alongside a live host: no lock, no sweep, no socket bind.
    Client,
}

/// Boot failure. `ExclusiveLockHeld` is the fail-closed duplicate-host path.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("another Vox instance already holds the exclusive lock ({0})")]
    ExclusiveLockHeld(PathBuf),
    #[error("runtime directory io failed: {0}")]
    RuntimeDir(String),
    #[error("database open failed: {0}")]
    DatabaseOpen(String),
    #[error("database migration failed: {0}")]
    DatabaseMigration(String),
}

/// Host ports plus boot plumbing injected by the shell (RULE-ARCH-03).
pub struct VoxPorts {
    pub event_sink: Arc<dyn EventSink>,
    pub alert_sink: Arc<dyn AlertSink>,
    pub hotkey_driver: Arc<dyn HotkeyDriver>,
    pub runtime_handle: tokio::runtime::Handle,
    pub paths: Arc<VoxPaths>,
    pub dictation_surface: DictationFeedbackSurface,
}

/// Ephemeral dictation override for one boot (RULE-CLI-07): applied in
/// memory only, never persisted. `None` fields keep the settings values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BootOverride {
    pub dictation_arm: Option<bool>,
    pub dictation_interaction_mode: Option<DictationInteractionMode>,
    pub dictation_output_mode: Option<DictationOutputMode>,
}

/// Advisory pid-file lock held for the runtime's lifetime (Exclusive mode).
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    fn try_acquire(paths: &VoxPaths) -> Result<Self, BootError> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&paths.pid)
            .map_err(|e| BootError::RuntimeDir(e.to_string()))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                log::warn!("[Boot] Exclusive lock already held at {:?}", paths.pid);
                Err(BootError::ExclusiveLockHeld(paths.pid.clone()))
            }
            Err(e) => Err(BootError::RuntimeDir(e.to_string())),
        }
    }
}

/// A booted core runtime. Owns the state, the instance lock (Exclusive
/// mode), and the log guard for the process lifetime.
pub struct VoxRuntime {
    state: Arc<AppState>,
    _lock: Option<InstanceLock>,
    _log_guard: Option<WorkerGuard>,
    shutdown_signal: Arc<Notify>,
    _control_abort: Option<tokio::task::AbortHandle>,
    _persistence_worker: Option<std::thread::JoinHandle<()>>,
}

impl VoxRuntime {
    /// Boots the core synchronously in the documented order: dirs +
    /// legacy migrate → Exclusive lock → stale-socket sweep (Exclusive
    /// only) → logging init → DB open + migrations → persistence worker
    /// → remote manager → state → profile spawns. The boot override is
    /// applied in memory right after state construction, before any
    /// profile spawn reads dictation settings; it is never persisted.
    pub fn boot(
        profile: RuntimeProfile,
        mode: HostMode,
        ports: VoxPorts,
        boot_override: BootOverride,
    ) -> Result<Self, BootError> {
        let paths = Arc::clone(&ports.paths);
        paths
            .ensure_dirs()
            .map_err(|e| BootError::RuntimeDir(e.to_string()))?;
        // Legacy-layout migration is a write; Client mode is attach-only
        // and must not mutate a live Exclusive host's tree.
        if matches!(mode, HostMode::Exclusive) {
            crate::utils::paths::migrate_legacy_layout(&paths.root);
        }

        let lock = match mode {
            HostMode::Exclusive => {
                let lock = InstanceLock::try_acquire(&paths)?;
                paths.sweep_stale_sockets();
                Some(lock)
            }
            HostMode::Client => None,
        };

        let log_guard = logging::init(paths.logs_dir());
        let telemetry_state = build_telemetry_state();

        let vox_db = ports
            .runtime_handle
            .block_on(VoxDb::open(&paths.db))
            .map_err(|e| BootError::DatabaseOpen(e.to_string()))?;
        let migration_conn = vox_db
            .connect()
            .map_err(|e| BootError::DatabaseOpen(e.to_string()))?;
        ports
            .runtime_handle
            .block_on(schema::run_migrations(&migration_conn, &paths))
            .map_err(|e| BootError::DatabaseMigration(e.to_string()))?;
        let db = Arc::new(vox_db);

        let (persist_tx, persistence_handle) = spawn_persistence_worker_with_handle(
            ports.runtime_handle.clone(),
            Arc::clone(&paths),
            Arc::clone(&db),
            Arc::clone(&telemetry_state.is_db_healthy),
            Arc::clone(&telemetry_state.latest_persistence_rate),
            Arc::clone(&telemetry_state.is_private_mode),
        );

        let settings_snapshot = crate::config::VoxSettings::load(&paths);
        let accepts_controllers = settings_snapshot.remote.accepts_controllers;
        let trust_store = Arc::new(crate::services::remote::security::TrustStore::new());
        let engine = Arc::new(tokio::sync::Mutex::new(None));
        let remote_manager = build_remote_manager(
            Arc::clone(&trust_store),
            Arc::clone(&db),
            Arc::clone(&ports.event_sink),
            ports.runtime_handle.clone(),
            engine.clone(),
            accepts_controllers,
        );

        let event_bus: Arc<dyn EventSink> = Arc::new(CoreEventBus::new(
            Arc::clone(&ports.event_sink),
            Arc::clone(&remote_manager),
        ));
        let mut app_state = AppState::new(
            AppStatePorts {
                event_sink: event_bus,
                alert_sink: ports.alert_sink.clone(),
                runtime_handle: ports.runtime_handle.clone(),
                hotkey_driver: Arc::clone(&ports.hotkey_driver),
                paths: Arc::clone(&paths),
                dictation_surface: ports.dictation_surface,
            },
            remote_manager,
            trust_store,
            engine,
            None,
            Arc::clone(&telemetry_state),
            Arc::clone(&db),
        );
        app_state.persist_tx = parking_lot::Mutex::new(Some(persist_tx));
        let state = Arc::new(app_state);

        apply_boot_override(&state, &boot_override);
        let shutdown_signal = Arc::new(Notify::new());
        let mut control_abort: Option<tokio::task::AbortHandle> = None;

        if profile == RuntimeProfile::VoiceHost {
            // Passive dictation auto-launches the engine at boot from
            // effective (post-override) settings; failure is warn-only.
            // The dictation atomic itself is armed at construction
            // (AppState::new from loaded settings, adjusted only by
            // apply_boot_override) — no boot transition patch. PTT keeps
            // zero-idle-RAM (engine boots on first press).
            let (dictation_enabled, interaction_mode) = {
                let s = state.settings.read().unwrap_or_else(|p| p.into_inner());
                (s.dictation.enabled, s.dictation.interaction_mode)
            };
            if dictation_enabled && interaction_mode == DictationInteractionMode::Passive {
                let state_for_launch = Arc::clone(&state);
                ports.runtime_handle.spawn(async move {
                    if let Err(e) =
                        crate::commands::pipeline::launch_engine(&state_for_launch).await
                    {
                        log::warn!(
                            "[BOOTSTRAP] Passive dictation engine auto-launch failed: {}",
                            e
                        );
                    }
                });
            }
            crate::services::llm::catalog::load_local_baseline_cache(&paths);
            crate::services::llm::catalog::spawn_catalog_sync(
                ports.runtime_handle.clone(),
                Arc::clone(&paths),
            );
            crate::setup::manager_ops::spawn_ensure_model_present(
                Arc::clone(&state),
                "smart_turn",
            );
            crate::pipeline::spawn_dictation_idle_monitor(Arc::clone(&state));
            crate::monitoring::spawn_monitoring_collector(Arc::clone(&state));
            spawn_system_monitor(Arc::clone(&state));
            spawn_telemetry_emitter(Arc::clone(&state));
            if let Ok(conn) = state.db.connect() {
                ports.runtime_handle.spawn(async move {
                    let _ = crate::persistence::queue::reconcile_crashed_queue_on_boot(&conn).await;
                });
            }
            crate::services::memory::ingestion::sweep::spawn_ingestion_sweep(
                Arc::clone(&state),
                None,
            );
            let is_daily_cadence = state
                .settings
                .read()
                .map(|s| s.memory.consolidation_cadence == "daily")
                .unwrap_or(false);
            if is_daily_cadence {
                crate::services::memory::scheduler::spawn_consolidation_scheduler(Arc::clone(
                    &state,
                ));
            }
            {
                let state_for_hydrate = Arc::clone(&state);
                ports.runtime_handle.spawn(async move {
                    let accepts = state_for_hydrate
                        .settings
                        .read()
                        .map(|s| s.remote.accepts_controllers)
                        .unwrap_or(false);
                    let remote_mgr = &state_for_hydrate.remote_manager;
                    if remote_mgr.role() == crate::services::remote::session::SessionRole::Host
                        && !accepts
                    {
                        remote_mgr.set_peer_identity(None);
                        remote_mgr
                            .set_state(crate::services::remote::session::RemoteLinkState::Disabled);
                        return;
                    }
                    remote_mgr.hydrate_from_db(&state_for_hydrate.db).await;
                });
            }
            {
                let state_for_pause = Arc::clone(&state);
                state.remote_manager.set_pause_session_fn(Arc::new(move || {
                    let state = Arc::clone(&state_for_pause);
                    if state.pipeline.state() != crate::core::state::InteractionState::Idle {
                        let event_tx = state.event_tx.lock().clone();
                        if let Some(tx) = event_tx {
                            let _ = tx.send(crate::core::events::VoxEvent::PauseSession);
                        }
                    }
                }));
            }
            {
                state.remote_manager.set_gateway(Arc::new(
                    crate::services::remote::control::gateway::RemoteCommandGateway::new(
                        Arc::clone(&state),
                    ),
                ));
                // Host listener binds a network socket: Exclusive only
                // (RULE-ARCH-10), inside the VoiceHost profile (D8/E6).
                if mode == HostMode::Exclusive {
                    crate::services::remote::session::spawn_host_listener(Arc::clone(&state));
                }
            }
            // Exclusive arm: dictation hotkey listener (only when dictation
            // is armed in memory, settings or override) plus the control
            // server, which binds independent of dictation state so
            // status/shutdown work while dictation is Idle (RULE-CLI-08).
            // Client mode must never touch the socket (RULE-ARCH-10).
            if mode == HostMode::Exclusive {
                let (dictation_enabled, hotkey) = {
                    let s = state.settings.read().unwrap_or_else(|p| {
                        log::warn!("[BOOTSTRAP] Settings RwLock poisoned; recovering inner state.");
                        p.into_inner()
                    });
                    (s.dictation.enabled, s.dictation.hotkey.clone())
                };
                let mut hotkey_tx = None;
                if dictation_enabled {
                    match crate::services::dictation::init_dictation_hotkey_listener(
                        Arc::clone(&state),
                        &hotkey,
                        ports.runtime_handle.clone(),
                        Arc::clone(&ports.hotkey_driver),
                    ) {
                        Ok(tx) => hotkey_tx = Some(tx),
                        Err(e) => {
                            log::warn!(
                                "[BOOTSTRAP] Could not register global dictation hotkey: {:?}",
                                e
                            );
                        }
                    }
                }
                let control_handle =
                    ports
                        .runtime_handle
                        .spawn(crate::core::control::run_control_server(
                            paths.socket.clone(),
                            Arc::clone(&state),
                            hotkey_tx,
                            Arc::clone(&shutdown_signal),
                        ));
                control_abort = Some(control_handle.abort_handle());
            }
        }

        Ok(Self {
            state,
            _lock: lock,
            _log_guard: Some(log_guard),
            shutdown_signal,
            _control_abort: control_abort,
            _persistence_worker: Some(persistence_handle),
        })
    }

    pub fn state(&self) -> &Arc<AppState> {
        &self.state
    }

    /// Signal fired by the control server's `shutdown` RPC after the
    /// reply is written, so the hosting shell can run teardown itself.
    pub fn shutdown_signal(&self) -> Arc<Notify> {
        Arc::clone(&self.shutdown_signal)
    }

    /// Graceful teardown in RULE-CLI-11 order: flush the pending
    /// debounced settings save, stop capture/engine, shut down managed
    /// sidecars, drain the persistence worker, abort the control
    /// server, unlink `vox.sock`, then release the instance lock by
    /// drop. Must be called from a blocking (non-runtime) thread: it
    /// block_on's the runtime handle, like `boot`.
    pub fn shutdown(self) {
        let state = Arc::clone(&self.state);

        let pending_save = state
            .runtime_handle
            .block_on(async { state.save_debounce.lock().await.take() });
        let override_recorded = state.pre_override_dictation.lock().is_some();
        if override_recorded {
            // An ephemeral override is live in memory: abort any pending
            // debounced save and persist the scrubbed snapshot instead,
            // mirroring the GUI Exit flush (abort + synchronous save).
            // Debounced/direct saves during the run already scrub at
            // snapshot time via `scrubbed_settings_snapshot`.
            if let Some(handle) = pending_save {
                handle.abort();
            }
            let snapshot = state.scrubbed_settings_snapshot();
            if let Err(e) = snapshot.save(&state.paths) {
                log::warn!("[Shutdown] Scrubbed settings flush failed: {}", e);
            } else {
                log::info!("[Shutdown] Scrubbed settings flush completed");
            }
        } else if let Some(handle) = pending_save {
            let _ = state.runtime_handle.block_on(handle);
            log::info!("[Shutdown] Pending settings save flushed");
        }

        if let Err(e) = crate::core::engine::stop_audio_engine_sync(&state) {
            log::warn!("[Shutdown] Audio engine stop failed: {}", e);
        }

        crate::services::sidecar::global_sidecar_supervisor().shutdown_all();

        // Engine stop already sends PersistenceEvent::Shutdown when an
        // engine was running; drain the worker here when it never was.
        let persist_tx = state.persist_tx.lock().take();
        if let Some(tx) = persist_tx {
            let _ = tx.send(crate::persistence::PersistenceEvent::Shutdown);
        }
        // Bounded join proof: poll is_finished up to 5s, never block
        // forever on a wedged worker (handle drops detached on timeout).
        if let Some(handle) = &self._persistence_worker {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if handle.is_finished() {
                log::info!("[Shutdown] Persistence worker exited (drain proven)");
            } else {
                log::warn!("[Shutdown] Persistence worker did not exit within 5s; detaching");
            }
        }

        if let Some(abort) = &self._control_abort {
            abort.abort();
        }
        let _ = std::fs::remove_file(&state.paths.socket);
        self.shutdown_signal.notify_one();

        log::info!("[Shutdown] VoxRuntime teardown complete");
        // Remaining fields drop here in declaration order; the instance
        // lock releases last by drop.
    }
}

/// Applies the ephemeral dictation override to in-memory settings only
/// (RULE-CLI-07). Never calls `save`: a later settings command may
/// persist the then-current snapshot, but boot/shutdown alone must
/// leave the settings file byte-identical.
fn apply_boot_override(state: &Arc<AppState>, boot_override: &BootOverride) {
    if boot_override.dictation_arm.is_none()
        && boot_override.dictation_interaction_mode.is_none()
        && boot_override.dictation_output_mode.is_none()
    {
        return;
    }
    let mut settings = state.settings.write().unwrap_or_else(|p| p.into_inner());
    let pre_override = (
        settings.dictation.enabled,
        settings.dictation.interaction_mode,
        settings.dictation.output_mode,
    );
    if let Some(arm) = boot_override.dictation_arm {
        settings.dictation.enabled = arm;
    }
    if let Some(mode) = boot_override.dictation_interaction_mode {
        settings.dictation.interaction_mode = mode;
    }
    if let Some(output) = boot_override.dictation_output_mode {
        settings.dictation.output_mode = output;
    }
    drop(settings);
    *state.pre_override_dictation.lock() = Some(pre_override);
    // The dictation atomic was initialized at construction from the
    // on-disk enabled flag; an explicit arm override is the only
    // post-construction adjuster. transition_dictation no-ops when the
    // target already matches, so a redundant arm emits no event.
    if let Some(arm) = boot_override.dictation_arm {
        let target = if arm {
            crate::core::state::InteractionState::Ready
        } else {
            crate::core::state::InteractionState::Idle
        };
        crate::pipeline::dictation::transition_dictation(target, state);
    }
    log::info!(
        "[Boot] Applied ephemeral dictation override arm={:?} mode={:?} output={:?}",
        boot_override.dictation_arm,
        boot_override.dictation_interaction_mode,
        boot_override.dictation_output_mode
    );
}

/// Builds the telemetry atomics + aggregator worker (moved verbatim
/// from the old shell boot sequence in E4).
fn build_telemetry_state() -> Arc<TelemetryState> {
    let latest_energy = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_vad_prob = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_low = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_mid = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_high = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_playback_energy = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_playback_low = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_playback_mid = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_playback_high = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_sys_cpu = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_sys_ram = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_vox_cpu = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_vox_ram = Arc::new(AtomicU32::new(0));
    let latest_stt_ms = Arc::new(AtomicU32::new(0));
    let latest_ttft_ms = Arc::new(AtomicU32::new(0));
    let latest_voice_latency_ms = Arc::new(AtomicU32::new(0));
    let latest_threads = Arc::new(AtomicU32::new(0));
    let latest_tts_rtf = Arc::new(AtomicU32::new(0f32.to_bits()));
    let latest_playback_start_ms = Arc::new(AtomicU32::new(0));
    let latest_persistence_rate = Arc::new(AtomicU32::new(0f32.to_bits()));
    let is_db_healthy = Arc::new(AtomicBool::new(true));
    let is_private_mode = Arc::new(AtomicBool::new(false));
    let dropped_telemetry_events = Arc::new(AtomicU64::new(0));

    let (telemetry_worker, telemetry_tx) = TelemetryAggregator::new(TelemetryAggregatorHandles {
        latest_energy: Arc::clone(&latest_energy),
        latest_vad_prob: Arc::clone(&latest_vad_prob),
        latest_low: Arc::clone(&latest_low),
        latest_mid: Arc::clone(&latest_mid),
        latest_high: Arc::clone(&latest_high),
        latest_sys_cpu: Arc::clone(&latest_sys_cpu),
        latest_sys_ram: Arc::clone(&latest_sys_ram),
        latest_vox_cpu: Arc::clone(&latest_vox_cpu),
        latest_vox_ram: Arc::clone(&latest_vox_ram),
        dropped_events: Arc::clone(&dropped_telemetry_events),
    });
    telemetry_worker.start();

    Arc::new(TelemetryState {
        telemetry_tx,
        latest_energy,
        latest_vad_prob,
        latest_low,
        latest_mid,
        latest_high,
        latest_playback_energy,
        latest_playback_low,
        latest_playback_mid,
        latest_playback_high,
        latest_sys_cpu,
        latest_sys_ram,
        latest_vox_cpu,
        latest_vox_ram,
        latest_stt_ms,
        latest_ttft_ms,
        latest_voice_latency_ms,
        latest_threads,
        latest_tts_rtf,
        latest_playback_start_ms,
        latest_persistence_rate,
        is_db_healthy,
        is_private_mode,
        dropped_telemetry_events,
    })
}
