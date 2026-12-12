use std::time::Duration;

use crossbeam_channel::Sender;

use crate::{
    core::error::PersistenceError,
    harness::{current_timestamp_ms, tools::ToolExecutionOutcome},
    persistence::{PersistenceEvent, ToolCallRecord},
};

pub type PersistenceSender = Sender<PersistenceEvent>;

const PERSIST_SEND_TIMEOUT: Duration = Duration::from_secs(2);
const PERSIST_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// Bound on the detached retry that prevents losing an event after the first timeout.
const PERSIST_RETRY_TIMEOUT: Duration = Duration::from_secs(30);

/// Blocks until every event queued before this call has been written by the worker.
///
/// Bounded by `PERSIST_FLUSH_TIMEOUT` so a wedged worker cannot stall the caller.
pub async fn flush_pending(tx: Option<&Sender<PersistenceEvent>>) {
    let Some(tx) = tx else {
        return;
    };
    let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
    let event = PersistenceEvent::Flush { ack: ack_tx };
    let tx = tx.clone();
    let sent =
        tokio::task::spawn_blocking(move || tx.send_timeout(event, PERSIST_SEND_TIMEOUT).is_ok())
            .await;
    if !matches!(sent, Ok(true)) {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || ack_rx.recv_timeout(PERSIST_FLUSH_TIMEOUT)).await;
}

fn channel_error(turn_id: u32) -> PersistenceError {
    PersistenceError::ChannelUnavailable {
        message: format!(
            "persistence channel unavailable while recording turn {}",
            turn_id
        ),
    }
}

/// Persists parent StepCompleted record followed by child ToolCallExecuted records in strict FIFO order.
#[allow(clippy::too_many_arguments)]
pub async fn persist_step_and_tools(
    persist_tx: Option<&Sender<PersistenceEvent>>,
    session_id: i64,
    turn_id: u32,
    step_id: String,
    step_index: u32,
    preamble_text: Option<String>,
    outcomes: &[ToolExecutionOutcome],
    duration_ms: u64,
    prompt_tokens: u32,
    completion_tokens: u32,
    strike_count: u32,
) -> Result<(), PersistenceError> {
    let tx = persist_tx.ok_or_else(|| channel_error(turn_id))?;
    let now = current_timestamp_ms();

    // 1. Parent must be accepted before any child is queued (FK guarantee).
    let step_event = PersistenceEvent::StepCompleted {
        id: step_id.clone(),
        session_id,
        turn_id,
        step_index,
        content: preamble_text,
        tool_count: outcomes.len() as u32,
        duration_ms: Some(duration_ms),
        prompt_tokens: Some(prompt_tokens),
        completion_tokens: Some(completion_tokens),
        guardrail_strike: strike_count,
        created_at: now,
    };
    send_event(tx, step_event, turn_id).await?;

    // 2. Dispatch child tool call records with a valid parent row.
    for outcome in outcomes {
        let record = PersistenceEvent::ToolCallRecorded(ToolCallRecord {
            id: outcome.call_id.clone(),
            session_id,
            turn_id,
            step_id: Some(step_id.clone()),
            step_index,
            tool_name: outcome.tool_name.clone(),
            arguments: outcome.arguments.clone(),
            result: outcome.result.content.clone(),
            is_error: outcome.is_error,
            duration_ms: outcome.duration_ms,
            truncated: outcome.truncated,
            spillover_path: outcome.spillover_path.clone(),
            parallel_group_id: Some(step_id.clone()),
            status: outcome.status.as_str().to_string(),
            metadata: outcome.metadata.as_ref().map(ToString::to_string),
            created_at: now,
        });
        send_event(tx, record, turn_id).await?;
    }
    Ok(())
}

/// Delivers one event without blocking the async worker.
///
/// Uses a non-blocking send when the queue has room; otherwise it performs a
/// bounded blocking send on the blocking pool. If that also times out, the event
/// is handed to a detached blocking retry so a completed record is never dropped
/// silently, while the runtime stays unblocked.
async fn send_event(
    tx: &Sender<PersistenceEvent>,
    event: PersistenceEvent,
    turn_id: u32,
) -> Result<(), PersistenceError> {
    match tx.try_send(event) {
        Ok(()) => Ok(()),
        Err(crossbeam_channel::TrySendError::Full(event)) => {
            let tx = tx.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                match tx.send_timeout(event, PERSIST_SEND_TIMEOUT) {
                    Ok(()) => SendOutcome::Sent,
                    Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => {
                        SendOutcome::Disconnected
                    }
                    Err(crossbeam_channel::SendTimeoutError::Timeout(event)) => {
                        match std::thread::Builder::new()
                            .name("vox-persist-retry".to_string())
                            .spawn(
                                move || match tx.send_timeout(event, PERSIST_RETRY_TIMEOUT) {
                                    Ok(()) => log::info!(
                                        "[Persistence::Retry] Late persistence event delivered"
                                    ),
                                    Err(e) => log::error!(
                                    "[Persistence::Retry] Persistence event lost after retry: {}",
                                    e
                                ),
                                },
                            ) {
                            Ok(_) => SendOutcome::Retrying,
                            Err(_) => SendOutcome::Disconnected,
                        }
                    }
                }
            })
            .await;
            match outcome {
                Ok(SendOutcome::Sent | SendOutcome::Retrying) => Ok(()),
                _ => Err(channel_error(turn_id)),
            }
        }
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => Err(channel_error(turn_id)),
    }
}

/// Result of one bounded send attempt, kept small for the blocking closure.
enum SendOutcome {
    Sent,
    Retrying,
    Disconnected,
}

/// Enqueues the canonical `TurnCompleted` row for a finished turn.
///
/// The worker insert is idempotent, so this may duplicate the pipeline's own write.
pub async fn persist_completed_turn(
    persist_tx: Option<&Sender<PersistenceEvent>>,
    session_id: i64,
    turn_id: u32,
    user_text: String,
    assistant_text: String,
) -> Result<(), PersistenceError> {
    let Some(tx) = persist_tx else {
        return Ok(());
    };
    let event = PersistenceEvent::TurnCompleted {
        session_id,
        turn_id,
        user_text,
        assistant_text,
    };
    send_event(tx, event, turn_id).await
}

/// Persists interrupted or cancelled turn when partial assistant text is present.
pub async fn persist_cancelled_turn(
    persist_tx: Option<&Sender<PersistenceEvent>>,
    session_id: i64,
    turn_id: u32,
    user_text: String,
    partial_text: String,
) -> Result<(), PersistenceError> {
    let tx = persist_tx.ok_or_else(|| channel_error(turn_id))?;
    let event = PersistenceEvent::TurnCompleted {
        session_id,
        turn_id,
        user_text,
        assistant_text: partial_text,
    };
    send_event(tx, event, turn_id).await
}
