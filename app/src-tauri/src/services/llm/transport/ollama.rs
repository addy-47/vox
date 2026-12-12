use std::sync::mpsc;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use super::{config::ConnectionConfig, sse::SseDecoder, think_tags::ThinkTagDemuxer};
use crate::services::llm::{
    catalog::{ResponseEnvelope, WireValue},
    CanonicalToolCall, GenerationRequest, LlmError, OutputConstraint, ReasoningMode,
};

#[derive(Serialize)]
struct OllamaMessage {
    role: String,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OllamaOutboundToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
}

#[derive(Serialize)]
struct OllamaOutboundToolCall {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    function: OllamaFunctionCallOutbound,
}

#[derive(Serialize)]
struct OllamaFunctionCallOutbound {
    name: String,
    arguments: serde_json::Value,
}

#[derive(Deserialize)]
struct OllamaChatChunk {
    message: Option<OllamaChunkMessage>,
    done: Option<bool>,
}

#[derive(Deserialize)]
struct OllamaChunkMessage {
    content: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    thought: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<OllamaToolCall>>,
}

#[derive(Deserialize, Debug)]
struct OllamaToolCall {
    id: Option<String>,
    function: OllamaFunctionCall,
}

#[derive(Deserialize, Debug)]
struct OllamaFunctionCall {
    name: String,
    arguments: serde_json::Value,
}

/// Parses tool calls from one NDJSON line. Shared by the transport and the capability probe.
pub(crate) fn parse_tool_calls_in_line(line: &str) -> Vec<CanonicalToolCall> {
    let mut out = Vec::new();
    if let Ok(chunk) = serde_json::from_str::<OllamaChatChunk>(line) {
        if let Some(msg) = chunk.message {
            if let Some(tool_calls) = msg.tool_calls {
                for tc in tool_calls {
                    out.push(CanonicalToolCall {
                        id: tc
                            .id
                            .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4().simple())),
                        name: tc.function.name,
                        arguments: tc.function.arguments,
                    });
                }
            }
        }
    }
    out
}

/// Builds the HTTP POST request payload for Ollama `/api/chat`.
pub fn build_request_body(
    config: &ConnectionConfig,
    request: &GenerationRequest,
) -> serde_json::Value {
    // Tool results in Ollama history carry the producing tool's name, resolved
    // from the preceding assistant message that issued the call id.
    let mut tool_names_by_call_id: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for m in &request.input.messages {
        if let Some(calls) = &m.tool_calls {
            for c in calls {
                tool_names_by_call_id.insert(c.id.clone(), c.name.clone());
            }
        }
    }

    let messages: Vec<OllamaMessage> = request
        .input
        .messages
        .iter()
        .map(|m| {
            let outbound_calls = m.tool_calls.as_ref().map(|calls| {
                calls
                    .iter()
                    .map(|c| OllamaOutboundToolCall {
                        id: Some(c.id.clone()).filter(|id| !id.is_empty()),
                        function: OllamaFunctionCallOutbound {
                            name: c.name.clone(),
                            arguments: c.arguments.clone(),
                        },
                    })
                    .collect()
            });

            let tool_name = if m.role == crate::harness::Role::Tool {
                m.tool_call_id
                    .as_ref()
                    .and_then(|id| tool_names_by_call_id.get(id).cloned())
            } else {
                None
            };

            OllamaMessage {
                role: m.role.to_string(),
                content: m.content.clone(),
                tool_calls: outbound_calls,
                tool_name,
            }
        })
        .collect();

    let mut options = serde_json::Map::new();
    if let Some(temp) = request.options.temperature {
        options.insert("temperature".to_string(), serde_json::json!(temp));
    }
    if let Some(top_p) = request.options.top_p {
        options.insert("top_p".to_string(), serde_json::json!(top_p));
    }
    if let Some(top_k) = request.options.top_k {
        if let Some(field) = config.policy.top_k_field {
            let key = field.strip_prefix("options.").unwrap_or(field);
            options.insert(key.to_string(), serde_json::json!(top_k));
        }
    }
    if let Some(max_tokens) = request.options.max_output_tokens {
        let key = config
            .policy
            .token_limit
            .strip_prefix("options.")
            .unwrap_or(config.policy.token_limit);
        options.insert(key.to_string(), serde_json::json!(max_tokens));
    }
    if !request.options.stop.is_empty() {
        options.insert("stop".to_string(), serde_json::json!(request.options.stop));
    }
    if let Some(seed) = request.options.seed {
        options.insert("seed".to_string(), serde_json::json!(seed));
    }
    if let Some(ctx) = request.options.context_window {
        options.insert("num_ctx".to_string(), serde_json::json!(ctx));
    }

    let mut body = serde_json::Map::new();
    body.insert("model".to_string(), serde_json::json!(config.model));
    body.insert("messages".to_string(), serde_json::json!(messages));
    body.insert("stream".to_string(), serde_json::json!(true));
    body.insert("options".to_string(), serde_json::Value::Object(options));
    if request.options.reasoning == ReasoningMode::Disabled {
        if let Some(off) = &config.policy.reasoning_off {
            let value = match off.value {
                WireValue::Bool(flag) => serde_json::json!(flag),
                WireValue::Str(level) => serde_json::json!(level),
            };
            body.insert(off.path.to_string(), value);
        } else {
            log::warn!(
                "[OllamaTransport] Reasoning disable requested but preset '{}' declares no reasoning-off control; provider default applies",
                config.policy.id
            );
        }
    } else if let Some(on) = &config.policy.reasoning_on {
        let value = match on.value {
            WireValue::Bool(flag) => serde_json::json!(flag),
            WireValue::Str(level) => serde_json::json!(level),
        };
        body.insert(on.path.to_string(), value);
    } else {
        log::warn!(
            "[OllamaTransport] Reasoning enable requested but preset '{}' declares no reasoning-on control; provider default applies",
            config.policy.id
        );
    }

    if let Some(ref tools) = request.tools {
        if !tools.is_empty() {
            body.insert("tools".to_string(), super::canonical_tools_json(tools));
            if let Some(choice) = config.policy.tool_choice {
                body.insert("tool_choice".to_string(), serde_json::json!(choice));
            }
        }
    }

    if config.policy.response_envelope != ResponseEnvelope::Native {
        if !matches!(request.output, OutputConstraint::Text) {
            log::warn!(
                "[OllamaTransport] response_envelope {:?} unsupported on native transport; sending unconstrained",
                config.policy.response_envelope
            );
        }
    } else {
        match &request.output {
            OutputConstraint::Text => {}
            OutputConstraint::JsonObject => {
                body.insert("format".to_string(), serde_json::json!("json"));
            }
            OutputConstraint::JsonSchema { schema, .. } => {
                body.insert("format".to_string(), schema.clone());
            }
        }
    }

    serde_json::Value::Object(body)
}

/// Resolves the canonical Ollama chat endpoint URL.
pub fn resolve_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let base = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    if base.ends_with("/api/chat") {
        base.to_string()
    } else {
        format!("{}/api/chat", base)
    }
}

/// Streams token generation from an Ollama `/api/chat` endpoint.
pub async fn stream_ollama(
    client: &reqwest::Client,
    config: &ConnectionConfig,
    request: &GenerationRequest,
    turn_id: u32,
    cancel: &tokio_util::sync::CancellationToken,
    tx: &mpsc::Sender<super::super::LlmStreamEvent>,
) -> Result<(), LlmError> {
    let url = resolve_url(&config.base_url);
    log::debug!(
        "[OllamaTransport] Starting stream (turn: {}) to {}",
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
                log::warn!("[OllamaTransport] Failed to send Finished on cancel: {}", e);
            }
            return Ok(());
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
    let mut demuxer = ThinkTagDemuxer::new();

    loop {
        if cancel.is_cancelled() {
            demuxer.flush(tx);
            if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
                log::warn!(
                    "[OllamaTransport] Failed to send Finished on cancel during stream: {}",
                    e
                );
            }
            return Ok(());
        }

        let chunk_opt = tokio::select! {
            chunk = byte_stream.next() => chunk,
            _ = cancel.cancelled() => {
                demuxer.flush(tx);
                if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
                    log::warn!(
                        "[OllamaTransport] Failed to send Finished on select cancel: {}",
                        e
                    );
                }
                return Ok(());
            }
        };

        match chunk_opt {
            Some(Ok(bytes)) => {
                let lines = decoder.decode_chunk(&bytes);
                for line in lines {
                    for call in parse_tool_calls_in_line(&line) {
                        log::info!(
                            "[OllamaTransport] Emitting tool call: {} (id: {})",
                            call.name,
                            call.id
                        );
                        if let Err(e) = tx.send(super::super::LlmStreamEvent::ToolCall(call)) {
                            log::warn!("[OllamaTransport] Send tool call error: {}", e);
                        }
                    }
                    if let Ok(chunk) = serde_json::from_str::<OllamaChatChunk>(&line) {
                        if let Some(msg) = chunk.message {
                            let reasoning = msg.thinking.as_deref().or(msg.thought.as_deref());
                            if let Some(thought) = reasoning {
                                if !thought.is_empty() {
                                    if let Err(e) = tx.send(super::super::LlmStreamEvent::Thinking(
                                        thought.to_string(),
                                    )) {
                                        log::warn!("[OllamaTransport] Send thinking error: {}", e);
                                    }
                                }
                            }
                            if let Some(content) = msg.content {
                                if !content.is_empty() {
                                    demuxer.feed(&content, tx);
                                }
                            }
                        }
                        if chunk.done.unwrap_or(false) {
                            demuxer.flush(tx);
                            if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
                                log::warn!("[OllamaTransport] Send finished error: {}", e);
                            }
                            return Ok(());
                        }
                    }
                }
            }
            Some(Err(e)) => return Err(LlmError::Transport(e.to_string())),
            None => break,
        }
    }

    if let Some(line) = decoder.flush() {
        for call in parse_tool_calls_in_line(&line) {
            let _ = tx.send(super::super::LlmStreamEvent::ToolCall(call));
        }
        if let Ok(chunk) = serde_json::from_str::<OllamaChatChunk>(&line) {
            if let Some(msg) = chunk.message {
                let reasoning = msg.thinking.as_deref().or(msg.thought.as_deref());
                if let Some(thought) = reasoning {
                    if !thought.is_empty() {
                        let _ =
                            tx.send(super::super::LlmStreamEvent::Thinking(thought.to_string()));
                    }
                }
                if let Some(content) = msg.content {
                    if !content.is_empty() {
                        demuxer.feed(&content, tx);
                    }
                }
            }
        }
    }

    demuxer.flush(tx);

    if let Err(e) = tx.send(super::super::LlmStreamEvent::Finished) {
        log::warn!("[OllamaTransport] Send final finished event error: {}", e);
    }
    Ok(())
}
