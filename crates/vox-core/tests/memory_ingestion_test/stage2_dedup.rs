use super::*;

/// PURPOSE:  A semantically equivalent but differently worded fact must
///           deactivate the older fact and become the only active one.
/// SCENARIO: Seed the real duplicate pair from the dataset with its vector,
///           queue the second wording and run the cosine dedup stage.
/// ASSERTS:  One item is processed, one fact is inserted, one duplicate is
///           deactivated, no errors occur and the surviving fact is the
///           incoming wording.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder
/// MUTANT:   Lower the cosine threshold so the pair is not detected — the
///           duplicate count assertion would fail.
#[tokio::test]
async fn stage2_cosine_dedup_inserts_the_new_fact_and_deactivates_the_old_one() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        unload_embedder();
        let loaded = ensure_embedder_loaded(true, &_guard.paths())
            .expect("Failed to ensure embedder loaded");
        assert!(loaded, "MiniLM ONNX embedder model must load successfully");

        let pairs = load_dedup_pairs();
        let duplicate_pair = pairs
            .into_iter()
            .find(|p| p.label == "duplicate" && p.id == 1)
            .expect("Must have duplicate pairs in dedup_500_pairs.json");

        seed_semantic_duplicate_pair(&conn, &duplicate_pair).await;

        let summary = run_stage2_cosine_dedup(&conn, _guard.paths())
            .await
            .unwrap();
        assert_eq!(summary.processed, 1, "Must process 1 item in Stage 2");
        assert_eq!(summary.inserted, 1, "Must insert 1 new active fact");
        assert_eq!(
            summary.duplicates_deactivated, 1,
            "Must deactivate older semantic duplicate from dataset (>0.95 cosine)"
        );
        assert_eq!(summary.errors, 0, "No errors expected during Stage 2 dedup");

        let active_facts = fetch_active_observations_by_type(&conn, "personal")
            .await
            .unwrap();
        assert_eq!(active_facts.len(), 1, "Exactly 1 active fact must remain");
        assert_eq!(active_facts[0].text, duplicate_pair.fact2);

        unload_embedder();
    })
    .await
    .expect("stage2_cosine_dedup_inserts_the_new_fact_and_deactivates_the_old_one timed out");
}

/// PURPOSE:  The fact accepted by the semantic stage must carry its own
///           embedding; a fact without a vector is invisible to semantic
///           retrieval.
/// SCENARIO: Run the cosine stage over the duplicate pair and list the active
///           vectors.
/// ASSERTS:  Exactly one active vector exists, it belongs to the surviving
///           fact and has 384 dimensions.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder
/// MUTANT:   Skip the vector insert in the cosine stage — the vector count
///           assertion would fail.
#[tokio::test]
async fn stage2_cosine_dedup_stores_a_384_dimension_vector_for_the_new_fact() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        unload_embedder();
        let loaded = ensure_embedder_loaded(true, &_guard.paths())
            .expect("Failed to ensure embedder loaded");
        assert!(loaded, "MiniLM ONNX embedder model must load successfully");

        let pairs = load_dedup_pairs();
        let duplicate_pair = pairs
            .into_iter()
            .find(|p| p.label == "duplicate" && p.id == 1)
            .expect("Must have duplicate pairs in dedup_500_pairs.json");

        seed_semantic_duplicate_pair(&conn, &duplicate_pair).await;

        run_stage2_cosine_dedup(&conn, _guard.paths())
            .await
            .unwrap();

        let active_facts = fetch_active_observations_by_type(&conn, "personal")
            .await
            .unwrap();
        let active_vectors = fetch_active_vectors_by_type(&conn, "personal")
            .await
            .unwrap();
        assert_eq!(
            active_vectors.len(),
            1,
            "Exactly 1 active vector must remain"
        );
        assert_eq!(active_vectors[0].0, active_facts[0].id);
        assert_eq!(active_vectors[0].1.len(), 384);

        unload_embedder();
    })
    .await
    .expect("stage2_cosine_dedup_stores_a_384_dimension_vector_for_the_new_fact timed out");
}

/// PURPOSE:  A fact that survived both dedup stages must leave the queue in
///           the `completed` state with a processing timestamp; a queue item
///           stuck in flight is picked up again on every boot.
/// SCENARIO: Run the cosine stage over the duplicate pair and read the queue
///           row back.
/// ASSERTS:  The row's status is `completed` and `processed_at` is set.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder
/// MUTANT:   Leave the status at `stage1_done` — the status assertion would
///           fail.
#[tokio::test]
async fn stage2_cosine_dedup_marks_the_queue_item_completed() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        unload_embedder();
        let loaded = ensure_embedder_loaded(true, &_guard.paths())
            .expect("Failed to ensure embedder loaded");
        assert!(loaded, "MiniLM ONNX embedder model must load successfully");

        let pairs = load_dedup_pairs();
        let duplicate_pair = pairs
            .into_iter()
            .find(|p| p.label == "duplicate" && p.id == 1)
            .expect("Must have duplicate pairs in dedup_500_pairs.json");

        let q_id = seed_semantic_duplicate_pair(&conn, &duplicate_pair).await;

        run_stage2_cosine_dedup(&conn, _guard.paths())
            .await
            .unwrap();

        let mut rows = conn
            .query(
                "SELECT status, processed_at FROM memory_ingestion_queue WHERE id = ?",
                (q_id,),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().expect("Queue row must exist");
        let status: String = row.get(0).unwrap();
        let processed_at: Option<i64> = row.get(1).ok();
        assert_eq!(status, "completed");
        assert!(processed_at.is_some());

        unload_embedder();
    })
    .await
    .expect("stage2_cosine_dedup_marks_the_queue_item_completed timed out");
}
