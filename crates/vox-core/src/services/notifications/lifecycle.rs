use std::sync::{Arc, Mutex, MutexGuard, RwLock};


use super::{notify, Action, NotificationCategory, NotificationParams};
use crate::{
    config::VoxSettings,
    core::{
        events::{AlertSink, EventSink, Severity},
    },
    persistence::VoxDb,
};

/// Resident lifecycle card slot: server-assigned id (0 = none) plus a
/// generation incremented on every successful `dictation_listening`
/// store. One mutex serializes check/load/update/clear (terminal) and
/// bump/store (listening) so no interleaving can let a stale terminal
/// overwrite or clear a newer card. Lock discipline: this mutex is
/// never held across an `.await` and never nested with
/// `LIFECYCLE_LAST_PARTIAL` (listening resets that gate only after
/// dropping this lock; live-update snapshots under this lock, drops
/// it, then takes the partial gate).
struct LifecycleCardState {
    generation: u64,
    id: u32,
}

static LIFECYCLE_CARD: Mutex<LifecycleCardState> = Mutex::new(LifecycleCardState {
    generation: 0,
    id: 0,
});

fn lock_card() -> MutexGuard<'static, LifecycleCardState> {
    LIFECYCLE_CARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Current lifecycle card generation (capture before spawning a
/// terminal card so stale terminals can be recognized).
pub fn current_card_generation() -> u64 {
    lock_card().generation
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
    {
        let mut card = lock_card();
        card.generation += 1;
        card.id = server_id;
    }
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
    let server_id = lock_card().id;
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
/// `generation` is captured at spawn creation: a stale transcribing
/// card (a newer Listening card has stored since) skips entirely so it
/// cannot overwrite the live card's content. The no-card fallback to
/// transient notify is unchanged when generation is current.
pub async fn dictation_transcribing(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    generation: u64,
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
        Some(generation),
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
    // Serialized phase: stale check, resident-id load, sync update, and
    // clear all happen inside one lock hold — a listening bump+store
    // cannot interleave. The id==0 fallback awaits outside the lock and
    // re-checks generation before clearing.
    enum TerminalAction {
        Stale,
        Fallback,
        Updated,
    }
    let action = {
        let mut state = lock_card();
        if terminal_is_stale(generation, state.generation) {
            log::debug!(
                "[Dictation::Lifecycle] Skipping stale terminal card (captured generation {}, current {})",
                generation,
                state.generation
            );
            TerminalAction::Stale
        } else if state.id == 0 {
            TerminalAction::Fallback
        } else {
            alert_sink.update_replaceable(
                state.id,
                card.title,
                card.message,
                card.severity,
                card.duration_ms,
            );
            state.id = 0;
            TerminalAction::Updated
        }
    };
    if matches!(action, TerminalAction::Fallback) {
        notify_transient(settings, event_sink, alert_sink, db, card).await;
        let mut state = lock_card();
        if !terminal_is_stale(generation, state.generation) {
            state.id = 0;
        }
    }
}

/// Replaces the resident lifecycle card, falling back to the front door when no card exists.
/// When `generation` is `Some`, the (id, generation) snapshot is taken
/// under the card lock and a stale generation skips everything — the
/// single guarded path shared by transcribing cards.
async fn replace_or_notify(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    card: LifecycleCard<'_>,
    generation: Option<u64>,
) {
    let (active, current_generation) = {
        let state = lock_card();
        (state.id, state.generation)
    };
    if let Some(captured) = generation {
        if terminal_is_stale(captured, current_generation) {
            log::debug!(
                "[Dictation::Lifecycle] Skipping stale transcribing card (captured generation {}, current {})",
                captured,
                current_generation
            );
            return;
        }
    }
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
