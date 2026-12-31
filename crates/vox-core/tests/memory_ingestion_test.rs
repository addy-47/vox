//! ============================================================================
//! memory_ingestion_test.rs — queued facts are deduplicated in two stages (exact then semantic), embedded, and the queue survives a crash
//! ============================================================================
//! Category  : Integration (Seam 13 — memory ingestion)
//! Component : src/services/memory/ingestion.rs, src/services/memory/ml/embedder.rs, src/persistence/queue.rs, src/persistence/facts.rs
//! Binary    : memory_ingestion_test
//! Prereqs   : VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder; datasets under crates/vox-core/tests/assets/datasets/
//! Run       : cargo nextest run --test memory_ingestion_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "memory_ingestion_test/crash_reconciliation.rs"]
mod crash_reconciliation;
#[path = "memory_ingestion_test/ingestion_cycle.rs"]
mod ingestion_cycle;
#[path = "memory_ingestion_test/stage1_dedup.rs"]
mod stage1_dedup;
#[path = "memory_ingestion_test/stage2_dedup.rs"]
mod stage2_dedup;

use std::time::Duration;

use common::{harness::get_test_app_and_state, paths::TempPathsGuard};
use serde::Deserialize;
use vox_core::{
    persistence::{
        compactions::record_compaction_start,
        facts::{
            fetch_active_observations_by_type, fetch_active_vectors_by_type, insert_observation,
            insert_vector, ObservationRecord,
        },
        queue::{claim_pending_queue_batch, enqueue_observation},
        sessions::create_session,
    },
    services::memory::{
        ensure_embedder_loaded,
        ingestion::{
            reconcile_crashed_queue_on_boot, run_ingestion_cycle, run_stage1_exact_dedup,
            run_stage2_cosine_dedup,
        },
        ml::embedder::unload_embedder,
    },
};

#[derive(Debug, Deserialize)]
struct DedupPair {
    id: usize,
    label: String,
    fact1: String,
    fact2: String,
}

#[derive(Debug, Deserialize)]
struct DatasetFact {
    id: String,
    #[serde(rename = "type")]
    observation_type: String,
    text: String,
}

#[derive(Debug, Deserialize)]
struct LlmFactsDataset {
    facts: Vec<DatasetFact>,
}

fn load_dedup_pairs() -> Vec<DedupPair> {
    common::paths::load_json_dataset("dedup_500_pairs.json")
}

fn load_llm_facts(limit: usize) -> Vec<DatasetFact> {
    let dataset: LlmFactsDataset = common::paths::load_json_dataset("pure_llm_facts_dataset.json");
    dataset.facts.into_iter().take(limit).collect()
}

/// Seeds a semantically duplicated pair and leaves the incoming copy queued
/// in `stage1_done`, ready for the cosine stage.
async fn seed_semantic_duplicate_pair(conn: &turso::Connection, pair: &DedupPair) -> i64 {
    let session_id = create_session(conn, Some("default")).await.unwrap();
    let compaction_id = record_compaction_start(conn, session_id, "soft", 0, 5)
        .await
        .unwrap();

    let old_fact = ObservationRecord {
        id: format!("fact_pair_{}_1", pair.id),
        session_id: Some(session_id),
        compaction_id,
        observation_type: "personal".to_string(),
        text: pair.fact1.clone(),
        status: "active".to_string(),
        created_at: 1000,
        updated_at: 1000,
    };
    insert_observation(conn, &old_fact).await.unwrap();

    let old_embeddings = vox_core::services::memory::generate_embeddings_batch(&[&old_fact.text])
        .unwrap()
        .expect("Embedding generation must return vector");
    assert_eq!(
        old_embeddings[0].len(),
        384,
        "MiniLM embeddings must be 384 dimensions"
    );

    insert_vector(
        conn,
        &old_fact.id,
        "personal",
        "active",
        Some("default"),
        &old_embeddings[0],
    )
    .await
    .unwrap();

    let q_id = enqueue_observation(
        conn,
        Some(session_id),
        compaction_id,
        "personal",
        &pair.fact2,
    )
    .await
    .unwrap();

    conn.execute(
        "UPDATE memory_ingestion_queue SET status = 'stage1_done' WHERE id = ?",
        (q_id,),
    )
    .await
    .unwrap();

    q_id
}
