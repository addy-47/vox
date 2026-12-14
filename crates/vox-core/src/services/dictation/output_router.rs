use std::sync::Arc;

use std::sync::RwLock;

use crate::{
    config::VoxSettings,
    core::{
        error::DictationError,
        events::{AlertSink, EventSink, Severity},
    },
    persistence::VoxDb,
    pipeline::dictation::DictationOutputMode,
    services::{
        dictation::{
            clipboard,
            input::{create_input_adapter, is_permission_denied, SystemInputAdapter},
            session::{paste_transport, PasteTransport},
        },
        notifications::lifecycle::{self, LifecycleCard},
    },
};

/// Routes a completed transcript to the configured OS output destination (Clipboard or OS Paste).
pub async fn route_transcript(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    text: &str,
    output_mode: DictationOutputMode,
    db: &VoxDb,
) -> Result<(), DictationError> {
    log::info!(
        "[Dictation::Trace] OutputRouter routing transcript ({} chars) to mode: {:?}",
        text.len(),
        output_mode
    );

    match output_mode {
        DictationOutputMode::Clipboard => dispatch_to_clipboard(settings, event_sink, alert_sink, db, text).await,
        DictationOutputMode::Paste => dispatch_to_paste(settings, event_sink, alert_sink, db, text).await,
        DictationOutputMode::Stdout => {
            // Event-only mode: the transcript already reaches the host via
            // IpcEvent::TranscriptFinal; no injection, no clipboard writes.
            log::info!(
                "[Dictation::Trace] OutputRouter: Stdout mode active; transcript delivered via EventSink only"
            );
            Ok(())
        }
    }
}

/// Sets transcript directly on system clipboard and notifies user.
async fn dispatch_to_clipboard(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    text: &str,
) -> Result<(), DictationError> {
    log::info!(
        "[Dictation::Trace] OutputRouter: Writing {} chars to system clipboard...",
        text.len()
    );
    clipboard::set_text(text)?;
    log::info!(
        "[Dictation::Trace] OutputRouter: Successfully wrote transcript to system clipboard."
    );
    let snippet = format_paste_snippet(text);
    let msg = format!("\"{}\" (press Ctrl+V to paste)", snippet);
    let generation = lifecycle::current_card_generation();
    lifecycle::dictation_terminal(
        settings,
        event_sink,
        alert_sink,
        db,
        LifecycleCard {
            title: "Saved to Clipboard",
            message: &msg,
            severity: Severity::Info,
            duration_ms: 3000,
        },
        generation,
    )
    .await;
    Ok(())
}

/// Simulates OS paste into active window with fallback clipboard preservation on failure.
/// On GNOME/Wayland the transcript is typed through a uinput virtual
/// keyboard and the clipboard is never read or written; everywhere else
/// the established clipboard + synthetic Ctrl+V contract applies unchanged.
async fn dispatch_to_paste(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    text: &str,
) -> Result<(), DictationError> {
    let input_adapter = create_input_adapter();
    match paste_transport() {
        PasteTransport::UinputTyping => {
            log::info!(
                "[Dictation::Trace] OutputRouter: transport=uinput_typing {} chars (clipboard untouched)",
                text.chars().count()
            );
            match input_adapter.type_text(text) {
                Ok(()) => {
                    notify_pasted(settings, event_sink, alert_sink, db, text).await;
                    Ok(())
                }
                Err(e) => {
                    log::warn!(
                        "[Dictation::Trace] OutputRouter: uinput typing failed ({:?}); retaining transcript on clipboard",
                        e
                    );
                    if let Err(retain_err) = clipboard::set_text(text) {
                        log::warn!(
                            "[Dictation::Trace] OutputRouter: clipboard retain failed ({:?}); transcript preserved in dictation history",
                            retain_err
                        );
                    }
                    notify_saved_to_clipboard(
                        settings,
                        event_sink,
                        alert_sink,
                        db,
                        text,
                        is_permission_denied(&e),
                    )
                    .await;
                    Err(e)
                }
            }
        }
        PasteTransport::ClipboardKeystroke => {
            log::info!(
                "[Dictation::Trace] OutputRouter: transport=clipboard_keystroke {} chars",
                text.chars().count()
            );
            dispatch_to_paste_with_adapter(settings, event_sink, alert_sink, db, text, input_adapter.as_ref()).await
        }
    }
}

async fn notify_pasted(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    text: &str,
) {
    let snippet = format_paste_snippet(text);
    let msg = format!("\"{}\"", snippet);
    let generation = lifecycle::current_card_generation();
    lifecycle::dictation_terminal(
        settings,
        event_sink,
        alert_sink,
        db,
        LifecycleCard {
            title: "Pasted",
            message: &msg,
            severity: Severity::Info,
            duration_ms: 3000,
        },
        generation,
    )
    .await;
}

async fn notify_saved_to_clipboard(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    text: &str,
    permission_denied: bool,
) {
    let snippet = format_paste_snippet(text);
    let msg = if permission_denied {
        format!(
            "\"{}\" (press Ctrl+V to paste) — one-time setup: run `sudo usermod -aG input $USER` then log out and back in",
            snippet
        )
    } else {
        format!("\"{}\" (press Ctrl+V to paste)", snippet)
    };
    let generation = lifecycle::current_card_generation();
    lifecycle::dictation_terminal(
        settings,
        event_sink,
        alert_sink,
        db,
        LifecycleCard {
            title: "Saved to Clipboard",
            message: &msg,
            severity: Severity::Warning,
            duration_ms: 15_000,
        },
        generation,
    )
    .await;
}

/// Simulates OS paste using the provided adapter.
pub async fn dispatch_to_paste_with_adapter(
    settings: &Arc<RwLock<VoxSettings>>,
    event_sink: &Arc<dyn EventSink>,
    alert_sink: &Arc<dyn AlertSink>,
    db: &VoxDb,
    text: &str,
    input_adapter: &dyn SystemInputAdapter,
) -> Result<(), DictationError> {
    log::info!(
        "[Dictation::Trace] OutputRouter: Starting simulated paste for {} chars...",
        text.len()
    );
    let paste_result =
        clipboard::with_clipboard_safe(text, || async { input_adapter.simulate_paste() }).await;

    match paste_result {
        Ok(()) => {
            let snippet = format_paste_snippet(text);
            log::info!(
                "[Dictation::Trace] OutputRouter: Transcript successfully pasted into focused application ('{}').",
                snippet
            );
            notify_pasted(settings, event_sink, alert_sink, db, text).await;
            Ok(())
        }
        Err(e) => {
            log::warn!(
                "[Dictation::Trace] OutputRouter: Paste simulation failed ({:?}). Transcript is preserved on clipboard.",
                e
            );
            notify_saved_to_clipboard(settings, event_sink, alert_sink, db, text, false).await;
            Err(e)
        }
    }
}

/// Formats text paste snippet preserving full multi-line text up to 240 characters.
fn format_paste_snippet(text: &str) -> String {
    const MAX_PASTE_SNIPPET_CHARS: usize = 240;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX_PASTE_SNIPPET_CHARS {
        format!("“{}”", text)
    } else {
        let head: String = chars[..MAX_PASTE_SNIPPET_CHARS].iter().collect();
        format!("“{}…”", head)
    }
}

#[cfg(test)]
mod tests {
    use super::format_paste_snippet;

    #[test]
    fn paste_snippet_quotes_short_text() {
        assert_eq!(format_paste_snippet("hello"), "“hello”");
    }

    #[test]
    fn paste_snippet_truncates_long_text() {
        let text = "a".repeat(300);
        let snippet = format_paste_snippet(&text);
        assert!(
            snippet.starts_with(&format!("“{}…", "a".repeat(240))),
            "the snippet must keep the first 240 characters, got {} chars",
            snippet.chars().count()
        );
        assert_eq!(snippet.chars().count(), 243);
    }

    #[test]
    fn paste_snippet_keeps_text_at_the_limit() {
        let text = "b".repeat(240);
        let snippet = format_paste_snippet(&text);
        assert!(!snippet.contains('…'));
        assert_eq!(snippet.chars().count(), 242);
    }
}
