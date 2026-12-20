use std::{
    collections::{BTreeMap, HashMap},
    sync::mpsc,
};

use futures_util::StreamExt;
use serde::Deserialize;

use super::{config::ConnectionConfig, sse::SseDecoder, think_tags::ThinkTagDemuxer};
use crate::{
    harness::ChatMessage,
    services::llm::{
        catalog::ResponseEnvelope, CanonicalToolCall, GenerationRequest, LlmError,
        OutputConstraint, TokenUsage,
    },
};

#[derive(Deserialize)]
struct ChatCompletionChunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
}

/// Provider-reported usage on the final chunk. Fields stay optional so a
/// partial upstream payload never turns into invented counts.
#[derive(Deserialize, Clone, Copy, Default)]
pub(crate) struct ChatUsage {
    #[serde(default)]
    prompt_tokens: Option<u32>,
    #[serde(default)]
    completion_tokens: Option<u32>,
}

impl ChatUsage {
    /// Returns both counts only when the upstream supplied both.
    pub(crate) fn into_token_usage(self) -> Option<TokenUsage> {
        Some(TokenUsage {
            prompt_tokens: self.prompt_tokens?,
            completion_tokens: self.completion_tokens?,
        })
    }
}

#[derive(Deserialize)]
struct ChunkChoice {
    delta: ChunkDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    thought: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ChunkDeltaToolCall>>,
}

#[derive(Deserialize, Clone)]
pub(crate) struct ChunkDeltaToolCall {
    index: Option<usize>,
    id: Option<String>,
    #[serde(default)]
    function: Option<ChunkDeltaFunction>,
}

#[derive(Deserialize, Clone)]
struct ChunkDeltaFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Default)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments_buffer: String,
}

impl PendingToolCall {
    fn apply_delta(&mut self, tc: ChunkDeltaToolCall) {
        if let Some(id) = tc.id {
            self.id = id;
        }
        if let Some(func) = tc.function {
            if let Some(name) = func.name {
                self.name.push_str(&name);
            }
            if let Some(args) = func.arguments {
                self.arguments_buffer.push_str(&args);
            }
        }
    }

    fn into_canonical(self) -> Option<CanonicalToolCall> {
        if self.name.is_empty() {
            return None;
        }
        let id = if self.id.is_empty() {
            format!("call_{}", uuid::Uuid::new_v4().simple())
        } else {
            self.id
        };
        let arguments = if self.arguments_buffer.trim().is_empty() {
            serde_json::json!({})
        } else {
            match serde_json::from_str::<serde_json::Value>(&self.arguments_buffer) {
                Ok(val) => val,
                Err(err) => {
                    log::warn!(
                        "[ChatCompletions] Rejecting invalid JSON tool arguments for {}: {}",
                        self.name,
                        err
                    );
                    return None;
                }
            }
        };
        Some(CanonicalToolCall {
            id,
            name: self.name,
            arguments,
        })
    }
}

/// Streaming tool-call accumulator shared by the transport and the capability probe.
/// Keys fragments by (index, id) per spec §4.1: a fragment carrying an id addresses
/// that id directly, id-less fragments route to the last id seen for their index.
#[derive(Default)]
pub(crate) struct ToolCallAccumulator {
    pending: BTreeMap<(usize, String), PendingToolCall>,
    index_ids: HashMap<usize, String>,
}

impl ToolCallAccumulator {
    /// Folds one parsed tool-call delta fragment into the accumulator.
    pub(crate) fn feed_delta(&mut self, tc: ChunkDeltaToolCall) {
        let idx = tc.index.unwrap_or(0);
        if let Some(id) = tc.id.clone() {
            if !id.is_empty() {
                self.index_ids.insert(idx, id);
            }
        }
        let id = tc
            .id
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| self.index_ids.get(&idx).cloned())
            .unwrap_or_default();
        self.pending.entry((idx, id)).or_default().apply_delta(tc);
    }

    /// Parses one SSE line and accumulates any tool-call deltas it carries.
    pub(crate) fn feed_line(&mut self, line: &str) {
        if let Ok(chunk) = serde_json::from_str::<ChatCompletionChunk>(line) {
            if let Some(choice) = chunk.choices.first() {
                if let Some(ref tc_list) = choice.delta.tool_calls {
                    for tc in tc_list {
                        self.feed_delta(tc.clone());
                    }
                }
            }
        }
    }

    /// Drains fully assembled tool calls, dropping fragments with no name.
    pub(crate) fn drain(&mut self) -> Vec<CanonicalToolCall> {
        let keys: Vec<(usize, String)> = self.pending.keys().cloned().collect();
        let mut out = Vec::new();
        for key in keys {
            if let Some(pending) = self.pending.remove(&key) {
                if let Some(call) = pending.into_canonical() {
                    out.push(call);
                }
            }
        }
        out
    }
}

/// Builds the HTTP POST request payload for Chat Completions.
pub fn build_request_body(
    config: &ConnectionConfig,
    request: &GenerationRequest,
) -> serde_json::Value {
    let messages = serialize_messages(&request.input.messages);

    let mut body = serde_json::Map::new();
    body.insert("model".to_string(), serde_json::json!(config.model));
    body.insert("messages".to_string(), serde_json::json!(messages));
    body.insert("stream".to_string(), serde_json::json!(true));
    if config.policy.stream_usage {
        body.insert(
            "stream_options".to_string(),
            serde_json::json!({ "include_usage": true }),
        );
    }

    populate_sampling_options(&mut body, config, request);
    populate_format_constraints(&mut body, config, request);
    populate_tools(&mut body, config, request);

    serde_json::Value::Object(body)
}

pub(crate) fn serialize_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .map(|m| {
            let mut map = serde_json::Map::new();
            map.insert("role".to_string(), serde_json::json!(m.role.to_string()));

            if let Some(ref t_id) = m.tool_call_id {
                map.insert("tool_call_id".to_string(), serde_json::json!(t_id));
            }

            if let Some(ref calls) = m.tool_calls {
                let calls_json: Vec<serde_json::Value> = calls
                    .iter()
                    .map(|c| {
                        serde_json::json!({
                            "id": c.id,
                            "type": "function",
                            "function": {
                                "name": c.name,
                                "arguments": serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".to_string())
                            }
                        })
                    })
                    .collect();
                map.insert("tool_calls".to_string(), serde_json::json!(calls_json));
            }

            if m.content.is_empty() && m.tool_calls.is_some() {
                map.insert("content".to_string(), serde_json::Value::Null);
            } else {
                map.insert("content".to_string(), serde_json::json!(m.content));
            }

            serde_json::Value::Object(map)
        })
        .collect()
}

fn populate_sampling_options(
    body: &mut serde_json::Map<String, serde_json::Value>,
    config: &ConnectionConfig,
    request: &GenerationRequest,
) {
    if let Some(temp) = request.options.temperature {
        body.insert("temperature".to_string(), serde_json::json!(temp));
    }
    if let Some(top_p) = request.options.top_p {
        body.insert("top_p".to_string(), serde_json::json!(top_p));
    }
    if let Some(top_k) = request.options.top_k {
        if let Some(field) = config.policy.top_k_field {
            super::insert_dotted(body, field, serde_json::json!(top_k));
        }
    }
    if let Some(max_tokens) = request.options.max_output_tokens {
        body.insert(
            config.policy.token_limit.to_string(),
            serde_json::json!(max_tokens),
        );
    }
    if !request.options.stop.is_empty() {
        body.insert("stop".to_string(), serde_json::json!(request.options.stop));
    }
    if let Some(seed) = request.options.seed {
        body.insert("seed".to_string(), serde_json::json!(seed));
    }
    super::apply_reasoning_control(
        body,
        &config.policy,
        request.options.reasoning,
        "ChatCompletions",
    );
}

fn populate_format_constraints(
    body: &mut serde_json::Map<String, serde_json::Value>,
    config: &ConnectionConfig,
    request: &GenerationRequest,
) {
    if config.policy.response_envelope != ResponseEnvelope::Chat {
        if !matches!(request.output, OutputConstraint::Text) {
            log::warn!(
                "[ChatCompletions] response_envelope {:?} unsupported on chat transport; sending unconstrained",
                config.policy.response_envelope
            );
        }
        return;
    }
    match &request.output {
        OutputConstraint::Text => {}
        OutputConstraint::JsonObject => {
            body.insert(
                "response_format".to_string(),
                serde_json::json!({ "type": "json_object" }),
            );
        }
        OutputConstraint::JsonSchema {
            name,
            schema,
            strict,
        } => {
            body.insert(
                "response_format".to_string(),
                serde_json::json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": name,
                        "schema": schema,
                        "strict": strict
                    }
                }),
            );
        }
    }
}

fn populate_tools(
    body: &mut serde_json::Map<String, serde_json::Value>,
    config: &ConnectionConfig,
    request: &GenerationRequest,
) {
    if let Some(ref tools) = request.tools {
        if !tools.is_empty() {
            body.insert("tools".to_string(), super::canonical_tools_json(tools));
            if let Some(choice) = config.policy.tool_choice {
                body.insert("tool_choice".to_string(), serde_json::json!(choice));
            }
        }
    }
}

/// Resolves the canonical chat completions endpoint URL.
pub fn resolve_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") || trimmed.ends_with("/openai") {
        format!("{}/chat/completions", trimmed)
    } else {
        format!("{}/v1/chat/completions", trimmed)
    }
}

fn flush_pending_tool_calls(
    accumulator: &mut ToolCallAccumulator,
    tx: &mpsc::Sender<super::super::LlmStreamEvent>,
) {
    for call in accumulator.drain() {
        log::info!(
            "[ChatCompletions] Emitting tool call: {} (id: {})",
            call.name,
            call.id
        );
        if let Err(e) = tx.send(super::super::LlmStreamEvent::ToolCall(call)) {
            log::warn!("[ChatCompletions] Failed to send ToolCall event: {}", e);
        }
    }
}

fn process_sse_line(
    line: &str,
    accumulator: &mut ToolCallAccumulator,
    demuxer: &mut ThinkTagDemuxer,
    tx: &mpsc::Sender<super::super::LlmStreamEvent>,
    usage: &mut Option<TokenUsage>,
) -> bool {
    if line == "[DONE]" {
        demuxer.flush(tx);
        flush_pending_tool_calls(accumulator, tx);
        if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
            log::warn!("[ChatCompletions] Send finished event error: {}", e);
        }
        return true;
    }

    if let Ok(chunk) = serde_json::from_str::<ChatCompletionChunk>(line) {
        // The final usage-only chunk carries empty choices, so read it first.
        if let Some(reported) = chunk.usage.and_then(ChatUsage::into_token_usage) {
            *usage = Some(reported);
        }
        if let Some(choice) = chunk.choices.first() {
            let reasoning = choice
                .delta
                .reasoning_content
                .as_deref()
                .or(choice.delta.reasoning.as_deref())
                .or(choice.delta.thought.as_deref());
            if let Some(thought) = reasoning {
                if !thought.is_empty() {
                    if let Err(e) =
                        tx.send(super::super::LlmStreamEvent::Thinking(thought.to_string()))
                    {
                        log::warn!("[ChatCompletions] Send thinking error: {}", e);
                    }
                }
            }
            if let Some(ref token) = choice.delta.content {
                if !token.is_empty() {
                    demuxer.feed(token, tx);
                }
            }
            if let Some(ref tc_list) = choice.delta.tool_calls {
                for tc in tc_list {
                    accumulator.feed_delta(tc.clone());
                }
            }
            if let Some(ref reason) = choice.finish_reason {
                if reason == "tool_calls" {
                    flush_pending_tool_calls(accumulator, tx);
                }
            }
        }
    }
    false
}

/// Streams token generation from a `/v1/chat/completions` endpoint.
pub async fn stream_chat_completions(
    client: &reqwest::Client,
    config: &ConnectionConfig,
    request: &GenerationRequest,
    turn_id: u32,
    cancel: &tokio_util::sync::CancellationToken,
    tx: &mpsc::Sender<super::super::LlmStreamEvent>,
) -> Result<Option<TokenUsage>, LlmError> {
    let url = resolve_url(&config.base_url);
    log::debug!(
        "[ChatCompletions] Starting stream (turn: {}) to {}",
        turn_id,
        url
    );
    let req_body = build_request_body(config, request);

    let mut builder = client.post(&url).json(&req_body);
    builder = super::inject_auth_headers(builder, &config.auth);

    let response = tokio::select! {
        res = builder.send() => {
            res.map_err(|e| LlmError::Transport(e.to_string()))?
        }
        _ = cancel.cancelled() => {
            if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
                log::warn!("[ChatCompletions] Failed to send Finished on cancel: {}", e);
            }
            return Ok(None);
        }
    };

    if !response.status().is_success() {
        let status = response.status();
        let err_text = response
            .text()
            .await
            .unwrap_or_else(|_| "Unknown error".to_string());
        return Err(LlmError::Provider {
            status: status.as_u16(),
            message: err_text,
        });
    }

    let mut decoder = SseDecoder::new();
    let mut byte_stream = response.bytes_stream();
    let mut accumulator = ToolCallAccumulator::default();
    let mut demuxer = ThinkTagDemuxer::new();
    let mut usage: Option<TokenUsage> = None;

    loop {
        if cancel.is_cancelled() {
            demuxer.flush(tx);
            if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
                log::warn!(
                    "[ChatCompletions] Failed to send Finished on cancel during stream: {}",
                    e
                );
            }
            return Ok(usage);
        }

        let chunk_opt = tokio::select! {
            chunk = byte_stream.next() => chunk,
            _ = cancel.cancelled() => {
                demuxer.flush(tx);
                if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
                    log::warn!(
                        "[ChatCompletions] Failed to send Finished on select cancel: {}",
                        e
                    );
                }
                return Ok(usage);
            }
        };

        match chunk_opt {
            Some(Ok(bytes)) => {
                let lines = decoder.decode_chunk(&bytes);
                for line in lines {
                    if process_sse_line(&line, &mut accumulator, &mut demuxer, tx, &mut usage) {
                        return Ok(usage);
                    }
                }
            }
            Some(Err(e)) => return Err(LlmError::Transport(e.to_string())),
            None => break,
        }
    }

    if let Some(line) = decoder.flush() {
        process_sse_line(&line, &mut accumulator, &mut demuxer, tx, &mut usage);
    }

    demuxer.flush(tx);
    flush_pending_tool_calls(&mut accumulator, tx);

    if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
        log::warn!("[ChatCompletions] Send final finished event error: {}", e);
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_only_sse_chunk_parses_into_token_usage() {
        let line = r#"{"id":"chatcmpl-1","choices":[],"usage":{"prompt_tokens":128,"completion_tokens":16,"total_tokens":144}}"#;

        let chunk = serde_json::from_str::<ChatCompletionChunk>(line).expect("chunk must parse");
        let usage = chunk
            .usage
            .and_then(ChatUsage::into_token_usage)
            .expect("usage must be extracted");

        assert_eq!(
            usage,
            TokenUsage {
                prompt_tokens: 128,
                completion_tokens: 16,
            }
        );
    }

    #[test]
    fn partial_usage_never_invents_counts() {
        let line = r#"{"choices":[],"usage":{"prompt_tokens":128}}"#;

        let chunk = serde_json::from_str::<ChatCompletionChunk>(line).expect("chunk must parse");

        assert_eq!(chunk.usage.and_then(ChatUsage::into_token_usage), None);
    }
}
