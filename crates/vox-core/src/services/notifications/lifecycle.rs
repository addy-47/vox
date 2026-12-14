use std::sync::{
    atomic::{AtomicU32, AtomicU64, Ordering},
    Arc, RwLock,
};


use super::{notify, Action, NotificationCategory, NotificationParams};
use crate::{
    config::VoxSettings,
    core::{
        events::{AlertSink, EventSink, Severity},
    },
    persistence::VoxDb,
};

/// Resident server-side notification ID backing the active dictation lifecycle card (0 = none).
static LIFECYCLE_NOTIFY_ID: AtomicU32 = AtomicU32::new(0);
/// Generation of the resident card, incremented on every successful
/// `dictation_listening` store. Terminal cards capture it at spawn
/// creation; a moved-on generation means a newer card owns the slot
/// and the stale terminal must skip both update and clear.
static LIFECYCLE_CARD_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Current lifecycle card generation (capture before spawning a
/// terminal card so stale terminals can be recognized).
pub fn current_card_generation() -> u64 {
    LIFECYCLE_CARD_GENERATION.load(Ordering::SeqCst)
}

/// Pure stale check: a terminal captured at `captured` is stale once
/// the generation has moved on.
fn terminal_is_stale(captured: u64, current: u64) -> bool {
    captured != current
}
/// Expiry keeping the lifecycle card resident until replaced.
const LIFECYCLE_RESIDENT_MS: u64 = 30_000;
/// Correlation key shared by every card in one dictation lifecycle.
const LIFECYCLE_GROUP_KEY: &str = "dictation:lifecycle";

/// Content of one Transient lifecycle card delivered through the front door.
pub struct LifecycleCard<'a> {
    /// Card title (may carry a leading status glyph).
    pub title: &'a str,
    /// Card body (supports Pango `<b>` markup on Linux).
    pub message: &'a str,
    /// Visual urgency of the card.
    pub severity: Severity,
    /// Resident expiry in milliseconds.
    pub duration_ms: u64,
}

/// Starts the persistent dictation lifecycle card in Listening state.
pub async fn dictation_listening(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
) {

    let auto_stop_ms = settings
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

    let title = "Dictation";
    let message = format!("Listening... Speak clearly{}", auto_stop_text);
    let server_id = alert_sink.show_replaceable(title, &message, Severity::Info, LIFECYCLE_RESIDENT_MS);
    if server_id == 0 {
        notify_transient(
            settings,
            event_sink,
            alert_sink,
            db,
            LifecycleCard {
                title,
                message: &message,
                severity: Severity::Info,
                duration_ms: LIFECYCLE_RESIDENT_MS,
            },
        )
        .await;
        return;
    }
    LIFECYCLE_CARD_GENERATION.fetch_add(1, Ordering::SeqCst);
    LIFECYCLE_NOTIFY_ID.store(server_id, Ordering::Relaxed);
    if let Ok(mut last) = LIFECYCLE_LAST_PARTIAL.lock() {
        *last = None;
    }
}

/// Last partial text forwarded to the lifecycle card (change gate).
static LIFECYCLE_LAST_PARTIAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Refreshes the lifecycle card with the latest live partial text,
/// only when the text changed since the last forward and a card id is
/// stored. Synchronous and database-free, so OS worker threads may
/// call it directly.
pub fn dictation_live_update(partial_text: &str, alert_sink: &Arc<dyn AlertSink>) {
    let server_id = LIFECYCLE_NOTIFY_ID.load(Ordering::Relaxed);
    if server_id == 0 || partial_text.trim().is_empty() {
        return;
    }
    {
        let mut last = LIFECYCLE_LAST_PARTIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.as_deref() == Some(partial_text) {
            return;
        }
        *last = Some(partial_text.to_string());
    }
    let snippet = truncate_partial(partial_text);
    let body = format!("\"{}\"", snippet);
    alert_sink.update_replaceable(
        server_id,
        "Listening...",
        &body,
        Severity::Info,
        LIFECYCLE_RESIDENT_MS,
    );
}

/// Replaces the lifecycle card with the Transcribing state.
pub async fn dictation_transcribing(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
) {
    replace_or_notify(
        settings,
        event_sink,
        alert_sink,
        db,
        LifecycleCard {
            title: "Dictation",
            message: "Transcribing......",
            severity: Severity::Info,
            duration_ms: 5000,
        },
    )
    .await;
}

/// Replaces the lifecycle card with a terminal state and releases it.
/// `generation` must be captured at terminal-spawn creation (see
/// `current_card_generation`): if a newer listening card has stored
/// since, this terminal is stale and skips both update and clear so it
/// cannot overwrite or id-clear the live card.
pub async fn dictation_terminal(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    card: LifecycleCard<'_>,
    generation: u64,
) {
    if terminal_is_stale(generation, LIFECYCLE_CARD_GENERATION.load(Ordering::SeqCst)) {
        log::debug!(
            "[Dictation::Lifecycle] Skipping stale terminal card (captured generation {}, current {})",
            generation,
            LIFECYCLE_CARD_GENERATION.load(Ordering::SeqCst)
        );
        return;
    }
    replace_or_notify(settings, event_sink, alert_sink, db, card).await;
    if !terminal_is_stale(generation, LIFECYCLE_CARD_GENERATION.load(Ordering::SeqCst)) {
        LIFECYCLE_NOTIFY_ID.store(0, Ordering::Relaxed);
    }
}

/// Replaces the resident lifecycle card, falling back to the front door when no card exists.
async fn replace_or_notify(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    card: LifecycleCard<'_>,
) {
    let active = LIFECYCLE_NOTIFY_ID.load(Ordering::Relaxed);
    if active == 0 {
        notify_transient(settings, event_sink, alert_sink, db, card).await;
        return;
    }
    alert_sink.update_replaceable(
        active,
        card.title,
        card.message,
        card.severity,
        card.duration_ms,
    );
}

/// Routes a dictation Transient card through the universal front door.
/// Transient impact always resolves to ToastOnly with drawer elevation on dispatch failure.
async fn notify_transient(
    _settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    card: LifecycleCard<'_>,
) {
    let params = NotificationParams {
        group_key: Some(LIFECYCLE_GROUP_KEY),
        category: NotificationCategory::Dictation,
        severity: card.severity,
        impact: None,
        action: Action::Transient,
        title: card.title,
        message: card.message,
        session_id: None,
        metadata: None,
        duration_ms: Some(card.duration_ms),
    };
    if let Err(e) = notify(event_sink, alert_sink, db, params).await {
        log::warn!(
            "[Notification::Lifecycle] Front-door dispatch failed: {}",
            e
        );
    }
}

#[cfg(test)]
mod generation_tests {
    use super::terminal_is_stale;

    #[test]
    fn stale_terminal_skips_when_generation_moved_on() {
        assert!(terminal_is_stale(3, 4));
        assert!(terminal_is_stale(0, 1));
    }

    #[test]
    fn current_terminal_proceeds_when_generation_unchanged() {
        assert!(!terminal_is_stale(4, 4));
        assert!(!terminal_is_stale(0, 0));
    }
}

/// Truncates live partial text to a notification-friendly snippet.
fn truncate_partial(text: &str) -> String {
    const MAX_SNIPPET_CHARS: usize = 240;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX_SNIPPET_CHARS {
        text.to_string()
    } else {
        let head: String = chars[..MAX_SNIPPET_CHARS].iter().collect();
        format!("{}…", head)
    }
}
