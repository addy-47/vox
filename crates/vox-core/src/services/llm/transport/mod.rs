pub mod chat_completions;
pub mod config;
pub mod ollama;
pub mod responses;
pub mod sse;
pub mod think_tags;

use std::{
    sync::{mpsc, Arc},
    time::Duration,
};

pub use config::{AuthScheme, ConnectionConfig, TransportType};
use futures_util::future::BoxFuture;
use parking_lot::RwLock;
use serde::Deserialize;

use crate::{
    harness::{ChatMessage, Role},
    services::{
        llm::{
            CanonicalToolDefinition, GenerationRequest, LlmError, LlmModelInfo, LlmStreamEvent,
            OutputConstraint, ProviderCapabilities, ProviderKind, ReasoningMode, Support,
            TokenUsage, DEFAULT_CLIENT_CONNECT_TIMEOUT_SECS, DEFAULT_CLIENT_REQUEST_TIMEOUT_SECS,
        },
        memory::ml::estimate_tokens,
    },
};

#[derive(Deserialize)]
struct ModelListResponse {
    #[serde(default)]
    data: Vec<ModelListEntry>,
}

#[derive(Deserialize)]
struct ModelListEntry {
    id: String,
}

#[derive(Deserialize)]
struct OllamaTagsResponse {
    #[serde(default)]
    models: Vec<OllamaTagsEntry>,
}

#[derive(Deserialize)]
struct OllamaTagsEntry {
    name: String,
    #[serde(default)]
    size: Option<u64>,
}

/// Unified remote transport provider implementing `LlmProvider` via explicit `ConnectionConfig`.
pub struct RemoteTransport {
    config: ConnectionConfig,
    client: reqwest::Client,
    active_token_limit: Arc<RwLock<&'static str>>,
    capabilities: ProviderCapabilities,
    last_usage: parking_lot::Mutex<Option<TokenUsage>>,
}

/// Injects authentication headers into a request builder based on the explicit `AuthScheme`.
pub fn inject_auth_headers(
    mut builder: reqwest::RequestBuilder,
    auth: &AuthScheme,
) -> reqwest::RequestBuilder {
    match auth {
        AuthScheme::Bearer(Some(key)) => {
            if !key.trim().is_empty() {
                builder = builder.bearer_auth(key);
            }
        }
        AuthScheme::AnthropicNative(key) => {
            builder = builder
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        }
        AuthScheme::Bearer(None) | AuthScheme::None => {}
    }
    builder
}

/// Serializes canonical tool definitions into the shared OpenAI function envelope.
pub fn canonical_tools_json(tools: &[CanonicalToolDefinition]) -> serde_json::Value {
    serde_json::Value::Array(
        tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters
                    }
                })
            })
            .collect(),
    )
}

/// Emits at most one manifest-declared reasoning wire control for `mode`, or
/// omits reasoning fields entirely when `ReasoningMode::Omit` is active.
pub fn apply_reasoning_control(
    body: &mut serde_json::Map<String, serde_json::Value>,
    policy: &crate::services::llm::catalog::ProviderPresetMeta,
    mode: ReasoningMode,
    transport_label: &str,
) {
    use crate::services::llm::catalog::WireValue;
    let to_json = |v: WireValue| match v {
        WireValue::Bool(flag) => serde_json::json!(flag),
        WireValue::Str(level) => serde_json::json!(level),
    };
    match mode {
        ReasoningMode::Omit => {}
        ReasoningMode::Disabled => {
            if let Some(off) = &policy.reasoning_off {
                insert_dotted(body, off.path, to_json(off.value));
            } else {
                log::debug!(
                    "[{}] Reasoning disable requested but preset '{}' declares no reasoning-off control; omitting",
                    transport_label,
                    policy.id
                );
            }
        }
        ReasoningMode::Enabled => {
            if let Some(on) = &policy.reasoning_on {
                insert_dotted(body, on.path, to_json(on.value));
            } else {
                log::debug!(
                    "[{}] Reasoning enable requested but preset '{}' declares no reasoning-on control; provider default applies",
                    transport_label,
                    policy.id
                );
            }
        }
    }
}

/// Inserts a value at a dotted path, creating intermediate objects as needed.
pub fn insert_dotted(
    body: &mut serde_json::Map<String, serde_json::Value>,
    path: &str,
    value: serde_json::Value,
) {
    let mut split = path.splitn(2, '.');
    let (Some(first), second) = (split.next(), split.next()) else {
        return;
    };
    if first.is_empty() {
        return;
    }
    match second {
        None => {
            body.insert(first.to_string(), value);
        }
        Some(rest) => {
            let nested = body
                .entry(first.to_string())
                .or_insert_with(|| serde_json::json!({}));
            if !nested.is_object() {
                *nested = serde_json::json!({});
            }
            if let Some(obj) = nested.as_object_mut() {
                insert_dotted(obj, rest, value);
            }
        }
    }
}

impl RemoteTransport {
    /// Creates a new `RemoteTransport` from explicit connection configuration.
    pub fn new(config: ConnectionConfig) -> Self {
        let initial_limit = config.policy.token_limit;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(DEFAULT_CLIENT_CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(DEFAULT_CLIENT_REQUEST_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|e| {
                log::warn!(
                    "[LLM Transport] Failed to build tuned HTTP client ({}). Using default client.",
                    e
                );
                reqwest::Client::new()
            });

        let capabilities = ProviderCapabilities {
            temperature: Support::Supported,
            top_p: Support::Supported,
            top_k: Support::Unknown,
            max_output_tokens: Support::Supported,
            json_object: Support::Supported,
            json_schema: Support::Supported,
            streaming: Support::Supported,
            seed: Support::Supported,
        };

        Self {
            config,
            client,
            active_token_limit: Arc::new(RwLock::new(initial_limit)),
            capabilities,
            last_usage: parking_lot::Mutex::new(None),
        }
    }

    /// Returns the active connection configuration.
    pub fn config(&self) -> &ConnectionConfig {
        &self.config
    }

    /// Routes a generation request to the configured wire transport.
    fn dispatch_stream<'a>(
        &'a self,
        cfg: &'a ConnectionConfig,
        request: &'a GenerationRequest,
        turn_id: u32,
        cancel: &'a tokio_util::sync::CancellationToken,
        tx: &'a mpsc::Sender<LlmStreamEvent>,
    ) -> BoxFuture<'a, Result<Option<TokenUsage>, LlmError>> {
        Box::pin(async move {
            match cfg.transport {
                TransportType::OllamaNative => {
                    ollama::stream_ollama(&self.client, cfg, request, turn_id, cancel, tx).await
                }
                TransportType::Responses => {
                    responses::stream_responses(&self.client, cfg, request, turn_id, cancel, tx)
                        .await
                }
                TransportType::ChatCompletions => {
                    chat_completions::stream_chat_completions(
                        &self.client,
                        cfg,
                        request,
                        turn_id,
                        cancel,
                        tx,
                    )
                    .await
                }
            }
        })
    }

    /// Flips the token-limit path after a provider 400 rejection, returning true when flipped.
    fn flip_token_field(&self, cfg: &mut ConnectionConfig) -> bool {
        let next_limit = match cfg.policy.token_limit {
            "max_tokens" => "max_completion_tokens",
            "max_completion_tokens" => "max_tokens",
            _ => return false,
        };
        log::info!(
            "[RemoteTransport] Provider rejected {}, negotiating to {}",
            cfg.policy.token_limit,
            next_limit
        );
        *self.active_token_limit.write() = next_limit;
        cfg.policy.token_limit = next_limit;
        true
    }
}

/// Typed classification of a provider context-size rejection (ISS-05).
/// `provider.rs` is outside this ticket's whitelist, so the typed form lives
/// at the transport boundary; harness code re-parses via the same helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextOverflow {
    /// Server-reported context size (`n_ctx` / "available context size").
    pub limit_tokens: Option<u32>,
    /// Server-reported prompt size (`n_prompt_tokens` / "request (N tokens)").
    pub prompt_tokens: Option<u32>,
}

/// Extracts the first integer following `marker` in `haystack`.
fn number_after(haystack: &str, marker: &str) -> Option<u32> {
    let start = haystack.find(marker)? + marker.len();
    let digits: String = haystack[start..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Classifies provider 400s that reject the request for context size.
pub fn parse_context_overflow(message: &str) -> Option<ContextOverflow> {
    let lower = message.to_lowercase();
    let is_overflow = lower.contains("exceed_context_size_error")
        || lower.contains("exceeds the available context size")
        || lower.contains("context_length_exceeded")
        || lower.contains("context limit exceeded")
        || lower.contains("exceeds the available context");
    if !is_overflow {
        return None;
    }
    Some(ContextOverflow {
        limit_tokens: number_after(&lower, "\"n_ctx\"")
            .or_else(|| number_after(&lower, "available context size (")),
        prompt_tokens: number_after(&lower, "\"n_prompt_tokens\"")
            .or_else(|| number_after(&lower, "request (")),
    })
}

fn estimate_message_tokens(msg: &ChatMessage) -> usize {
    let tool_tokens: usize = msg
        .tool_calls
        .as_deref()
        .map(|calls| {
            calls
                .iter()
                .map(|tc| estimate_tokens(&tc.name) + estimate_tokens(&tc.arguments.to_string()))
                .sum()
        })
        .unwrap_or(0);
    estimate_tokens(&msg.content) + tool_tokens
}

/// Drops oldest complete turn units (never the active trailing unit, never
/// splitting an assistant(tool_calls)/tool group) until the estimated prompt
/// fits `target_tokens`. Returns dropped message count (RULE-HARN-06 FIFO).
fn trim_oldest_turn_units(
    messages: &mut Vec<ChatMessage>,
    tools_tokens: usize,
    target_tokens: usize,
) -> usize {
    let mut dropped = 0;
    loop {
        let total: usize =
            messages.iter().map(estimate_message_tokens).sum::<usize>() + tools_tokens;
        if total <= target_tokens {
            break;
        }
        let user_starts: Vec<usize> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == Role::User)
            .map(|(i, _)| i)
            .collect();
        if user_starts.len() < 2 {
            break;
        }
        let unit = user_starts[0]..user_starts[1];
        dropped += unit.len();
        messages.drain(unit);
    }
    dropped
}

/// Reports whether a 400 message names the token-limit field.
fn is_token_field_rejection(msg_lower: &str) -> bool {
    msg_lower.contains("unsupported_parameter")
        || msg_lower.contains("max_completion_tokens")
        || msg_lower.contains("max_tokens")
}

/// Strips provider-rejected format controls, returning true when the request was degraded.
fn degrade_request_on_unsupported(request: &mut GenerationRequest, msg_lower: &str) -> bool {
    if request.options.reasoning != ReasoningMode::Omit
        && (msg_lower.contains("reasoning")
            || msg_lower.contains("think")
            || msg_lower.contains("enable_thinking"))
    {
        log::warn!(
            "[RemoteTransport] Provider rejected reasoning controls; retrying with reasoning omitted."
        );
        request.options.reasoning = ReasoningMode::Omit;
        return true;
    }
    if msg_lower.contains("response_format")
        || msg_lower.contains("json_schema")
        || msg_lower.contains("json_object")
        || msg_lower.contains("structured-outputs")
        || msg_lower.contains("structured outputs")
    {
        match &request.output {
            OutputConstraint::JsonSchema { .. } => {
                log::warn!("[RemoteTransport] Provider rejected strict schema; falling back to JSON-object.");
                request.output = OutputConstraint::JsonObject;
                return true;
            }
            OutputConstraint::JsonObject => {
                log::warn!("[RemoteTransport] Provider rejected JSON-object; falling back to prompt-only JSON.");
                request.output = OutputConstraint::Text;
                return true;
            }
            OutputConstraint::Text => {}
        }
    }
    false
}

impl super::LlmProvider for RemoteTransport {
    fn generate<'a>(
        &'a self,
        request: GenerationRequest,
        turn_id: u32,
        cancel: &'a tokio_util::sync::CancellationToken,
        tx: &'a mpsc::Sender<super::LlmStreamEvent>,
    ) -> BoxFuture<'a, Result<(), LlmError>> {
        Box::pin(async move {
            let mut cfg = self.config.clone();
            cfg.policy.token_limit = *self.active_token_limit.read();
            let mut request = request;
            let mut overflow_retried = false;

            for _ in 0..3 {
                let res = self
                    .dispatch_stream(&cfg, &request, turn_id, cancel, tx)
                    .await;
                match res {
                    Ok(usage) => {
                        *self.last_usage.lock() = usage;
                        return Ok(());
                    }
                    Err(LlmError::Provider { status, message }) if status == 400 => {
                        // ISS-05 / RULE-HARN-06: context-size overflow gets one
                        // FIFO-trimmed retry. Canonical history is untouched
                        // here; steps.rs shrinks it if this retry also fails.
                        if !overflow_retried {
                            if let Some(overflow) = parse_context_overflow(&message) {
                                let tools_tokens: usize = request
                                    .tools
                                    .as_deref()
                                    .map(|tools| {
                                        tools
                                            .iter()
                                            .map(|t| {
                                                estimate_tokens(&t.name)
                                                    + estimate_tokens(&t.description)
                                                    + estimate_tokens(&t.parameters.to_string())
                                            })
                                            .sum()
                                    })
                                    .unwrap_or(0);
                                let target = overflow
                                    .limit_tokens
                                    .map(|limit| (limit as usize * 65) / 100)
                                    .unwrap_or(0);
                                let dropped = trim_oldest_turn_units(
                                    &mut request.input.messages,
                                    tools_tokens,
                                    target,
                                );
                                if dropped > 0 {
                                    overflow_retried = true;
                                    if let Some(limit) = overflow.limit_tokens {
                                        let capped = request
                                            .options
                                            .context_window
                                            .map_or(limit, |ctx| ctx.min(limit));
                                        request.options.context_window = Some(capped);
                                    }
                                    log::warn!(
                                        "[RemoteTransport] Context overflow (limit={:?} prompt={:?}); dropped {} oldest message(s), retrying once",
                                        overflow.limit_tokens,
                                        overflow.prompt_tokens,
                                        dropped
                                    );
                                    continue;
                                }
                            }
                        }
                        let msg_lower = message.to_lowercase();
                        if degrade_request_on_unsupported(&mut request, &msg_lower) {
                            continue;
                        }
                        if is_token_field_rejection(&msg_lower) && self.flip_token_field(&mut cfg) {
                            continue;
                        }
                        return Err(LlmError::Provider { status, message });
                    }
                    Err(other) => return Err(other),
                }
            }

            Err(LlmError::Transport(
                "request negotiation exhausted after format fallbacks".to_string(),
            ))
        })
    }

    fn health_check<'a>(&'a self) -> BoxFuture<'a, Result<(), LlmError>> {
        Box::pin(async move {
            let base = self.config.base_url.trim_end_matches('/');
            let url = match self.config.transport {
                TransportType::OllamaNative => {
                    let root = base.strip_suffix("/v1").unwrap_or(base);
                    format!("{}/api/tags", root)
                }
                TransportType::ChatCompletions | TransportType::Responses => {
                    if base.ends_with("/v1") {
                        format!("{}/models", base)
                    } else {
                        format!("{}/v1/models", base)
                    }
                }
            };

            let mut builder = self.client.get(&url).timeout(Duration::from_secs(3));
            builder = inject_auth_headers(builder, &self.config.auth);

            let res = builder
                .send()
                .await
                .map_err(|e| LlmError::Transport(e.to_string()))?;

            if res.status().is_success() {
                Ok(())
            } else {
                Err(LlmError::Provider {
                    status: res.status().as_u16(),
                    message: format!("Health check failed with HTTP {}", res.status()),
                })
            }
        })
    }

    fn list_models<'a>(&'a self) -> BoxFuture<'a, Result<Vec<LlmModelInfo>, LlmError>> {
        Box::pin(async move {
            if self.config.transport == TransportType::OllamaNative {
                let base = self.config.base_url.trim_end_matches('/');
                let root = base.strip_suffix("/v1").unwrap_or(base);
                let url = format!("{}/api/tags", root);
                let mut builder = self.client.get(&url).timeout(Duration::from_secs(4));
                builder = inject_auth_headers(builder, &self.config.auth);

                match builder.send().await {
                    Err(err) => {
                        log::debug!(
                            "[RemoteTransport] Ollama /api/tags unreachable, trying OpenAI-compat /models: {}",
                            err
                        );
                    }
                    Ok(resp) if !resp.status().is_success() => {
                        log::debug!(
                            "[RemoteTransport] Ollama /api/tags answered HTTP {}, trying OpenAI-compat /models",
                            resp.status()
                        );
                    }
                    Ok(resp) => match resp.json::<OllamaTagsResponse>().await {
                        Err(err) => {
                            log::debug!(
                                "[RemoteTransport] Ollama /api/tags returned non-JSON, trying OpenAI-compat /models: {}",
                                err
                            );
                        }
                        Ok(tags) => {
                            return Ok(tags
                                .models
                                .into_iter()
                                .map(|m| {
                                    let clean_name = m.name.replace([':', '_', '-'], " ");
                                    LlmModelInfo {
                                        id: m.name,
                                        name: clean_name,
                                        size_bytes: m.size,
                                        quantization: None,
                                        family: None,
                                        // Unset: the transport cannot distinguish server from
                                        // cloud. The catalog layer stamps the true kind.
                                        provider_kind: String::new(),
                                        capabilities: None,
                                    }
                                })
                                .collect());
                        }
                    },
                }
            }

            let url = if self.config.base_url.ends_with("/v1") {
                format!("{}/models", self.config.base_url.trim_end_matches('/'))
            } else {
                format!("{}/v1/models", self.config.base_url.trim_end_matches('/'))
            };

            let mut builder = self.client.get(&url).timeout(Duration::from_secs(4));
            builder = inject_auth_headers(builder, &self.config.auth);

            let resp = builder
                .send()
                .await
                .map_err(|e| LlmError::Transport(e.to_string()))?;

            if !resp.status().is_success() {
                return Err(LlmError::Provider {
                    status: resp.status().as_u16(),
                    message: "Failed to list models from endpoint".to_string(),
                });
            }

            let list = resp
                .json::<ModelListResponse>()
                .await
                .map_err(|e| LlmError::Parse(e.to_string()))?;

            Ok(list
                .data
                .into_iter()
                .map(|m| {
                    let clean_name = m.id.replace([':', '_', '-'], " ");
                    LlmModelInfo {
                        id: m.id,
                        name: clean_name,
                        size_bytes: None,
                        quantization: None,
                        family: None,
                        // Unset: the transport cannot distinguish server from
                        // cloud. The catalog layer stamps the true kind.
                        provider_kind: String::new(),
                        capabilities: None,
                    }
                })
                .collect())
        })
    }

    fn capabilities(&self) -> &ProviderCapabilities {
        &self.capabilities
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompat
    }

    fn model_id(&self) -> &str {
        &self.config.model
    }

    fn take_token_usage(&self) -> Option<TokenUsage> {
        self.last_usage.lock().take()
    }
}
