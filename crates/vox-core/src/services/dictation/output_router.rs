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
        notifications::lifecycle::{DictationFeedbackActor, FeedbackCard},
    },
};

/// Bundled inputs for one transcript routing operation.
pub struct RouteTranscriptRequest<'a> {
    pub settings: &'a Arc<RwLock<VoxSettings>>,
    pub event_sink: &'a Arc<dyn EventSink>,
    pub alert_sink: &'a Arc<dyn AlertSink>,
    pub db: &'a VoxDb,
    pub feedback: &'a DictationFeedbackActor,
    pub turn_id: u32,
    pub text: &'a str,
    pub output_mode: DictationOutputMode,
}

/// Routes a completed transcript to the configured OS output destination (Clipboard or OS Paste).
pub async fn route_transcript(request: RouteTranscriptRequest<'_>) -> Result<(), DictationError> {
    let RouteTranscriptRequest {
        settings: _,
        event_sink: _,
        alert_sink: _,
        db: _,
        feedback,
        turn_id,
        text,
        output_mode,
    } = request;
    log::info!(
        "[Dictation::Trace] OutputRouter routing transcript ({} chars) to mode: {:?}",
        text.len(),
        output_mode
    );

    match output_mode {
        DictationOutputMode::Clipboard => dispatch_to_clipboard(feedback, turn_id, text),
        DictationOutputMode::Paste => dispatch_to_paste(feedback, turn_id, text).await,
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
fn dispatch_to_clipboard(
    feedback: &DictationFeedbackActor,
    turn_id: u32,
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
    feedback.show_terminal(
        turn_id,
        FeedbackCard {
            title: "Saved to Clipboard".to_string(),
            message: format!("\"{}\" (press Ctrl+V to paste)", snippet),
            severity: Severity::Info,
            duration_ms: 3000,
        },
    );
    Ok(())
}

/// Simulates OS paste into active window with fallback clipboard preservation on failure.
/// On GNOME/Wayland the transcript is typed through a uinput virtual
/// keyboard and the clipboard is never read or written; everywhere else
/// the established clipboard + synthetic Ctrl+V contract applies unchanged.
async fn dispatch_to_paste(
    feedback: &DictationFeedbackActor,
    turn_id: u32,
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
                    notify_pasted(feedback, turn_id, text);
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
                    notify_saved_to_clipboard(feedback, turn_id, text, is_permission_denied(&e));
                    Err(e)
                }
            }
        }
        PasteTransport::ClipboardKeystroke => {
            log::info!(
                "[Dictation::Trace] OutputRouter: transport=clipboard_keystroke {} chars",
                text.chars().count()
            );
            dispatch_to_paste_with_adapter(feedback, turn_id, text, input_adapter.as_ref()).await
        }
    }
}

fn notify_pasted(feedback: &DictationFeedbackActor, turn_id: u32, text: &str) {
    let snippet = format_paste_snippet(text);
    feedback.show_terminal(
        turn_id,
        FeedbackCard {
            title: "Pasted".to_string(),
            message: format!("\"{}\"", snippet),
            severity: Severity::Info,
            duration_ms: 3000,
        },
    );
}

fn notify_saved_to_clipboard(
    feedback: &DictationFeedbackActor,
    turn_id: u32,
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
    feedback.show_terminal(
        turn_id,
        FeedbackCard {
            title: "Saved to Clipboard".to_string(),
            message: msg,
            severity: Severity::Warning,
            duration_ms: 15_000,
        },
    );
}

/// Simulates OS paste using the provided adapter.
pub async fn dispatch_to_paste_with_adapter(
    feedback: &DictationFeedbackActor,
    turn_id: u32,
    text: &str,
    input_adapter: &dyn SystemInputAdapter,
) -> Result<(), DictationError> {
    if input_adapter.has_focused_text_input() == Some(false) {
        log::info!(
            "[Dictation::Trace] OutputRouter: No focused text input detected; retaining transcript on clipboard without 350ms restore."
        );
        clipboard::set_text(text)?;
        notify_saved_to_clipboard(feedback, turn_id, text, false);
        return Ok(());
    }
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
            notify_pasted(feedback, turn_id, text);
            Ok(())
        }
        Err(e) => {
            log::warn!(
                "[Dictation::Trace] OutputRouter: Paste simulation failed ({:?}). Transcript is preserved on clipboard.",
                e
            );
            notify_saved_to_clipboard(feedback, turn_id, text, false);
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
