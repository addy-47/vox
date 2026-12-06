use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub use crate::core::state::InteractionOwner;
use crate::{
    core::{
        error::PipelineError,
        state::{AppState, AppWindow},
    },
    persistence::PersonalMemoryRecord,
    services::remote::session::{PairingStateDto, RemoteLinkState, RemoteStateDto},
    setup::model_manager::ModelSetupStatus,
};

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PipelineMode {
    #[default]
    Modular,
    Realtime,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    #[default]
    Passive,
    #[serde(rename = "ptt")]
    PTT,
}

/// Canonical execution status for background tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TaskStatus {
    Running {
        pid: u32,
        started_at: u64,
    },
    Completed {
        exit_code: i32,
        duration_ms: u64,
        completed_at: u64,
    },
    Failed {
        error: String,
        duration_ms: u64,
        failed_at: u64,
    },
    Killed {
        killed_at: u64,
    },
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running { .. } => "running",
            Self::Completed { .. } => "completed",
            Self::Failed { .. } => "failed",
            Self::Killed { .. } => "killed",
        }
    }
}

#[derive(Debug, Clone)]
pub enum VoxEvent {
    SessionStart {
        owner: InteractionOwner,
        session_id: Option<i64>,
    },
    PauseSession,
    ResumeSession,
    EndSession {
        force: bool,
    },
    StopTurn,
    PttStart {
        owner: InteractionOwner,
    },
    PttStop {
        owner: InteractionOwner,
    },
    PttCancel {
        owner: InteractionOwner,
    },
    SpeechStart {
        owner: InteractionOwner,
    },
    SpeechEnd {
        owner: InteractionOwner,
    },
    TranscriptFinal {
        turn_id: u32,
        text: String,
        owner: InteractionOwner,
    },
    TextInput {
        text: String,
    },
    LlmFinished {
        turn_id: u32,
    },
    PlaybackStarted {
        turn_id: u32,
    },
    PlaybackFinished {
        turn_id: u32,
    },
    Cancelled {
        turn_id: u32,
        owner: InteractionOwner,
    },
    TaskFinished {
        task_id: String,
        session_id: i64,
        status: TaskStatus,
    },
    QuestionPrompted {
        turn_id: u32,
        call_id: String,
        questions: Vec<QuestionItem>,
        /// Cloneable slot holding the single-shot responder. The router takes the
        /// sender into `PendingQuestion`, preserving first-responder-wins semantics.
        responder: QuestionResponder,
    },
    UserAnswerSubmitted {
        session_id: i64,
        turn_id: u32,
        call_id: String,
        answers: Vec<UserQuestionAnswer>,
        skipped: bool,
    },
    Error(PipelineError),
    Shutdown,
}

pub const ACTIVITY_COMPACTION: &str = "compaction";

/// Discriminator for non-terminal operational activity holding the pipeline in Working state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Tool,
    Compaction,
}

/// Strongly-typed envelope identifying the active non-terminal operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEnvelope {
    pub kind: ActivityKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub call_id: Option<String>,
}

/// Unified payload emitted on `state_changed` — SSOT for all pipeline + dictation state transitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateChangedPayload {
    pub owner: InteractionOwner,
    pub state: String,
    pub turn_id: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub activity: Option<ActivityEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemStatsPayload {
    pub system_cpu: f32,
    pub system_ram_pct: f32,
    pub vox_cpu: f32,
    pub vox_ram_mb: u32,
    pub threads: u32,
    pub total_memory_gb: u64,
    pub cpu_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryData {
    pub energy: f32,
    pub vad_prob: f32,
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptPayload {
    pub turn_id: u32,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<InteractionOwner>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmTokenPayload {
    pub turn_id: u32,
    pub token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Critical => "critical",
        }
    }
}

impl From<&str> for Severity {
    fn from(s: &str) -> Self {
        match s {
            "warning" => Severity::Warning,
            "critical" => Severity::Critical,
            _ => Severity::Info,
        }
    }
}

/// Strongly-typed universal notification record serialized across Tauri IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationRecord {
    pub id: String,
    pub group_key: String,
    pub category: String,
    pub severity: Severity,
    pub action_type: String,
    pub action_payload: String,
    pub title: String,
    pub message: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<i64>,
    pub metadata: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Payload emitted on `turn_metrics` event containing key turn latencies and context utilization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnMetricsPayload {
    pub turn_id: u32,
    pub ttft_ms: u32,
    pub ttfa_ms: u32,
    pub total_voice_latency_ms: u32,
    pub context_tokens_used: u32,
    pub context_window: u32,
}

/// Payload emitted on `engine-restart-state` events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineRestartStatePayload {
    pub restarting: bool,
    pub target: Option<String>,
}

/// Strongly-typed task DTO projected to frontend UI and remote clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDto {
    pub task_id: String,
    pub session_id: i64,
    pub command: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub log_path: String,
    pub started_at: u64,
    pub completed_at: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// A selectable answer offered for a single question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
}

/// A single question presented to the user by the `ask_user` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionItem {
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multiple: bool,
}

/// A user's structured answer to one question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestionAnswer {
    pub question_index: usize,
    pub header: String,
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub custom_text: Option<String>,
}

/// Resolution delivered to a suspended `ask_user` call when the user answers, skips, or dismisses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UserAnswerResolution {
    Answered { answers: Vec<UserQuestionAnswer> },
    Skipped,
    Dismissed,
}

/// Cloneable slot holding the single-shot responder for a pending question.
pub type QuestionResponder =
    std::sync::Arc<parking_lot::Mutex<Option<tokio::sync::oneshot::Sender<UserAnswerResolution>>>>;

/// A question awaiting a user answer, owned by the router until resolved.
pub struct PendingQuestion {
    pub turn_id: u32,
    pub call_id: String,
    pub questions: Vec<QuestionItem>,
    pub responder: tokio::sync::oneshot::Sender<UserAnswerResolution>,
    /// Set by the IPC boundary when it claims this question, so duplicates are rejected
    /// while the responder is still resolved by the router.
    pub claimed: bool,
}

/// Canonical lifecycle status of a single tool call in the activity timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityCallStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
    Backgrounded,
}

impl ActivityCallStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Backgrounded => "backgrounded",
        }
    }
}

/// Persisted summary of a single tool call for timeline hydration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityCallSummary {
    pub call_id: String,
    pub tool_name: String,
    pub status: ActivityCallStatus,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub parallel_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub output_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub metadata: Option<String>,
}

/// One hydrated step group with its real turn and step identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityStepGroup {
    pub group_id: String,
    pub turn_id: u32,
    pub step_index: u32,
    pub calls: Vec<ActivityCallSummary>,
}

/// Metadata summary of a durable Markdown artifact stored under `brain/artifacts/<session_id>/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionArtifactSummary {
    pub artifact_id: String,
    pub session_id: i64,
    pub turn_id: i64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub call_id: Option<String>,
    pub title: String,
    pub kind: String,
    pub filename: String,
    pub version: i64,
    pub byte_size: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A durable artifact with its full Markdown body loaded on demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDocument {
    pub summary: SessionArtifactSummary,
    pub content: String,
}

/// Read-only activity and artifact history for a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTimelineResult {
    pub activities: Vec<ActivityCallSummary>,
    pub artifacts: Vec<SessionArtifactSummary>,
    pub activity_groups: Vec<ActivityStepGroup>,
}

/// Payload announcing a new parallel step group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepGroupStartedPayload {
    pub turn_id: u32,
    pub step_index: u32,
    pub group_id: String,
    pub calls: Vec<ActivityCallSummary>,
}

/// Payload announcing a single tool call has started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallStartedPayload {
    pub turn_id: u32,
    pub step_index: u32,
    pub group_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
    pub started_at: u64,
}

/// Payload reporting a single tool call has finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFinishedPayload {
    pub turn_id: u32,
    pub step_index: u32,
    pub call_id: String,
    pub status: ActivityCallStatus,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub output_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub spillover_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub metadata: Option<serde_json::Value>,
}

/// Payload announcing that the user must answer one or more questions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionPromptedPayload {
    pub turn_id: u32,
    pub call_id: String,
    pub questions: Vec<QuestionItem>,
}

/// Payload reporting that a pending question was answered, skipped, or dismissed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionResolvedPayload {
    pub turn_id: u32,
    pub call_id: String,
    pub status: String,
    #[serde(default)]
    pub answers: Vec<UserQuestionAnswer>,
}

/// Payload announcing a durable artifact is ready to view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactReadyPayload {
    pub turn_id: u32,
    pub call_id: String,
    pub artifact: SessionArtifactSummary,
}

/// Granular agent activity emitted on the `tool_activity` IPC channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolActivityPayload {
    StepGroupStarted(StepGroupStartedPayload),
    CallStarted(CallStartedPayload),
    CallFinished(CallFinishedPayload),
    QuestionPrompted(QuestionPromptedPayload),
    QuestionResolved(QuestionResolvedPayload),
    ArtifactReady(ArtifactReadyPayload),
}

/// Strongly-typed universal Tauri IPC event enum.
/// Every IPC event emitted to any webview window must have a canonical entry here.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum IpcEvent {
    StateChanged(StateChangedPayload),
    TranscriptPartial(TranscriptPayload),
    TranscriptFinal(TranscriptPayload),
    LlmToken(LlmTokenPayload),
    ModelProgress(ModelSetupStatus),
    Telemetry(TelemetryData),
    SystemStats(SystemStatsPayload),
    TurnMetrics(TurnMetricsPayload),
    SettingsUpdated,
    EngineRestartState(EngineRestartStatePayload),
    ToggleTray,
    NotificationCreated(NotificationRecord),
    NotificationUpdated(NotificationRecord),
    PersonalMemoryUpdated(PersonalMemoryRecord),
    SessionsChanged,
    MemoryIngestionUpdated,
    RemoteStateChanged(RemoteStateDto),
    RemotePairingStateChanged(PairingStateDto),
    ToolActivity(ToolActivityPayload),
}

impl IpcEvent {
    /// Returns the canonical event string identifier for Tauri IPC.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::StateChanged(_) => "state_changed",
            Self::TranscriptPartial(_) => "transcript_partial",
            Self::TranscriptFinal(_) => "transcript_final",
            Self::LlmToken(_) => "llm_token",
            Self::ModelProgress(_) => "model_progress",
            Self::Telemetry(_) => "telemetry",
            Self::SystemStats(_) => "system_stats",
            Self::TurnMetrics(_) => "turn_metrics",
            Self::SettingsUpdated => "settings-updated",
            Self::EngineRestartState(_) => "engine-restart-state",
            Self::ToggleTray => "toggle_tray",
            Self::NotificationCreated(_) => "notification_created",
            Self::NotificationUpdated(_) => "notification_updated",
            Self::PersonalMemoryUpdated(_) => "personal_memory_updated",
            Self::SessionsChanged => "sessions_changed",
            Self::MemoryIngestionUpdated => "memory_ingestion_updated",
            Self::RemoteStateChanged(_) => "remote_state_changed",
            Self::RemotePairingStateChanged(_) => "remote_pairing_state_changed",
            Self::ToolActivity(_) => "tool_activity",
        }
    }
}

/// Returns whether an IPC event is an active pipeline event routed exclusively to the controller during a remote session.
/// Spec §9.2: state_changed, transcript_partial, transcript_final, llm_token, turn_metrics, telemetry, tool_activity.
pub fn is_pipeline_event(name: &str) -> bool {
    matches!(
        name,
        "state_changed"
            | "transcript_partial"
            | "transcript_final"
            | "llm_token"
            | "turn_metrics"
            | "telemetry"
            | "tool_activity"
    )
}

fn event_to_value(event: &IpcEvent) -> Option<serde_json::Value> {
    match event {
        IpcEvent::StateChanged(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::TranscriptPartial(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::TranscriptFinal(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::LlmToken(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::ModelProgress(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::Telemetry(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::SystemStats(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::TurnMetrics(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::SettingsUpdated => Some(serde_json::json!({})),
        IpcEvent::EngineRestartState(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::NotificationCreated(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::NotificationUpdated(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::PersonalMemoryUpdated(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::SessionsChanged => Some(serde_json::json!({})),
        IpcEvent::MemoryIngestionUpdated => Some(serde_json::json!({})),
        IpcEvent::RemoteStateChanged(_) => None,
        IpcEvent::RemotePairingStateChanged(_) => None,
        IpcEvent::ToolActivity(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::ToggleTray => None,
    }
}

fn should_suppress_and_forward<R: Runtime>(app: &AppHandle<R>, event: &IpcEvent) -> bool {
    if let Some(state) = app.try_state::<std::sync::Arc<AppState>>() {
        if state.remote_manager.state() == RemoteLinkState::Connected {
            if let Some(val) = event_to_value(event) {
                state.remote_manager.forward_event(event.name(), val);
            }
            if is_pipeline_event(event.name()) {
                return true;
            }
        }
    }
    false
}

/// Emits a canonical IPC event broadcast to all webview windows.
pub fn emit_ipc<R: Runtime>(app: &AppHandle<R>, event: IpcEvent) -> Result<(), tauri::Error> {
    if should_suppress_and_forward(app, &event) {
        return Ok(());
    }
    let name = event.name();
    match event {
        IpcEvent::StateChanged(payload) => app.emit(name, payload),
        IpcEvent::TranscriptPartial(payload) => app.emit(name, payload),
        IpcEvent::TranscriptFinal(payload) => app.emit(name, payload),
        IpcEvent::LlmToken(payload) => app.emit(name, payload),
        IpcEvent::ModelProgress(payload) => app.emit(name, payload),
        IpcEvent::Telemetry(payload) => app.emit(name, payload),
        IpcEvent::SystemStats(payload) => app.emit(name, payload),
        IpcEvent::TurnMetrics(payload) => app.emit(name, payload),
        IpcEvent::SettingsUpdated => app.emit(name, ()),
        IpcEvent::EngineRestartState(payload) => app.emit(name, payload),
        IpcEvent::ToggleTray => app.emit(name, ()),
        IpcEvent::NotificationCreated(payload) => app.emit(name, payload),
        IpcEvent::NotificationUpdated(payload) => app.emit(name, payload),
        IpcEvent::PersonalMemoryUpdated(payload) => app.emit(name, payload),
        IpcEvent::SessionsChanged => app.emit(name, ()),
        IpcEvent::MemoryIngestionUpdated => app.emit(name, ()),
        IpcEvent::RemoteStateChanged(payload) => app.emit(name, payload),
        IpcEvent::RemotePairingStateChanged(payload) => app.emit(name, payload),
        IpcEvent::ToolActivity(payload) => app.emit(name, payload),
    }
}

/// Emits a canonical IPC event targeted to a specific webview window (e.g. AppWindow::Main or AppWindow::Tray).
pub fn emit_ipc_to<R: Runtime>(
    app: &AppHandle<R>,
    target: AppWindow,
    event: IpcEvent,
) -> Result<(), tauri::Error> {
    if should_suppress_and_forward(app, &event) {
        return Ok(());
    }
    let name = event.name();
    let target_str = target.as_str();
    match event {
        IpcEvent::StateChanged(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::TranscriptPartial(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::TranscriptFinal(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::LlmToken(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::ModelProgress(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::Telemetry(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::SystemStats(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::TurnMetrics(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::SettingsUpdated => app.emit_to(target_str, name, ()),
        IpcEvent::EngineRestartState(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::ToggleTray => app.emit_to(target_str, name, ()),
        IpcEvent::NotificationCreated(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::NotificationUpdated(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::PersonalMemoryUpdated(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::SessionsChanged => app.emit_to(target_str, name, ()),
        IpcEvent::MemoryIngestionUpdated => app.emit_to(target_str, name, ()),
        IpcEvent::RemoteStateChanged(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::RemotePairingStateChanged(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::ToolActivity(payload) => app.emit_to(target_str, name, payload),
    }
}

/// Abstract sink for dispatching IPC events to specific windows, remote clients, or CLI consoles.
pub trait IpcEmitter: Send + Sync {
    fn emit_ipc(&self, target: AppWindow, event: IpcEvent) -> Result<(), String>;
}

impl<R: Runtime> IpcEmitter for AppHandle<R> {
    fn emit_ipc(&self, target: AppWindow, event: IpcEvent) -> Result<(), String> {
        emit_ipc_to(self, target, event).map_err(|e| e.to_string())
    }
}

/// No-op IPC emitter for headless pipeline execution, CLI sessions, and integration testing.
#[derive(Debug, Default, Clone, Copy)]
pub struct MockIpcEmitter;

impl IpcEmitter for MockIpcEmitter {
    fn emit_ipc(&self, _target: AppWindow, _event: IpcEvent) -> Result<(), String> {
        Ok(())
    }
}
