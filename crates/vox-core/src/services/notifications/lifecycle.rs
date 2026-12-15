use std::sync::{Arc, RwLock};

use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use super::{notify, Action, NotificationCategory, NotificationParams};
use crate::{
    config::VoxSettings,
    core::events::{AlertSink, EventSink, Severity},
    persistence::VoxDb,
};

/// Expiry keeping the lifecycle card resident until replaced.
const LIFECYCLE_RESIDENT_MS: u64 = 30_000;
/// Correlation key shared by every card in one dictation lifecycle.
const LIFECYCLE_GROUP_KEY: &str = "dictation:lifecycle";
/// Maximum characters of a live partial shown on the lifecycle card.
const MAX_SNIPPET_CHARS: usize = 240;

/// Owned content of one Transient lifecycle card delivered through the front door.
#[derive(Debug, Clone)]
pub struct FeedbackCard {
    pub title: String,
    pub message: String,
    pub severity: Severity,
    pub duration_ms: u64,
}

/// FIFO command processed sequentially by the single feedback worker.
#[derive(Debug, Clone)]
pub enum FeedbackCmd {
    ShowListening { turn_id: u32 },
    ShowTranscribing { turn_id: u32 },
    UpdatePartial { turn_id: u32, text: String },
    ShowTerminal { turn_id: u32, card: FeedbackCard },
    ShowTransient { card: FeedbackCard },
    SessionEnded { turn_id: u32 },
}

/// Instance-owned FIFO dictation feedback actor (RULE-DICT-05, RULE-NOTIF-08).
///
/// One tokio worker owns the active session turn, the resident replaceable
/// card id, and the last-forwarded partial. Callers on audio, STT, and router
/// threads only enqueue commands; subprocess dispatch runs in `spawn_blocking`
/// inside the worker so card updates stay strictly ordered off the hot paths.
pub struct DictationFeedbackActor {
    tx: UnboundedSender<FeedbackCmd>,
}

struct WorkerDeps {
    settings: Arc<RwLock<VoxSettings>>,
    event_sink: Arc<dyn EventSink>,
    alert_sink: Arc<dyn AlertSink>,
    db: Arc<VoxDb>,
}

#[derive(Default)]
struct WorkerState {
    active_turn: Option<u32>,
    resident_id: u32,
    last_partial: Option<String>,
}

impl DictationFeedbackActor {
    /// Spawns the sequential feedback worker on the given runtime handle.
    pub fn spawn(
        settings: Arc<RwLock<VoxSettings>>,
        event_sink: Arc<dyn EventSink>,
        alert_sink: Arc<dyn AlertSink>,
        db: Arc<VoxDb>,
        runtime_handle: tokio::runtime::Handle,
    ) -> Arc<Self> {
        let (tx, mut rx) = unbounded_channel::<FeedbackCmd>();
        let deps = WorkerDeps {
            settings,
            event_sink,
            alert_sink,
            db,
        };
        runtime_handle.spawn(async move {
            let mut state = WorkerState::default();
            while let Some(cmd) = rx.recv().await {
                handle_cmd(cmd, &mut state, &deps).await;
            }
            log::info!("[Dictation::Feedback] Feedback worker exited");
        });
        Arc::new(Self { tx })
    }

    fn send(&self, cmd: FeedbackCmd) {
        if let Err(e) = self.tx.send(cmd) {
            log::warn!("[Dictation::Feedback] Failed to enqueue feedback command: {}", e);
        }
    }

    pub fn show_listening(&self, turn_id: u32) {
        self.send(FeedbackCmd::ShowListening { turn_id });
    }

    pub fn show_transcribing(&self, turn_id: u32) {
        self.send(FeedbackCmd::ShowTranscribing { turn_id });
    }

    pub fn update_partial(&self, turn_id: u32, text: impl Into<String>) {
        self.send(FeedbackCmd::UpdatePartial {
            turn_id,
            text: text.into(),
        });
    }

    pub fn show_terminal(&self, turn_id: u32, card: FeedbackCard) {
        self.send(FeedbackCmd::ShowTerminal { turn_id, card });
    }

    /// Ephemeral gating toast: never touches the resident card id or the
    /// active-turn gate (M7 — "Previous turn transcribing" must not consume
    /// the in-flight turn's replaceable card).
    pub fn show_transient(&self, card: FeedbackCard) {
        self.send(FeedbackCmd::ShowTransient { card });
    }

    pub fn session_ended(&self, turn_id: u32) {
        self.send(FeedbackCmd::SessionEnded { turn_id });
    }
}

async fn handle_cmd(cmd: FeedbackCmd, state: &mut WorkerState, deps: &WorkerDeps) {
    match cmd {
        FeedbackCmd::ShowListening { turn_id } => show_listening(turn_id, state, deps).await,
        FeedbackCmd::ShowTranscribing { turn_id } => {
            show_transcribing(turn_id, state, deps).await
        }
        FeedbackCmd::UpdatePartial { turn_id, text } => {
            update_partial(turn_id, &text, state, deps).await
        }
        FeedbackCmd::ShowTerminal { turn_id, card } => {
            show_terminal(turn_id, &card, state, deps).await
        }
        FeedbackCmd::ShowTransient { card } => {
            notify_transient(deps, &card).await;
        }
        FeedbackCmd::SessionEnded { turn_id } => {
            if state.active_turn == Some(turn_id) {
                state.active_turn = None;
                state.resident_id = 0;
                state.last_partial = None;
            }
        }
    }
}

async fn show_listening(turn_id: u32, state: &mut WorkerState, deps: &WorkerDeps) {
    state.active_turn = Some(turn_id);
    state.last_partial = None;
    state.resident_id = 0;

    let auto_stop_ms = deps
        .settings
        .read()
        .map(|s| s.dictation.silence_auto_stop_ms)
        .unwrap_or(1200);
    let auto_stop_text = if auto_stop_ms > 0 {
        format!(
            " · a {:.1}s pause auto-finishes",
            auto_stop_ms as f32 / 1000.0
        )
    } else {
        String::new()
    };
    let message = format!("Listening... Speak clearly{}", auto_stop_text);

    let server_id = show_replaceable_blocking(
        Arc::clone(&deps.alert_sink),
        "Dictation",
        &message,
        Severity::Info,
        LIFECYCLE_RESIDENT_MS,
    )
    .await;
    if server_id == 0 {
        notify_transient(
            deps,
            &FeedbackCard {
                title: "Dictation".to_string(),
                message: message.clone(),
                severity: Severity::Info,
                duration_ms: LIFECYCLE_RESIDENT_MS,
            },
        )
        .await;
        return;
    }
    state.resident_id = server_id;
}

async fn show_transcribing(turn_id: u32, state: &mut WorkerState, deps: &WorkerDeps) {
    if state.active_turn.is_some_and(|active| active != turn_id) {
        log::debug!(
            "[Dictation::Feedback] Skipping stale transcribing card for turn {} (active {:?})",
            turn_id,
            state.active_turn
        );
        return;
    }
    let card = FeedbackCard {
        title: "Dictation".to_string(),
        message: "Transcribing......".to_string(),
        severity: Severity::Info,
        duration_ms: 5000,
    };
    if state.resident_id != 0 {
        update_replaceable_blocking(
            Arc::clone(&deps.alert_sink),
            state.resident_id,
            &card.title,
            &card.message,
            card.severity,
            card.duration_ms,
        )
        .await;
    } else {
        notify_transient(deps, &card).await;
    }
}

async fn update_partial(turn_id: u32, text: &str, state: &mut WorkerState, deps: &WorkerDeps) {
    if state.active_turn != Some(turn_id) || state.resident_id == 0 || text.trim().is_empty() {
        return;
    }
    if state.last_partial.as_deref() == Some(text) {
        return;
    }
    state.last_partial = Some(text.to_string());
    let body = format!("\"{}\"", truncate_partial(text));
    update_replaceable_blocking(
        Arc::clone(&deps.alert_sink),
        state.resident_id,
        "Listening...",
        &body,
        Severity::Info,
        LIFECYCLE_RESIDENT_MS,
    )
    .await;
}

async fn show_terminal(
    turn_id: u32,
    card: &FeedbackCard,
    state: &mut WorkerState,
    deps: &WorkerDeps,
) {
    if state.active_turn.is_some_and(|active| active != turn_id) {
        log::debug!(
            "[Dictation::Feedback] Skipping stale terminal card for turn {} (active {:?})",
            turn_id,
            state.active_turn
        );
        return;
    }
    if state.resident_id != 0 {
        let resident_id = state.resident_id;
        state.resident_id = 0;
        update_replaceable_blocking(
            Arc::clone(&deps.alert_sink),
            resident_id,
            &card.title,
            &card.message,
            card.severity,
            card.duration_ms,
        )
        .await;
    } else {
        notify_transient(deps, card).await;
    }
}

/// Runs the synchronous replaceable-card show on a blocking thread.
async fn show_replaceable_blocking(
    alert_sink: Arc<dyn AlertSink>,
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: u64,
) -> u32 {
    let title = title.to_string();
    let message = message.to_string();
    tokio::task::spawn_blocking(move || {
        alert_sink.show_replaceable(&title, &message, severity, duration_ms)
    })
    .await
    .unwrap_or(0)
}

/// Runs the synchronous replaceable-card update on a blocking thread.
async fn update_replaceable_blocking(
    alert_sink: Arc<dyn AlertSink>,
    server_id: u32,
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: u64,
) {
    let title = title.to_string();
    let message = message.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        alert_sink.update_replaceable(server_id, &title, &message, severity, duration_ms);
    })
    .await;
}

/// Routes a dictation Transient card through the universal front door.
async fn notify_transient(deps: &WorkerDeps, card: &FeedbackCard) {
    let params = NotificationParams {
        group_key: Some(LIFECYCLE_GROUP_KEY),
        category: NotificationCategory::Dictation,
        severity: card.severity,
        impact: None,
        action: Action::Transient,
        title: &card.title,
        message: &card.message,
        session_id: None,
        metadata: None,
        duration_ms: Some(card.duration_ms),
    };
    if let Err(e) = notify(&deps.event_sink, &deps.alert_sink, &deps.db, params).await {
        log::warn!(
            "[Notification::Lifecycle] Front-door dispatch failed: {}",
            e
        );
    }
}

/// Truncates live partial text to a notification-friendly snippet.
fn truncate_partial(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX_SNIPPET_CHARS {
        text.to_string()
    } else {
        let head: String = chars[..MAX_SNIPPET_CHARS].iter().collect();
        format!("{}…", head)
    }
}
