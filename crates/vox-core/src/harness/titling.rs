//! Background async session titling (RULE-HARN-21).
//!
//! A title request runs on the already-configured active LLM, outside
//! `ToolRegistry`, so the tools array stays constant for the whole session.
//! Cloud tiers fire in parallel on Turn 0; local and self-hosted server tiers
//! defer until the turn has finished and reuse the session prompt prefix.
//! Failures never affect the active turn.

use std::{
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{
    core::{
        events::IpcEvent,
        state::{AppState, AppWindow},
    },
    harness::{chassis::Harness, ChatMessage, Role, TurnExecutionRequest},
    persistence::PersistenceEvent,
    services::llm::{
        actor::{LlmCommand, LlmResponse},
        ConversationInput, GenerationOptions, GenerationPurpose, GenerationRequest,
        LlmRuntimeTarget, OutputConstraint, ReasoningMode,
    },
};

// ─── Constants ───────────────────────────────────────────────────────────────

const TITLE_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const TITLE_ACK_TIMEOUT: Duration = Duration::from_secs(2);
const TITLE_MAX_OUTPUT_TOKENS: u32 = 20;
const TITLE_MAX_CHARS: usize = 60;
const TITLE_QUERY_MAX_CHARS: usize = 500;

const TITLE_INSTRUCTION: &str =
    "Write a 3-5 word title for this conversation. Reply with the title only, no quotes.";

// ─── Data Structures ─────────────────────────────────────────────────────────

/// LLM tier deciding when a background title request may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleTier {
    /// Tier 2B: fire in parallel on Turn 0.
    Cloud,
    /// Tier 1A/1B/2A: defer to `Ready` and reuse the session prefix.
    Local,
}

impl TitleTier {
    /// Maps a resolved runtime target onto the titling tier policy.
    fn from_runtime_target(target: &LlmRuntimeTarget) -> Self {
        match target {
            LlmRuntimeTarget::Cloud { .. } => Self::Cloud,
            LlmRuntimeTarget::Embedded
            | LlmRuntimeTarget::Server { .. }
            | LlmRuntimeTarget::Unresolved { .. } => Self::Local,
        }
    }
}

/// Everything one background titling task needs, captured before the turn.
pub(crate) struct TitleJob {
    app_state: Arc<AppState>,
    llm_tx: mpsc::Sender<LlmCommand>,
    session_id: i64,
    turn_id: u32,
    query: String,
    system_prefix: Option<String>,
    tier: TitleTier,
}

impl TitleJob {
    /// Whether this job fires in parallel with Turn 0 instead of after it.
    pub(crate) fn is_cloud_immediate(&self) -> bool {
        self.tier == TitleTier::Cloud
    }
}

// ─── Helper Functions ────────────────────────────────────────────────────────

/// Builds the Turn-0 titling job when the session still needs a title.
pub(crate) fn title_job_for_turn(
    harness_arc: &Arc<Mutex<Option<Harness>>>,
    req: &TurnExecutionRequest,
) -> Option<TitleJob> {
    if req.turn_id != 1 {
        return None;
    }
    let guard = harness_arc.lock();
    let harness = guard.as_ref()?;
    if harness.title_set() {
        return None;
    }
    let session_id = harness.session_id()?;
    let llm_tx = harness.llm_tx()?.clone();
    let tier = TitleTier::from_runtime_target(harness.runtime_target());
    let system_prefix = (tier == TitleTier::Local).then(|| harness.assembled_system_prompt());

    Some(TitleJob {
        app_state: Arc::clone(&req.app_state),
        llm_tx,
        session_id,
        turn_id: req.turn_id,
        query: req.query.clone(),
        system_prefix,
        tier,
    })
}

/// Spawns the fire-and-forget title task. Never blocks or fails the turn.
pub(crate) fn spawn_title_generation(job: TitleJob) {
    if is_private_mode(&job.app_state) {
        log::info!("[Titling] Private mode active; skipping background title");
        return;
    }
    let runtime_handle = job.app_state.runtime_handle.clone();
    runtime_handle.spawn(async move {
        if let Err(error) = run_title_generation(job).await {
            log::debug!("[Titling] Background title skipped: {error}");
        }
    });
}

/// Requests one title from the active LLM and applies it via the CAS write.
async fn run_title_generation(job: TitleJob) -> Result<(), String> {
    let request = build_title_request(&job);
    let (response_tx, response_rx) = mpsc::channel();
    job.llm_tx
        .send(LlmCommand::Generate {
            request: Box::new(request),
            turn_id: job.turn_id,
            cancel: CancellationToken::new(),
            response_tx,
        })
        .map_err(|e| format!("LLM actor unavailable: {e}"))?;

    let raw_title = tokio::task::spawn_blocking(move || collect_title(response_rx))
        .await
        .map_err(|e| format!("title collector failed: {e}"))?;
    let title = sanitize_title(&raw_title);
    if title.is_empty() {
        return Ok(());
    }
    apply_session_title(&job.app_state, job.session_id, &title).await
}

/// Builds the title prompt: cloud sends the instruction only; local tiers
/// prepend the session system prompt so the KV prefix is reused.
fn build_title_request(job: &TitleJob) -> GenerationRequest {
    let mut messages = Vec::new();
    if let Some(prefix) = &job.system_prefix {
        messages.push(ChatMessage::new(Role::System, prefix.clone()));
    }
    let query: String = job.query.chars().take(TITLE_QUERY_MAX_CHARS).collect();
    messages.push(ChatMessage::new(
        Role::User,
        format!("{TITLE_INSTRUCTION}\n\nUser request: {query}"),
    ));

    GenerationRequest {
        input: ConversationInput { messages },
        options: GenerationOptions {
            max_output_tokens: Some(TITLE_MAX_OUTPUT_TOKENS),
            reasoning: ReasoningMode::Disabled,
            ..Default::default()
        },
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::StructuredExtraction,
        tools: None,
    }
}

/// Collects title tokens until completion or the bounded deadline.
fn collect_title(response_rx: mpsc::Receiver<LlmResponse>) -> String {
    let deadline = Instant::now() + TITLE_REQUEST_TIMEOUT;
    let mut title = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match response_rx.recv_timeout(remaining) {
            Ok(LlmResponse::Token(token)) => title.push_str(&token),
            Ok(LlmResponse::Finished | LlmResponse::Cancelled | LlmResponse::Error(_)) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    title
}

/// Collapses model output to one clean, bounded title line.
fn sanitize_title(raw: &str) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let cleaned = first_line
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '#' | '*'));
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(TITLE_MAX_CHARS).collect()
}

/// Reuses the existing private-mode guard and compare-and-set title write.
async fn apply_session_title(
    app_state: &Arc<AppState>,
    session_id: i64,
    title: &str,
) -> Result<(), String> {
    if is_private_mode(app_state) {
        log::info!(
            "[Titling] Private mode active; skipping session title write for session {session_id}"
        );
        return Ok(());
    }
    let persist_tx = app_state.persist_tx.lock().clone();
    let Some(tx) = persist_tx else {
        log::warn!("[Titling] No persistence worker; title not set for session {session_id}");
        return Ok(());
    };

    let (ack_tx, ack_rx) = crossbeam_channel::bounded::<u64>(1);
    tx.try_send(PersistenceEvent::SetSessionTitle {
        session_id,
        title: title.to_string(),
        ack: ack_tx,
    })
    .map_err(|e| format!("persistence queue error: {e}"))?;

    let affected = tokio::task::spawn_blocking(move || ack_rx.recv_timeout(TITLE_ACK_TIMEOUT))
        .await
        .map_err(|e| format!("title ack task failed: {e}"))?
        .map_err(|e| format!("title write not acknowledged: {e}"))?;

    if affected == 0 {
        log::info!("[Titling] Session {session_id} already titled; CAS suppressed '{title}'");
        return Ok(());
    }
    if let Err(e) = app_state
        .event_sink
        .emit_to(AppWindow::Main, IpcEvent::SessionsChanged)
    {
        log::warn!("[Titling] Failed to emit SessionsChanged IPC: {e}");
    }
    log::info!("[Titling] Set title for session {session_id} to '{title}'");
    Ok(())
}

/// Reads the canonical private-mode flag.
fn is_private_mode(app_state: &Arc<AppState>) -> bool {
    app_state
        .telemetry
        .is_private_mode
        .load(std::sync::atomic::Ordering::Relaxed)
}
