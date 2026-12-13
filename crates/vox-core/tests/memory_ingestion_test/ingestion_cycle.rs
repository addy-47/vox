use super::*;

/// PURPOSE:  A full ingestion cycle must process every queued fact through
///           both stages without losing or erroring on any of them.
/// SCENARIO: Enqueue ten dataset facts and run the full ingestion cycle.
/// ASSERTS:  Stage 1 processed ten items with no errors, stage 2 processed
///           ten items, inserted ten facts and reported no errors.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder
/// MUTANT:   Stop the cycle after stage 1 — the stage 2 counters would be
///           zero.
#[tokio::test]
async fn ingestion_cycle_processes_every_queued_fact() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        unload_embedder();
        ensure_embedder_loaded(true, &_guard.paths()).expect("Failed to load MiniLM embedder");

        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .unwrap();

        let dataset_facts = load_llm_facts(10);
        assert_eq!(dataset_facts.len(), 10, "Must load 10 facts from dataset");

        for fact in &dataset_facts {
            enqueue_observation(
                &conn,
                Some(session_id),
                compaction_id,
                &fact.observation_type,
                &fact.text,
            )
            .await
            .unwrap();
        }

        let cycle_summary = run_ingestion_cycle(&conn, _guard.paths()).await.unwrap();

        assert_eq!(cycle_summary.stage1.processed, 10);
        assert_eq!(cycle_summary.stage1.errors, 0);
        assert_eq!(cycle_summary.stage2.processed, 10);
        assert_eq!(cycle_summary.stage2.inserted, 10);
        assert_eq!(cycle_summary.stage2.errors, 0);

        unload_embedder();
    })
    .await
    .expect("ingestion_cycle_processes_every_queued_fact timed out");
}

/// PURPOSE:  After a full cycle every queue item must be closed; items left
///           open are re-ingested on the next boot and duplicate the facts.
/// SCENARIO: Enqueue ten dataset facts, run the ingestion cycle and count the
///           completed queue rows.
/// ASSERTS:  Ten queue rows carry the `completed` status.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder
/// MUTANT:   Leave the final status as `stage1_done` — the count assertion
///           would fail.
#[tokio::test]
async fn ingestion_cycle_marks_every_queue_item_completed() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        unload_embedder();
        ensure_embedder_loaded(true, &_guard.paths()).expect("Failed to load MiniLM embedder");

        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .unwrap();

        for fact in load_llm_facts(10) {
            enqueue_observation(
                &conn,
                Some(session_id),
                compaction_id,
                &fact.observation_type,
                &fact.text,
            )
            .await
            .unwrap();
        }

        run_ingestion_cycle(&conn, _guard.paths()).await.unwrap();

        let mut q_rows = conn
            .query(
                "SELECT COUNT(*) FROM memory_ingestion_queue WHERE status = 'completed'",
                (),
            )
            .await
            .unwrap();
        let completed_count: i64 = q_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(completed_count, 10);

        unload_embedder();
    })
    .await
    .expect("ingestion_cycle_marks_every_queue_item_completed timed out");
}

/// PURPOSE:  Every ingested fact must get its own active embedding; missing
///           vectors make the fact unreachable by semantic retrieval.
/// SCENARIO: Enqueue ten dataset facts, run the ingestion cycle and count the
///           active vector rows.
/// ASSERTS:  Ten active vector rows exist.
/// CLASS:    happy-path
/// REQUIRES: VOX_MODELS_DIR with the MiniLM-L12 ONNX embedder
/// MUTANT:   Store the vectors with status `staged` instead of `active` — the
///           count assertion would fail.
#[tokio::test]
async fn ingestion_cycle_stores_one_active_vector_per_fact() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        unload_embedder();
        ensure_embedder_loaded(true, &_guard.paths()).expect("Failed to load MiniLM embedder");

        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .unwrap();

        for fact in load_llm_facts(10) {
            enqueue_observation(
                &conn,
                Some(session_id),
                compaction_id,
                &fact.observation_type,
                &fact.text,
            )
            .await
            .unwrap();
        }

        run_ingestion_cycle(&conn, _guard.paths()).await.unwrap();

        let mut v_rows = conn
            .query(
                "SELECT COUNT(*) FROM memory_facts_vectors WHERE status = 'active'",
                (),
            )
            .await
            .unwrap();
        let vector_count: i64 = v_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(vector_count, 10);

        unload_embedder();
    })
    .await
    .expect("ingestion_cycle_stores_one_active_vector_per_fact timed out");
}

