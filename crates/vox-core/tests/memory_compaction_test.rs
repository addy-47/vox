//! ============================================================================
//! memory_compaction_test.rs — compaction slices only the turns past the watermark, refuse to run twice for one session, and inject the prior summary into the next request
//! ============================================================================
//! Category  : Integration (Seam 12 — memory compaction)
//! Component : src/services/memory/compaction/coordinator.rs, src/harness/stages/compaction.rs, src/persistence/compactions.rs
//! Binary    : memory_compaction_test
//! Prereqs   : none (the live-server scenario additionally needs the remote Ollama host)
//! Run       : cargo nextest run --test memory_compaction_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "memory_compaction_test/continuation_summary.rs"]
mod continuation_summary;
#[path = "memory_compaction_test/notification_card.rs"]
mod notification_card;
#[path = "memory_compaction_test/pruning_context.rs"]
mod pruning_context;
#[path = "memory_compaction_test/slice_commit.rs"]
mod slice_commit;

use std::time::{SystemTime, UNIX_EPOCH};

use common::{harness::get_test_app_and_state, paths::TempPathsGuard};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use vox_core::{
    core::state::InteractionState,
    harness::stages::compaction::{CompactionStage, MIN_MESSAGES_FOR_COMPACTION},
    persistence::{
        compactions::{
            commit_compaction_output, fetch_latest_compaction_run, fetch_turns_for_compaction,
            record_compaction_start,
        },
        notifications::find_notification_by_group,
    },
    services::{
        llm::LlmCustomServer,
        memory::compaction::coordinator::{build_history_messages, CompactionCoordinator},
    },
    utils::json::parse_unified_compaction_json,
};

const REMOTE_OLLAMA_URL: &str = "http://100.67.98.126:11434/v1";
const REMOTE_OLLAMA_MODEL: &str = "gemma3:12b";

#[derive(Debug, Deserialize)]
struct DatasetTurn {
    turn: u32,
    user: String,
    assistant: String,
}

fn load_dataset(max_turns: usize) -> Vec<DatasetTurn> {
    let mut turns: Vec<DatasetTurn> =
        common::paths::load_json_dataset("legacy/dataset_session-2.json");
    turns.truncate(max_turns);
    turns
}

async fn seed_turns(conn: &turso::Connection, session_id: i64, turns: &[DatasetTurn]) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    conn.execute(
        "INSERT OR REPLACE INTO sessions (id, project_id, title, created_at, updated_at) VALUES (?, 'default', 'Test', ?, ?)",
        (session_id, now, now),
    ).await.unwrap();

    for t in turns {
        conn.execute(
            "INSERT OR REPLACE INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES (?, ?, ?, ?, ?)",
            (session_id, t.turn as i64, t.user.clone(), t.assistant.clone(), now),
        ).await.unwrap();
    }
}

