//! =====================================================================================
//! llm_provider_test.rs — Provider routing, auto-max execution, prompt, stream seam
//! =====================================================================================
//! Category  : Integration (Seam) + Component
//! Component : services/llm (config, factory targets, transports), harness chassis,
//!             harness/stages/{budget,prompt,streaming}
//! Binary    : llm_provider_test
//! Prereqs   : none (all wire assertions are offline serialization checks)
//! Run       : cargo nextest run --test llm_provider_test --release --test-threads=1
//! =====================================================================================

mod common;

use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc, Arc,
};

use parking_lot::Mutex;
use vox_core::{
    core::{
        defaults::DEFAULT_SYSTEM_PROMPT_MODULAR,
        events::{EventSink, HaloWindowAction, IpcEvent, PipelineMode},
        metrics::TurnMetricsCollector,
        state::{AppWindow, InteractionOwner},
    },
    harness::{
        stages::{
            budget::ContextBudgetStage,
            prompt::PromptBuilderStage,
            streaming::{StreamRoutingHandles, StreamRoutingStage},
        },
        tools::{ToolFilter, ToolRegistry},
        ChatMessage, Harness, LlmExecutionParams, Role,
    },
    services::llm::{
        actor::{GenerationPolicy, LlmCommand, LlmResponse},
        transport::{chat_completions, ollama, responses, ConnectionConfig, TransportType},
        CanonicalToolCall, CanonicalToolDefinition, ConversationInput, GenerationOptions,
        GenerationPurpose, GenerationRequest, LlmRuntimeTarget, LlmSettings, OutputConstraint,
        ReasoningMode,
    },
};

fn chat_message(role: Role, content: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: content.to_string(),
        timestamp_ms: 0,
        tool_call_id: None,
        tool_calls: None,
    }
}

fn tool_history_messages() -> Vec<ChatMessage> {
    let mut assistant = chat_message(Role::Assistant, "Let me check that for you. ");
    assistant.tool_calls = Some(vec![CanonicalToolCall {
        id: "call_1".to_string(),
        name: "bash".to_string(),
        arguments: serde_json::json!({"command": "hostname"}),
    }]);
    let mut tool_result = chat_message(Role::Tool, "my-host");
    tool_result.tool_call_id = Some("call_1".to_string());
    vec![
        chat_message(Role::System, "You are Vox."),
        chat_message(Role::User, "What host is this?"),
        assistant,
        tool_result,
    ]
}

fn tool_definitions() -> Vec<CanonicalToolDefinition> {
    vec![CanonicalToolDefinition {
        name: "bash".to_string(),
        description: "Run a shell command.".to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {"command": {"type": "string"}},
            "required": ["command"]
        }),
    }]
}

/// PURPOSE:  A Local Ollama server must never be routed to ChatCompletions,
///           which sends the `tool_choice` field Ollama rejects with HTTP 400.
/// SCENARIO: Default server settings resolve through LlmSettings into a
///           runtime target, then into a ConnectionConfig.
/// ASSERTS:  Target carries provider_id `ollama` and protocol `ollama`; the
///           config transport is OllamaNative with no tool_choice policy.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Pass the display name `provider_name` as the preset id in factory.
#[test]
fn ollama_server_target_resolves_to_native_transport() {
    let mut settings = LlmSettings::default();
    settings.active.category = "server".to_string();
    settings.active.provider = Some("ollama".to_string());
    settings.active.model = "gemma3:4b".to_string();

    let (provider_id, protocol) = match settings.runtime_target(None) {
        LlmRuntimeTarget::Server {
            provider_id,
            protocol,
            ..
        } => (provider_id, protocol),
        other => panic!("expected Server target, got {:?}", other),
    };
    assert_eq!(provider_id.as_deref(), Some("ollama"));
    assert_eq!(protocol.as_deref(), Some("ollama"));

    let config = ConnectionConfig::from_protocol(
        "http://localhost:11434",
        "gemma3:4b",
        None,
        provider_id.as_deref(),
        protocol.as_deref(),
    );
    assert_eq!(config.transport, TransportType::OllamaNative);
    assert_eq!(config.policy.tool_choice, None);
}

/// PURPOSE:  A custom server id that is not a curated preset must still route
///           by its declared protocol, not by preset lookup failure.
/// SCENARIO: Server id `my-home-box` with protocol `ollama`.
/// ASSERTS:  Transport is OllamaNative and the policy is the ollama preset.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Resolve transport only from lookup_preset(provider_id).
#[test]
fn custom_ollama_protocol_server_resolves_to_native_transport() {
    let config = ConnectionConfig::from_protocol(
        "http://192.168.1.50:11434",
        "llama3.1",
        None,
        Some("my-home-box"),
        Some("ollama"),
    );
    assert_eq!(config.transport, TransportType::OllamaNative);
    assert_eq!(config.policy.token_limit, "options.num_predict");
}

/// PURPOSE:  Ollama tool history must survive serialization, or the model
///           loses which tool produced each result on later turns.
/// SCENARIO: Assistant tool_calls plus a Role::Tool result are serialized
///           through the Ollama transport with context and reasoning on.
/// ASSERTS:  Tool message carries the producing tool's name, the outbound
///           call carries its id, num_ctx is propagated, think is true, and
///           no tool_choice key exists.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Hardcode `tool_name: None` in OllamaMessage construction.
#[test]
fn ollama_serialization_preserves_tool_history_and_num_ctx() {
    let config = ConnectionConfig::from_protocol(
        "http://localhost:11434",
        "gemma3:4b",
        None,
        Some("ollama"),
        Some("ollama"),
    );
    let request = GenerationRequest {
        input: ConversationInput {
            messages: tool_history_messages(),
        },
        options: GenerationOptions {
            temperature: Some(0.6),
            max_output_tokens: Some(4096),
            context_window: Some(16384),
            reasoning: ReasoningMode::Enabled,
            ..Default::default()
        },
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::Conversation,
        tools: Some(tool_definitions()),
    };

    let body = ollama::build_request_body(&config, &request);
    let messages = body["messages"].as_array().expect("messages array");
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_name"], "bash");
    assert_eq!(messages[2]["tool_calls"][0]["id"], "call_1");
    assert_eq!(messages[2]["tool_calls"][0]["function"]["name"], "bash");
    assert_eq!(body["options"]["num_ctx"], 16384);
    assert_eq!(body["think"], true);
    assert!(body.get("tool_choice").is_none());
}

/// PURPOSE:  Disabled reasoning on Ollama must emit exactly `think: false`
///           and no competing enable control (RULE-PROV-03).
/// SCENARIO: Same Ollama request with reasoning Disabled.
/// ASSERTS:  Body think is false.
/// CLASS:    contract
/// REQUIRES: none
#[test]
fn ollama_reasoning_disabled_sends_think_false_only() {
    let config = ConnectionConfig::from_protocol(
        "http://localhost:11434",
        "gemma3:4b",
        None,
        Some("ollama"),
        Some("ollama"),
    );
    let request = GenerationRequest {
        input: ConversationInput {
            messages: tool_history_messages(),
        },
        options: GenerationOptions {
            reasoning: ReasoningMode::Disabled,
            ..Default::default()
        },
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::Conversation,
        tools: Some(tool_definitions()),
    };

    let body = ollama::build_request_body(&config, &request);
    assert_eq!(body["think"], false);
}

/// PURPOSE:  Responses history must round-trip tool calls as envelope-native
///           items, or multi-step turns lose their tool trajectory.
/// SCENARIO: Assistant tool_calls plus a Role::Tool result are serialized
///           through the Responses transport.
/// ASSERTS:  Input contains a function_call item with the call id and a
///           function_call_output item keyed by the same id.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Serialize every non-system message as plain role/content.
#[test]
fn responses_serialization_preserves_tool_history_items() {
    let config = ConnectionConfig::from_protocol(
        "https://api.openai.com/v1",
        "gpt-4o",
        Some("sk-test"),
        Some("openai"),
        Some("responses"),
    );
    assert_eq!(config.transport, TransportType::Responses);
    let request = GenerationRequest {
        input: ConversationInput {
            messages: tool_history_messages(),
        },
        options: GenerationOptions::default(),
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::Conversation,
        tools: Some(tool_definitions()),
    };

    let body = responses::build_request_body(&config, &request);
    let input = body["input"].as_array().expect("input array");
    let call_item = input
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("function_call item");
    assert_eq!(call_item["call_id"], "call_1");
    assert_eq!(call_item["name"], "bash");
    let output_item = input
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .expect("function_call_output item");
    assert_eq!(output_item["call_id"], "call_1");
    assert_eq!(output_item["output"], "my-host");
}

/// PURPOSE:  ChatCompletions must emit the manifest reasoning_on control for
///           interactive turns and the off control only when disabled.
/// SCENARIO: Default preset policy with reasoning Enabled and Disabled.
/// ASSERTS:  Enabled sends reasoning_effort medium; Disabled sends none.
/// CLASS:    contract
/// REQUIRES: none
#[test]
fn chat_completions_emits_reasoning_on_and_off_controls() {
    let config = ConnectionConfig::new("https://example.invalid/v1", "m", None, None);
    let build = |reasoning: ReasoningMode| {
        let request = GenerationRequest {
            input: ConversationInput {
                messages: vec![chat_message(Role::User, "hi")],
            },
            options: GenerationOptions {
                reasoning,
                ..Default::default()
            },
            output: OutputConstraint::Text,
            purpose: GenerationPurpose::Conversation,
            tools: None,
        };
        chat_completions::build_request_body(&config, &request)
    };
    assert_eq!(build(ReasoningMode::Enabled)["reasoning_effort"], "medium");
    assert_eq!(build(ReasoningMode::Disabled)["reasoning_effort"], "none");
    assert!(build(ReasoningMode::Omit).get("reasoning_effort").is_none());
}

/// PURPOSE:  Verified cloud presets must serialize their exact provider-native
///           reasoning_on / reasoning_off wire controls, and omit them cleanly on Omit.
/// SCENARIO: Build ChatCompletions request bodies across OpenRouter, DeepSeek,
///           Alibaba DashScope, Gemini, Moonshot, and Cohere presets.
/// ASSERTS:  Each preset emits its documented JSON path/value for Enabled and
///           Disabled (or omits when null), and ReasoningMode::Omit emits none.
/// CLASS:    contract
/// REQUIRES: none
#[test]
fn cloud_presets_emit_verified_reasoning_controls() {
    let build_for = |preset_id: &str, reasoning: ReasoningMode| {
        let config =
            ConnectionConfig::new("https://example.invalid/v1", "m", None, Some(preset_id));
        let request = GenerationRequest {
            input: ConversationInput {
                messages: vec![chat_message(Role::User, "hi")],
            },
            options: GenerationOptions {
                reasoning,
                ..Default::default()
            },
            output: OutputConstraint::Text,
            purpose: GenerationPurpose::Conversation,
            tools: None,
        };
        chat_completions::build_request_body(&config, &request)
    };

    assert_eq!(
        build_for("openrouter", ReasoningMode::Enabled)["reasoning"]["enabled"],
        true
    );
    assert_eq!(
        build_for("openrouter", ReasoningMode::Disabled)["reasoning"]["enabled"],
        false
    );
    assert!(build_for("openrouter", ReasoningMode::Omit)
        .get("reasoning")
        .is_none());

    assert_eq!(
        build_for("deepseek", ReasoningMode::Enabled)["thinking"]["type"],
        "enabled"
    );
    assert_eq!(
        build_for("deepseek", ReasoningMode::Disabled)["thinking"]["type"],
        "disabled"
    );

    assert_eq!(
        build_for("alibaba", ReasoningMode::Enabled)["enable_thinking"],
        true
    );
    assert_eq!(
        build_for("alibaba", ReasoningMode::Disabled)["enable_thinking"],
        false
    );

    assert_eq!(
        build_for("gemini", ReasoningMode::Enabled)["reasoning_effort"],
        "medium"
    );
    assert!(build_for("gemini", ReasoningMode::Disabled)
        .get("reasoning_effort")
        .is_none());

    assert_eq!(
        build_for("moonshot", ReasoningMode::Enabled)["reasoning_effort"],
        "high"
    );
    assert_eq!(
        build_for("cohere", ReasoningMode::Enabled)["thinking"]["type"],
        "enabled"
    );
    assert_eq!(
        build_for("cohere", ReasoningMode::Disabled)["thinking"]["type"],
        "disabled"
    );
}

/// PURPOSE:  An auto-max output reservation equal to the whole context window
///           must not collapse usable input budget to one token.
/// SCENARIO: Budget stage constructed with reserved == context window.
/// ASSERTS:  Reserved headroom is bounded to context/4 and usable budget is
///           the remaining three quarters.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Store reserved_generation_tokens unbounded in BudgetStage::new.
#[test]
fn context_budget_bounds_reserved_headroom_to_quarter_window() {
    let stage = ContextBudgetStage::new(8192, 8192);
    assert_eq!(stage.reserved_generation_tokens(), 2048);
    assert_eq!(stage.usable_budget(), 6144);

    let small = ContextBudgetStage::new(8192, 120);
    assert_eq!(small.reserved_generation_tokens(), 120);
    assert_eq!(small.usable_budget(), 8072);
}

/// PURPOSE:  Interactive harness turns must propagate the resolved maximum
///           context into GenerationOptions with reasoning enabled by
///           default, or Ollama receives no num_ctx and reasoning stays off.
/// SCENARIO: Harness::new_modular with auto-max params (output None).
/// ASSERTS:  generation_options carries context_window, no output cap, and
///           ReasoningMode::Enabled.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Derive reasoning from a params flag defaulting to false.
#[test]
fn harness_generation_options_propagate_auto_max_and_reasoning() {
    let (_guard, _app, state) = common::harness::setup_isolated_app_state_sync();
    let settings = state.settings.read().unwrap().clone();
    let (llm_tx, _llm_rx) = mpsc::channel::<LlmCommand>();
    let harness = Harness::new_modular(
        None,
        DEFAULT_SYSTEM_PROMPT_MODULAR.to_string(),
        None,
        &settings,
        LlmExecutionParams {
            context_window: 16384,
            wire_context_window: Some(16384),
            max_output_tokens: None,
            temperature: 0.7,
            reasoning_enabled: true,
        },
        llm_tx,
        true,
    );

    let options = harness.generation_options();
    assert_eq!(options.context_window, Some(16384));
    assert_eq!(options.max_output_tokens, None);
    assert_eq!(options.reasoning, ReasoningMode::Enabled);
}

/// PURPOSE:  Reasoning defaults off but remains a user setting: an explicit
///           per-model opt-out must reach GenerationOptions unchanged.
/// SCENARIO: Harness::new_modular with reasoning_enabled false.
/// ASSERTS:  generation_options reasoning is Disabled.
/// CLASS:    contract
/// REQUIRES: none
#[test]
fn harness_honors_user_disabled_reasoning() {
    let (_guard, _app, state) = common::harness::setup_isolated_app_state_sync();
    let settings = state.settings.read().unwrap().clone();
    let (llm_tx, _llm_rx) = mpsc::channel::<LlmCommand>();
    let harness = Harness::new_modular(
        None,
        DEFAULT_SYSTEM_PROMPT_MODULAR.to_string(),
        None,
        &settings,
        LlmExecutionParams {
            reasoning_enabled: false,
            ..Default::default()
        },
        llm_tx,
        true,
    );
    assert_eq!(
        harness.generation_options().reasoning,
        ReasoningMode::Disabled
    );
}

/// PURPOSE:  Conversation policy defaults to provider-managed output with
///           reasoning enabled for full agentic fidelity (RULE-HARN-04A),
///           while background compaction keeps its own disabled-reasoning budget.
/// SCENARIO: GenerationPolicy requests built for both purposes.
/// ASSERTS:  Conversation has no output cap and reasoning enabled; compaction
///           keeps the supplied budget with reasoning disabled.
/// CLASS:    contract
/// REQUIRES: none
#[test]
fn generation_policy_splits_conversation_and_compaction_rules() {
    let policy = GenerationPolicy::new(Some(500));
    let conversation = policy.build_request(
        GenerationPurpose::Conversation,
        ConversationInput {
            messages: vec![chat_message(Role::User, "hi")],
        },
    );
    assert_eq!(conversation.options.max_output_tokens, None);
    assert_eq!(conversation.options.reasoning, ReasoningMode::Enabled);

    let compaction = policy.build_request(
        GenerationPurpose::MemoryCompaction,
        ConversationInput {
            messages: vec![chat_message(Role::User, "hi")],
        },
    );
    assert_eq!(compaction.options.max_output_tokens, Some(500));
    assert_eq!(compaction.options.reasoning, ReasoningMode::Disabled);
}

/// PURPOSE:  A custom persona in `agent.jsonc` must never strip the locked
///           voice-delivery or task-execution grounding/tool rules.
/// SCENARIO: PromptBuilderStage with a short 4-line user persona override,
///           and separately with an empty persona string.
/// ASSERTS:  Assembled prompt contains `<voice_delivery>`, `<persona>`, and
///           `<task_execution>` in fixed order; grounding ("verify") and
///           parallel batching ("parallel") remain present; the old "No filler"
///           ban is absent; empty persona falls back to DEFAULT_SYSTEM_PROMPT_MODULAR.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Replace the modular XML wrapper with raw `base_system_prompt`.
#[test]
fn persona_override_preserves_locked_voice_delivery_and_task_execution_xml() {
    let custom = "You are Vox, a quick-witted, casual voice assistant like Jarvis or Friday.\n\
Keep every response short and sharp.";
    let stage = PromptBuilderStage::new(custom.to_string(), 32_768, 0.15);
    let assembled = stage.assemble();

    let voice_idx = assembled
        .find("<voice_delivery>")
        .expect("voice_delivery section must always be present");
    let persona_idx = assembled
        .find("<persona>")
        .expect("persona section must always be present");
    let task_idx = assembled
        .find("<task_execution>")
        .expect("task_execution section must always be present");
    assert!(voice_idx < persona_idx);
    assert!(persona_idx < task_idx);
    assert!(assembled.contains("cascading voice pipeline"));
    assert!(assembled.contains("quick-witted, casual voice assistant"));
    assert!(assembled.contains("verify the result"));
    assert!(assembled.contains("parallel"));
    assert!(!assembled.contains("No filler"));

    let empty_stage = PromptBuilderStage::new("   ".to_string(), 32_768, 0.15);
    let empty_assembled = empty_stage.assemble();
    assert!(empty_assembled.contains(DEFAULT_SYSTEM_PROMPT_MODULAR));
    assert!(empty_assembled.contains("<task_execution>"));
}

/// PURPOSE:  `Harness::new_modular` must keep the locked `<voice_delivery>` and
///           `<task_execution>` XML sections even when `agent.jsonc` supplies a
///           short persona override, while `Harness::new_realtime` must leave
///           the realtime prompt unwrapped.
/// SCENARIO: Construct both `Harness::new_modular` and `Harness::new_realtime`
///           with a 1-line persona override.
/// ASSERTS:  Modular `assembled_system_prompt()` and `initial_warmup_prompt()`
///           contain `<voice_delivery>`, `<persona>`, `<task_execution>` in
///           order with grounding/tool rules intact; realtime omits the modular
///           wrapper tags.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Call `prompt_stage.set_modular_shell(false)` inside `Harness::new_modular`.
#[test]
fn harness_new_modular_preserves_xml_prompt_sections_and_realtime_leaves_unwrapped() {
    let (_guard, _app, state) = common::harness::setup_isolated_app_state_sync();
    let settings = state.settings.read().unwrap().clone();
    let (llm_tx, _llm_rx) = mpsc::channel::<LlmCommand>();
    let custom_persona = "You are Vox, a quick-witted voice assistant like Jarvis.";

    let modular = Harness::new_modular(
        None,
        custom_persona.to_string(),
        None,
        &settings,
        LlmExecutionParams::default(),
        llm_tx,
        true,
    );
    for prompt in [
        modular.assembled_system_prompt(),
        modular.initial_warmup_prompt(),
    ] {
        let voice_idx = prompt
            .find("<voice_delivery>")
            .expect("modular harness must include <voice_delivery>");
        let persona_idx = prompt
            .find("<persona>")
            .expect("modular harness must include <persona>");
        let task_idx = prompt
            .find("<task_execution>")
            .expect("modular harness must include <task_execution>");
        assert!(voice_idx < persona_idx);
        assert!(persona_idx < task_idx);
        assert!(prompt.contains("cascading voice pipeline"));
        assert!(prompt.contains(custom_persona));
        assert!(prompt.contains("verify the result"));
        assert!(prompt.contains("parallel"));
        assert!(!prompt.contains("No filler"));
    }

    let realtime = Harness::new_realtime(None, custom_persona.to_string(), None, &settings);
    let rt_prompt = realtime.assembled_system_prompt();
    assert!(!rt_prompt.contains("<voice_delivery>"));
    assert!(!rt_prompt.contains("<task_execution>"));
    assert!(rt_prompt.contains(custom_persona));
}

/// PURPOSE:  Interactive harness defaults must enable reasoning for full
///           agentic tool use with no forced wire context cap (`None`), while
///           explicit per-model opt-out still disables reasoning.
/// SCENARIO: LlmExecutionParams::default() checked directly.
/// ASSERTS:  reasoning_enabled defaults to true and wire_context_window is None.
/// CLASS:    contract
/// REQUIRES: none
#[test]
fn default_llm_execution_params_enable_reasoning_and_leave_wire_ctx_auto() {
    let params = LlmExecutionParams::default();
    assert!(params.reasoning_enabled);
    assert_eq!(params.wire_context_window, None);
}

/// PURPOSE:  The assembled prompt must keep the fixed prefix order with the
///           environment anchor second, and must never duplicate structured
///           tool descriptions into prompt text (RULE-HARN-07/08).
/// SCENARIO: PromptBuilderStage with personal memory, session context, and
///           the full default tool set.
/// ASSERTS:  Environment anchor (OS/arch/workspace root) precedes user_identity,
///           which precedes session_context; the workspace root is the explicit
///           request value with no CWD fallback; the parallel-batching directive
///           exists; no tool description string appears in the prompt.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Fall back to `std::env::current_dir()` when `workspace_root` is None.
#[test]
fn assembled_prompt_orders_environment_and_omits_tool_descriptions() {
    let mut stage = PromptBuilderStage::new(DEFAULT_SYSTEM_PROMPT_MODULAR.to_string(), 8192, 0.15);
    stage.set_personal_memory(Some("The user likes tea.".to_string()));
    stage.set_session_context(Some("Earlier we discussed travel.".to_string()));
    let workspace = tempfile::tempdir().expect("temp workspace root");
    let global_skills = tempfile::tempdir().expect("temp global skills root");
    stage.set_workspace_root(Some(workspace.path().to_path_buf()), global_skills.path());

    let registry = ToolRegistry::with_default_tools();
    let tools = registry.active_definitions(&ToolFilter {
        mode: PipelineMode::Modular,
        memory_retrieval_enabled: true,
        web_search_enabled: true,
    });
    assert!(!tools.is_empty());

    let prompt = stage.assemble_with_tools(Some(&tools));
    let env_index = prompt
        .find(&format!("operating system {}", std::env::consts::OS))
        .expect("environment anchor must name the OS");
    let identity_index = prompt
        .find("<user_identity>")
        .expect("user identity section");
    let context_index = prompt
        .find("<session_context>")
        .expect("session context section");
    assert!(env_index < identity_index);
    assert!(identity_index < context_index);
    assert!(
        prompt.contains(&format!("workspace root {}", workspace.path().display())),
        "environment anchor must name the explicit workspace root"
    );
    assert!(
        !prompt.contains("working directory"),
        "the anchor must never fall back to the process CWD"
    );
    assert!(prompt.contains("parallel"));
    for tool in &tools {
        assert!(
            !prompt.contains(tool.description.trim()),
            "prompt must not duplicate the {} tool description",
            tool.name
        );
    }
}

#[derive(Default)]
struct CapturingEmitter {
    events: Arc<Mutex<Vec<IpcEvent>>>,
}

impl EventSink for CapturingEmitter {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        self.events.lock().push(event);
        Ok(())
    }

    fn emit_to(&self, _target: AppWindow, event: IpcEvent) -> Result<(), String> {
        self.events.lock().push(event);
        Ok(())
    }

    fn halo_window_action(&self, _action: HaloWindowAction) {}
}

/// PURPOSE:  Per-token IPC emissions flood the UI at model token rate; the
///           router must coalesce within its window without losing or
///           reordering text, flushing the tail at stream end.
/// SCENARIO: Sixty tokens stream through StreamRoutingStage rapidly, then
///           Finished; a capturing emitter records IpcEvent::LlmToken.
/// ASSERTS:  Concatenated token payloads equal the streamed text exactly and
///           the emission count is far below the token count.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Emit one IpcEvent::LlmToken per token in handle_token.
#[tokio::test]
async fn stream_routing_coalesces_token_ipc_without_loss() {
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        state.pipeline.turn_id.store(7, Ordering::Relaxed);

        let emitter = CapturingEmitter::default();
        let captured = Arc::clone(&emitter.events);
        let (tts_tx, _tts_rx) = mpsc::channel();
        let (event_tx, _event_rx) = mpsc::channel();
        let handles = StreamRoutingHandles {
            turn_id: 7,
            live_turn_id: Arc::clone(&state.pipeline.turn_id),
            owner: InteractionOwner::Assistant,
            accumulator: Arc::clone(&state.pipeline_accumulator),
            tts_tx: Some(tts_tx),
            pending_synthesis_jobs: Arc::new(AtomicU32::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            app_state: Arc::clone(&state),
            event_tx,
            emitter: Arc::new(emitter),
            turn_metrics: Arc::new(TurnMetricsCollector::new()),
        };

        let (response_tx, response_rx) = mpsc::channel::<LlmResponse>();
        let expected: String = (0..60).map(|i| format!("tok{} ", i)).collect();
        for i in 0..60 {
            response_tx
                .send(LlmResponse::Token(format!("tok{} ", i)))
                .unwrap();
        }
        response_tx.send(LlmResponse::Finished).unwrap();
        drop(response_tx);

        let stage = StreamRoutingStage::new();
        let join = tokio::task::spawn_blocking(move || stage.route_stream(handles, response_rx))
            .await
            .expect("router task panicked");

        assert!(matches!(
            join,
            Ok(vox_core::harness::stages::streaming::StreamPassOutcome::Completed { .. })
        ));

        let payloads: Vec<String> = captured
            .lock()
            .iter()
            .filter_map(|event| match event {
                IpcEvent::LlmToken(payload) => Some(payload.token.clone()),
                _ => None,
            })
            .collect();
        assert!(!payloads.is_empty(), "token IPC must be emitted");
        assert!(
            payloads.len() < 60,
            "token IPC must be coalesced, got {} emissions for 60 tokens",
            payloads.len()
        );
        assert_eq!(payloads.concat(), expected);
    })
    .await;
    outcome.expect("stream coalescing scenario timed out");
}
