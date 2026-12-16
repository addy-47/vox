//! ============================================================================
//! session_lifecycle_test.rs — the assistant session starts, continues, pauses, resumes and ends with the state, ownership, VAD mode, persistence and working memory all in agreement
//! ============================================================================
//! Category  : Integration (Seam 11 — voice session lifecycle)
//! Component : src/pipeline/assistant/session.rs, src/pipeline/router.rs, src/persistence/worker.rs, src/harness/session.rs
//! Binary    : session_lifecycle_test
//! Prereqs   : none (isolated temporary VOX_HOME, Turso database and mock audio engine per test)
//! Run       : cargo nextest run --test session_lifecycle_test --release --test-threads=1
//! ============================================================================

#[path = "session_lifecycle_test/capabilities.rs"]
mod capabilities;
mod common;
#[path = "session_lifecycle_test/continuation_compaction.rs"]
mod continuation_compaction;
#[path = "session_lifecycle_test/pause_resume.rs"]
mod pause_resume;
#[path = "session_lifecycle_test/session_end.rs"]
mod session_end;
#[path = "session_lifecycle_test/session_start.rs"]
mod session_start;

use std::{
    sync::{atomic::Ordering, mpsc, Arc},
    time::{Duration, Instant},
};

use common::harness::attach_lifecycle_mock_engine;
use vox_core::{
    core::{
        events::{PipelineMode, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState},
    },
    pipeline::{
        dictation::{transition_dictation, DictationInteractionMode},
        router::spawn_router,
    },
    services::vad::{VadCommand, VadOperationalMode},
};

/// Helper: Wires the real persistence worker to write lifecycle events directly into Turso SQLite.
fn wire_persistence_worker(state: &AppState) {
    let persist_tx = vox_core::persistence::worker::spawn_persistence_worker(
        state.runtime_handle.clone(),
        state.paths.clone(),
        Arc::clone(&state.db),
        state.telemetry.is_db_healthy.clone(),
        state.telemetry.latest_persistence_rate.clone(),
        state.telemetry.is_private_mode.clone(),
    );
    *state.persist_tx.lock() = Some(persist_tx);
}

/// Helper: Seeds active Identity facts in personal_memory to verify preloading during session start.
async fn seed_test_identity_facts(db_path: &std::path::Path) -> anyhow::Result<()> {
    let db = vox_core::persistence::VoxDb::open(db_path).await?;
    let conn = db.connect()?;
    vox_core::persistence::schema::run_migrations(&conn, &common::paths::resolve_env_paths())
        .await?;

    let seed_json = r#"{"sections":[{"id":"sec_seed","title":"Profile","blocks":[{"id":"blk_seed","text":"User is an advanced systems engineer. Preferred language is Rust."}]}]}"#;
    conn.execute(
        "UPDATE personal_memory SET content = ? WHERE project_id IS NULL;",
        (seed_json,),
    )
    .await?;

    Ok(())
}

/// Helper: Waits until the production log contains `needle`.
///
/// This is the acknowledgement used by the negative scenarios: the router's own
/// log line proves that the event was consumed, so the following absence
/// assertion is not a race against an unprocessed event.
async fn wait_for_log(needle: &str, deadline: Duration) -> String {
    let deadline_at = Instant::now() + deadline;
    let mut captured = String::new();
    loop {
        captured.push_str(&common::log_capture::take_text());
        if captured.contains(needle) {
            return captured;
        }
        if Instant::now() >= deadline_at {
            panic!(
                "log line `{needle}` never appeared within the deadline; captured log:\n{}",
                captured
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Helper: Polls the pipeline state until it equals `expected` or the deadline expires.
async fn wait_for_state(state: &AppState, expected: InteractionState, deadline: Duration) {
    let deadline_at = Instant::now() + deadline;
    while Instant::now() < deadline_at {
        if state.pipeline.state() == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        state.pipeline.state(),
        expected,
        "pipeline state must reach {expected:?} within the deadline"
    );
}

/// Helper: Stops the router thread and asserts that it exited cleanly.
async fn shutdown_router(event_tx: mpsc::Sender<VoxEvent>, handle: std::thread::JoinHandle<()>) {
    let _ = event_tx.send(VoxEvent::Shutdown);
    let joined = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || handle.join()),
    )
    .await
    .expect("Router thread join timed out")
    .expect("Router join task panicked");
    joined.expect("Router thread panicked");
}
