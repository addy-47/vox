use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::{Receiver, Sender},
    Arc,
};

use parking_lot::Mutex;

use crate::{
    core::{
        events::{EventSink, IpcEvent, LlmTokenPayload, VoxEvent},
        metrics::TurnMetricsCollector,
        state::{AppState, InteractionOwner},
    },
    harness::stages::streaming::TextNormalizer,
    pipeline::{assistant::TurnAccumulator, target_window},
    services::{
        llm::{actor::LlmResponse, CanonicalToolCall},
        tts::actor::TtsCommand,
    },
};

/// Window over which `IpcEvent::LlmToken` emissions are coalesced before a
/// flush, matching the remote forwarder's ~33ms cadence (RULE-EVT-02).
const TOKEN_IPC_COALESCE_WINDOW: std::time::Duration = std::time::Duration::from_millis(32);
/// Buffer ceiling that forces an early token IPC flush regardless of window.
const TOKEN_IPC_MAX_BUFFER_CHARS: usize = 512;

/// Outcome of a single streaming response pass.
#[derive(Debug, Clone)]
pub enum StreamPassOutcome {
    Completed {
        assistant_text: String,
        thinking_text: String,
    },
    ToolCallsReceived {
        preamble_text: String,
        thinking_text: String,
        calls: Vec<CanonicalToolCall>,
    },
    Cancelled {
        partial_text: String,
    },
    /// Stream pass paused by Stage 1 acoustic onset; the turn is still active.
    PausedForSpeech {
        partial_text: String,
    },
    Superseded {
        stale: u32,
        current: u32,
    },
    Error(String),
}

/// Bundled handles and shared state required to route streaming LLM responses.
pub struct StreamRoutingHandles {
    pub turn_id: u32,
    pub live_turn_id: Arc<AtomicU32>,
    pub owner: InteractionOwner,
    pub accumulator: Arc<Mutex<TurnAccumulator>>,
    pub tts_tx: Option<Sender<TtsCommand>>,
    pub pending_synthesis_jobs: Arc<AtomicU32>,
    pub cancel: Arc<AtomicBool>,
    pub app_state: Arc<AppState>,
    pub event_tx: Sender<VoxEvent>,
    pub emitter: Arc<dyn EventSink>,
    pub turn_metrics: Arc<TurnMetricsCollector>,
}

impl Clone for StreamRoutingHandles {
    fn clone(&self) -> Self {
        Self {
            turn_id: self.turn_id,
            live_turn_id: Arc::clone(&self.live_turn_id),
            owner: self.owner,
            accumulator: Arc::clone(&self.accumulator),
            tts_tx: self.tts_tx.clone(),
            pending_synthesis_jobs: Arc::clone(&self.pending_synthesis_jobs),
            cancel: Arc::clone(&self.cancel),
            app_state: Arc::clone(&self.app_state),
            event_tx: self.event_tx.clone(),
            emitter: Arc::clone(&self.emitter),
            turn_metrics: Arc::clone(&self.turn_metrics),
        }
    }
}

/// Plugin managing egress token stream demuxing, TTS clause dispatch, and turn finalization.
#[derive(Debug, Clone)]
pub struct StreamRoutingStage;

impl Default for StreamRoutingStage {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamRoutingStage {
    /// Constructs a new `StreamRoutingStage` instance.
    pub fn new() -> Self {
        Self
    }

    /// Consumes incoming tokens over the duplex pipe, chunks into clauses for TTS,
    /// emits IPC token events, and routes streaming outcomes.
    pub fn route_stream(
        &self,
        handles: StreamRoutingHandles,
        response_rx: Receiver<LlmResponse>,
    ) -> Result<StreamPassOutcome, String> {
        let outcome = self.consume_stream_events(&handles, response_rx)?;

        if let Some(current) = self.superseded_turn(&handles) {
            return Ok(StreamPassOutcome::Superseded {
                stale: handles.turn_id,
                current,
            });
        }

        if let StreamPassOutcome::Completed { .. } = &outcome {
            self.emit_finished(&handles);
        }

        Ok(outcome)
    }

    /// Returns the active turn id when this pass has been superseded by a newer turn.
    fn superseded_turn(&self, handles: &StreamRoutingHandles) -> Option<u32> {
        let current = handles.live_turn_id.load(Ordering::SeqCst);
        if current != handles.turn_id {
            Some(current)
        } else {
            None
        }
    }

    /// Consumes stream responses until completion, tool call, cancellation, or error.
    fn consume_stream_events(
        &self,
        handles: &StreamRoutingHandles,
        response_rx: Receiver<LlmResponse>,
    ) -> Result<StreamPassOutcome, String> {
        let mut saw_finished = false;
        let mut thinking_buffer = String::new();
        let mut tool_calls_batch: Vec<CanonicalToolCall> = Vec::new();
        let timeout_interval = std::time::Duration::from_millis(100);
        let max_idle = std::time::Duration::from_secs(30);
        let mut last_activity = std::time::Instant::now();
        let mut pending_token_ipc = String::new();
        let mut pending_token_since: Option<std::time::Instant> = None;
        handles.accumulator.lock().provider_usage = None;

        loop {
            if let Some(current) = self.superseded_turn(handles) {
                log::info!(
                    "[Harness::Stream] Turn {} superseded by {}; aborting pass before further emission",
                    handles.turn_id,
                    current
                );
                self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
                return Ok(StreamPassOutcome::Superseded {
                    stale: handles.turn_id,
                    current,
                });
            }

            // RULE-HARN-12: an acoustic pause cancels only the stream pass. Park the
            // cognitive loop at the speech hold instead of aborting the active turn.
            if handles
                .app_state
                .pipeline
                .stream_cancel_token()
                .is_cancelled()
                && !handles.cancel.load(Ordering::Relaxed)
            {
                log::info!(
                    "[Harness::Stream] Stream paused by acoustic onset (turn {})",
                    handles.turn_id
                );
                self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
                return Ok(StreamPassOutcome::PausedForSpeech {
                    partial_text: handles.accumulator.lock().assistant_response.clone(),
                });
            }

            let next_resp = match response_rx.try_recv() {
                Ok(resp) => {
                    last_activity = std::time::Instant::now();
                    Some(resp)
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    break;
                }
            };

            let response = if let Some(resp) = next_resp {
                resp
            } else {
                if handles.cancel.load(Ordering::Relaxed) {
                    log::info!(
                        "[Harness::Stream] Stream cancelled (turn {})",
                        handles.turn_id
                    );
                    self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
                    if !tool_calls_batch.is_empty() {
                        self.flush_remainder(handles);
                        let preamble_text = handles.accumulator.lock().assistant_response.clone();
                        return Ok(StreamPassOutcome::ToolCallsReceived {
                            preamble_text,
                            thinking_text: thinking_buffer,
                            calls: tool_calls_batch,
                        });
                    }
                    self.emit_cancelled(handles);
                    return Ok(StreamPassOutcome::Cancelled {
                        partial_text: handles.accumulator.lock().assistant_response.clone(),
                    });
                }

                let wait = if pending_token_ipc.is_empty() {
                    timeout_interval
                } else {
                    TOKEN_IPC_COALESCE_WINDOW
                };
                match response_rx.recv_timeout(wait) {
                    Ok(resp) => {
                        last_activity = std::time::Instant::now();
                        resp
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        self.flush_token_ipc_if_due(
                            handles,
                            &mut pending_token_ipc,
                            &mut pending_token_since,
                        );
                        if last_activity.elapsed() > max_idle {
                            log::error!(
                                "[Harness::Stream] Stream timed out after 30s idle (turn {})",
                                handles.turn_id
                            );
                            self.flush_token_ipc(
                                handles,
                                &mut pending_token_ipc,
                                &mut pending_token_since,
                            );
                            return Err(format!(
                                "LLM provider response timed out after {:?}",
                                max_idle
                            ));
                        }
                        continue;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        break;
                    }
                }
            };

            match response {
                LlmResponse::Thinking(text) => {
                    log::debug!(
                        "[Harness::Stream] Thinking token received (turn {}, len {})",
                        handles.turn_id,
                        text.len()
                    );
                    thinking_buffer.push_str(&text);
                }
                LlmResponse::Token(token) => {
                    handles.turn_metrics.record_llm_first_token();
                    self.handle_token(
                        token,
                        handles,
                        &mut pending_token_ipc,
                        &mut pending_token_since,
                    );
                }
                LlmResponse::ToolCall(call) => {
                    self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
                    handles.turn_metrics.record_llm_first_token();
                    log::info!(
                        "[Harness::Stream] ToolCall '{}' ({}) batched (turn {}, total_in_batch {})",
                        call.name,
                        call.id,
                        handles.turn_id,
                        tool_calls_batch.len() + 1
                    );
                    tool_calls_batch.push(call);
                }
                LlmResponse::Usage(usage) => {
                    log::debug!(
                        "[Harness::Stream] Provider usage received (turn {}, prompt {}, completion {})",
                        handles.turn_id,
                        usage.prompt_tokens,
                        usage.completion_tokens
                    );
                    handles.accumulator.lock().provider_usage = Some(usage);
                }
                LlmResponse::Finished => {
                    saw_finished = true;
                    break;
                }
                LlmResponse::Cancelled => {
                    log::info!(
                        "[Harness::Stream] Stream cancelled (turn {})",
                        handles.turn_id
                    );
                    self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
                    if !tool_calls_batch.is_empty() {
                        self.flush_remainder(handles);
                        let preamble_text = handles.accumulator.lock().assistant_response.clone();
                        return Ok(StreamPassOutcome::ToolCallsReceived {
                            preamble_text,
                            thinking_text: thinking_buffer,
                            calls: tool_calls_batch,
                        });
                    }
                    self.emit_cancelled(handles);
                    return Ok(StreamPassOutcome::Cancelled {
                        partial_text: handles.accumulator.lock().assistant_response.clone(),
                    });
                }
                LlmResponse::Error(err) => {
                    log::error!(
                        "[Harness::Stream] Stream error received (turn {}): {:?}",
                        handles.turn_id,
                        err
                    );
                    self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
                    if let Err(e) = handles.event_tx.send(VoxEvent::Error(err.clone())) {
                        log::warn!("[Harness::Stream] Failed to dispatch Error: {}", e);
                    }
                    return Ok(StreamPassOutcome::Error(format!(
                        "LLM stream error: {:?}",
                        err
                    )));
                }
            }
        }

        if !saw_finished && !handles.cancel.load(Ordering::Relaxed) {
            log::error!(
                "[Harness::Stream] LLM stream disconnected prematurely before Finished (turn {})",
                handles.turn_id
            );
            self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);
            return Err("LLM stream disconnected prematurely".to_string());
        }

        self.flush_token_ipc(handles, &mut pending_token_ipc, &mut pending_token_since);

        if !tool_calls_batch.is_empty() {
            self.flush_remainder(handles);
            let preamble_text = handles.accumulator.lock().assistant_response.clone();
            log::info!(
                "[Harness::Stream] Tool calls batch finalized (turn {}, preamble_chars {}, calls {})",
                handles.turn_id,
                preamble_text.len(),
                tool_calls_batch.len()
            );
            Ok(StreamPassOutcome::ToolCallsReceived {
                preamble_text,
                thinking_text: thinking_buffer,
                calls: tool_calls_batch,
            })
        } else {
            self.flush_remainder(handles);
            let full_text = handles.accumulator.lock().assistant_response.clone();
            Ok(StreamPassOutcome::Completed {
                assistant_text: full_text,
                thinking_text: thinking_buffer,
            })
        }
    }

    /// Pushes the token to the clause chunker (immediately, for TTS onset)
    /// and buffers its IPC emission into the coalescing window.
    fn handle_token(
        &self,
        token: String,
        handles: &StreamRoutingHandles,
        pending_token_ipc: &mut String,
        pending_token_since: &mut Option<std::time::Instant>,
    ) {
        self.flush_token_ipc_if_due(handles, pending_token_ipc, pending_token_since);
        if pending_token_since.is_none() {
            *pending_token_since = Some(std::time::Instant::now());
        }
        pending_token_ipc.push_str(&token);
        if pending_token_ipc.len() >= TOKEN_IPC_MAX_BUFFER_CHARS {
            self.flush_token_ipc(handles, pending_token_ipc, pending_token_since);
        }
        let clauses = handles.accumulator.lock().push_token(&token);
        if !clauses.is_empty() {
            self.dispatch_clauses(clauses, handles);
        }
    }

    /// Flushes buffered token IPC when the coalescing window has elapsed.
    fn flush_token_ipc_if_due(
        &self,
        handles: &StreamRoutingHandles,
        pending_token_ipc: &mut String,
        pending_token_since: &mut Option<std::time::Instant>,
    ) {
        let due = pending_token_since
            .map(|since| since.elapsed() >= TOKEN_IPC_COALESCE_WINDOW)
            .unwrap_or(false);
        if due {
            self.flush_token_ipc(handles, pending_token_ipc, pending_token_since);
        }
    }

    /// Emits any buffered coalesced token IPC as one event, preserving order.
    fn flush_token_ipc(
        &self,
        handles: &StreamRoutingHandles,
        pending_token_ipc: &mut String,
        pending_token_since: &mut Option<std::time::Instant>,
    ) {
        if pending_token_ipc.is_empty() {
            *pending_token_since = None;
            return;
        }
        let buffered = std::mem::take(pending_token_ipc);
        *pending_token_since = None;
        self.emit_token_ipc(&buffered, handles);
    }

    /// Emits a single token to the frontend IPC rail.
    fn emit_token_ipc(&self, token: &str, handles: &StreamRoutingHandles) {
        let target = target_window(handles.owner);
        let payload = IpcEvent::LlmToken(LlmTokenPayload {
            turn_id: handles.turn_id,
            token: token.to_string(),
        });
        if let Err(e) = handles.emitter.emit_to(target, payload) {
            log::trace!("[Harness::Stream] Failed to emit LlmToken IPC: {}", e);
        }
    }

    /// Dispatches extracted text clauses to the TTS synthesis worker.
    fn dispatch_clauses(&self, clauses: Vec<String>, handles: &StreamRoutingHandles) {
        let Some(ref tx) = handles.tts_tx else {
            return;
        };

        let first_clause_id = handles.accumulator.lock().claim_clause_ids(clauses.len());
        for (index, clause) in clauses.into_iter().enumerate() {
            let normalized = TextNormalizer::normalize_for_speech(&clause);
            if normalized.is_empty() {
                continue;
            }
            let clause_id = first_clause_id + index as u32;
            let clause_chars = normalized.chars().count();
            let clause_words = normalized.split_whitespace().count();
            let queued = handles
                .pending_synthesis_jobs
                .fetch_add(1, Ordering::Relaxed)
                + 1;
            let cmd = TtsCommand::Generate {
                turn_id: handles.turn_id,
                text: normalized,
            };
            if let Err(e) = tx.send(cmd) {
                handles
                    .pending_synthesis_jobs
                    .fetch_sub(1, Ordering::Relaxed);
                log::warn!("[Harness::Stream] Failed to dispatch clause to TTS: {}", e);
            } else {
                handles.turn_metrics.record_tts_chunk0_dispatch();
                log::info!(
                    "[Harness::Stream] Clause dispatched (turn {}, clause {}, chars {}, words {}, pending_jobs {})",
                    handles.turn_id,
                    clause_id,
                    clause_chars,
                    clause_words,
                    queued
                );
            }
        }
    }

    /// Flushes unpunctuated tail remainder to the TTS worker.
    fn flush_remainder(&self, handles: &StreamRoutingHandles) {
        let remainder = handles.accumulator.lock().flush_chunker();
        let Some(remainder_text) = remainder else {
            return;
        };
        let normalized = TextNormalizer::normalize_for_speech(&remainder_text);
        if normalized.is_empty() {
            return;
        }
        let Some(ref tx) = handles.tts_tx else {
            return;
        };

        let remainder_chars = normalized.chars().count();
        let remainder_words = normalized.split_whitespace().count();
        let clause_id = handles.accumulator.lock().claim_clause_ids(1);
        handles
            .pending_synthesis_jobs
            .fetch_add(1, Ordering::Relaxed);
        let queued = handles.pending_synthesis_jobs.load(Ordering::Relaxed);
        let cmd = TtsCommand::Generate {
            turn_id: handles.turn_id,
            text: normalized,
        };
        if let Err(e) = tx.send(cmd) {
            handles
                .pending_synthesis_jobs
                .fetch_sub(1, Ordering::Relaxed);
            log::warn!(
                "[Harness::Stream] Failed to dispatch remainder to TTS: {}",
                e
            );
        } else {
            log::info!(
                "[Harness::Stream] Remainder flushed (turn {}, clause {}, chars {}, words {}, pending_jobs {})",
                handles.turn_id,
                clause_id,
                remainder_chars,
                remainder_words,
                queued
            );
        }
    }

    /// Emits `VoxEvent::Cancelled` if turn was aborted during stream.
    fn emit_cancelled(&self, handles: &StreamRoutingHandles) {
        let event = VoxEvent::Cancelled {
            turn_id: handles.turn_id,
            owner: InteractionOwner::Assistant,
        };
        if let Err(e) = handles.event_tx.send(event) {
            log::warn!("[Harness::Stream] Failed to dispatch Cancelled: {}", e);
        }
    }

    /// Emits `VoxEvent::LlmFinished` upon complete stream consumption.
    pub fn emit_finished(&self, handles: &StreamRoutingHandles) {
        if handles.cancel.load(Ordering::Relaxed) || self.superseded_turn(handles).is_some() {
            return;
        }

        let (response_chars, response_words) = {
            let acc = handles.accumulator.lock();
            (
                acc.assistant_response.chars().count(),
                acc.assistant_response.split_whitespace().count(),
            )
        };
        handles
            .turn_metrics
            .record_llm_stats(response_chars, response_words);
        log::info!(
            "[Harness::Stream] Stream finished (turn {}, response_chars {}, response_words {})",
            handles.turn_id,
            response_chars,
            response_words
        );

        let event = VoxEvent::LlmFinished {
            turn_id: handles.turn_id,
        };
        if let Err(e) = handles.event_tx.send(event) {
            log::warn!("[Harness::Stream] Failed to dispatch LlmFinished: {}", e);
        }
    }
}
