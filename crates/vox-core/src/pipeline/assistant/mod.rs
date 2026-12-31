use std::sync::Arc;

pub mod error;
pub mod interrupt;
pub mod llm;
pub mod playback;
pub mod ptt;
pub mod session;
pub mod speech;
pub mod tasks;
pub mod text;
pub mod transcript;

use std::mem::take;

use crate::{
    core::{
        events::{
            IpcEvent, PendingQuestion, QuestionItem, QuestionPromptedPayload,
            QuestionResolvedPayload, QuestionResponder, ToolActivityPayload, UserAnswerResolution,
            UserQuestionAnswer, VoxEvent,
        },
        state::{AppState, InteractionOwner, InteractionState},
    },
    harness::stages::{speech::dispatch_tts_response, streaming::ClauseChunker},
    pipeline::{router::RoutingContext, target_window, transition},
    services::{audio::aec::AecCommand, llm::TokenUsage},
};

/// Canonical turn-level textual accumulator and TTS clause chunker.
#[derive(Debug, Clone)]
pub struct TurnAccumulator {
    pub chunker: ClauseChunker,
    pub assistant_response: String,
    pub user_transcript: String,
    /// Holds the earlier spoken fragment(s) when the user pauses mid-sentence (`Thinking`),
    /// resumes speaking (`SpeechStart`), and continues the same logical turn.
    pub continuation_prefix: String,
    /// True when a new `SpeechStart` interrupted `Thinking` before the previous segment's
    /// `TranscriptFinal` arrived from the STT worker, allowing `on_transcript_final` to
    /// capture the late-arriving segment into `continuation_prefix` while in `Listening`.
    pub awaiting_continuation: bool,
    /// Physical speech segment bound at Stage 1, used for utterance-based late-final detection.
    pub bound_utterance_id: Option<u32>,
    /// Last provider-reported usage for the active stream pass.
    pub provider_usage: Option<TokenUsage>,
    next_clause_seq: u32,
}

impl Default for TurnAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl TurnAccumulator {
    /// Creates a new empty TurnAccumulator.
    pub fn new() -> Self {
        Self {
            chunker: ClauseChunker::new(),
            assistant_response: String::new(),
            user_transcript: String::new(),
            continuation_prefix: String::new(),
            awaiting_continuation: false,
            bound_utterance_id: None,
            provider_usage: None,
            next_clause_seq: 0,
        }
    }

    /// Resets all internal buffers (including continuation state) to a clean state.
    pub fn clear(&mut self) {
        self.chunker.clear();
        self.assistant_response.clear();
        self.user_transcript.clear();
        self.continuation_prefix.clear();
        self.awaiting_continuation = false;
        self.bound_utterance_id = None;
        self.provider_usage = None;
        self.next_clause_seq = 0;
    }

    /// Resets assistant output and clause chunker state for a cancelled turn without wiping continuation prefix.
    pub fn reset_assistant_output(&mut self) {
        self.chunker.clear();
        self.assistant_response.clear();
        self.next_clause_seq = 0;
    }

    /// Preserves any recognized user transcript across a mid-thought continuation (`Thinking` -> `Listening`)
    /// while resetting assistant output and clause chunker state from the aborted premature LLM pass.
    pub fn stash_for_continuation(&mut self) {
        self.chunker.clear();
        self.assistant_response.clear();
        self.next_clause_seq = 0;

        let prev = self.user_transcript.trim().to_string();
        self.user_transcript.clear();
        if !prev.is_empty() {
            if self.continuation_prefix.is_empty() {
                self.continuation_prefix = prev;
            } else {
                self.continuation_prefix.push(' ');
                self.continuation_prefix.push_str(&prev);
            }
            self.awaiting_continuation = false;
        } else if self.continuation_prefix.is_empty() {
            // The previous segment's STT Final is still in flight on the STT thread;
            // mark awaiting_continuation so `on_transcript_final` captures it when it lands.
            self.awaiting_continuation = true;
        }
    }

    /// Appends a late-arriving segment transcript into `continuation_prefix`.
    pub fn append_continuation_prefix(&mut self, segment: &str) {
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            if self.continuation_prefix.is_empty() {
                self.continuation_prefix = trimmed.to_string();
            } else {
                self.continuation_prefix.push(' ');
                self.continuation_prefix.push_str(trimmed);
            }
        }
        self.awaiting_continuation = false;
    }

    /// Merges any stashed `continuation_prefix` with `new_segment` and stores it as `user_transcript`.
    /// Consumes only `continuation_prefix` so a previously committed `user_transcript`
    /// can never bleed into the next turn.
    pub fn resolve_merged_transcript(&mut self, new_segment: &str) -> String {
        self.awaiting_continuation = false;
        let trimmed_new = new_segment.trim();
        let prefix = take(&mut self.continuation_prefix);

        let merged = match (!prefix.is_empty(), !trimmed_new.is_empty()) {
            (true, true) => format!("{} {}", prefix, trimmed_new),
            (true, false) => prefix,
            (false, true) => trimmed_new.to_string(),
            (false, false) => String::new(),
        };

        self.user_transcript = merged.clone();
        merged
    }

    /// Appends incoming token to assistant response and extracts speakable clauses.
    pub fn push_token(&mut self, token: &str) -> Vec<String> {
        self.assistant_response.push_str(token);
        self.chunker.push_str(token)
    }

    /// Flushes any remaining unpunctuated text from the clause chunker.
    pub fn flush_chunker(&mut self) -> Option<String> {
        self.chunker.flush()
    }

    /// Claims a contiguous block of TTS clause sequence ids for dispatched clauses.
    pub fn claim_clause_ids(&mut self, count: usize) -> u32 {
        let first = self.next_clause_seq;
        self.next_clause_seq += count as u32;
        first
    }

    /// Sets the recognized user transcript.
    pub fn set_user_transcript(&mut self, text: String) {
        self.user_transcript = text;
    }

    /// Extracts the full assistant response, leaving an empty string in place.
    pub fn take_assistant_response(&mut self) -> String {
        take(&mut self.assistant_response)
    }

    /// Returns a copy of the current user transcript.
    pub fn user_transcript(&self) -> String {
        self.user_transcript.clone()
    }
}

/// Main event dispatcher for the assistant domain.
pub fn handle_event(state: &Arc<AppState>, ctx: &RoutingContext, event: VoxEvent) {
    match event {
        VoxEvent::SessionStart { owner, session_id } => {
            session::on_session_start(owner, session_id, state, ctx);
        }
        VoxEvent::PauseSession => session::on_pause(state, ctx),
        VoxEvent::ResumeSession => session::on_resume(state, ctx),
        VoxEvent::EndSession { force } => session::on_end(state, ctx, force),
        VoxEvent::StopTurn => session::on_stop_turn(state, ctx),

        VoxEvent::PttStart {
            owner: InteractionOwner::Assistant,
        } => {
            ptt::on_ptt_start(state, ctx);
        }
        VoxEvent::PttStop {
            owner: InteractionOwner::Assistant,
        } => {
            ptt::on_ptt_stop(state, ctx);
        }
        VoxEvent::PttCancel {
            owner: InteractionOwner::Assistant,
        } => {
            ptt::on_ptt_cancel(state, ctx);
        }
        VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        } => {
            speech::on_speech_start(state, ctx);
        }
        VoxEvent::SpeechEnd {
            owner: InteractionOwner::Assistant,
        } => {
            speech::on_speech_end(state, ctx);
        }
        VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text,
        } => {
            transcript::on_transcript_final(turn_id, text, state, ctx);
        }
        VoxEvent::Cancelled {
            owner: InteractionOwner::Assistant,
            turn_id,
        } => {
            error::on_cancelled(turn_id, state, ctx);
        }

        VoxEvent::TextInput { text } => {
            text::on_text_input(text, state, ctx);
        }
        VoxEvent::LlmFinished { turn_id } => {
            llm::on_llm_finished(turn_id, state, ctx);
        }
        VoxEvent::PlaybackStarted { turn_id } => {
            playback::on_playback_started(turn_id, state, ctx);
        }
        VoxEvent::PlaybackFinished { turn_id } => {
            playback::on_playback_finished(turn_id, state, ctx);
        }
        VoxEvent::TaskFinished {
            task_id,
            session_id,
            status,
            description,
            log_tail,
        } => {
            tasks::on_task_finished(task_id, session_id, status, description, log_tail, state, ctx);
        }
        VoxEvent::QuestionPrompted {
            turn_id,
            call_id,
            questions,
            responder,
        } => {
            on_question_prompted(state, ctx, turn_id, call_id, questions, responder);
        }
        VoxEvent::UserAnswerSubmitted {
            turn_id,
            call_id,
            answers,
            skipped,
            ..
        } => {
            on_user_answer_submitted(state, ctx, turn_id, call_id, answers, skipped);
        }
        _ => {}
    }
}

/// Stores the pending question's responder, enters `AwaitingInput`, and emits the prompt.
fn on_question_prompted(
    state: &Arc<AppState>,
    ctx: &RoutingContext,
    turn_id: u32,
    call_id: String,
    questions: Vec<QuestionItem>,
    responder: QuestionResponder,
) {
    let Some(sender) = responder.lock().take() else {
        return;
    };
    let pending = PendingQuestion {
        turn_id,
        call_id: call_id.clone(),
        questions: questions.clone(),
        responder: sender,
        claimed: false,
    };
    // Publish the question before emitting or transitioning: observers that react to the
    // prompt must always find the pending question already stored.
    let replaced = state.pipeline.pending_question.lock().replace(pending);
    state.pipeline.pending_question_notify.notify_waiters();

    // Never drop a replaced responder silently (ISS-02): dismiss it cleanly so
    // its parked ask_user resolves instead of hanging or completing spuriously.
    if let Some(old) = replaced {
        emit_activity(
            &state.event_sink,
            ctx,
            ToolActivityPayload::QuestionResolved(QuestionResolvedPayload {
                turn_id: old.turn_id,
                call_id: old.call_id,
                status: "dismissed".to_string(),
                answers: Vec::new(),
            }),
        );
        let _ = old.responder.send(UserAnswerResolution::Dismissed);
    }

    emit_activity(
        &state.event_sink,
        ctx,
        ToolActivityPayload::QuestionPrompted(QuestionPromptedPayload {
            turn_id,
            call_id,
            questions: questions.clone(),
        }),
    );

    dispatch_prompt_tts(state, turn_id, &questions);
    transition(
        InteractionState::AwaitingInput,
        None,
        ctx,
        &state.event_sink,
        state,
    );
}

/// Speaks a concise prompt so playback drives `AwaitingInput -> Speaking -> AwaitingInput`.
fn dispatch_prompt_tts(state: &Arc<AppState>, turn_id: u32, questions: &[QuestionItem]) {
    let Some(first) = questions.first() else {
        return;
    };
    let text = if questions.len() == 1 {
        first.question.clone()
    } else {
        format!(
            "I have {} questions. First: {}",
            questions.len(),
            first.question
        )
    };

    if let Ok(guard) = state.engine.try_lock() {
        if let Some(ref engine) = *guard {
            if let Some(ref tts_tx) = engine.tts_tx {
                if let Err(e) =
                    dispatch_tts_response(tts_tx, turn_id, text, &state.pipeline.pending_tts_jobs)
                {
                    log::warn!("[Pipeline::Assistant] Failed to dispatch prompt TTS: {}", e);
                }
            }
        }
    }
}

/// Resolves the pending question exactly once (first responder wins).
fn on_user_answer_submitted(
    state: &Arc<AppState>,
    ctx: &RoutingContext,
    turn_id: u32,
    call_id: String,
    answers: Vec<UserQuestionAnswer>,
    skipped: bool,
) {
    let current = state.pipeline.state();
    let accepts =
        current == InteractionState::AwaitingInput || current == InteractionState::Speaking;

    // Take under one guard: no take/restore dance, and a foreign or late call is a no-op.
    let question = {
        let mut guard = state.pipeline.pending_question.lock();
        match guard.as_ref() {
            Some(q) if q.turn_id == turn_id && q.call_id == call_id => {
                if !accepts && !q.claimed {
                    log::debug!(
                        "[Pipeline::Assistant] UserAnswerSubmitted dropped in {:?}",
                        current
                    );
                    return;
                }
                guard.take()
            }
            _ => {
                log::debug!(
                    "[Pipeline::Assistant] UserAnswerSubmitted for unknown call {} in {:?}",
                    call_id,
                    current
                );
                return;
            }
        }
    };
    let Some(question) = question else {
        return;
    };
    state.pipeline.pending_question_notify.notify_waiters();

    // RULE-EVT-14 order: mute TTS, emit, transition, then resolve the oneshot.
    if accepts {
        if let Ok(guard) = state.engine.try_lock() {
            if let Some(ref engine) = *guard {
                engine.playback_engine.cancel();
                if let Some(ref aec_tx) = engine.aec_tx {
                    let _ = aec_tx.send(AecCommand::ClearRenderQueue);
                }
            }
        }
    }

    let status = if skipped { "skipped" } else { "answered" };
    emit_activity(
        &state.event_sink,
        ctx,
        ToolActivityPayload::QuestionResolved(QuestionResolvedPayload {
            turn_id,
            call_id,
            status: status.to_string(),
            answers: answers.clone(),
        }),
    );

    if accepts && current != InteractionState::Working {
        transition(
            InteractionState::Working,
            None,
            ctx,
            &state.event_sink,
            state,
        );
    }

    let resolution = if skipped {
        UserAnswerResolution::Skipped
    } else {
        UserAnswerResolution::Answered { answers }
    };
    let _ = question.responder.send(resolution);
}

/// Dismisses any pending question, emitting a dismissed resolution.
pub(crate) fn mod_dismiss_pending_question(ctx: &RoutingContext, state: &Arc<AppState>) {
    let pending = state.pipeline.pending_question.lock().take();
    state.pipeline.pending_question_notify.notify_waiters();
    if let Some(pending) = pending {
        emit_activity(
            &state.event_sink,
            ctx,
            ToolActivityPayload::QuestionResolved(QuestionResolvedPayload {
                turn_id: pending.turn_id,
                call_id: pending.call_id,
                status: "dismissed".to_string(),
                answers: Vec::new(),
            }),
        );
        let _ = pending.responder.send(UserAnswerResolution::Dismissed);
    }
}

/// Emits a tool_activity payload to the main window.
fn emit_activity(
    event_sink: &std::sync::Arc<dyn crate::core::events::EventSink>,
    ctx: &RoutingContext,
    payload: ToolActivityPayload,
) {
    if let Err(e) = event_sink.emit_to(target_window(ctx.owner), IpcEvent::ToolActivity(payload)) {
        log::warn!("[Pipeline::Assistant] Failed to emit tool_activity: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::TurnAccumulator;

    #[test]
    fn stash_for_continuation_moves_the_user_transcript_into_the_prefix() {
        let mut acc = TurnAccumulator::new();
        acc.set_user_transcript("first part".to_string());

        acc.stash_for_continuation();

        assert_eq!(acc.continuation_prefix, "first part");
        assert!(acc.user_transcript.is_empty());
        assert!(!acc.awaiting_continuation);
    }

    #[test]
    fn stash_for_continuation_awaits_a_late_final() {
        let mut acc = TurnAccumulator::new();

        acc.stash_for_continuation();

        assert!(acc.continuation_prefix.is_empty());
        assert!(acc.awaiting_continuation);
    }

    #[test]
    fn stash_for_continuation_appends_to_an_existing_prefix() {
        let mut acc = TurnAccumulator::new();
        acc.set_user_transcript("second part".to_string());
        acc.stash_for_continuation();
        acc.set_user_transcript("third part".to_string());

        acc.stash_for_continuation();

        assert_eq!(acc.continuation_prefix, "second part third part");
    }

    #[test]
    fn append_continuation_prefix_appends_the_late_segment() {
        let mut acc = TurnAccumulator::new();
        acc.stash_for_continuation();

        acc.append_continuation_prefix("late words");

        assert_eq!(acc.continuation_prefix, "late words");
        assert!(!acc.awaiting_continuation);
    }

    #[test]
    fn resolve_merged_transcript_joins_the_prefix_and_the_new_text() {
        let mut acc = TurnAccumulator::new();
        acc.append_continuation_prefix("first part");

        let merged = acc.resolve_merged_transcript("second part");

        assert_eq!(merged, "first part second part");
        assert_eq!(acc.user_transcript, "first part second part");
        assert!(acc.continuation_prefix.is_empty());
    }

    #[test]
    fn resolve_merged_transcript_promotes_the_prefix() {
        let mut acc = TurnAccumulator::new();
        acc.append_continuation_prefix("first part");

        let merged = acc.resolve_merged_transcript("   ");

        assert_eq!(merged, "first part");
        assert_eq!(acc.user_transcript, "first part");
    }

    #[test]
    fn clear_resets_the_continuation_state() {
        let mut acc = TurnAccumulator::new();
        acc.append_continuation_prefix("first part");
        acc.set_user_transcript("second part".to_string());

        acc.clear();

        assert!(acc.continuation_prefix.is_empty());
        assert!(acc.user_transcript.is_empty());
        assert!(!acc.awaiting_continuation);
    }
}
