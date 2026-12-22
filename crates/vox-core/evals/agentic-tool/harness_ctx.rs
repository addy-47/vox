//! ============================================================================
//! evals/agentic-tool/harness_ctx.rs — Isolated AppState, mock host ports and LLM worker wiring
//! ============================================================================
//! Category     : Evaluation
//! Component    : evals harness
//! Prerequisites: see evals/README.md
//! Execution    : cargo bench --bench agentic_tool_eval --release -- --help
//! Metrics      : see summary.md in the run directory
//! ============================================================================

use std::{
    path::PathBuf,
    sync::{atomic::Ordering::Relaxed, mpsc, Arc},
};

use anyhow::{anyhow, Context as _, Result};
use parking_lot::Mutex;
use serde::Serialize;
use vox_core::{
    core::{
        error::DictationError,
        events::{
            AlertSink, DeliveryOutcome, EventSink, HaloWindowAction, HotkeyAction, HotkeyDriver,
            IpcEvent, Severity, TransientAlert, VoxEvent,
        },
        state::{AppState, AppWindow},
    },
    harness::{chassis::Harness, TurnExecutionRequest, TurnOutcome},
    pipeline::{assistant::TurnAccumulator, RoutingContext},
    services::llm::{spawn_llm_worker, ConnectionConfig, LlmCommand, LlmProvider, RemoteTransport},
    utils::paths,
};

/// Eval-local capturing `EventSink`: eval assertions read tool outcomes and
/// `VoxEvent`s, not IPC, so events are only recorded, never routed.
pub struct EvalEventSink {
    pub emitted: Arc<Mutex<Vec<IpcEvent>>>,
}

impl EventSink for EvalEventSink {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        self.emitted.lock().push(event);
        Ok(())
    }

    fn emit_to(&self, _target: AppWindow, event: IpcEvent) -> Result<(), String> {
        self.emitted.lock().push(event);
        Ok(())
    }

    fn halo_window_action(&self, _action: HaloWindowAction) {}
}

struct EvalAlertSink;

impl AlertSink for EvalAlertSink {
    fn deliver_transient(&self, _alert: &TransientAlert<'_>) -> DeliveryOutcome {
        DeliveryOutcome::Shown
    }

    fn show_replaceable(
        &self,
        _title: &str,
        _message: &str,
        _severity: Severity,
        _duration_ms: u64,
    ) -> u32 {
        0
    }

    fn update_replaceable(
        &self,
        _server_id: u32,
        _title: &str,
        _message: &str,
        _severity: Severity,
        _duration_ms: u64,
    ) {
    }
}

/// Shared multi-thread eval runtime, replacing the deleted persistence
/// `get_tokio_handle()` global: leaked for the eval process lifetime so
/// spawned workers stay driven.
pub fn eval_runtime_handle() -> tokio::runtime::Handle {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("Failed to build shared eval runtime")
        })
        .handle()
        .clone()
}

struct EvalHotkeyDriver;

impl HotkeyDriver for EvalHotkeyDriver {
    fn register(
        &self,
        _shortcut_str: &str,
        _hotkey_tx: tokio::sync::mpsc::UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        Ok(())
    }
}

#[allow(dead_code)]
pub struct EvalHarnessContext {
    /// Booted runtime owning `state`; kept alive for the eval's lifetime.
    pub runtime: vox_core::core::runtime::VoxRuntime,
    pub state: Arc<AppState>,
    pub event_sink: Arc<EvalEventSink>,
    pub session_id: i64,
    pub run_id: String,
    pub results_dir: PathBuf,
    pub event_tx: mpsc::Sender<VoxEvent>,
    pub event_rx: Arc<Mutex<mpsc::Receiver<VoxEvent>>>,
    pub llm_tx: mpsc::Sender<LlmCommand>,
    pub llm_provider: Arc<dyn LlmProvider>,
    pub db: Arc<vox_core::persistence::VoxDb>,
    /// TTS settings, so the eval drives the same provider the app would.
    pub tts_settings: vox_core::services::tts::TtsSettings,
}

pub struct EvalConfig {
    pub eval_name: String,
    pub server_url: String,
    pub server_model: String,
    pub server_api_key: Option<String>,
    pub server_provider: Option<String>,
    pub context_window: u32,
}

impl EvalConfig {
    pub fn validate(&self) -> Result<()> {
        if self.server_url.trim().is_empty() {
            return Err(anyhow!("server_url cannot be empty"));
        }
        if self.server_model.trim().is_empty() {
            return Err(anyhow!("server_model cannot be empty"));
        }
        if self.context_window == 0 {
            return Err(anyhow!("context_window must be > 0"));
        }
        Ok(())
    }
}

pub async fn setup_isolated_eval_context(
    cfg: &EvalConfig,
    results_root: &std::path::Path,
) -> Result<EvalHarnessContext> {
    cfg.validate()?;

    let run_id = crate::common::reporting::generate_run_id();
    let results_dir = results_root.join(&cfg.eval_name).join(&run_id);
    std::fs::create_dir_all(&results_dir)
        .with_context(|| format!("Failed to create results dir {:?}", results_dir))?;

    // Boot root is the isolated results dir (DB + dirs under it). Seed the
    // real user config files when present so boot loads the same settings
    // snapshot the pre-boot harness loaded from the env-resolved root.
    if let Some(home) = dirs::home_dir() {
        let config_dir = results_dir.join("config");
        let _ = std::fs::create_dir_all(&config_dir);
        for name in ["settings.jsonc", "providers.jsonc", "agent.jsonc"] {
            let src = home.join(".vox").join("config").join(name);
            if src.exists() {
                let _ = std::fs::copy(&src, config_dir.join(name));
            }
        }
    }
    let eval_paths = Arc::new(paths::VoxPaths::resolve(
        paths::HostPathsConfig::from_app_data_dir(results_dir.clone()),
    ));

    let event_sink = Arc::new(EvalEventSink {
        emitted: Arc::new(Mutex::new(Vec::new())),
    });

    let vox_ports = vox_core::core::runtime::VoxPorts {
        event_sink: Arc::clone(&event_sink) as Arc<dyn EventSink>,
        alert_sink: Arc::new(EvalAlertSink) as Arc<dyn AlertSink>,
        runtime_handle: eval_runtime_handle(),
        hotkey_driver: Arc::new(EvalHotkeyDriver) as Arc<dyn HotkeyDriver>,
        paths: Arc::clone(&eval_paths),
        dictation_surface: vox_core::core::runtime::DictationFeedbackSurface::OsCard,
    };
    // Boot on a blocking thread: boot block_on's DB open/migrations, which
    // panics inside this async fn's runtime. Boot also spawns the
    // persistence worker (without it `persist_tx` stays `None` and
    // `ToolCallExecuted` events are silently dropped, leaving
    // `session_tool_calls` empty and the latency ledger blind).
    let runtime = tokio::task::spawn_blocking(move || {
        vox_core::core::runtime::VoxRuntime::boot(
            vox_core::core::runtime::RuntimeProfile::HeadlessTextAgent,
            vox_core::core::runtime::HostMode::Client,
            vox_ports,
            vox_core::core::runtime::BootOverride::default(),
        )
    })
    .await
    .map_err(|e| anyhow!("eval runtime boot task panicked: {e}"))?
    .map_err(|e| anyhow!("eval VoxRuntime boot failed: {e}"))?;
    let state = Arc::clone(runtime.state());
    let db = Arc::clone(&state.db);
    state.conversation_id.store(1, Relaxed);
    // Eval-scoped override only: boot syncs telemetry.is_private_mode
    // from the real user settings file, and a private_mode=true workstation would
    // silently drop every persistence event (empty tool_calls.json, blind latency
    // ledger). The eval measures the pipeline, so it opts out of privacy gating.
    state.telemetry.is_private_mode.store(false, Relaxed);

    let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();

    let conn_cfg = ConnectionConfig::new(
        &cfg.server_url,
        &cfg.server_model,
        cfg.server_api_key.as_deref(),
        cfg.server_provider.as_deref(),
    );
    let llm_provider: Arc<dyn LlmProvider> = Arc::new(RemoteTransport::new(conn_cfg));
    let (llm_tx, llm_rx) = mpsc::channel::<LlmCommand>();
    // `spawn_llm_worker` runs its `rx.recv()` loop INLINE on the caller's thread
    // (production wraps it in a dedicated thread at `llm/actor.rs:387-391`). Calling
    // it directly here would park a tokio worker forever, so mirror production.
    let worker_provider = Arc::clone(&llm_provider);
    std::thread::Builder::new()
        .name("eval-llm-worker".to_string())
        .spawn(move || spawn_llm_worker(llm_rx, worker_provider))
        .map_err(|e| anyhow!("Failed to spawn eval LLM worker thread: {e}"))?;

    let tts_settings = state
        .settings
        .read()
        .map_err(|e| anyhow!("Settings lock poisoned: {}", e))?
        .tts
        .clone();

    Ok(EvalHarnessContext {
        runtime,
        state,
        event_sink,
        session_id: 1,
        run_id,
        results_dir,
        event_tx,
        event_rx: Arc::new(Mutex::new(event_rx)),
        llm_tx,
        llm_provider,
        db,
        tts_settings,
    })
}

pub fn build_modular_harness(
    ctx: &EvalHarnessContext,
    tool_filter: Option<&str>,
) -> Result<Harness> {
    let settings = ctx
        .state
        .settings
        .read()
        .map_err(|e| anyhow!("Settings lock poisoned: {}", e))?
        .clone();

    let harness = Harness::new_modular(
        Some(ctx.session_id),
        ctx.state.resolve_base_prompt(),
        None,
        &settings,
        vox_core::harness::LlmExecutionParams {
            max_output_tokens: Some(2000),
            ..Default::default()
        },
        ctx.llm_tx.clone(),
        true,
    );

    // `Harness` exposes no registry mutator, so isolation is verified rather than
    // enforced: confirm the requested tool exists instead of silently measuring
    // an unfiltered registry.
    if let Some(name) = tool_filter {
        let available: Vec<String> = harness
            .tool_registry()
            .canonical_definitions(vox_core::core::events::PipelineMode::Modular)
            .into_iter()
            .map(|d| d.name)
            .collect();
        if !available.iter().any(|n| n == name) {
            return Err(anyhow!(
                "Tool '{}' not registered. Available: {:?}",
                name,
                available
            ));
        }
        log::info!(
            "[AgenticToolEval] target tool '{}' (available: {:?})",
            name,
            available
        );
    }

    Ok(harness)
}

pub fn build_turn_request(
    ctx: &EvalHarnessContext,
    turn_id: u32,
    query: String,
    tts_tx: &mpsc::Sender<vox_core::services::tts::TtsCommand>,
    pending_synthesis_jobs: &Arc<std::sync::atomic::AtomicU32>,
) -> TurnExecutionRequest {
    TurnExecutionRequest {
        query,
        turn_id,
        workspace_root: None,
        owner: vox_core::core::state::InteractionOwner::Assistant,
        cancel: tokio_util::sync::CancellationToken::new(),
        stream_cancel: tokio_util::sync::CancellationToken::new(),
        routing_ctx: RoutingContext::from_app_state(&ctx.state),
        emitter: Arc::clone(&ctx.state.event_sink),
        app_state: Arc::clone(&ctx.state),
        db: Arc::clone(&ctx.db),
        accumulator: Arc::new(Mutex::new(TurnAccumulator::new())),
        tts_tx: Some(tts_tx.clone()),
        llm_tx: Some(ctx.llm_tx.clone()),
        pipeline_tx: Some(ctx.event_tx.clone()),
        pending_synthesis_jobs: Arc::clone(pending_synthesis_jobs),
        provider: Some(Arc::clone(&ctx.llm_provider)),
    }
}

#[derive(Debug, Default, Serialize)]
pub struct EventTrace {
    pub names: Vec<String>,
    pub counts: std::collections::BTreeMap<String, usize>,
}

impl EventTrace {
    pub fn record(&mut self, name: impl Into<String>) {
        let name = name.into();
        *self.counts.entry(name.clone()).or_insert(0) += 1;
        self.names.push(name);
    }
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.names.len()
    }
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    #[allow(dead_code)]
    pub fn contains(&self, name: &str) -> bool {
        self.counts.contains_key(name)
    }
}

#[allow(dead_code)]
pub fn drain_events(
    rx: &Mutex<mpsc::Receiver<VoxEvent>>,
    trace: &mut EventTrace,
    max_events: usize,
) -> bool {
    let rx = rx.lock();
    let mut drained = 0;
    while drained < max_events {
        match rx.try_recv() {
            Ok(e) => {
                trace.record(event_name(&e));
                drained += 1;
            }
            Err(mpsc::TryRecvError::Empty) => return true,
            Err(mpsc::TryRecvError::Disconnected) => return false,
        }
    }
    true
}

pub fn drain_events_after_turn(rx: &Mutex<mpsc::Receiver<VoxEvent>>, grace_ms: u64) -> EventTrace {
    let rx = rx.lock();
    let mut trace = EventTrace::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(grace_ms);
    loop {
        let mut progressed = false;
        while let Ok(e) = rx.try_recv() {
            trace.record(event_name(&e));
            progressed = true;
        }
        if !progressed || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    trace
}

/// Derived from `Debug` so a new event variant is never silently dropped.
pub fn event_name(event: &VoxEvent) -> String {
    format!("{:?}", event)
        .split(['{', '('])
        .next()
        .unwrap_or("Unknown")
        .trim()
        .to_string()
}

#[allow(dead_code)]
pub fn outcome_text(outcome: &TurnOutcome) -> String {
    match outcome {
        TurnOutcome::Completed {
            assistant_response, ..
        } => assistant_response.clone(),
        TurnOutcome::Cancelled { .. } => "[CANCELLED]".to_string(),
        TurnOutcome::Error { message, .. } => format!("[ERROR: {}]", message),
        TurnOutcome::DuplicateIgnored { .. } => "[DUPLICATE]".to_string(),
    }
}

pub fn persist_event_trace(ctx: &EvalHarnessContext, trace: &EventTrace) -> Result<PathBuf> {
    let p = ctx
        .results_dir
        .join(crate::common::stage_dump::names::PIPELINE_EVENTS);
    std::fs::write(&p, serde_json::to_string_pretty(trace)?)?;
    Ok(p)
}
