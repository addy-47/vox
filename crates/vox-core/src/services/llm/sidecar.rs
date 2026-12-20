use std::{
    fs::read_dir,
    path::{Path, PathBuf},
    sync::mpsc,
};

use futures_util::{future::BoxFuture, StreamExt};
use parking_lot::Mutex;
use serde_json::Value;

use crate::services::{
    llm::{
        transport::{
            canonical_tools_json,
            chat_completions::{serialize_messages, ChatUsage, ToolCallAccumulator},
            think_tags::ThinkTagDemuxer,
        },
        GenerationRequest, LlmError, LlmModelInfo, LlmProvider, LlmStreamEvent,
        ProviderCapabilities, ProviderKind, Support, TokenUsage,
    },
    sidecar::{global_sidecar_supervisor, SidecarKind},
};

pub struct SidecarLlmProvider {
    paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    model_path: PathBuf,
    ctx_size: u32,
    n_threads: u32,
    capabilities: ProviderCapabilities,
    last_usage: Mutex<Option<TokenUsage>>,
}

impl SidecarLlmProvider {
    pub fn new(
        model_path: &Path,
        ctx_size: u32,
        n_threads: u32,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, LlmError> {
        let capabilities = ProviderCapabilities {
            temperature: Support::Supported,
            top_p: Support::Supported,
            top_k: Support::Supported,
            max_output_tokens: Support::Supported,
            json_object: Support::Supported,
            json_schema: Support::Unsupported,
            streaming: Support::Supported,
            seed: Support::Supported,
        };

        Ok(Self {
            paths,
            model_path: model_path.to_path_buf(),
            ctx_size,
            n_threads,
            capabilities,
            last_usage: Mutex::new(None),
        })
    }

    pub fn list_models_in_dir(dir: &Path) -> Result<Vec<LlmModelInfo>, LlmError> {
        let mut models = Vec::new();
        if dir.exists() {
            if let Ok(entries) = read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("gguf") {
                        if let Some(filename) = path.file_name().and_then(|s| s.to_str()) {
                            let metadata = entry.metadata().ok();
                            let size_bytes = metadata.map(|m| m.len());
                            let clean_name = filename
                                .strip_suffix(".gguf")
                                .unwrap_or(filename)
                                .replace(['_', '-'], " ");

                            models.push(LlmModelInfo {
                                id: filename.to_string(),
                                name: clean_name,
                                size_bytes,
                                quantization: None,
                                family: None,
                                provider_kind: "embedded".to_string(),
                                capabilities: None,
                            });
                        }
                    }
                }
            }
        }
        Ok(models)
    }
}

impl LlmProvider for SidecarLlmProvider {
    fn generate<'a>(
        &'a self,
        request: GenerationRequest,
        _turn_id: u32,
        cancel: &'a tokio_util::sync::CancellationToken,
        tx: &'a mpsc::Sender<LlmStreamEvent>,
    ) -> BoxFuture<'a, Result<(), LlmError>> {
        Box::pin(async move {
            let model_str = self.model_path.to_string_lossy().to_string();
            let ctx_str = self.ctx_size.to_string();
            let threads_str = self.n_threads.to_string();

            let extra_args = [
                ("--model", model_str.as_str()),
                ("--ctx-size", ctx_str.as_str()),
                ("--threads", threads_str.as_str()),
            ];

            let endpoint = global_sidecar_supervisor()
                .ensure_ready(SidecarKind::Llm, &extra_args, &self.paths)
                .await
                .map_err(|e| LlmError::Engine(format!("Failed to start LLM sidecar: {}", e)))?;

            let client = endpoint
                .client(None)
                .map_err(|e| LlmError::Engine(format!("Failed to build sidecar client: {}", e)))?;
            let completions_url = endpoint.url("/v1/chat/completions");

            // Reuse the ChatCompletions serializer so tool-call history
            // (assistant `tool_calls`, tool `tool_call_id`) round-trips intact.
            let messages_payload: Vec<Value> = serialize_messages(&request.input.messages);

            let mut payload = serde_json::json!({
                "model": "local",
                "messages": messages_payload,
                "stream": true,
                "temperature": request.options.temperature,
                "top_p": request.options.top_p,
                "top_k": request.options.top_k,
                "max_tokens": request.options.max_output_tokens,
                "stop": request.options.stop,
                "seed": request.options.seed,
            });
            if let Some(tools) = &request.tools {
                if !tools.is_empty() {
                    payload["tools"] = canonical_tools_json(tools);
                    payload["tool_choice"] = serde_json::json!("auto");
                }
            }

            let resp = tokio::select! {
                res = client
                    .post(&completions_url)
                    .json(&payload)
                    .send() => res.map_err(|e| LlmError::Engine(format!("LLM sidecar request failed: {}", e)))?,
                _ = cancel.cancelled() => return Ok(()),
            };

            if !resp.status().is_success() {
                return Err(LlmError::Engine(format!(
                    "LLM sidecar HTTP error: {}",
                    resp.status()
                )));
            }

            let mut stream = resp.bytes_stream();
            let mut line_buf = String::new();
            let mut demuxer = ThinkTagDemuxer::new();
            let mut tool_accumulator = ToolCallAccumulator::default();
            let mut usage: Option<TokenUsage> = None;

            loop {
                let chunk_res = tokio::select! {
                    maybe = stream.next() => match maybe {
                        Some(res) => res,
                        None => break,
                    },
                    _ = cancel.cancelled() => break,
                };

                let chunk =
                    chunk_res.map_err(|e| LlmError::Engine(format!("SSE chunk error: {}", e)))?;
                let text = String::from_utf8_lossy(&chunk);
                line_buf.push_str(&text);

                while let Some(newline_pos) = line_buf.find('\n') {
                    let line = line_buf[..newline_pos].trim().to_string();
                    line_buf.drain(..=newline_pos);

                    if let Some(data) = line.strip_prefix("data:") {
                        let trimmed = data.trim();
                        if trimmed == "[DONE]" {
                            for call in tool_accumulator.drain() {
                                let _ = tx.send(LlmStreamEvent::ToolCall(call));
                            }
                            demuxer.flush(tx);
                            *self.last_usage.lock() = usage;
                            let _ = tx.send(LlmStreamEvent::Finished);
                            return Ok(());
                        }
                        tool_accumulator.feed_line(trimmed);

                        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                            if let Some(reported) = val
                                .get("usage")
                                .cloned()
                                .and_then(|raw| serde_json::from_value::<ChatUsage>(raw).ok())
                                .and_then(ChatUsage::into_token_usage)
                            {
                                usage = Some(reported);
                            }
                            if let Some(reasoning) = val
                                .pointer("/choices/0/delta/reasoning_content")
                                .and_then(|v| v.as_str())
                            {
                                if !reasoning.is_empty() {
                                    let _ =
                                        tx.send(LlmStreamEvent::Thinking(reasoning.to_string()));
                                }
                            }

                            if let Some(content) = val
                                .pointer("/choices/0/delta/content")
                                .and_then(|v| v.as_str())
                            {
                                if !content.is_empty() {
                                    demuxer.feed(content, tx);
                                }
                            }
                        }
                    }
                }
            }

            for call in tool_accumulator.drain() {
                let _ = tx.send(LlmStreamEvent::ToolCall(call));
            }
            demuxer.flush(tx);
            *self.last_usage.lock() = usage;
            let _ = tx.send(LlmStreamEvent::Finished);

            Ok(())
        })
    }

    fn capabilities(&self) -> &ProviderCapabilities {
        &self.capabilities
    }

    fn health_check<'a>(&'a self) -> BoxFuture<'a, Result<(), LlmError>> {
        Box::pin(async move {
            if self.model_path.exists() {
                Ok(())
            } else {
                Err(LlmError::Engine(format!(
                    "Model path not found on disk: {:?}",
                    self.model_path
                )))
            }
        })
    }

    fn list_models<'a>(&'a self) -> BoxFuture<'a, Result<Vec<LlmModelInfo>, LlmError>> {
        Box::pin(async move {
            let dir = self.model_path.parent().unwrap_or_else(|| Path::new("."));
            Self::list_models_in_dir(dir)
        })
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Embedded
    }

    fn model_id(&self) -> &str {
        self.model_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("local")
    }

    fn take_token_usage(&self) -> Option<TokenUsage> {
        self.last_usage.lock().take()
    }
}
