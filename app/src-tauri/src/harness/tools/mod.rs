use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::{
    core::{
        events::{ActivityCallStatus, IpcEmitter, PipelineMode},
        state::AppState,
    },
    services::llm::CanonicalToolDefinition,
};

pub mod artifact;
pub mod ask_user;
pub mod bash;
pub mod edit_file;
pub mod executor;
pub mod file_lock;
pub mod manage_task;
pub mod read_file;
pub mod registry;
pub mod search_memory;
pub mod set_title;
pub mod web_search;
pub mod write_file;

pub use artifact::ArtifactTool;
pub use ask_user::AskUserTool;
pub use bash::BashTool;
pub use edit_file::EditFileTool;
pub use executor::{ToolExecutionOutcome, ToolExecutor};
pub use file_lock::FileLockRegistry;
pub use manage_task::ManageTaskTool;
pub use read_file::ReadFileTool;
pub use registry::{ToolFilter, ToolRegistry};
pub use search_memory::MemorySearchTool;
pub use set_title::SetTitleTool;
pub use web_search::WebSearchTool;
pub use write_file::WriteFileTool;

/// Truncation policy declaring how oversized observations should be sliced and spilled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TruncationPolicy {
    /// Never truncate (used by metadata tools like set_title).
    None,
    /// Preserves head and tail slices based on head_ratio (e.g. 0.8 for search_memory and web_search).
    HeadTail { head_ratio: f32 },
    /// Preserves tail-heavy slice (e.g. 0.8 for terminal commands and test logs).
    TailHeavy { tail_ratio: f32 },
}

/// Operational domain classification defining where a tool can be utilized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ToolDomain {
    Modular,
    #[default]
    All,
}

impl ToolDomain {
    /// Evaluates whether this tool domain is eligible for the active pipeline mode.
    pub fn matches(&self, mode: PipelineMode) -> bool {
        match self {
            ToolDomain::All => true,
            ToolDomain::Modular => mode == PipelineMode::Modular,
        }
    }
}

/// Execution context passed to cognitive tools during turn evaluation.
#[derive(Clone)]
pub struct ToolExecutionContext {
    pub app_state: Arc<AppState>,
    pub session_id: i64,
    pub turn_id: u32,
    /// Canonical tool-call id from the model, distinct from the session step id.
    pub call_id: String,
    pub step_id: String,
    pub step_index: u32,
    pub cancel: tokio_util::sync::CancellationToken,
    pub on_sessions_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    pub max_observation_tokens: Option<usize>,
    pub auto_promote_timeout: std::time::Duration,
    pub foreground_hard_timeout: std::time::Duration,
    pub emitter: Option<Arc<dyn IpcEmitter>>,
}

impl ToolExecutionContext {
    /// Constructs a standard execution context with no observation token budget constraint.
    pub fn new(
        app_state: Arc<AppState>,
        session_id: i64,
        turn_id: u32,
        cancel: tokio_util::sync::CancellationToken,
        on_sessions_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            app_state,
            session_id,
            turn_id,
            call_id: String::new(),
            step_id: String::new(),
            step_index: 0,
            cancel,
            on_sessions_changed,
            max_observation_tokens: None,
            auto_promote_timeout: crate::harness::chassis::HARNESS_AUTO_PROMOTE_TIMEOUT,
            foreground_hard_timeout: crate::harness::chassis::HARNESS_FOREGROUND_HARD_TIMEOUT,
            emitter: None,
        }
    }

    /// Attaches promotion timeouts to the execution context.
    pub fn with_promotion_timeouts(
        mut self,
        auto_promote: std::time::Duration,
        hard_ceiling: std::time::Duration,
    ) -> Self {
        self.auto_promote_timeout = auto_promote;
        self.foreground_hard_timeout = hard_ceiling;
        self
    }

    /// Attaches step tracking metadata to the execution context.
    pub fn with_step(mut self, step_id: impl Into<String>, step_index: u32) -> Self {
        self.step_id = step_id.into();
        self.step_index = step_index;
        self
    }

    /// Attaches an observation token budget ceiling (used by Modular retrieval tools).
    pub fn with_observation_budget(mut self, max_tokens: usize) -> Self {
        self.max_observation_tokens = Some(max_tokens);
        self
    }

    /// Attaches an IPC emitter for live activity-timeline events.
    pub fn with_emitter(mut self, emitter: Arc<dyn IpcEmitter>) -> Self {
        self.emitter = Some(emitter);
        self
    }
}

/// Normalized result of an executed cognitive tool.
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub content: String,
    pub truncated: bool,
    pub spillover_path: Option<String>,
    pub status: ActivityCallStatus,
    pub metadata: Option<Value>,
}

impl ToolResult {
    /// Constructs a basic tool result with plain string observation content.
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            truncated: false,
            spillover_path: None,
            status: ActivityCallStatus::Completed,
            metadata: None,
        }
    }

    /// Constructs a result for work that continues in a background task.
    pub fn backgrounded(content: impl Into<String>) -> Self {
        Self {
            status: ActivityCallStatus::Backgrounded,
            ..Self::new(content)
        }
    }

    /// Attaches structured metadata (e.g. a unified diff) to the observation.
    pub fn with_metadata(mut self, metadata: Value) -> Self {
        self.metadata = Some(metadata);
        self
    }
}

/// Normalized errors encountered during tool execution.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("Tool execution failed: {0}")]
    ExecutionFailed(String),

    #[error("Invalid tool arguments: {0}")]
    InvalidArguments(String),

    #[error("Tool execution timed out")]
    Timeout,

    #[error("Tool execution cancelled")]
    Cancelled,

    #[error("Tool '{0}' does not support pipeline mode {1:?}")]
    UnsupportedDomain(String, PipelineMode),
}

/// Resolves the real write target of `path`, following an existing symlink.
///
/// Locking and renaming must both use this resolved path so a symlink and its
/// target share one lock and the symlink itself is preserved.
pub(crate) fn resolve_write_target(path: &Path) -> PathBuf {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    }
}

/// Object-safe definition contract implemented by all cognitive tools in the Vox runtime.
pub trait ToolDefinition: Send + Sync {
    /// Canonical identifier of the tool matching the model invocation name.
    fn name(&self) -> &str;

    /// Declares the operational domain affinity for this tool. Defaults to Universal (`ToolDomain::All`).
    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    /// Plain-language description exposed in model system prompt / function declaration.
    fn description(&self, mode: PipelineMode) -> &str;

    /// JSON schema describing the required and optional arguments for this tool in the active mode.
    fn parameters_schema(&self, mode: PipelineMode) -> Value;

    /// Whether this tool manages its own internal timeout promotion (e.g. bash auto-backgrounding).
    fn handles_own_timeout(&self) -> bool {
        false
    }

    /// Whether this tool supports background promotion if execution takes time.
    fn supports_background_promotion(&self) -> bool {
        false
    }

    /// Declares the observation truncation policy for this tool. Defaults to HeadTail (0.8).
    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::HeadTail { head_ratio: 0.8 }
    }

    /// Executes the tool asynchronously, returning a structured observation or error.
    fn execute<'a>(
        &'a self,
        mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>>;

    /// Produces a provider-neutral canonical tool definition for model declaration in the active mode.
    fn to_canonical(&self, mode: PipelineMode) -> CanonicalToolDefinition {
        CanonicalToolDefinition {
            name: self.name().to_string(),
            description: self.description(mode).to_string(),
            parameters: self.parameters_schema(mode),
        }
    }
}
