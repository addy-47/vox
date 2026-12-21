//! Headless text turn entry: runs one modular harness turn on Client state
//! with no audio, TTS, or playback channels, for `vox run`.

use std::{
    sync::{atomic::Ordering, mpsc, Arc},
    thread::JoinHandle,
    time::{SystemTime, UNIX_EPOCH},
};

use tokio_util::sync::CancellationToken;

use crate::{
    commands::{persistence::get_sessions, pipeline::continue_session},
    config::VoxSettings,
    core::{
        events::{InteractionMode, PipelineMode, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState},
    },
    harness::{Harness, LlmExecutionParams, TurnExecutionRequest, TurnOutcome},
    persistence::{personal_memory::get_personal_memory, PersistenceEvent, TurnRow},
    pipeline::{
        assistant::session::resolve_llm_execution_params, router::spawn_router, RoutingContext,
    },
    services::llm::{
        actor::{spawn_llm_worker, LlmCommand},
        create_llm_provider_from_llm_settings, LlmProvider, QWEN_MODEL_DIR, QWEN_MODEL_FILE,
    },
};

/// Which persisted session a headless turn should run in.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionSelection {
    /// Explicit session id (`-s`).
    pub session_id: Option<i64>,
    /// Resume the most recently updated session (`-c`).
    pub continue_latest: bool,
}

/// Resolved session identity plus the terminal harness outcome of one turn.
#[derive(Debug)]
pub struct TextTurnOutcome {
    pub session_id: i64,
    pub turn_id: u32,
    pub outcome: TurnOutcome,
}

/// Session data needed to mount the harness before the turn runs.
struct ResolvedSession {
    session_id: i64,
    max_turn_id: u32,
    turns: Vec<TurnRow>,
    title_set: bool,
    created: bool,
}

/// Turn identity installed on the pipeline atomics for this run.
struct MountedTurn {
    turn_id: u32,
    cancel: CancellationToken,
}

/// Runs one user query through the modular harness in headless mode.
///
/// The caller owns the event sink: pipeline events (tokens, tool activity,
/// question prompts) reach it through `state.event_sink`, while harness
/// control events are drained by a per-run router thread.
pub async fn run_text_turn(
    state: &Arc<AppState>,
    query: String,
    selection: SessionSelection,
    model_override: Option<String>,
) -> Result<TextTurnOutcome, String> {
    let settings = read_settings(state)?;
    let resolved = resolve_session(state, selection).await?;
    let (event_tx, router) = start_router(state)?;
    let (llm_tx, llm_worker, params) =
        start_llm_worker(state, &settings, model_override.as_deref()).await?;
    let mounted = mount_harness(state, &settings, &resolved, params, llm_tx.clone()).await?;
    if resolved.created {
        persist_session_started(state, resolved.session_id);
    }
    let outcome =
        execute_headless_turn(state, query, &mounted, llm_tx.clone(), event_tx.clone()).await;
    teardown(state, llm_tx, llm_worker, event_tx, router);
    Ok(TextTurnOutcome {
        session_id: resolved.session_id,
        turn_id: mounted.turn_id,
        outcome,
    })
}

fn read_settings(state: &AppState) -> Result<VoxSettings, String> {
    state
        .settings
        .read()
        .map(|settings| settings.clone())
        .map_err(|_| "settings lock poisoned".to_string())
}

/// Resolves `-s` / `-c` into an existing session, or allocates a fresh id.
async fn resolve_session(
    state: &Arc<AppState>,
    selection: SessionSelection,
) -> Result<ResolvedSession, String> {
    if let Some(session_id) = selection.session_id {
        return continue_existing(state, session_id).await;
    }
    if selection.continue_latest {
        let sessions = get_sessions(None, state)
            .await
            .map_err(|e| format!("get_sessions failed: {e}"))?;
        let latest = sessions
            .first()
            .ok_or_else(|| "no sessions to continue".to_string())?;
        return continue_existing(state, latest.id).await;
    }
    Ok(ResolvedSession {
        session_id: now_millis() as i64,
        max_turn_id: 0,
        turns: Vec::new(),
        title_set: false,
        created: true,
    })
}

async fn continue_existing(
    state: &Arc<AppState>,
    session_id: i64,
) -> Result<ResolvedSession, String> {
    let restored = continue_session(session_id, state)
        .await
        .map_err(|e| format!("continue_session {session_id} failed: {e}"))?;
    let max_turn_id = restored
        .turns
        .iter()
        .map(|turn| turn.turn_id)
        .max()
        .unwrap_or(0);
    let title_set = restored
        .session
        .title
        .as_deref()
        .map(|title| !title.trim().is_empty())
        .unwrap_or(false);
    Ok(ResolvedSession {
        session_id,
        max_turn_id,
        turns: restored.turns,
        title_set,
        created: false,
    })
}

/// Installs the per-run event router and returns its sender.
fn start_router(state: &Arc<AppState>) -> Result<(mpsc::Sender<VoxEvent>, JoinHandle<()>), String> {
    let (event_tx, event_rx) = mpsc::channel();
    *state.event_tx.lock() = Some(event_tx.clone());
    let router = spawn_router(Arc::clone(state), event_rx)?;
    Ok((event_tx, router))
}

/// Creates the turn's provider and exactly one LLM worker thread.
async fn start_llm_worker(
    state: &Arc<AppState>,
    settings: &VoxSettings,
    model_override: Option<&str>,
) -> Result<(mpsc::Sender<LlmCommand>, JoinHandle<()>, LlmExecutionParams), String> {
    let mut effective = settings.clone();
    if let Some(model_id) = model_override {
        effective.llm.active.model = model_id.to_string();
    }
    let params = resolve_llm_execution_params(&state.db, &effective, &state.paths).await;
    let llm_path = state.paths.models.join(QWEN_MODEL_DIR).join(QWEN_MODEL_FILE);
    let provider = create_llm_provider_from_llm_settings(
        &effective.llm,
        Some(&effective.providers.llm),
        &llm_path,
        params.context_window as u32,
        &state.paths,
    )?;
    let provider: Arc<dyn LlmProvider> = Arc::from(provider);
    *state.llm_provider.write() = Some(Arc::clone(&provider));
    let (llm_tx, llm_rx) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("vox-run-llm".to_string())
        .spawn(move || spawn_llm_worker(llm_rx, provider))
        .map_err(|e| format!("failed to spawn LLM worker: {e}"))?;
    Ok((llm_tx, worker, params))
}

/// Mounts the modular harness, seeds continuation history, and allocates
/// the turn identity on the pipeline atomics.
async fn mount_harness(
    state: &Arc<AppState>,
    settings: &VoxSettings,
    resolved: &ResolvedSession,
    params: LlmExecutionParams,
    llm_tx: mpsc::Sender<LlmCommand>,
) -> Result<MountedTurn, String> {
    let personal_memory = fetch_personal_memory(state).await;
    let base_prompt = state.resolve_base_prompt();
    let mut harness = Harness::new_modular(
        Some(resolved.session_id),
        base_prompt,
        personal_memory,
        settings,
        params,
        llm_tx,
        true,
    );
    if !resolved.turns.is_empty() {
        harness.seed_continuation(None, resolved.turns.clone(), resolved.title_set);
    }
    *state.harness.lock() = Some(harness);

    state
        .owner
        .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
    state
        .conversation_id
        .store(resolved.session_id as u64, Ordering::Relaxed);
    state
        .pipeline
        .turn_id
        .store(resolved.max_turn_id, Ordering::Relaxed);
    state.pipeline.set_state(InteractionState::Ready);
    let (turn_id, cancel) = state.pipeline.next_turn();
    state.turn_metrics.start_turn(turn_id);
    Ok(MountedTurn { turn_id, cancel })
}

async fn fetch_personal_memory(state: &Arc<AppState>) -> Option<String> {
    let conn = match state.db.connect() {
        Ok(conn) => conn,
        Err(e) => {
            log::warn!("[Harness::Headless] Personal memory unavailable: {e}");
            return None;
        }
    };
    match get_personal_memory(&conn, None).await {
        Ok(record) if !record.markdown.trim().is_empty() => Some(record.markdown),
        Ok(_) => None,
        Err(e) => {
            log::warn!("[Harness::Headless] Personal memory read failed: {e}");
            None
        }
    }
}

/// Enqueues the session row for a freshly allocated session id.
fn persist_session_started(state: &Arc<AppState>, session_id: i64) {
    let persist_tx = state.persist_tx.lock().clone();
    let Some(tx) = persist_tx else {
        log::warn!("[Harness::Headless] No persistence worker for session {session_id}");
        return;
    };
    let event = PersistenceEvent::SessionStarted {
        session_id,
        timestamp_ms: now_millis(),
    };
    if let Err(e) = tx.try_send(event) {
        log::warn!("[Harness::Headless] SessionStarted enqueue failed: {e}");
    }
}

/// Builds the no-audio turn request and drives the harness loop.
async fn execute_headless_turn(
    state: &Arc<AppState>,
    query: String,
    mounted: &MountedTurn,
    llm_tx: mpsc::Sender<LlmCommand>,
    event_tx: mpsc::Sender<VoxEvent>,
) -> TurnOutcome {
    state
        .pipeline_accumulator
        .lock()
        .set_user_transcript(query.clone());
    let request = TurnExecutionRequest {
        query,
        turn_id: mounted.turn_id,
        workspace_root: std::env::current_dir().ok(),
        owner: InteractionOwner::Assistant,
        cancel: mounted.cancel.clone(),
        stream_cancel: state.pipeline.stream_cancel_token(),
        routing_ctx: RoutingContext {
            pipeline_mode: PipelineMode::Modular,
            interaction_mode: InteractionMode::PTT,
            owner: InteractionOwner::Assistant,
        },
        emitter: Arc::clone(&state.event_sink),
        app_state: Arc::clone(state),
        db: Arc::clone(&state.db),
        accumulator: Arc::clone(&state.pipeline_accumulator),
        tts_tx: None,
        llm_tx: Some(llm_tx),
        pipeline_tx: Some(event_tx),
        pending_synthesis_jobs: Arc::clone(&state.pipeline.pending_tts_jobs),
        provider: state.llm_provider.read().clone(),
    };
    Harness::execute_turn(&state.harness, request).await
}

/// Stops the worker and router threads and clears the per-run state slots.
fn teardown(
    state: &Arc<AppState>,
    llm_tx: mpsc::Sender<LlmCommand>,
    llm_worker: JoinHandle<()>,
    event_tx: mpsc::Sender<VoxEvent>,
    router: JoinHandle<()>,
) {
    if llm_tx.send(LlmCommand::Shutdown).is_err() {
        log::warn!("[Harness::Headless] LLM worker already stopped");
    }
    if llm_worker.join().is_err() {
        log::warn!("[Harness::Headless] LLM worker panicked");
    }
    let _ = event_tx.send(VoxEvent::Shutdown);
    if router.join().is_err() {
        log::warn!("[Harness::Headless] Event router panicked");
    }
    *state.event_tx.lock() = None;
    *state.harness.lock() = None;
    *state.llm_provider.write() = None;
    state.pipeline.set_state(InteractionState::Idle);
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
