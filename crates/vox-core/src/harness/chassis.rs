use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
};

use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use super::{execute_turn, PipelineDomain, TurnExecutionRequest, TurnOutcome};
use crate::{
    config::VoxSettings,
    core::{
        defaults::{
            DEFAULT_LLM_CONTEXT_WINDOW, DEFAULT_LLM_REASONING_ENABLED, DEFAULT_LLM_TEMPERATURE,
        },
        events::PipelineMode,
        state::AppState,
    },
    harness::{
        stages::{
            budget::{ContextBudgetStage, ContextStatus},
            compaction::{CompactionStage, QuietCompactionWatcher},
            guardrails::{GuardrailsStage, TurnGuardrailsState},
            history::ConversationHistoryStage,
            inbox::StepInbox,
            prompt::PromptBuilderStage,
            streaming::StreamRoutingStage,
        },
        tools::{ToolDefinition, ToolFilter, ToolRegistry},
        ChatMessage, Role,
    },
    persistence::TurnRow,
    services::{
        llm::{
            actor::LlmCommand, CanonicalToolCall, GenerationOptions, LlmRuntimeTarget,
            ReasoningMode,
        },
        memory::compaction::CompactionResult,
    },
};

/// The session-scoped conversational orchestrator and stage chassis.
pub struct Harness {
    pub(crate) session_id: Option<i64>,
    pub(crate) domain: PipelineDomain,
    pub(crate) cancel_token: CancellationToken,
    pub(crate) llm_tx: Option<mpsc::Sender<LlmCommand>>,
    pub(crate) history: ConversationHistoryStage,
    pub(crate) prompt: PromptBuilderStage,
    pub(crate) budget: Option<ContextBudgetStage>,
    pub(crate) compaction: Option<CompactionStage>,
    pub(crate) stream: StreamRoutingStage,
    pub(crate) watcher: Option<QuietCompactionWatcher>,
    pub(crate) generation_options: GenerationOptions,
    pub(crate) tool_registry: ToolRegistry,
    pub(crate) supports_tools: bool,
    pub(crate) title_set: bool,
    pub(crate) memory_retrieval_enabled: bool,
    pub(crate) web_search_enabled: bool,
    pub(crate) has_played_filler: bool,
    pub max_steps: Option<usize>,
    pub(crate) guardrails: GuardrailsStage,
    pub(crate) guardrails_state: TurnGuardrailsState,
    pub(crate) inbox: Arc<StepInbox>,
    pub(crate) pending_user_query: Option<(u32, String)>,
    /// Single-flight claim (ISS-02): turn_id of the in-flight `execute_turn`.
    pub(crate) active_turn_id: Option<u32>,
    /// Turn id whose user query has already been committed into history (via
    /// `commit_tool_step` or `commit_completed_turn`). Scopes commit tracking
    /// to the active turn rather than session-wide history.
    pub(crate) committed_turn_id: Option<u32>,
    pub(crate) runtime_target: LlmRuntimeTarget,
}

/// Dynamic per-model execution parameters for interactive agent turns.
///
/// Defaults resolve provider- and hardware-aware context windows without a
/// global cap (`wire_context_window: None` lets servers like Ollama pick a
/// VRAM-safe default when unloaded), provider-managed output length
/// (`max_output_tokens: None`), and reasoning enabled for full agentic
/// fidelity (`RULE-HARN-04A`). Explicit per-model user configuration wins
/// when present.
#[derive(Debug, Clone, Copy)]
pub struct LlmExecutionParams {
    pub context_window: usize,
    pub wire_context_window: Option<u32>,
    pub max_output_tokens: Option<usize>,
    pub temperature: f32,
    pub reasoning_enabled: bool,
}

impl Default for LlmExecutionParams {
    fn default() -> Self {
        Self {
            context_window: DEFAULT_LLM_CONTEXT_WINDOW as usize,
            wire_context_window: None,
            max_output_tokens: None,
            temperature: DEFAULT_LLM_TEMPERATURE,
            reasoning_enabled: DEFAULT_LLM_REASONING_ENABLED,
        }
    }
}

impl Harness {
    /// Initializes a modular assistant session harness with full stage pipeline.
    pub fn new_modular(
        session_id: Option<i64>,
        base_prompt: String,
        personal_memory: Option<String>,
        settings: &VoxSettings,
        params: LlmExecutionParams,
        llm_tx: mpsc::Sender<LlmCommand>,
        supports_tools: bool,
    ) -> Self {
        let ctx_window = params.context_window;
        let max_share = settings.memory.max_context_share;
        let runtime_target = settings.llm.runtime_target(Some(&settings.providers.llm));

        let mut prompt_stage = PromptBuilderStage::new(base_prompt, ctx_window, max_share);
        prompt_stage.set_personal_memory(personal_memory);
        let assembled_prompt = prompt_stage.assemble();

        let history_stage = ConversationHistoryStage::with_system_prompt(assembled_prompt);
        // Provider-managed output (None) reserves the maximum bounded
        // headroom; ContextBudgetStage clamps it to window/4.
        let budget_stage =
            ContextBudgetStage::new(ctx_window, params.max_output_tokens.unwrap_or(usize::MAX));
        prompt_stage.set_usable_budget_tokens(budget_stage.usable_budget());
        let compaction_stage = CompactionStage::new(settings.memory.auto_compaction);
        // Interactive turns use the provider/hardware-aware context budget and
        // wire override (`None` lets unloaded servers choose a VRAM-safe
        // default) with reasoning enabled by default; explicit user settings
        // in `params` always win (RULE-HARN-04A).
        let generation_options = GenerationOptions {
            temperature: Some(params.temperature),
            max_output_tokens: params.max_output_tokens.map(|v| v as u32),
            context_window: params.wire_context_window,
            reasoning: ReasoningMode::from_enabled(params.reasoning_enabled),
            ..Default::default()
        };

        Self {
            session_id,
            domain: PipelineDomain::ModularAssistant,
            cancel_token: CancellationToken::new(),
            llm_tx: Some(llm_tx),
            history: history_stage,
            prompt: prompt_stage,
            budget: Some(budget_stage),
            compaction: Some(compaction_stage),
            stream: StreamRoutingStage::new(),
            watcher: Some(QuietCompactionWatcher::new()),
            generation_options,
            tool_registry: ToolRegistry::with_default_tools(),
            supports_tools,
            title_set: false,
            memory_retrieval_enabled: settings.memory.context_retrieval_enabled,
            web_search_enabled: settings.interaction.web_search_enabled,
            has_played_filler: false,
            max_steps: None,
            guardrails: GuardrailsStage,
            guardrails_state: TurnGuardrailsState::default(),
            inbox: Arc::new(StepInbox::new()),
            pending_user_query: None,
            active_turn_id: None,
            committed_turn_id: None,
            runtime_target,
        }
    }

    /// Initializes a realtime speech-to-speech session harness without modular stages.
    pub fn new_realtime(
        session_id: Option<i64>,
        base_prompt: String,
        personal_memory: Option<String>,
        settings: &VoxSettings,
    ) -> Self {
        let ctx_window = DEFAULT_LLM_CONTEXT_WINDOW as usize;
        let max_share = settings.memory.max_context_share;
        let runtime_target = settings.llm.runtime_target(Some(&settings.providers.llm));

        let mut prompt_stage = PromptBuilderStage::new(base_prompt, ctx_window, max_share);
        prompt_stage.set_modular_shell(false);
        prompt_stage.set_personal_memory(personal_memory);
        let assembled_prompt = prompt_stage.assemble();

        let history_stage = ConversationHistoryStage::with_system_prompt(assembled_prompt);

        Self {
            session_id,
            domain: PipelineDomain::RealtimeS2S,
            cancel_token: CancellationToken::new(),
            llm_tx: None,
            history: history_stage,
            prompt: prompt_stage,
            budget: None,
            compaction: None,
            stream: StreamRoutingStage::new(),
            watcher: None,
            generation_options: GenerationOptions::default(),
            tool_registry: ToolRegistry::with_default_tools(),
            supports_tools: true,
            title_set: false,
            memory_retrieval_enabled: settings.memory.context_retrieval_enabled,
            web_search_enabled: settings.interaction.web_search_enabled,
            has_played_filler: false,
            max_steps: None,
            guardrails: GuardrailsStage,
            guardrails_state: TurnGuardrailsState::default(),
            inbox: Arc::new(StepInbox::new()),
            pending_user_query: None,
            active_turn_id: None,
            committed_turn_id: None,
            runtime_target,
        }
    }

    pub fn session_id(&self) -> Option<i64> {
        self.session_id
    }

    pub fn domain(&self) -> PipelineDomain {
        self.domain
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel_token
    }

    pub fn assembled_system_prompt(&self) -> String {
        self.prompt.assemble()
    }

    /// Registers a custom cognitive tool in the harness tool registry.
    pub fn register_tool(&mut self, tool: Arc<dyn ToolDefinition>) {
        self.tool_registry.register(tool);
    }

    /// Sets the maximum allowable tool execution steps before forcing a summary pass.
    pub fn set_max_steps(&mut self, max_steps: usize) {
        self.max_steps = Some(max_steps);
    }

    /// Returns the exact system prompt that will be dispatched on the first generation turn.
    pub fn initial_warmup_prompt(&self) -> String {
        let tools = if self.supports_tools {
            let filter = ToolFilter {
                mode: PipelineMode::Modular,
                memory_retrieval_enabled: self.memory_retrieval_enabled,
                web_search_enabled: self.web_search_enabled,
            };
            let active = self.tool_registry.active_definitions(&filter);
            if active.is_empty() {
                None
            } else {
                Some(active)
            }
        } else {
            None
        };
        self.prompt.assemble_with_tools(tools.as_deref())
    }

    pub fn generation_options(&self) -> &GenerationOptions {
        &self.generation_options
    }

    pub fn from_turn_id(&self) -> u32 {
        self.compaction
            .as_ref()
            .map(|c| c.from_turn_id())
            .unwrap_or(0)
    }

    pub fn set_last_compacted_to_turn(&mut self, turn_id: u32) {
        if let Some(ref mut compaction) = self.compaction {
            compaction.set_last_compacted_to_turn(turn_id);
        }
    }

    /// Claims the single in-flight turn slot (ISS-02). A second concurrent
    /// execution on the same `turn_id` is rejected; a new turn supersedes.
    pub fn try_claim_turn(&mut self, turn_id: u32) -> bool {
        if self.active_turn_id == Some(turn_id) {
            return false;
        }
        self.active_turn_id = Some(turn_id);
        true
    }

    /// Releases the single in-flight turn slot if this turn still owns it.
    pub fn release_turn(&mut self, turn_id: u32) {
        if self.active_turn_id == Some(turn_id) {
            self.active_turn_id = None;
        }
    }

    /// Returns the in-flight turn_id claimed by `execute_turn`, if any.
    pub fn active_turn_id(&self) -> Option<u32> {
        self.active_turn_id
    }

    /// Stages a user query without mutating canonical history until the first assistant artifact.
    pub fn stage_user_query(&mut self, turn_id: u32, query: String) -> bool {
        // Defense-in-depth (ISS-02): never silently overwrite the staged query
        // of the turn currently in flight.
        if self.active_turn_id == Some(turn_id) {
            if let Some((staged_id, existing)) = self.pending_user_query.as_ref() {
                if *staged_id == turn_id && *existing != query {
                    log::warn!(
                        "[Harness::Intake] Refusing to overwrite staged query for in-flight turn {}",
                        turn_id
                    );
                    return false;
                }
            }
        }
        self.pending_user_query = Some((turn_id, query.clone()));
        self.has_played_filler = false;
        self.guardrails_state = TurnGuardrailsState::default();
        let assembled_system = self.prompt.assemble();
        self.history.sync_system_prompt(&assembled_system);
        let Some(budget) = self.budget.as_ref() else {
            return false;
        };
        let tracked_tokens = budget.calculate_tracked_tokens(self.history.messages())
            + crate::services::memory::ml::estimate_tokens(&query);
        let (_, status) = budget.evaluate_utilization(tracked_tokens);
        if status != ContextStatus::Critical {
            return false;
        }
        let eligible = self
            .compaction
            .as_ref()
            .map(|compaction| {
                compaction.can_perform_inline_compaction(self.history.messages().len())
            })
            .unwrap_or(false);
        if eligible {
            true
        } else {
            if let Some(ref budget) = self.budget {
                budget.execute_fifo_shift(&mut self.history);
            }
            false
        }
    }

    /// Applies a production compaction result, including the degraded FIFO fallback.
    pub fn apply_compaction_result(
        &mut self,
        result: &anyhow::Result<CompactionResult>,
        to_turn: u32,
        active_query: &str,
    ) {
        match result {
            Ok(result) if !result.session_context.trim().is_empty() => {
                self.apply_session_context(&result.session_context, active_query);
                self.set_last_compacted_to_turn(to_turn);
                log::info!("[Harness::Compaction] Inline compaction succeeded; history refreshed.");
            }
            Ok(_) => {
                log::warn!("[Harness::Compaction] Inline compaction empty; degraded FIFO shift.");
                self.fallback_fifo_shift();
            }
            Err(error) => {
                log::warn!(
                    "[Harness::Compaction] Inline compaction failed (0-retry): {error}. FIFO fallback."
                );
                self.fallback_fifo_shift();
            }
        }
    }

    pub fn fallback_fifo_shift(&mut self) {
        if let Some(ref budget) = self.budget {
            budget.execute_fifo_shift(&mut self.history);
        }
    }

    pub fn check_quiet_compaction_eligibility(&self) -> Option<Vec<ChatMessage>> {
        let budget = self.budget.as_ref()?;
        let compaction = self.compaction.as_ref()?;
        if !compaction.auto_compaction_enabled() {
            return None;
        }
        let tracked = budget.calculate_tracked_tokens(self.history.messages());
        let (_, status) = budget.evaluate_utilization(tracked);
        if status == ContextStatus::SoftWarning && self.history.messages().len() >= 4 {
            Some(self.history.messages().to_vec())
        } else {
            None
        }
    }

    pub fn apply_quiet_compaction_summary(&mut self, session_context: &str) {
        self.apply_session_context(session_context, "");
    }

    pub fn on_turn_completed(
        &mut self,
        state: Arc<AppState>,
        harness_lock: Arc<Mutex<Option<Harness>>>,
    ) {
        let tracked_turns = self.check_quiet_compaction_eligibility();
        if let Some(ref mut watcher) = self.watcher {
            watcher.on_turn_completed(state, harness_lock, tracked_turns);
        }
    }

    /// Commits the staged query and tool artifacts as one atomic turn boundary.
    pub fn commit_tool_step(
        &mut self,
        preamble: String,
        calls: Vec<CanonicalToolCall>,
        results: Vec<(String, String)>,
    ) {
        self.flush_staged_user_query();
        self.history.commit_tool_step(preamble, calls, results);
    }

    /// Commits the staged query and the final assistant response atomically.
    pub fn commit_completed_turn(&mut self, assistant_response: String) {
        if assistant_response.trim().is_empty() {
            self.pending_user_query = None;
            return;
        }
        self.flush_staged_user_query();
        self.history.push_assistant_turn(assistant_response);
    }

    /// Drops a staged query when its turn terminates without an assistant artifact.
    pub fn discard_pending_turn(&mut self, turn_id: u32) {
        if matches!(self.pending_user_query, Some((id, _)) if id == turn_id) {
            self.pending_user_query = None;
        }
    }

    /// Takes the staged query for Scenario A prompt continuation.
    pub fn take_staged_query(&mut self, turn_id: u32) -> Option<String> {
        if matches!(self.pending_user_query, Some((id, _)) if id == turn_id) {
            let (_, text) = self.pending_user_query.take()?;
            Some(text)
        } else {
            None
        }
    }

    /// Returns true if `turn_id` has already committed its user query into
    /// canonical history (either via a tool step or a completed response).
    pub fn has_committed_work_for_turn(&self, turn_id: u32) -> bool {
        self.committed_turn_id == Some(turn_id)
    }

    fn flush_staged_user_query(&mut self) {
        if let Some((turn_id, text)) = self.pending_user_query.take() {
            self.history.push_user_turn(text);
            self.committed_turn_id = Some(turn_id);
        }
    }

    pub fn abort_watcher(&mut self) {
        if let Some(ref mut watcher) = self.watcher {
            watcher.abort();
        }
    }

    pub fn llm_tx(&self) -> Option<&mpsc::Sender<LlmCommand>> {
        self.llm_tx.as_ref()
    }

    pub fn push_user_turn(&mut self, text: String) {
        self.history.push_user_turn(text);
    }

    pub fn push_assistant_turn(&mut self, text: String) {
        self.history.push_assistant_turn(text);
    }

    pub fn messages(&self) -> &[ChatMessage] {
        self.history.messages()
    }

    pub fn history(&self) -> &ConversationHistoryStage {
        &self.history
    }

    pub fn supports_tools(&self) -> bool {
        self.supports_tools
    }

    pub fn tool_registry(&self) -> &ToolRegistry {
        &self.tool_registry
    }

    pub fn title_set(&self) -> bool {
        self.title_set
    }

    pub fn runtime_target(&self) -> &LlmRuntimeTarget {
        &self.runtime_target
    }

    /// Installs the explicit workspace root for this turn and rebuilds the
    /// shared skill catalog used by the prompt and `load_skill`.
    pub fn set_workspace_root(
        &mut self,
        workspace_root: Option<PathBuf>,
        global_skills_root: &Path,
    ) {
        self.prompt
            .set_workspace_root(workspace_root, global_skills_root);
    }

    pub fn memory_retrieval_enabled(&self) -> bool {
        self.memory_retrieval_enabled
    }

    pub fn set_memory_retrieval_enabled(&mut self, enabled: bool) {
        self.memory_retrieval_enabled = enabled;
    }

    pub fn web_search_enabled(&self) -> bool {
        self.web_search_enabled
    }

    pub fn set_web_search_enabled(&mut self, enabled: bool) {
        self.web_search_enabled = enabled;
    }

    pub fn check_critical_compaction_eligibility(&self) -> Option<Vec<ChatMessage>> {
        let budget = self.budget.as_ref()?;
        let compaction = self.compaction.as_ref()?;
        let tracked = budget.calculate_tracked_tokens(self.history.messages());
        let (_, status) = budget.evaluate_utilization(tracked);
        if status == ContextStatus::Critical
            && compaction.can_perform_inline_compaction(self.history.messages().len())
        {
            Some(self.history.messages().to_vec())
        } else {
            None
        }
    }

    pub fn seed_continuation(
        &mut self,
        session_context: Option<String>,
        turns: Vec<TurnRow>,
        title_set: bool,
    ) {
        self.title_set = title_set;
        if let Some(ref mut compaction) = self.compaction {
            compaction.set_session_context(session_context.clone());
        }
        if session_context.is_some() {
            self.prompt.set_session_context(session_context);
            self.history.reset(self.prompt.assemble());
        }
        for turn in turns {
            self.history.push_user_turn(turn.user_text);
            self.history.push_assistant_turn(turn.assistant_text);
        }
    }

    pub fn apply_session_context(&mut self, session_context: &str, active_query: &str) {
        self.prompt
            .set_session_context(Some(session_context.to_string()));
        if let Some(ref mut compaction) = self.compaction {
            compaction.apply_session_context(session_context);
        }
        let assembled_prompt = self.prompt.assemble();

        // 1. Extract the active turn's trailing slice. A staged query is not in
        // canonical history yet, so it is the entire active tail before Step 0 commits.
        let active_turn_tail: Vec<ChatMessage> =
            if let Some((_, staged)) = self.pending_user_query.as_ref() {
                vec![ChatMessage::new(Role::User, staged.clone())]
            } else {
                let msgs = self.history.messages();
                msgs.iter()
                    .rposition(|m| m.role == Role::User)
                    .map(|idx| msgs[idx..].to_vec())
                    .unwrap_or_default()
            };

        // 2. Reset conversation history with the newly compacted system prompt
        self.history.clear();
        self.history.reset(assembled_prompt);

        // 3. Re-push the active turn's messages intact (preserving intermediate tool steps)
        if !active_turn_tail.is_empty() {
            for msg in active_turn_tail {
                self.history.push_message(msg);
            }
        } else if !active_query.trim().is_empty() {
            self.history.push_user_turn(active_query.to_string());
        }

        log::info!(
            "[Harness::Chassis] History rebuilt with session context. Active turn preserved. Total messages: {}",
            self.history.messages().len()
        );
    }

    pub fn inbox(&self) -> &Arc<StepInbox> {
        &self.inbox
    }

    pub async fn execute_turn(
        harness_arc: &Arc<Mutex<Option<Harness>>>,
        req: TurnExecutionRequest,
    ) -> TurnOutcome {
        execute_turn(harness_arc, req).await
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.abort_watcher();
        self.cancel_token.cancel();
    }
}
