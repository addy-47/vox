use std::sync::{Arc, RwLock};

use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use super::{notify, Action, NotificationCategory, NotificationParams};
use crate::{
    config::VoxSettings,
    core::{
        events::{
            AlertSink, DictationFeedbackPayload, DictationFeedbackPhase, EventSink, IpcEvent,
            Severity,
        },
        runtime::DictationFeedbackSurface,
    },
    persistence::VoxDb,
};

/// Expiry keeping the lifecycle card resident until replaced.
const LIFECYCLE_RESIDENT_MS: u64 = 30_000;
/// Correlation key shared by every card in one dictation lifecycle.
const LIFECYCLE_GROUP_KEY: &str = "dictation:lifecycle";
/// Maximum characters of a live partial shown on the lifecycle card.
const MAX_SNIPPET_CHARS: usize = 240;
/// Maximum characters of the pill tail text (most recent characters kept).
const MAX_TAIL_CHARS: usize = 110;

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
    surface: DictationFeedbackSurface,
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
        surface: DictationFeedbackSurface,
        runtime_handle: tokio::runtime::Handle,
    ) -> Arc<Self> {
        let (tx, mut rx) = unbounded_channel::<FeedbackCmd>();
        let deps = WorkerDeps {
            settings,
            event_sink,
            alert_sink,
            db,
            surface,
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
            log::warn!(
                "[Dictation::Feedback] Failed to enqueue feedback command: {}",
                e
            );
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
        FeedbackCmd::ShowTranscribing { turn_id } => show_transcribing(turn_id, state, deps).await,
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
                if is_halo(deps) {
                    emit_feedback(deps, feedback_payload(DictationFeedbackPhase::Idle)).await;
                }
            }
        }
    }
}

async fn show_listening(turn_id: u32, state: &mut WorkerState, deps: &WorkerDeps) {
    state.active_turn = Some(turn_id);
    state.last_partial = None;
    state.resident_id = 0;

    if is_halo(deps) {
        emit_feedback(deps, feedback_payload(DictationFeedbackPhase::Listening)).await;
        return;
    }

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
    if is_halo(deps) {
        emit_feedback(deps, feedback_payload(DictationFeedbackPhase::Finalizing)).await;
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
    if is_halo(deps) {
        if state.active_turn != Some(turn_id) || text.trim().is_empty() {
            return;
        }
        if state.last_partial.as_deref() == Some(text) {
            return;
        }
        state.last_partial = Some(text.to_string());
        let mut payload = feedback_payload(DictationFeedbackPhase::Speaking);
        payload.tail_text = Some(tail_truncate(text));
        emit_feedback(deps, payload).await;
        return;
    }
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
    if is_halo(deps) {
        let mut payload = feedback_payload(DictationFeedbackPhase::Idle);
        payload.terminal = Some(card.message.clone());
        emit_feedback(deps, payload).await;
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

fn is_halo(deps: &WorkerDeps) -> bool {
    matches!(deps.surface, DictationFeedbackSurface::Halo)
}

fn feedback_payload(phase: DictationFeedbackPhase) -> DictationFeedbackPayload {
    DictationFeedbackPayload {
        phase,
        level: None,
        tail_text: None,
        terminal: None,
    }
}

/// Emits one canonical pill-feedback event; failures are logged, never fatal.
async fn emit_feedback(deps: &WorkerDeps, payload: DictationFeedbackPayload) {
    if let Err(e) = deps.event_sink.emit(IpcEvent::DictationFeedback(payload)) {
        log::warn!("[Dictation::Feedback] Failed to emit pill feedback: {}", e);
    }
}

/// Routes a dictation Transient card through the universal front door.
async fn notify_transient(deps: &WorkerDeps, card: &FeedbackCard) {
    if is_halo(deps) {
        let mut payload = feedback_payload(DictationFeedbackPhase::Idle);
        payload.terminal = Some(card.message.clone());
        emit_feedback(deps, payload).await;
        return;
    }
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

/// Keeps only the most recent tail characters for the single-line pill.
fn tail_truncate(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX_TAIL_CHARS {
        text.to_string()
    } else {
        chars[chars.len() - MAX_TAIL_CHARS..].iter().collect()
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::core::{
        events::{DeliveryOutcome, HaloWindowAction, TransientAlert},
        state::AppWindow,
    };

    struct RecordingEventSink {
        events: Arc<std::sync::Mutex<Vec<IpcEvent>>>,
    }

    impl EventSink for RecordingEventSink {
        fn emit(&self, event: IpcEvent) -> Result<(), String> {
            self.events.lock().expect("events lock").push(event);
            Ok(())
        }

        fn emit_to(&self, _target: AppWindow, event: IpcEvent) -> Result<(), String> {
            self.emit(event)
        }

        fn halo_window_action(&self, _action: HaloWindowAction) {}
    }

    struct CountingAlertSink {
        calls: Arc<AtomicUsize>,
    }

    impl AlertSink for CountingAlertSink {
        fn deliver_transient(&self, _alert: &TransientAlert<'_>) -> DeliveryOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            DeliveryOutcome::Shown
        }

        fn show_replaceable(
            &self,
            _title: &str,
            _message: &str,
            _severity: Severity,
            _duration_ms: u64,
        ) -> u32 {
            self.calls.fetch_add(1, Ordering::SeqCst);
            7
        }

        fn update_replaceable(
            &self,
            _server_id: u32,
            _title: &str,
            _message: &str,
            _severity: Severity,
            _duration_ms: u64,
        ) {
            self.calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    // SCENE:    GUI dictation lifecycle must never reach OS notifications.
    // SEAM:     DictationFeedbackActor (Halo) -> EventSink dictation_feedback.
    // ASSERTS:  zero AlertSink calls; phases Listening->Speaking->Finalizing->Idle.
    // MUTANT:   dropping the is_halo branch in show_listening (must fail).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn halo_surface_feedback_never_touches_alert_sink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(
            VoxDb::open(dir.path().join("feedback.db"))
                .await
                .expect("db open"),
        );
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let event_sink: Arc<dyn EventSink> = Arc::new(RecordingEventSink {
            events: Arc::clone(&events),
        });
        let alert_calls = Arc::new(AtomicUsize::new(0));
        let alert_sink: Arc<dyn AlertSink> = Arc::new(CountingAlertSink {
            calls: Arc::clone(&alert_calls),
        });
        let actor = DictationFeedbackActor::spawn(
            Arc::new(RwLock::new(VoxSettings::default())),
            event_sink,
            alert_sink,
            db,
            DictationFeedbackSurface::Halo,
            tokio::runtime::Handle::current(),
        );

        actor.show_listening(41);
        actor.update_partial(41, "hello pill");
        actor.show_transcribing(41);
        actor.show_terminal(
            41,
            FeedbackCard {
                title: "Dictation".to_string(),
                message: "Saved to Clipboard".to_string(),
                severity: Severity::Info,
                duration_ms: 3000,
            },
        );

        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(10);
        loop {
            let count = events.lock().expect("events lock").len();
            if count >= 4 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for pill feedback events"
            );
            tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
        }

        assert_eq!(
            alert_calls.load(Ordering::SeqCst),
            0,
            "Halo surface must make zero AlertSink calls for dictation lifecycle"
        );

        let captured = events.lock().expect("events lock").clone();
        let mut phases = Vec::new();
        let mut tail: Option<String> = None;
        let mut terminal: Option<String> = None;
        for event in &captured {
            if let IpcEvent::DictationFeedback(payload) = event {
                phases.push(payload.phase);
                if payload.tail_text.is_some() {
                    tail = payload.tail_text.clone();
                }
                if payload.terminal.is_some() {
                    terminal = payload.terminal.clone();
                }
            }
        }
        assert_eq!(
            phases,
            vec![
                DictationFeedbackPhase::Listening,
                DictationFeedbackPhase::Speaking,
                DictationFeedbackPhase::Finalizing,
                DictationFeedbackPhase::Idle,
            ]
        );
        assert_eq!(tail.as_deref(), Some("hello pill"));
        assert_eq!(terminal.as_deref(), Some("Saved to Clipboard"));
    }
}
