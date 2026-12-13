use super::*;

/// PURPOSE:  An incoming fact whose normalised text matches an existing fact
///           must deactivate the older one; keeping both duplicates the
///           user's memory and doubles the retrieval noise.
/// SCENARIO: Seed an active fact from the dataset, enqueue a case- and
///           punctuation-variant of it and run the exact dedup stage.
/// ASSERTS:  One item is processed, one duplicate is deactivated, no errors
///           occur and no active fact of that type remains.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the deactivation in `run_stage1_exact_dedup` — the active
///           fact count assertion would fail.
#[tokio::test]
async fn stage1_exact_dedup_deactivates_the_older_matching_fact() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let dataset_facts = load_llm_facts(5);
        let sample = &dataset_facts[0];

        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "soft", 0, 5)
            .await
            .unwrap();

        let old_fact = ObservationRecord {
            id: format!("fact_old_{}", sample.id),
            session_id: Some(session_id),
            compaction_id,
            observation_type: sample.observation_type.clone(),
            text: sample.text.clone(),
            status: "active".to_string(),
            created_at: 1000,
            updated_at: 1000,
        };
        insert_observation(&conn, &old_fact).await.unwrap();

        let modified_text = format!("{}!!!", sample.text.to_uppercase());
        enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &sample.observation_type,
            &modified_text,
        )
        .await
        .unwrap();

        let summary = run_stage1_exact_dedup(&conn).await.unwrap();
        assert_eq!(summary.processed, 1, "Must process exactly 1 pending item");
        assert_eq!(
            summary.duplicates_deactivated, 1,
            "Must deactivate older matching fact from dataset"
        );
        assert_eq!(summary.errors, 0, "No errors expected during Stage 1 dedup");

        let active_facts = fetch_active_observations_by_type(&conn, &sample.observation_type)
            .await
            .unwrap();
        assert!(
            active_facts.is_empty(),
            "Older active fact must be deactivated (incoming item still in queue)"
        );
    })
    .await
    .expect("stage1_exact_dedup_deactivates_the_older_matching_fact timed out");
}

/// PURPOSE:  The exact stage must park the processed item in `stage1_done`
///           with no retries; a wrong status makes the next stage skip the
///           item or reprocess it forever.
/// SCENARIO: Run the exact dedup stage over one queued item and read the
///           queue row back.
/// ASSERTS:  The row's status is `stage1_done` and its retry count is zero.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Leave the status at `pending` after stage 1 — the status
///           assertion would fail.
#[tokio::test]
async fn stage1_exact_dedup_marks_the_queue_item_stage1_done() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let dataset_facts = load_llm_facts(5);
        let sample = &dataset_facts[0];

        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "soft", 0, 5)
            .await
            .unwrap();

        let old_fact = ObservationRecord {
            id: format!("fact_old_{}", sample.id),
            session_id: Some(session_id),
            compaction_id,
            observation_type: sample.observation_type.clone(),
            text: sample.text.clone(),
            status: "active".to_string(),
            created_at: 1000,
            updated_at: 1000,
        };
        insert_observation(&conn, &old_fact).await.unwrap();

        let modified_text = format!("{}!!!", sample.text.to_uppercase());
        let q_id = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &sample.observation_type,
            &modified_text,
        )
        .await
        .unwrap();

        run_stage1_exact_dedup(&conn).await.unwrap();

        let mut rows = conn
            .query(
                "SELECT status, retry_count FROM memory_ingestion_queue WHERE id = ?",
                (q_id,),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().expect("Queue row must exist");
        let status: String = row.get(0).unwrap();
        let retry_count: i64 = row.get(1).unwrap();
        assert_eq!(status, "stage1_done");
        assert_eq!(retry_count, 0);
    })
    .await
    .expect("stage1_exact_dedup_marks_the_queue_item_stage1_done timed out");
}

