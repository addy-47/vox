use std::sync::Arc;

use std::{
    fs::OpenOptions,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    core::{
        events::{IpcEvent, Severity, TranscriptPayload, VoxEvent},
        state::{AppState, AppWindow, InteractionOwner, InteractionState},
    },
    pipeline::dictation::{ptt::after_utterance_finalized, DictationOutputMode, DictationSession},
    services::{
        dictation::output_router::{route_transcript, RouteTranscriptRequest},
        notifications::lifecycle::FeedbackCard,
        translit::transliterate_if_hi,
    },
};

/// Routes finalized transcript directly to OS input simulation without invoking LLM or TTS.
pub fn on_transcript_final(
    turn_id: u32,
    text: String,
    state: &Arc<AppState>,
    session: &mut Option<DictationSession>,
) {
    if let Some(active) = session.as_ref() {
        if !active.matches_turn(turn_id) {
            log::debug!(
                "[Dictation::Transcript] Dropping stale transcript (turn {} vs session {})",
                turn_id,
                active.turn_id
            );
            return;
        }
    }
    if state.pipeline.dictation_state() == InteractionState::Idle {
        log::debug!(
            "[Dictation::Transcript] Dropping transcript — dictation disabled (turn: {})",
            turn_id
        );
        state.dictation_feedback.show_terminal(
            turn_id,
            FeedbackCard {
                title: "Dictation".to_string(),
                message: "Dictation is not ready.".to_string(),
                severity: Severity::Info,
                duration_ms: 2000,
            },
        );
        return;
    }

    if text.trim().is_empty() {
        // Idle-expiry empty finals stay silent (RULE-DICT-03.4).
        let closed_by_idle = session
            .as_ref()
            .is_some_and(|active| active.closing && active.closed_by_idle);
        log::info!(
            "[Dictation] Empty speech transcript received (turn: {}) -> notifying user={}",
            turn_id,
            !closed_by_idle
        );
        if !closed_by_idle {
            state.dictation_feedback.show_terminal(
                turn_id,
                FeedbackCard {
                    title: "No Speech Detected".to_string(),
                    message: "Speak clearly into the microphone".to_string(),
                    severity: Severity::Warning,
                    duration_ms: 3000,
                },
            );
        }
        after_utterance_finalized(state, session);
        return;
    }

    log::info!("[Dictation] Transcribed: \"{}\" (turn: {})", text, turn_id);

    let transliterate_enabled = state
        .settings
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .stt
        .transliterate_enabled;
    let processed_text = transliterate_if_hi(&text, true, transliterate_enabled, &state.paths);

    let output_mode = state
        .settings
        .read()
        .map(|s| s.dictation.output_mode)
        .unwrap_or(DictationOutputMode::Paste);

    log::info!(
        "[Dictation::Trace] Final transcript prepared: '{}' (transliterated: '{}', output_mode: {:?})",
        text,
        processed_text,
        output_mode
    );

    *state.dictation_last_transcript.lock() = Some(processed_text.clone());
    state
        .pipeline
        .transcript_history
        .lock()
        .push_back(processed_text.clone());
    append_to_cache_history(&processed_text, &state.paths);

    let settings_handle = std::sync::Arc::clone(&state.settings);
    let event_sink = std::sync::Arc::clone(&state.event_sink);
    let alert_sink = std::sync::Arc::clone(&state.alert_sink);
    let feedback = Arc::clone(&state.dictation_feedback);
    let db_handle = state.db.clone();
    #[cfg(desktop)]
    let (route_text, skip_empty_route) = {
        use crate::services::dictation::session::{paste_transport, PasteTransport};
        if output_mode == DictationOutputMode::Paste
            && !transliterate_enabled
            && paste_transport() == PasteTransport::UinputTyping
        {
            let (tail, used_prefix) = state
                .local_agreement
                .lock()
                .finish_utterance(turn_id, &processed_text);
            (tail.clone(), used_prefix && tail.is_empty())
        } else {
            (processed_text.clone(), false)
        }
    };
    #[cfg(not(desktop))]
    let (route_text, skip_empty_route) = (processed_text.clone(), false);

    // Async completion (RULE-DICT-03.3): routing runs off-router and reports
    // back via DictationOutputComplete; dictation stays Thinking until then.
    let completion_state = std::sync::Arc::clone(state);
    let flash_text = processed_text.clone();
    state.runtime_handle.clone().spawn(async move {
        if skip_empty_route {
            feedback.show_terminal(
                turn_id,
                FeedbackCard {
                    title: "Pasted".to_string(),
                    message: format!("“{}”", flash_text),
                    severity: Severity::Info,
                    duration_ms: 3000,
                },
            );
        } else {
            log::info!(
                "[Dictation::Trace] Spawning output router task for mode: {:?}",
                output_mode
            );
            if let Err(e) = route_transcript(RouteTranscriptRequest {
                settings: &settings_handle,
                event_sink: &event_sink,
                alert_sink: &alert_sink,
                db: &db_handle,
                feedback: &feedback,
                turn_id,
                text: &route_text,
                output_mode,
            })
            .await
            {
                log::warn!("[Dictation::Trace] Output routing failed: {}", e);
            }
        }
        match completion_state.event_tx.lock().clone() {
            Some(event_tx) => {
                if let Err(e) = event_tx.send(VoxEvent::DictationOutputComplete { turn_id }) {
                    log::warn!(
                        "[Dictation::Trace] Failed to send DictationOutputComplete: {}",
                        e
                    );
                }
            }
            None => {
                log::warn!(
                    "[Dictation::Trace] No event router for DictationOutputComplete (turn {})",
                    turn_id
                );
            }
        }
    });

    log::info!(
        "[Dictation::Trace] Emitting transcript_final turn={} owner=Dictation target={} chars={}",
        turn_id,
        AppWindow::Halo,
        processed_text.chars().count()
    );
    if let Err(e) = state.event_sink.emit_to(
        AppWindow::Halo,
        IpcEvent::TranscriptFinal(TranscriptPayload {
            turn_id,
            text: processed_text,
            owner: Some(InteractionOwner::Dictation),
        }),
    ) {
        log::warn!(
            "[Dictation::Trace] Failed to emit transcript_final to Halo HUD: {}",
            e
        );
    }
}

/// Appends a finalized dictation transcript record into durable JSONL history.
fn append_to_cache_history(text: &str, paths: &crate::utils::paths::VoxPaths) {
    let file_path = paths.dictation_history_file();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let entry = serde_json::json!({
        "timestamp": now,
        "text": text,
    });

    if let Ok(json_line) = serde_json::to_string(&entry) {
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file_path)
        {
            let _ = writeln!(file, "{}", json_line);
        }
    }
}
