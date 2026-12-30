use std::{
    path::Path,
    sync::{mpsc, Arc},
    thread::{Builder, JoinHandle},
};

pub use super::factory::{create_llm_provider, create_llm_provider_from_llm_settings};
use super::{
    ConversationInput, GenerationOptions, GenerationPurpose, GenerationRequest, LlmProvider,
    OutputConstraint, ReasoningMode, TokenUsage,
};
use crate::{
    config::VoxSettings,
    core::{
        defaults::{DEFAULT_LLM_COMPACTION_TEMPERATURE, DEFAULT_LLM_TEMPERATURE},
        error::{PipelineError, PipelineImpact},
    },
    harness::{ChatMessage, LlmExecutionParams, Role},
};

pub type LlmProviderCache = Arc<parking_lot::RwLock<Option<Arc<dyn LlmProvider>>>>;
pub type LlmWarmUpHandles<'a> = LlmWorkerHandles<'a>;

/// Stream event emitted back across the duplex pipe from LLM actor to harness plugin chassis.
#[derive(Debug, Clone)]
pub enum LlmResponse {
    Thinking(String),
    Token(String),
    ToolCall(super::CanonicalToolCall),
    Usage(TokenUsage),
    Finished,
    Cancelled,
    Error(PipelineError),
}

/// Policy defaults for a given generation purpose.
#[derive(Debug, Clone)]
pub struct GenerationDefaults {
    pub temperature: f32,
    /// `None` means provider-managed output length (auto-max); never a low cap.
    pub max_output_tokens: Option<u32>,
    pub output: OutputConstraint,
    pub reasoning: ReasoningMode,
    pub seed: Option<u64>,
}

/// Generation policy engine translating user/system settings into generation requests.
#[derive(Debug, Clone)]
pub struct GenerationPolicy {
    pub conversation: GenerationDefaults,
    pub compaction: GenerationDefaults,
}

/// Mutable handles for managing the LLM worker lifecycle.
pub struct LlmWorkerHandles<'a> {
    pub llm_tx: &'a mut Option<mpsc::Sender<LlmCommand>>,
    pub llm_handle: &'a mut Option<JoinHandle<()>>,
    pub llm_provider_cache: Option<LlmProviderCache>,
}

/// Commands processed by the background LLM worker thread.
#[derive(Debug)]
pub enum LlmCommand {
    Warmup {
        system_prompt: String,
    },
    Generate {
        request: Box<GenerationRequest>,
        turn_id: u32,
        cancel: tokio_util::sync::CancellationToken,
        response_tx: mpsc::Sender<LlmResponse>,
    },
    Shutdown,
}

impl GenerationPolicy {
    /// Constructs default generation policy with an optional compaction token ceiling.
    pub fn new(compaction_max_tokens: Option<u32>) -> Self {
        Self {
            // Interactive turns: provider-managed (auto-max) output, reasoning per RULE-HARN-04A default.
            conversation: GenerationDefaults {
                temperature: DEFAULT_LLM_TEMPERATURE,
                max_output_tokens: None,
                output: OutputConstraint::Text,
                reasoning: ReasoningMode::from_enabled(
                    crate::core::defaults::DEFAULT_LLM_REASONING_ENABLED,
                ),
                seed: None,
            },
            // Background compaction: autonomous budget, reasoning always off.
            compaction: GenerationDefaults {
                temperature: DEFAULT_LLM_COMPACTION_TEMPERATURE,
                max_output_tokens: compaction_max_tokens,
                output: OutputConstraint::JsonObject,
                reasoning: ReasoningMode::Disabled,
                seed: None,
            },
        }
    }

    /// Builds a provider-neutral `GenerationRequest` for a specified purpose.
    pub fn build_request(
        &self,
        purpose: GenerationPurpose,
        input: ConversationInput,
    ) -> GenerationRequest {
        let defaults = match purpose {
            GenerationPurpose::Conversation => &self.conversation,
            GenerationPurpose::MemoryCompaction | GenerationPurpose::StructuredExtraction => {
                &self.compaction
            }
        };

        GenerationRequest {
            input,
            options: GenerationOptions {
                temperature: Some(defaults.temperature),
                max_output_tokens: defaults.max_output_tokens,
                reasoning: defaults.reasoning,
                seed: defaults.seed,
                ..Default::default()
            },
            output: defaults.output.clone(),
            purpose,
            tools: None,
        }
    }
}

/// Spawns the dedicated LLM generation worker thread and runs its command loop.
pub fn spawn_llm_worker(rx: mpsc::Receiver<LlmCommand>, provider: Arc<dyn LlmProvider>) {
    log::info!("[Llm::Worker] Persistent loop started.");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("Failed to build LLM worker runtime");

    while let Ok(cmd) = rx.recv() {
        match cmd {
            LlmCommand::Warmup { system_prompt } => {
                handle_warmup(&runtime, &provider, system_prompt);
            }
            LlmCommand::Generate {
                request,
                turn_id,
                cancel,
                response_tx,
            } => {
                handle_generate(&runtime, &provider, request, turn_id, cancel, response_tx);
            }
            LlmCommand::Shutdown => {
                log::info!("[Llm::Worker] Shutdown command received. Exiting loop.");
                break;
            }
        }
    }

    log::info!("[Llm::Worker] Loop exited. Provider will be dropped.");
}

/// Warms up LLM model with system prompt and empty warmup request.
fn handle_warmup(
    runtime: &tokio::runtime::Runtime,
    provider: &Arc<dyn LlmProvider>,
    system_prompt: String,
) {
    if provider.kind() != super::ProviderKind::Embedded {
        log::debug!(
            "[Llm::Worker] Skipping KV warmup for non-embedded provider ({:?})",
            provider.kind()
        );
        return;
    }

    let (stream_tx, stream_rx) = mpsc::channel::<super::LlmStreamEvent>();
    let provider_clone = Arc::clone(provider);
    let cancel = tokio_util::sync::CancellationToken::new();
    let warmup_request = GenerationRequest {
        input: ConversationInput {
            messages: vec![
                ChatMessage {
                    role: Role::System,
                    content: system_prompt,
                    timestamp_ms: 0,
                    tool_call_id: None,
                    tool_calls: None,
                },
                ChatMessage {
                    role: Role::User,
                    content: "[WARMUP]".to_string(),
                    timestamp_ms: 0,
                    tool_call_id: None,
                    tool_calls: None,
                },
            ],
        },
        options: GenerationOptions::default(),
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::Conversation,
        tools: None,
    };
    let gen_handle = runtime.spawn(async move {
        provider_clone
            .generate(warmup_request, 0, &cancel, &stream_tx)
            .await
    });
    while stream_rx.recv().is_ok() {}
    if let Err(e) = runtime.block_on(gen_handle) {
        log::warn!("[Llm::Worker] Warmup task join error: {:?}", e);
    }
}

/// Executes LLM generation and streams tokens and completion across duplex response pipe.
fn handle_generate(
    runtime: &tokio::runtime::Runtime,
    provider: &Arc<dyn LlmProvider>,
    request: Box<GenerationRequest>,
    turn_id: u32,
    cancel: tokio_util::sync::CancellationToken,
    response_tx: mpsc::Sender<LlmResponse>,
) {
    let input_chars: usize = request.input.messages.iter().map(|m| m.content.len()).sum();
    log::info!(
        "[Llm::Worker] Generate received (provider {:?}, model {}, turn {}, purpose {:?}, messages {}, input_chars {}, temp {:?}, top_p {:?}, top_k {:?}, max_tokens {:?}, seed {:?})",
        provider.kind(),
        provider.model_id(),
        turn_id,
        request.purpose,
        request.input.messages.len(),
        input_chars,
        request.options.temperature,
        request.options.top_p,
        request.options.top_k,
        request.options.max_output_tokens,
        request.options.seed
    );
    let (stream_tx, stream_rx) = mpsc::channel::<super::LlmStreamEvent>();
    let provider_clone = Arc::clone(provider);
    let cancel_clone = cancel.clone();
    let gen_handle = runtime.spawn(async move {
        provider_clone
            .generate(*request, turn_id, &cancel_clone, &stream_tx)
            .await
    });

    while let Ok(event) = stream_rx.recv() {
        match event {
            super::LlmStreamEvent::Thinking(text) => {
                if cancel.is_cancelled() {
                    break;
                }
                if let Err(e) = response_tx.send(LlmResponse::Thinking(text)) {
                    log::debug!("[Llm::Worker] response_tx disconnected: {}", e);
                    break;
                }
            }
            super::LlmStreamEvent::Token(token) => {
                if cancel.is_cancelled() {
                    break;
                }
                if let Err(e) = response_tx.send(LlmResponse::Token(token)) {
                    log::debug!("[Llm::Worker] response_tx disconnected: {}", e);
                    break;
                }
            }
            super::LlmStreamEvent::ToolCall(call) => {
                if cancel.is_cancelled() {
                    break;
                }
                if let Err(e) = response_tx.send(LlmResponse::ToolCall(call)) {
                    log::debug!("[Llm::Worker] response_tx disconnected: {}", e);
                    break;
                }
            }
            super::LlmStreamEvent::Finished => break,
        }
    }

    match runtime.block_on(gen_handle) {
        Ok(Ok(())) => {
            if cancel.is_cancelled() {
                log::info!("[Llm::Worker] Generation cancelled (turn {})", turn_id);
                if let Err(e) = response_tx.send(LlmResponse::Cancelled) {
                    log::debug!("[Llm::Worker] Failed to send Cancelled: {}", e);
                }
            } else {
                if let Some(usage) = provider.take_token_usage() {
                    if let Err(e) = response_tx.send(LlmResponse::Usage(usage)) {
                        log::debug!("[Llm::Worker] Failed to send Usage: {}", e);
                    }
                }
                if let Err(e) = response_tx.send(LlmResponse::Finished) {
                    log::debug!(
                        "[Llm::Worker] response_tx disconnected before Finished: {}",
                        e
                    );
                }
            }
        }
        Ok(Err(e)) => {
            if cancel.is_cancelled() {
                log::info!(
                    "[Llm::Worker] Generation cancelled with error (turn {}): {}",
                    turn_id,
                    e
                );
                if let Err(send_err) = response_tx.send(LlmResponse::Cancelled) {
                    log::debug!("[Llm::Worker] Failed to send Cancelled: {}", send_err);
                }
            } else {
                log::error!("[Llm::Worker] Generation error (turn {}): {}", turn_id, e);
                let err = classify_llm_error(turn_id, e.to_string());
                if let Err(send_err) = response_tx.send(LlmResponse::Error(err)) {
                    log::warn!("[Llm::Worker] Failed to dispatch Error: {}", send_err);
                }
            }
        }
        Err(join_err) => {
            if cancel.is_cancelled() {
                log::info!(
                    "[Llm::Worker] Generation task cancelled during join (turn {})",
                    turn_id
                );
                if let Err(e) = response_tx.send(LlmResponse::Cancelled) {
                    log::debug!("[Llm::Worker] Failed to send Cancelled: {}", e);
                }
            } else {
                log::error!("[Llm::Worker] Provider task join error: {}", join_err);
                let is_panic = join_err.is_panic();
                let msg = if is_panic {
                    "LLM provider panicked during generation".to_string()
                } else {
                    format!("LLM provider task join failed: {}", join_err)
                };
                let err = PipelineError {
                    turn_id,
                    message: msg,
                    source: "LlmActor".to_string(),
                    impact: PipelineImpact::TurnAborted,
                };
                if let Err(send_err) = response_tx.send(LlmResponse::Error(err)) {
                    log::warn!("[Llm::Worker] Failed to dispatch Error: {}", send_err);
                }
            }
        }
    }
}

/// Classifies error string into standard pipeline impact and source.
fn classify_llm_error(turn_id: u32, err_str: String) -> PipelineError {
    let lower = err_str.to_lowercase();
    let is_missing_model = lower.contains("404")
        || lower.contains("not found")
        || lower.contains("nosuchmodel")
        || lower.contains("does not exist");

    let is_auth_fail = lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("api key")
        || lower.contains("invalid_api_key");

    let impact = if is_missing_model || is_auth_fail {
        PipelineImpact::SessionHalted
    } else {
        PipelineImpact::TurnAborted
    };

    let source = if is_missing_model {
        "ModelActor".to_string()
    } else {
        "LlmActor".to_string()
    };

    PipelineError {
        turn_id,
        message: err_str,
        source,
        impact,
    }
}

/// Spawns and initializes a persistent LLM worker actor thread.
pub fn warm_up_llm(
    handles: LlmWarmUpHandles<'_>,
    settings: &VoxSettings,
    params: &LlmExecutionParams,
    llm_path: &Path,
    paths: &crate::utils::paths::VoxPaths,
) -> Result<(), String> {
    if handles.llm_tx.is_some() {
        return Ok(());
    }

    log::info!("[Llm::Actor] Warming up LLM worker");

    let provider = match create_llm_provider_from_llm_settings(
        &settings.llm,
        Some(&settings.providers.llm),
        llm_path,
        params.context_window as u32,
        paths,
    ) {
        Ok(p) => p,
        Err(e) => {
            log::error!("[Llm::Actor] Failed to create provider: {}", e);
            return Err(e);
        }
    };

    let provider_arc: Arc<dyn LlmProvider> = Arc::from(provider);
    if let Some(ref cache) = handles.llm_provider_cache {
        *cache.write() = Some(Arc::clone(&provider_arc));
    }

    let (tx, rx) = mpsc::channel();
    *handles.llm_tx = Some(tx);

    let worker_provider = Arc::clone(&provider_arc);

    let handle = Builder::new()
        .name("vox-llm-persistent".to_string())
        .spawn(move || {
            spawn_llm_worker(rx, worker_provider);
        })
        .map_err(|e| e.to_string())?;

    *handles.llm_handle = Some(handle);
    Ok(())
}

/// Signals the running LLM worker thread to shutdown and drop its model instance.
pub fn cool_down_llm(
    llm_tx: &mut Option<mpsc::Sender<LlmCommand>>,
    llm_provider_cache: Option<&LlmProviderCache>,
) {
    if let Some(cache) = llm_provider_cache {
        *cache.write() = None;
    }
    if let Some(tx) = llm_tx.take() {
        if let Err(e) = tx.send(LlmCommand::Shutdown) {
            log::warn!("[Llm::Actor] Failed to send Shutdown command: {}", e);
        }
        log::info!("[Llm::Actor] Shutdown command sent (offloaded)");
    }
}
