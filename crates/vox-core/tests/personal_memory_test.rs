//! ============================================================================
//! personal_memory_test.rs — personal memory is versioned, gated against concurrent writes, hydrated into session continuations, and mutated only through reviewed revisions
//! ============================================================================
//! Category  : Integration (Seam 14 — personal memory)
//! Component : src/services/memory/personal.rs, src/persistence/personal_memory.rs, src/persistence/sessions.rs, src/persistence/facts.rs
//! Binary    : personal_memory_test
//! Prereqs   : none (isolated temporary VOX_HOME and Turso database per test)
//! Run       : cargo nextest run --test personal_memory_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "personal_memory_test/consolidation_gating.rs"]
mod consolidation_gating;
#[path = "personal_memory_test/continuation.rs"]
mod continuation;
#[path = "personal_memory_test/revisions.rs"]
mod revisions;
#[path = "personal_memory_test/save_versioning.rs"]
mod save_versioning;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{harness::get_test_app_and_state, paths::TempPathsGuard};
use vox_core::{
    config::MemorySettings,
    persistence::{
        compactions::{commit_compaction_output, record_compaction_start},
        facts::{
            fetch_active_observations_by_type, insert_observation, insert_vector,
            mark_observations_integrated, ObservationRecord,
        },
        has_in_progress_compaction,
        personal_memory::{
            fetch_pending_revisions, get_personal_memory, list_personal_memory_versions,
            save_personal_memory, set_active_personal_memory_version,
        },
        queue::enqueue_observation,
        sessions::{create_session_with_id, fetch_session_continuation},
        RevisionDecision,
    },
    services::{
        llm::{ConnectionConfig, RemoteTransport},
        memory::personal::{
            batch_resolve_memory_revisions, consolidate_personal_memory,
            save_personal_memory_from_markdown, stage_revisions, ConfirmationReason,
            ConsolidateOutcome, ConsolidationRequest, ResolvedOp,
        },
    },
};

const DUMMY_ENDPOINT_URL: &str = "http://127.0.0.1:11434/v1";
const DUMMY_ENDPOINT_MODEL: &str = "gemma3:12b";

/// Builds a remote transport that is never actually used: every consolidation
/// scenario below is gated before the network is touched.
fn dummy_provider() -> RemoteTransport {
    let conn_cfg = ConnectionConfig::new(
        DUMMY_ENDPOINT_URL,
        DUMMY_ENDPOINT_MODEL,
        None,
        Some("ollama"),
    );
    RemoteTransport::new(conn_cfg)
}

/// Seeds sequential turns into the database with proper session association.
async fn seed_turns(conn: &turso::Connection, session_id: i64, count: u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    conn.execute(
        "INSERT OR REPLACE INTO sessions (id, project_id, title, created_at, updated_at) \
         VALUES (?, 'default', 'Session Continuation Test', ?, ?)",
        (session_id, now, now),
    )
    .await
    .unwrap();

    for turn_id in 1..=count {
        conn.execute(
            "INSERT OR REPLACE INTO turns (session_id, turn_id, user_text, assistant_text, created_at) \
             VALUES (?, ?, ?, ?, ?)",
            (
                session_id,
                turn_id as i64,
                format!("User message {turn_id}"),
                format!("Assistant response {turn_id}"),
                now + turn_id as i64,
            ),
        )
        .await
        .unwrap();
    }
}

/// Seeds one active fact plus its 384-dim vector row so status transitions are observable.
async fn seed_staged_candidate(
    conn: &turso::Connection,
    session_id: i64,
    compaction_id: i64,
    observation_id: &str,
    observation_type: &str,
    text: &str,
) {
    insert_observation(
        conn,
        &ObservationRecord {
            id: observation_id.to_string(),
            session_id: Some(session_id),
            compaction_id,
            observation_type: observation_type.to_string(),
            text: text.to_string(),
            status: "active".to_string(),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_000_000,
        },
    )
    .await
    .expect("insert_observation must succeed");

    insert_vector(
        conn,
        observation_id,
        observation_type,
        "active",
        None,
        &vec![0.25f32; 384],
    )
    .await
    .expect("insert_vector must succeed");
}

/// Reads the live `status` of a single fact row.
async fn fact_status(conn: &turso::Connection, observation_id: &str) -> String {
    let mut rows = conn
        .query(
            "SELECT status FROM memory_facts WHERE id = ?",
            (observation_id,),
        )
        .await
        .expect("fact status query must succeed");
    let row = rows
        .next()
        .await
        .expect("query must yield a row")
        .expect("fact row must exist");
    row.get(0).expect("status column must be readable")
}

/// Reads the live `status` of a single revision row.
async fn revision_status(conn: &turso::Connection, id: &str) -> String {
    let mut rows = conn
        .query(
            "SELECT status FROM personal_memory_revisions WHERE id = ?",
            (id,),
        )
        .await
        .expect("revision status query must succeed");
    let row = rows
        .next()
        .await
        .expect("query must yield a row")
        .expect("revision row must exist");
    row.get(0).expect("status column must be readable")
}

/// Reads the live `base_memory_version` of a single revision row.
async fn revision_base_version(conn: &turso::Connection, id: &str) -> i64 {
    let mut rows = conn
        .query(
            "SELECT base_memory_version FROM personal_memory_revisions WHERE id = ?",
            (id,),
        )
        .await
        .expect("revision base version query must succeed");
    let row = rows
        .next()
        .await
        .expect("query must yield a row")
        .expect("revision row must exist");
    row.get(0)
        .expect("base_memory_version column must be readable")
}

