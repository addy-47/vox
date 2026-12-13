//! ============================================================================
//! agentic_tool_loop_test.rs — Agentic tool loop seam
//! ============================================================================
//! Category  : Integration (Seam 7 — tool call → tool execution → turn outcome)
//! Component : harness/stages/tools/ + harness/steps.rs
//!             + harness/stages/prompt.rs + persistence/sessions.rs
//! Binary    : agentic_tool_loop_test
//! Prereqs   : none (isolated temporary database)
//! Run       : cargo nextest run --test agentic_tool_loop_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "agentic_tool_loop_test/provider_wire.rs"]
mod provider_wire;
#[path = "agentic_tool_loop_test/tool_loop.rs"]
mod tool_loop;
#[path = "agentic_tool_loop_test/web_search.rs"]
mod web_search;

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;
use vox_core::{
    core::{
        events::{InteractionMode, PipelineMode},
        metrics::TurnMetricsCollector,
        state::{InteractionOwner, InteractionState},
    },
    harness::{
        chassis::Harness,
        stages::{
            prompt::PromptBuilderStage,
            streaming::{StreamRoutingHandles, StreamRoutingStage},
        },
        tools::{ToolDomain, ToolError, ToolExecutionContext, ToolFilter, ToolRegistry},
        Role, TurnExecutionRequest, TurnOutcome,
    },
    persistence::{
        facts::{insert_observation, insert_vector, ObservationRecord},
        schema::run_migrations,
        worker::spawn_persistence_worker,
    },
    services::{
        llm::{
            actor::{spawn_llm_worker, LlmResponse},
            transport::{ConnectionConfig, RemoteTransport},
            CanonicalToolCall, CanonicalToolDefinition, ConversationInput, GenerationOptions,
            GenerationPurpose, GenerationRequest, LlmProvider, LlmStreamEvent, OutputConstraint,
            ReasoningMode,
        },
        tts::actor::TtsCommand,
    },
};

// ============================================================================
// Wire harness: std-only mock HTTP server speaking canned SSE / NDJSON.
// Exercises the REAL path: manifest mapping -> request bytes -> stream parser.
// ============================================================================
/// Builds the turn-1 `set_title` generation request used by wire tests.
fn turn1_title_request() -> GenerationRequest {
    GenerationRequest {
        input: ConversationInput {
            messages: vec![vox_core::harness::ChatMessage::new(
                Role::User,
                "Hello Vox!".to_string(),
            )],
        },
        options: GenerationOptions {
            max_output_tokens: Some(120),
            reasoning: ReasoningMode::Disabled,
            ..Default::default()
        },
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::Conversation,
        tools: Some(vec![CanonicalToolDefinition {
            name: "set_title".to_string(),
            description: "Sets the session title.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string"}
                },
                "required": ["title"]
            }),
        }]),
    }
}

/// Drains stream events until `Finished` or the deadline, returning what arrived.
fn drain_wire_events(rx: &mpsc::Receiver<LlmStreamEvent>) -> Vec<LlmStreamEvent> {
    let mut events = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(LlmStreamEvent::Finished) => {
                events.push(LlmStreamEvent::Finished);
                break;
            }
            Ok(ev) => events.push(ev),
            Err(_) => break,
        }
    }
    events
}

