use std::sync::{atomic::Ordering, Arc};

use serde::{Deserialize, Serialize};

use crate::core::{
    engine::{start_audio_engine, stop_audio_engine},
    error::VoxIpcError,
    events::{
        ActivityCallSummary, ActivityStepGroup, IpcEvent, SessionArtifactSummary,
        SessionTimelineResult, StateChangedPayload, TaskDto, UserQuestionAnswer, VoxEvent,
    },
    state::{AppState, AppWindow, InteractionOwner, InteractionState},
};
use crate::harness::stages::persistence::flush_pending;
use crate::persistence::{
    artifacts::list_session_artifacts as list_disk_artifacts,
    sessions::{fetch_session_by_id, fetch_turns, SessionRow, TurnRow},
    tasks::fetch_task_log_path,
    tool_calls::fetch_session_activity_groups,
};

const SUBMIT_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Result payload for continuing an existing session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinueSessionResult {
    pub session: SessionRow,
    pub turns: Vec<TurnRow>,
    pub activities: Vec<ActivityCallSummary>,
    pub artifacts: Vec<SessionArtifactSummary>,
    /// Wire name is camelCase to match the TypeScript contract; siblings stay as-is.
    #[serde(rename = "activityGroups")]
    pub activity_groups: Vec<ActivityStepGroup>,
}

/// Launches and initializes the 3-tier audio engine.
pub async fn launch_engine(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    start_audio_engine(state).await.map_err(VoxIpcError::Engine)
}

/// Shuts down the 3-tier audio engine and unloads models.
pub async fn stop_engine(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    stop_audio_engine(state).await.map_err(VoxIpcError::Engine)
}

/// Starts the voice assistant session by booting audio engine and routing SessionStart.
pub async fn start_session(
    session_id: Option<i64>,
    state: &Arc<AppState>,
) -> Result<(), VoxIpcError> {
    let current_state = state.pipeline.state();
    if current_state != InteractionState::Idle {
        return Err(VoxIpcError::InvalidState(format!(
            "[IPC::Assistant] Cannot start session: pipeline state is {:?}, expected Idle",
            current_state
        )));
    }

    // Router SessionStart performs assistant takeover of any open dictation
    // session before mounting (RULE-DICT-03.4); no off-router mutation here.
    start_audio_engine(state)
        .await
        .map_err(VoxIpcError::Engine)?;

    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;

    let target_session_id = session_id.or_else(|| {
        let existing = state.conversation_id.load(Ordering::Relaxed);
        if existing > 0 {
            Some(existing as i64)
        } else {
            None
        }
    });

    event_tx
        .send(VoxEvent::SessionStart {
            owner: InteractionOwner::Assistant,
            session_id: target_session_id,
        })
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send SessionStart: {}", e)))?;

    Ok(())
}

/// Ends the active voice assistant session by routing `EndSession` to the pipeline router.
///
/// Fire-and-forget enqueue matching `start_session`, `pause_session`, `resume_session`, and
/// `stop_turn` (`RULE-EVT-01`): returns once accepted by the router channel, before async
/// teardown transitions `InteractionState` to `Idle` (observed ~72ms on hardware). Callers
/// requiring settlement wait for `state_changed` (`Idle`) or poll `get_runtime_snapshot`.
pub async fn end_session(state: &Arc<AppState>, force: Option<bool>) -> Result<(), VoxIpcError> {
    let force = force.unwrap_or(false);
    let session_id = state.conversation_id.load(Ordering::Relaxed) as i64;
    if !force && state.tasks.active_tasks_count(session_id) > 0 {
        return Err(VoxIpcError::InvalidState(
            "Active background tasks running; force=true required to end session".into(),
        ));
    }

    let event_tx = state.event_tx.lock().clone();
    let Some(event_tx) = event_tx else {
        if state.pipeline.state() == InteractionState::Sleeping {
            // Engine unloaded while Sleeping (RULE-DICT-04): close cleanly
            // offline instead of failing on the absent router.
            state.harness.lock().take();
            state.pipeline.set_state(InteractionState::Idle);
            let _ = state.event_sink.emit_to(
                AppWindow::Main,
                IpcEvent::StateChanged(StateChangedPayload {
                    owner: InteractionOwner::Assistant,
                    state: "Idle".to_string(),
                    turn_id: state.pipeline.peek_turn_id(),
                    activity: None,
                }),
            );
            return Ok(());
        }
        return Err(VoxIpcError::Engine("Event router is not active".into()));
    };

    event_tx
        .send(VoxEvent::EndSession { force })
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send EndSession: {}", e)))?;

    Ok(())
}

/// Returns the number of active background tasks for the specified or current session.
pub async fn get_active_tasks_count(
    state: &Arc<AppState>,
    session_id: Option<i64>,
) -> Result<usize, VoxIpcError> {
    let sid = session_id.unwrap_or_else(|| state.conversation_id.load(Ordering::Relaxed) as i64);
    Ok(state.tasks.active_tasks_count(sid))
}

/// Lists active background tasks, optionally filtered by session ID.
pub async fn list_tasks(
    state: &Arc<AppState>,
    session_id: Option<i64>,
) -> Result<Vec<TaskDto>, VoxIpcError> {
    Ok(state.tasks.list_tasks(session_id))
}

/// Aborts the active turn to Ready state without ending the session.
pub async fn stop_turn(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;

    event_tx
        .send(VoxEvent::StopTurn)
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send StopTurn: {}", e)))?;

    Ok(())
}

/// Pauses the active voice assistant pipeline.
pub async fn pause_session(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;

    event_tx
        .send(VoxEvent::PauseSession)
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send PauseSession: {}", e)))?;

    Ok(())
}

/// Resumes a paused voice assistant pipeline.
pub async fn resume_session(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    if state.event_tx.lock().is_none() && state.pipeline.state() == InteractionState::Sleeping {
        start_audio_engine(state)
            .await
            .map_err(VoxIpcError::Engine)?;
    }
    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;

    event_tx
        .send(VoxEvent::ResumeSession)
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send ResumeSession: {}", e)))?;

    Ok(())
}

fn dictation_session_active(state: &AppState) -> bool {
    matches!(
        state.pipeline.dictation_state(),
        InteractionState::Listening | InteractionState::Thinking
    )
}

/// Initiates Push-To-Talk speech recording.
pub async fn ptt_start(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    let owner = InteractionOwner::from(state.owner.load(std::sync::atomic::Ordering::Relaxed));

    if owner == InteractionOwner::Dictation {
        if state.event_tx.lock().is_none()
            && state.pipeline.dictation_state() == InteractionState::Ready
        {
            start_audio_engine(state)
                .await
                .map_err(VoxIpcError::Engine)?;
        }
        let event_tx = state
            .event_tx
            .lock()
            .clone()
            .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;
        event_tx
            .send(VoxEvent::PttStart {
                owner: InteractionOwner::Dictation,
            })
            .map_err(|e| VoxIpcError::Engine(format!("Failed to send PttStart: {}", e)))?;
        return Ok(());
    }

    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;
    event_tx
        .send(VoxEvent::PttStart { owner })
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send PttStart: {}", e)))?;

    Ok(())
}

/// Finalizes Push-To-Talk speech recording.
pub async fn ptt_stop(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    let owner = InteractionOwner::from(state.owner.load(std::sync::atomic::Ordering::Relaxed));

    if owner == InteractionOwner::Dictation || dictation_session_active(state) {
        let Some(event_tx) = state.event_tx.lock().clone() else {
            if state.pipeline.dictation_state() == InteractionState::Ready {
                return Ok(());
            }
            return Err(VoxIpcError::Engine("Event router is not active".into()));
        };
        event_tx
            .send(VoxEvent::PttStop {
                owner: InteractionOwner::Dictation,
            })
            .map_err(|e| VoxIpcError::Engine(format!("Failed to send PttStop: {}", e)))?;
        return Ok(());
    }

    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;
    event_tx
        .send(VoxEvent::PttStop { owner })
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send PttStop: {}", e)))?;

    Ok(())
}

/// Cancels an in-progress Push-To-Talk recording.
pub async fn ptt_cancel(state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    let owner = InteractionOwner::from(state.owner.load(std::sync::atomic::Ordering::Relaxed));

    if owner == InteractionOwner::Dictation || dictation_session_active(state) {
        let event_tx = state
            .event_tx
            .lock()
            .clone()
            .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;
        event_tx
            .send(VoxEvent::PttCancel {
                owner: InteractionOwner::Dictation,
            })
            .map_err(|e| VoxIpcError::Engine(format!("Failed to send PttCancel: {}", e)))?;
        return Ok(());
    }

    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;
    event_tx
        .send(VoxEvent::PttCancel { owner })
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send PttCancel: {}", e)))?;

    Ok(())
}

/// Submits a typed user query into the assistant conversational pipeline.
pub async fn submit_text_input(query: String, state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    let current_state = state.pipeline.state();
    if current_state == InteractionState::Idle {
        return Err(VoxIpcError::InvalidState(
            "Cannot submit text input: pipeline is not engaged".into(),
        ));
    }
    if current_state == InteractionState::AwaitingInput {
        return Err(VoxIpcError::InvalidState(
            "Cannot submit text input while awaiting a question answer".into(),
        ));
    }
    if current_state == InteractionState::Sleeping && state.event_tx.lock().is_none() {
        start_audio_engine(state)
            .await
            .map_err(VoxIpcError::Engine)?;
    }

    let event_tx = state
        .event_tx
        .lock()
        .clone()
        .ok_or_else(|| VoxIpcError::Engine("Event router is not active".into()))?;

    event_tx
        .send(VoxEvent::TextInput { text: query })
        .map_err(|e| VoxIpcError::Engine(format!("Failed to send TextInput event: {}", e)))?;

    Ok(())
}

/// Toggles speaker audio output muting at the CPAL output sink layer.
pub async fn set_playback_muted(muted: bool, state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    state
        .pipeline
        .is_playback_muted
        .store(muted, Ordering::Relaxed);
    log::info!("[IPC::Pipeline] Playback mute set to: {}", muted);
    Ok(())
}

/// Toggles microphone audio input gating at the CPAL ingestion layer.
pub async fn set_mic_muted(muted: bool, state: &Arc<AppState>) -> Result<(), VoxIpcError> {
    state.pipeline.is_mic_muted.store(muted, Ordering::Relaxed);
    state.pipeline.update_ingestion_gate();
    log::info!("[IPC::Pipeline] Mic mute set to: {}", muted);
    Ok(())
}

/// Toggles ephemeral private mode for the current session in memory without modifying settings.json.
pub async fn set_session_private_mode(
    enabled: bool,
    state: &Arc<AppState>,
) -> Result<(), VoxIpcError> {
    state
        .telemetry
        .is_private_mode
        .store(enabled, Ordering::Relaxed);
    log::info!("[IPC::Pipeline] Session private mode set to: {}", enabled);
    Ok(())
}

/// Initializes a fresh conversational session, resetting working memory with Personal Memory
/// and resetting session identifiers. Follows lazy persistence (DB row created upon first spoken turn).
pub async fn create_session(
    _project_id: Option<String>,
    state: &Arc<AppState>,
) -> Result<Option<SessionRow>, VoxIpcError> {
    // Clear conversation and turn tracking
    state.conversation_id.store(0, Ordering::Relaxed);
    state.pipeline_accumulator.lock().clear();

    log::info!("[IPC::Pipeline] Reset conversation state for fresh session");
    Ok(None)
}

/// Restores a past session into working memory and returns its metadata and turns.
pub async fn continue_session(
    session_id: i64,
    state: &Arc<AppState>,
) -> Result<ContinueSessionResult, VoxIpcError> {
    state
        .conversation_id
        .store(session_id as u64, Ordering::Relaxed);

    flush_persistence(state).await;

    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    let session = fetch_session_by_id(&conn, session_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?
        .ok_or_else(|| VoxIpcError::NotFound(format!("Session {} not found", session_id)))?;

    let turns = fetch_turns(&conn, session_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    let activity_groups = fetch_session_activity_groups(&conn, session_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    let activities = flatten_calls(&activity_groups);

    let artifacts =
        list_disk_artifacts(&state.paths, session_id).map_err(|e| VoxIpcError::Internal(e.to_string()))?;

    log::info!(
        "[IPC::Pipeline] Restored continuation for session {} into working memory",
        session_id
    );

    Ok(ContinueSessionResult {
        session,
        turns,
        activities,
        artifacts,
        activity_groups,
    })
}

/// Submits the user's answers (or skip) to a suspended `ask_user` call.
///
/// The pending question is claimed atomically under one lock, so two concurrent
/// submits can never both succeed. The router then performs the ordered
/// cancel/emit/transition/resolve; this command never resumes the turn itself.
pub async fn submit_user_answer(
    session_id: i64,
    turn_id: u32,
    call_id: String,
    answers: Vec<UserQuestionAnswer>,
    skipped: bool,
    state: &Arc<AppState>,
) -> Result<(), VoxIpcError> {
    let active_session = state.conversation_id.load(Ordering::Relaxed) as i64;
    if session_id != active_session {
        return Err(VoxIpcError::InvalidState(format!(
            "Session {} is not the active session {}",
            session_id, active_session
        )));
    }

    let deadline = tokio::time::Instant::now() + SUBMIT_PROMPT_TIMEOUT;
    loop {
        // Arm the notification before checking so a concurrent store is never missed.
        let notified = state.pipeline.pending_question_notify.notified();
        enum Claim {
            Claimed,
            Duplicate,
            Waiting,
        }
        let claim = {
            let mut pending = state.pipeline.pending_question.lock();
            match pending.as_mut() {
                Some(q) if q.turn_id == turn_id && q.call_id == call_id => {
                    if q.claimed {
                        Claim::Duplicate
                    } else {
                        q.claimed = true;
                        Claim::Claimed
                    }
                }
                _ => Claim::Waiting,
            }
        };
        match claim {
            Claim::Claimed => break,
            Claim::Duplicate => {
                return Err(VoxIpcError::InvalidState(
                    "Question has already been answered".into(),
                ));
            }
            Claim::Waiting => {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() || tokio::time::timeout(remaining, notified).await.is_err() {
                    return Err(VoxIpcError::InvalidState(
                        "No matching pending question to answer".into(),
                    ));
                }
            }
        }
    }

    // Release the claim if the router is unavailable: the turn must not silently resume.
    let claimed_call = call_id.clone();
    let unclaim = || {
        let mut pending = state.pipeline.pending_question.lock();
        if let Some(q) = pending.as_mut() {
            if q.turn_id == turn_id && q.call_id == claimed_call {
                q.claimed = false;
            }
        }
        drop(pending);
        state.pipeline.pending_question_notify.notify_waiters();
    };
    let event_tx = state.event_tx.lock().clone().ok_or_else(|| {
        unclaim();
        VoxIpcError::Engine("Event router is not active".into())
    })?;

    if let Err(e) = event_tx.send(VoxEvent::UserAnswerSubmitted {
        session_id,
        turn_id,
        call_id,
        answers,
        skipped,
    }) {
        unclaim();
        return Err(VoxIpcError::Engine(format!(
            "Failed to send UserAnswerSubmitted: {}",
            e
        )));
    }

    Ok(())
}

/// Returns the read-only activity and artifact timeline for a session.
pub async fn get_session_timeline(
    session_id: i64,
    state: &Arc<AppState>,
) -> Result<SessionTimelineResult, VoxIpcError> {
    flush_persistence(state).await;

    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    let activity_groups = fetch_session_activity_groups(&conn, session_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;
    let activities = flatten_calls(&activity_groups);
    let artifacts =
        list_disk_artifacts(&state.paths, session_id).map_err(|e| VoxIpcError::Internal(e.to_string()))?;

    Ok(SessionTimelineResult {
        activities,
        artifacts,
        activity_groups,
    })
}

/// Returns the tail of a background task log on demand.
pub async fn get_task_log_tail(
    task_id: String,
    lines: Option<u32>,
    state: &Arc<AppState>,
) -> Result<String, VoxIpcError> {
    let conn = state
        .db
        .connect()
        .map_err(|e| VoxIpcError::Database(e.to_string()))?;

    let log_path = fetch_task_log_path(&conn, &task_id)
        .await
        .map_err(|e| VoxIpcError::Database(e.to_string()))?
        .ok_or_else(|| VoxIpcError::NotFound(format!("Task {} not found", task_id)))?;

    state
        .tasks
        .read_log_tail(
            std::path::Path::new(&log_path),
            lines.unwrap_or(200) as usize,
        )
        .await
        .map_err(|e| VoxIpcError::Engine(format!("Failed to read task log: {}", e)))
}

/// Flattens grouped timeline entries into the declaration-ordered call list.
fn flatten_calls(groups: &[ActivityStepGroup]) -> Vec<ActivityCallSummary> {
    groups
        .iter()
        .flat_map(|group| group.calls.iter().cloned())
        .collect()
}

/// Waits until every persistence event queued before this call is durably written.
///
/// Hydration commands run off the hot path and must observe a consistent
/// snapshot, so they flush the worker queue before reading the database.
async fn flush_persistence(state: &AppState) {
    let tx = state.persist_tx.lock().clone();
    flush_pending(tx.as_ref()).await;
}
