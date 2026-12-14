use std::sync::Arc;

use std::{
    fs::OpenOptions,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};


use crate::{
    core::{
        events::{IpcEvent, Severity, TranscriptPayload},
        state::{AppState, AppWindow, InteractionOwner, InteractionState},
    },
    pipeline::dictation::DictationOutputMode,
    services::{
        dictation::output_router::route_transcript,
        notifications::lifecycle::{self, LifecycleCard},
        translit::transliterate_if_hi,
    },
    };

/// Routes finalized transcript directly to OS input simulation without invoking LLM or TTS.
pub fn on_transcript_final(
    turn_id: u32,
    text: String,
    state: &Arc<AppState>,
) {
    if state.pipeline.dictation_state() == InteractionState::Idle {
        log::debug!(
            "[Dictation::Transcript] Dropping transcript — dictation disabled (turn: {})",
            turn_id
        );
        let notify_settings = std::sync::Arc::clone(&state.settings);

        let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
        let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
        let notify_db = state.db.clone();
        let generation = lifecycle::current_card_generation();
        state.runtime_handle.clone().spawn(async move {
            lifecycle::dictation_terminal(
                &notify_settings,
                &notify_event_sink,
                &notify_alert_sink,
                &notify_db,
                LifecycleCard {
                    title: "Dictation",
                    message: "Dictation is not ready.",
                    severity: Severity::Info,
                    duration_ms: 2000,
                },
                generation,
            )
            .await;
        });
        return;
    }

    if text.trim().is_empty() {
        // Idle-expiry empty finals stay silent, mirroring the
        // on_ptt_stop empty-window branch (F7 nit applied here too).
        let ended_by_idle = state
            .pipeline
            .dictation_ended_by_idle
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        log::info!(
            "[Dictation] Empty speech transcript received (turn: {}) -> notifying user={}",
            turn_id,
            !ended_by_idle
        );
        if !ended_by_idle {
            let notify_settings = std::sync::Arc::clone(&state.settings);

            let notify_event_sink = std::sync::Arc::clone(&state.event_sink);
            let notify_alert_sink = std::sync::Arc::clone(&state.alert_sink);
            let notify_db = state.db.clone();
            let generation = lifecycle::current_card_generation();
            state.runtime_handle.clone().spawn(async move {
            lifecycle::dictation_terminal(
                &notify_settings,
                &notify_event_sink,
                &notify_alert_sink,
                &notify_db,
                LifecycleCard {
                    title: "No Speech Detected",
                    message: "Speak clearly into the microphone",
                    severity: Severity::Warning,
                    duration_ms: 3000,
                },
                generation,
            )
            .await;
            });
        }
        crate::pipeline::dictation::ptt::after_utterance_finalized(state);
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
    let db_handle = state.db.clone();
    let text_clone = processed_text.clone();

    // Sequenced completion (F9): route -> terminal card -> re-arm run
    // in ONE async flow, so the re-arm Listening card can never be
    // overwritten/cleared by this utterance's own terminal card. The
    // end-pending decision is read inside after_utterance_finalized at
    // continuation time, so a toggle during routing still ends it.
    let completion_state = std::sync::Arc::clone(state);
    state.runtime_handle.clone().spawn(async move {
        log::info!(
            "[Dictation::Trace] Spawning output router task for mode: {:?}",
            output_mode
        );
        if let Err(e) = route_transcript(&settings_handle, &event_sink, &alert_sink, &text_clone, output_mode, &db_handle).await {
            log::warn!("[Dictation::Trace] Output routing failed: {}", e);
        }
        crate::pipeline::dictation::ptt::after_utterance_finalized(&completion_state);
    });

    log::info!(
        "[Dictation::Trace] Emitting transcript_final turn={} owner=Dictation target={} chars={}",
        turn_id,
        AppWindow::Halo,
        processed_text.chars().count()
    );
    if let Err(e) = state.event_sink.emit_to(AppWindow::Halo,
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
