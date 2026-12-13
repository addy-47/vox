use super::*;

/// PURPOSE:  Consolidation must not run while a compaction is in progress;
///           running both at once would compact turns that the consolidation
///           is about to rewrite.
/// SCENARIO: Record an in-progress compaction and request a forced
///           consolidation.
/// ASSERTS:  The outcome is `ConfirmationRequired` with reason
///           `CompactionInProgress` and a pending count of zero.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Remove the `has_in_progress_compaction` gate in
///           `consolidate_personal_memory` — the outcome assertion would fail.
#[tokio::test]
async fn consolidation_is_gated_by_an_in_progress_compaction() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("Failed to connect to test database");

        let session_id = create_session_with_id(&conn, 14301, Some("default"))
            .await
            .unwrap();

        let provider = dummy_provider();

        let run_id = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .unwrap();
        assert!(
            has_in_progress_compaction(&conn).await.unwrap(),
            "Setup: in_progress compaction must be recorded"
        );

        let outcome = consolidate_personal_memory(ConsolidationRequest {
            conn: &conn,
            llm_provider: &provider,
            comments: None,
            project_id: None,
            memory_settings: &MemorySettings::default(),
            llm_settings: None,
            forced: true,
        })
        .await
        .expect("gating check must not error");
        match outcome {
            ConsolidateOutcome::ConfirmationRequired {
                reason: ConfirmationReason::CompactionInProgress,
                pending_count: 0,
            } => {}
            other => panic!(
                "In-progress compaction must yield ConfirmationRequired(CompactionInProgress), got {:?}",
                std::mem::discriminant(&other)
            ),
        }

        // Clearing the compaction block must unblock a later consolidation.
        commit_compaction_output(
            &conn,
            run_id,
            r#"{"context_summary": "Compaction committed"}"#,
            &[],
            session_id,
        )
        .await
        .unwrap();
    })
    .await
    .expect("consolidation_is_gated_by_an_in_progress_compaction timed out");
}

/// PURPOSE:  Consolidation must not run while ingestion queue items are still
///           unfinished; those facts have not reached the fact store yet and
///           would be lost by the rewrite.
/// SCENARIO: Enqueue one observation and request a non-forced consolidation.
/// ASSERTS:  The outcome is `ConfirmationRequired` with reason
///           `PendingQueueItems` and a pending count of exactly one.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Report `pending_count: 0` for the pending-queue gate — the count
///           assertion would fail.
#[tokio::test]
async fn consolidation_is_gated_by_pending_queue_items() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let session_id = create_session_with_id(&conn, 14302, Some("default"))
            .await
            .unwrap();
        let provider = dummy_provider();

        let run_id = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .unwrap();
        commit_compaction_output(
            &conn,
            run_id,
            r#"{"context_summary": "Compaction committed"}"#,
            &[],
            session_id,
        )
        .await
        .unwrap();

        let fact_text = "User lives in Chicago.";
        let q_id = enqueue_observation(&conn, Some(session_id), run_id, "personal", fact_text)
            .await
            .unwrap();
        assert!(q_id > 0);

        let outcome = consolidate_personal_memory(ConsolidationRequest {
            conn: &conn,
            llm_provider: &provider,
            comments: None,
            project_id: None,
            memory_settings: &MemorySettings::default(),
            llm_settings: None,
            forced: false,
        })
        .await
        .expect("gating check must not error");
        match outcome {
            ConsolidateOutcome::ConfirmationRequired {
                reason: ConfirmationReason::PendingQueueItems,
                pending_count,
            } => assert_eq!(
                pending_count, 1,
                "confirmation must report the unfinished queue depth"
            ),
            other => panic!(
                "Pending queue items must yield ConfirmationRequired(PendingQueueItems), got {:?}",
                std::mem::discriminant(&other)
            ),
        }
    })
    .await
    .expect("consolidation_is_gated_by_pending_queue_items timed out");
}

/// PURPOSE:  A consolidation request on a quiescent pipeline with no active
///           facts must succeed as a clean no-op instead of erroring, or the
///           user cannot trigger a consolidation at all when there is nothing
///           to consolidate.
/// SCENARIO: Request a forced consolidation with no compaction running, no
///           queue items and no active facts.
/// ASSERTS:  The call returns `Ok`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Return an error when there are no active facts — the `is_ok`
///           assertion would fail.
#[tokio::test]
async fn consolidation_succeeds_when_quiescent_without_active_facts() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("Failed to connect to test database");

        let provider = dummy_provider();

        let quiescent_res = consolidate_personal_memory(ConsolidationRequest {
            conn: &conn,
            llm_provider: &provider,
            comments: None,
            project_id: None,
            memory_settings: &MemorySettings::default(),
            llm_settings: None,
            forced: true,
        })
        .await;

        assert!(
            quiescent_res.is_ok(),
            "Consolidation must succeed (no-op) when pipeline is quiescent and no active facts exist"
        );
    })
    .await
    .expect("consolidation_succeeds_when_quiescent_without_active_facts timed out");
}

