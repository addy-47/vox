//! ============================================================================
//! harness_loop_test.rs — Canonical Harness Turn Loop & Pipeline Seam
//! ============================================================================
//! Category  : Integration (Seam 12 — Harness turn loop → dispatch → commit)
//! Component : harness/loop.rs + harness/steps.rs
//!             + harness/chassis.rs + harness/stages/streaming/router.rs
//!             + pipeline/assistant/llm.rs + pipeline/assistant/playback.rs
//! Binary    : harness_loop_test
//! Prereqs   : none (isolated temporary database)
//! Run       : cargo nextest run --test harness_loop_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "harness_loop_test/barge_in.rs"]
mod barge_in;
#[path = "harness_loop_test/cancellation.rs"]
mod cancellation;
#[path = "harness_loop_test/d6_tools.rs"]
mod d6_tools;
#[path = "harness_loop_test/inbox_ready.rs"]
mod inbox_ready;
#[path = "harness_loop_test/loop_control.rs"]
mod loop_control;
#[path = "harness_loop_test/preamble.rs"]
mod preamble;
#[path = "harness_loop_test/tasks.rs"]
mod tasks;
#[path = "harness_loop_test/tool_execution.rs"]
mod tool_execution;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

use common::harness::{BarrierTraceTool, Rig};
use futures_util::future::BoxFuture;
use vox_core::{
    config::AudioOutputMode,
    core::{
        error::{PipelineError, PipelineImpact},
        events::{InteractionMode, InteractionOwner, PipelineMode, UserQuestionAnswer, VoxEvent},
        state::InteractionState,
    },
    harness::{
        chassis::Harness,
        r#loop::MAX_TOOL_STEPS,
        stages::inbox::{InboxMessage, QueuedMessageDelivery, StepInbox},
        tools::{
            ArtifactTool, AskUserTool, EditFileTool, FileLockRegistry, ReadFileTool,
            ToolDefinition, ToolError, ToolExecutionContext, ToolExecutor, ToolFilter,
            ToolRegistry, ToolResult, TruncationPolicy, WriteFileTool,
        },
        Role, TurnOutcome,
    },
    commands::{
        persistence::read_artifact,
        pipeline::{continue_session, get_session_timeline, submit_user_answer},
    },
    services::{
        llm::{actor::LlmResponse, CanonicalToolCall},
        realtime::{
            RealtimeActor, RealtimeAudioConfig, RealtimeProviderEvent, RealtimeProviderKind,
            RealtimeSession, RealtimeVoiceProvider,
        },
        stt::actor::SttCommand,
        tts::actor::TtsCommand,
        vad::{actor::VadActorConfig, VadBackendOption, VadCommand},
    },
};

// ============================================================================
// Section 1: Loop Intake, ReAct Step Budget & Lifecycle Boundaries
// ============================================================================

struct LargeHeadTailTool;

impl ToolDefinition for LargeHeadTailTool {
    fn name(&self) -> &str {
        "large_head_tail_tool"
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Returns an oversized observation to test HeadTail truncation and Tier 4 spillover"
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {}
        })
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::HeadTail { head_ratio: 0.8 }
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: serde_json::Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let mut payload = String::with_capacity(50_000);
            payload.push_str("HEAD_SENTINEL_LINE_1\n");
            for i in 0..600 {
                if i == 300 {
                    payload.push_str("MIDDLE_SECRET_PAYLOAD\n");
                } else {
                    payload.push_str("filler content line for observation token budgeting test\n");
                }
            }
            payload.push_str("TAIL_SENTINEL_LINE_500\n");
            Ok(ToolResult::new(payload))
        })
    }
}

struct LargePolicyNoneTool;

impl ToolDefinition for LargePolicyNoneTool {
    fn name(&self) -> &str {
        "large_policy_none_tool"
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Returns an oversized observation declaring TruncationPolicy::None"
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {}
        })
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: serde_json::Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let mut payload = String::with_capacity(50_000);
            payload.push_str("POLICY_NONE_HEAD\n");
            for _ in 0..600 {
                payload.push_str("large untouched content for policy none test\n");
            }
            payload.push_str("POLICY_NONE_TAIL\n");
            Ok(ToolResult::new(payload))
        })
    }
}

struct HoldTool {
    entered_tx: tokio::sync::mpsc::Sender<()>,
    release_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<()>>,
}

impl ToolDefinition for HoldTool {
    fn name(&self) -> &str {
        "hold_tool"
    }

    fn description(&self, _: PipelineMode) -> &str {
        "Tool that holds until released"
    }

    fn parameters_schema(&self, _: PipelineMode) -> serde_json::Value {
        serde_json::json!({})
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: serde_json::Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        use futures_util::future::FutureExt;
        async move {
            let _ = self.entered_tx.send(()).await;
            let mut rx = self.release_rx.lock().await;
            let _ = rx.recv().await;
            Ok(ToolResult::new("done hold"))
        }
        .boxed()
    }
}

struct SimpleTestTool {
    name: String,
}

impl ToolDefinition for SimpleTestTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self, _: PipelineMode) -> &str {
        "Simple instant test tool"
    }

    fn parameters_schema(&self, _: PipelineMode) -> serde_json::Value {
        serde_json::json!({})
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        _args: serde_json::Value,
        _ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        use futures_util::future::FutureExt;
        async move { Ok(ToolResult::new("done simple")) }.boxed()
    }
}

/// PURPOSE:  Deterministic lint-arch.sh enforces RULE-HARN-01: forbids harness/stages/tools/, forbids raw actor commands in loop.rs and steps.rs, and forbids stages/tools imports in loop.rs.
/// SCENARIO: Verify scripts/lint-arch.sh content and execution against RULE-HARN-01 specification.
/// ASSERTS:  lint-arch.sh contains RULE-HARN-01 invariant check; checks stages/tools absence, actor command isolation, and loop.rs pure boundaries.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Disable RULE-HARN-01 check in scripts/lint-arch.sh.
#[test]
fn lint_arch_script_blocks_forbidden_actor_commands() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let script_path = manifest_dir.join("../../scripts/lint-arch.sh");
    assert!(script_path.exists(), "scripts/lint-arch.sh must exist");

    let script_content = std::fs::read_to_string(&script_path).expect("read lint-arch.sh");
    assert!(
        script_content.contains("RULE-HARN-01"),
        "scripts/lint-arch.sh must enforce RULE-HARN-01 invariant"
    );
    assert!(
        script_content.contains("harness/stages/tools"),
        "lint-arch.sh must verify that harness/stages/tools does not exist"
    );
    assert!(
        script_content.contains("TtsCommand")
            && script_content.contains("LlmCommand")
            && script_content.contains("PersistenceEvent"),
        "lint-arch.sh must forbid raw actor commands in loop.rs and steps.rs"
    );

    let output = std::process::Command::new("bash")
        .arg(&script_path)
        .current_dir(manifest_dir)
        .output()
        .expect("failed to execute scripts/lint-arch.sh");
    assert!(
        output.status.success(),
        "lint-arch.sh failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn assert_task_finished_suppressed_after_router_ack(
    rig: &Rig,
    task_id: &str,
    expected_state: InteractionState,
    baseline_dispatches: usize,
    sentinel_turn_id: u32,
) {
    // (1) Ack at the router seam: the tap records every event before forwarding
    // it to vox-router, so TaskFinished entered the router channel by this point.
    rig.wait_for_event(
        |ev| matches!(ev, VoxEvent::TaskFinished { task_id: id, .. } if id.as_str() == task_id),
        Duration::from_secs(5),
    )
    .await
    .expect("TaskFinished must be captured at the router seam");

    // (2) FIFO sentinel: the tap forwards to the router in send order, so seeing
    // this event after TaskFinished proves the router consumed the former first.
    rig.send_event(VoxEvent::LlmFinished {
        turn_id: sentinel_turn_id,
    });
    rig.wait_for_event(
        |ev| matches!(ev, VoxEvent::LlmFinished { turn_id: tid } if *tid == sentinel_turn_id),
        Duration::from_secs(5),
    )
    .await
    .expect("FIFO sentinel must be captured after TaskFinished");

    // (3) Positive barrier: on_task_finished persisted the terminal task state.
    let conn = rig.state.db.connect().expect("db connect");
    let db_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut saw_completed = false;
    while tokio::time::Instant::now() < db_deadline {
        let mut rows = conn
            .query(
                "SELECT status FROM session_tasks WHERE task_id = ?;",
                (task_id.to_string(),),
            )
            .await
            .expect("query session_tasks");
        let status: Option<String> = rows
            .next()
            .await
            .expect("read session_tasks row")
            .map(|row| row.get::<String>(0).expect("status column"));
        if status.as_deref() == Some("completed") {
            saw_completed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_completed,
        "on_task_finished must persist status='completed' for task {}",
        task_id
    );

    // (4) Notification is mandatory even when speech is suppressed.
    let notification = rig
        .wait_for_ipc_event(
            |v| {
                v["category"].as_str() == Some("task")
                    && v["group_key"]
                        .as_str()
                        .is_some_and(|key| key.contains(task_id))
            },
            Duration::from_secs(5),
        )
        .await
        .expect(
            "NotificationCreated(category=task) must be emitted even when speech is suppressed",
        );
    assert_eq!(notification["category"].as_str(), Some("task"));

    // (5) A suppressed TaskFinished never transitions out of the expected state.
    // A late proactive dispatch must transition to Thinking before dispatching,
    // so a stable state over the watch window proves no turn can be staged.
    common::harness::assert_pipeline_state_stable(
        || rig.state.pipeline.state(),
        expected_state,
        Duration::from_millis(1000),
        "suppressed TaskFinished must not transition the pipeline",
    )
    .await;

    // Negative assertions are valid only after the quiescence proof above.
    assert_eq!(
        rig.dispatch_count(),
        baseline_dispatches,
        "a suppressed TaskFinished must produce zero LLM dispatches"
    );
    assert!(
        rig.drain_tts_commands().is_empty(),
        "a suppressed TaskFinished must produce zero TTS commands"
    );
}

// ============================================================================
// Section D6: Tool Registry, ask_user Suspension, Vox Brain & Realtime Parity
// ============================================================================

/// Pushes one scripted tool call followed by a clean final assistant pass.
fn script_tool_turn(rig: &Rig, call: CanonicalToolCall) {
    rig.scripted_llm.push_step(move |tx| {
        let _ = tx.send(LlmResponse::ToolCall(call));
        let _ = tx.send(LlmResponse::Finished);
    });
    rig.scripted_llm.push_step(|tx| {
        let _ = tx.send(LlmResponse::Token("done".to_string()));
        let _ = tx.send(LlmResponse::Finished);
    });
}

/// Returns the committed tool observation for a canonical call id.
fn tool_message<'a>(harness: &'a Harness, call_id: &str) -> &'a str {
    harness
        .messages()
        .iter()
        .find(|message| {
            message.role == Role::Tool && message.tool_call_id.as_deref() == Some(call_id)
        })
        .map(|message| message.content.as_str())
        .unwrap_or_else(|| panic!("missing tool observation for call {call_id}"))
}

/// Asserts that every line feed in `content` is preceded by a carriage return.
fn assert_only_crlf(content: &[u8]) {
    for (index, byte) in content.iter().enumerate() {
        if *byte == b'\n' {
            assert!(
                index > 0 && content[index - 1] == b'\r',
                "bare LF at byte {index}: CRLF preservation failed"
            );
        }
    }
}

/// Captures `tool_activity` IPC payloads at the production `EventSink`
/// boundary. Production emits through the injected sink (here the rig's
/// capturing `MockEventSink`), never through a Tauri webview event bus, so
/// the capture registers on the sink before the scenario runs traffic and
/// receives the same serialized payload the shell adapter would emit.
fn capture_tool_activity(
    sink: &Arc<common::harness::MockEventSink>,
) -> (
    Arc<parking_lot::Mutex<Vec<serde_json::Value>>>,
    Arc<tokio::sync::Notify>,
) {
    (
        sink.value_capture("tool_activity"),
        sink.notify(),
    )
}

/// Waits for a captured `tool_activity` payload matching `predicate`.
async fn wait_for_activity(
    events: &Arc<parking_lot::Mutex<Vec<serde_json::Value>>>,
    notify: &Arc<tokio::sync::Notify>,
    predicate: impl Fn(&serde_json::Value) -> bool,
    timeout: Duration,
) -> Option<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(value) = events.lock().iter().find(|value| predicate(value)).cloned() {
            return Some(value);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        let _ = tokio::time::timeout(Duration::from_millis(20), notify.notified()).await;
    }
}

struct MockRealtimeSession {
    responses: Arc<parking_lot::Mutex<Vec<(String, String, serde_json::Value)>>>,
}

impl RealtimeSession for MockRealtimeSession {
    fn send_audio(&self, _pcm: &[i16]) -> anyhow::Result<()> {
        Ok(())
    }

    fn commit_speech_turn(&self, _pcm: &[i16]) -> anyhow::Result<()> {
        Ok(())
    }

    fn cancel(&self) -> anyhow::Result<()> {
        Ok(())
    }

    fn disconnect(&self) -> anyhow::Result<()> {
        Ok(())
    }

    fn send_tool_response(
        &self,
        id: &str,
        name: &str,
        result: &serde_json::Value,
    ) -> anyhow::Result<()> {
        self.responses
            .lock()
            .push((id.to_string(), name.to_string(), result.clone()));
        Ok(())
    }

    fn send_text(&self, _text: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

struct MockRealtimeProvider {
    events: Arc<parking_lot::Mutex<Option<tokio::sync::mpsc::Sender<RealtimeProviderEvent>>>>,
    responses: Arc<parking_lot::Mutex<Vec<(String, String, serde_json::Value)>>>,
}

impl RealtimeVoiceProvider for MockRealtimeProvider {
    fn kind(&self) -> RealtimeProviderKind {
        RealtimeProviderKind::GeminiLive
    }

    fn audio_config(&self) -> RealtimeAudioConfig {
        RealtimeAudioConfig {
            input_sample_rate: 16000,
            output_sample_rate: 24000,
            requires_input_resampling: false,
            requires_output_resampling: false,
        }
    }

    fn connect(
        &self,
        _interaction_mode: InteractionMode,
        _tokio_handle: &tokio::runtime::Handle,
    ) -> anyhow::Result<(
        Box<dyn RealtimeSession>,
        tokio::sync::mpsc::Receiver<RealtimeProviderEvent>,
    )> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        *self.events.lock() = Some(tx);
        Ok((
            Box::new(MockRealtimeSession {
                responses: Arc::clone(&self.responses),
            }),
            rx,
        ))
    }

    fn health_check(&self) -> bool {
        true
    }
}

/// Names the VAD command variants this seam observes (VadCommand has no Debug).
fn vad_command_label(command: &VadCommand) -> String {
    match command {
        VadCommand::StartWindowValidation { .. } => "StartWindowValidation".to_string(),
        VadCommand::StopWindowValidation { .. } => "StopWindowValidation".to_string(),
        VadCommand::BindUtterance { .. } => "BindUtterance".to_string(),
        VadCommand::UpdateMode(_) => "UpdateMode".to_string(),
        _ => "other".to_string(),
    }
}

/// Counts how many times the PTT path sent `label` to the VAD actor.
fn observed_vad_count(observed: &Arc<parking_lot::Mutex<Vec<String>>>, label: &str) -> usize {
    observed
        .lock()
        .iter()
        .filter(|entry| entry.as_str() == label)
        .count()
}

/// Bounded presence wait until `label` has been seen at least `min_count` times.
async fn wait_for_vad_command(
    observed: &Arc<parking_lot::Mutex<Vec<String>>>,
    label: &str,
    min_count: usize,
    timeout: Duration,
) -> usize {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let count = observed_vad_count(observed, label);
        if count >= min_count {
            return count;
        }
        if tokio::time::Instant::now() >= deadline {
            return count;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

