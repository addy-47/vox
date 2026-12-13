use super::*;

/// PURPOSE:  A queue item that was in flight when the app crashed must be
///           returned to `pending` with an incremented retry count; leaving
///           it in `stage1_processing` strands the fact forever.
/// SCENARIO: Claim a pending item into `stage1_processing`, then run the boot
///           reconciliation.
/// ASSERTS:  The item is back at `pending` with retry count 1.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Skip the `stage1_processing` reset in
///           `reconcile_crashed_queue_on_boot` — the status assertion would
///           fail.
#[tokio::test]
async fn crash_reconciliation_resets_a_stage1_crashed_item_to_pending() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let dataset_facts = load_llm_facts(3);
        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "soft", 0, 5)
            .await
            .unwrap();

        let id_s1 = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[0].observation_type,
            &dataset_facts[0].text,
        )
        .await
        .unwrap();
        claim_pending_queue_batch(&conn, "pending", "stage1_processing", 10)
            .await
            .unwrap();

        let reconciled_count = reconcile_crashed_queue_on_boot(&conn).await.unwrap();
        assert_eq!(
            reconciled_count, 1,
            "Must reconcile the single crashed item"
        );

        let mut s1_row = conn
            .query(
                "SELECT status, retry_count FROM memory_ingestion_queue WHERE id = ?",
                (id_s1,),
            )
            .await
            .unwrap();
        let r1 = s1_row.next().await.unwrap().unwrap();
        let s1_status: String = r1.get(0).unwrap();
        let s1_retry: i64 = r1.get(1).unwrap();
        assert_eq!(s1_status, "pending");
        assert_eq!(s1_retry, 1);
    })
    .await
    .expect("crash_reconciliation_resets_a_stage1_crashed_item_to_pending timed out");
}

/// PURPOSE:  A queue item that crashed during the semantic stage must return
///           to `stage1_done`, not to `pending`; re-running the exact stage
///           would be wasted work.
/// SCENARIO: Put a queued item into `stage2_processing` with one retry, then
///           run the boot reconciliation.
/// ASSERTS:  The item is back at `stage1_done` with retry count 2.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Reset `stage2_processing` items to `pending` — the status
///           assertion would fail.
#[tokio::test]
async fn crash_reconciliation_resets_a_stage2_crashed_item_to_stage1_done() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("Failed to connect to test database");

        let dataset_facts = load_llm_facts(3);
        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "soft", 0, 5)
            .await
            .unwrap();

        let id_s2 = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[1].observation_type,
            &dataset_facts[1].text,
        )
        .await
        .unwrap();
        conn.execute(
            "UPDATE memory_ingestion_queue SET status = 'stage2_processing', retry_count = 1 WHERE id = ?",
            (id_s2,),
        )
        .await
        .unwrap();

        // Two further items so the reconciliation has the same crashed-item
        // population as the original scenario.
        let id_s1 = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[0].observation_type,
            &dataset_facts[0].text,
        )
        .await
        .unwrap();
        claim_pending_queue_batch(&conn, "pending", "stage1_processing", 10)
            .await
            .unwrap();

        let id_poison = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[2].observation_type,
            &dataset_facts[2].text,
        )
        .await
        .unwrap();
        conn.execute(
            "UPDATE memory_ingestion_queue SET status = 'stage2_processing', retry_count = 3 WHERE id = ?",
            (id_poison,),
        )
        .await
        .unwrap();

        let reconciled_count = reconcile_crashed_queue_on_boot(&conn).await.unwrap();
        assert_eq!(reconciled_count, 3, "Must reconcile all 3 crashed items");

        let mut s2_row = conn
            .query("SELECT status, retry_count FROM memory_ingestion_queue WHERE id = ?", (id_s2,))
            .await
            .unwrap();
        let r2 = s2_row.next().await.unwrap().unwrap();
        let s2_status: String = r2.get(0).unwrap();
        let s2_retry: i64 = r2.get(1).unwrap();
        assert_eq!(s2_status, "stage1_done");
        assert_eq!(s2_retry, 2);

        // The other two items must have been reconciled too.
        let mut s1_row = conn
            .query(
                "SELECT status FROM memory_ingestion_queue WHERE id = ?",
                (id_s1,),
            )
            .await
            .unwrap();
        let r1 = s1_row.next().await.unwrap().unwrap();
        let s1_status: String = r1.get(0).unwrap();
        assert_eq!(s1_status, "pending");
    })
    .await
    .expect("crash_reconciliation_resets_a_stage2_crashed_item_to_stage1_done timed out");
}

/// PURPOSE:  A fact that keeps failing must be quarantined, not retried
///           forever; a poison pill blocks the whole ingestion queue.
/// SCENARIO: Put a queue item into `stage2_processing` with the maximum retry
///           count and run the boot reconciliation.
/// ASSERTS:  The item is `failed`, keeps its retry count and records a
///           "max retries exceeded" error.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Reset the poison pill to `stage1_done` instead of `failed` — the
///           status assertion would fail.
#[tokio::test]
async fn crash_reconciliation_quarantines_a_poison_pill_item() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("Failed to connect to test database");

        let dataset_facts = load_llm_facts(3);
        let session_id = create_session(&conn, Some("default")).await.unwrap();
        let compaction_id = record_compaction_start(&conn, session_id, "soft", 0, 5)
            .await
            .unwrap();

        let _id_s1 = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[0].observation_type,
            &dataset_facts[0].text,
        )
        .await
        .unwrap();
        claim_pending_queue_batch(&conn, "pending", "stage1_processing", 10)
            .await
            .unwrap();

        let id_s2 = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[1].observation_type,
            &dataset_facts[1].text,
        )
        .await
        .unwrap();
        conn.execute(
            "UPDATE memory_ingestion_queue SET status = 'stage2_processing', retry_count = 1 WHERE id = ?",
            (id_s2,),
        )
        .await
        .unwrap();

        let id_poison = enqueue_observation(
            &conn,
            Some(session_id),
            compaction_id,
            &dataset_facts[2].observation_type,
            &dataset_facts[2].text,
        )
        .await
        .unwrap();
        conn.execute(
            "UPDATE memory_ingestion_queue SET status = 'stage2_processing', retry_count = 3 WHERE id = ?",
            (id_poison,),
        )
        .await
        .unwrap();

        let reconciled_count = reconcile_crashed_queue_on_boot(&conn).await.unwrap();
        assert_eq!(reconciled_count, 3, "Must reconcile all 3 crashed items");

        let mut poison_row = conn
            .query("SELECT status, retry_count, error_msg FROM memory_ingestion_queue WHERE id = ?", (id_poison,))
            .await
            .unwrap();
        let rp = poison_row.next().await.unwrap().unwrap();
        let p_status: String = rp.get(0).unwrap();
        let p_retry: i64 = rp.get(1).unwrap();
        let p_err: Option<String> = rp.get(2).ok();
        assert_eq!(p_status, "failed", "Poison pill must transition to 'failed'");
        assert_eq!(p_retry, 3, "Retry count must be preserved");
        assert!(
            p_err.unwrap_or_default().contains("max retries exceeded"),
            "Error message must indicate max retries exceeded"
        );
    })
    .await
    .expect("crash_reconciliation_quarantines_a_poison_pill_item timed out");
}
