use super::*;

/// PURPOSE:  A compaction must cover only the turns after the last compacted
///           turn; re-compacting old turns re-writes the same facts and burns
///           the LLM budget on history that is already summarised.
/// SCENARIO: Seed five turns, commit a compaction for turns 1..5, then seed
///           five more turns and query the pending compaction range.
/// ASSERTS:  The pending range starts at turn 6 and ends at turn 10, and the
///           committed run is marked `completed` up to turn 5.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Start the pending range at turn 1 regardless of the watermark —
///           the first-turn-id assertion would fail.
#[tokio::test]
async fn compaction_slice_covers_only_the_turns_past_the_watermark() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9102;

        let turns_1 = (1..=5)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User {}", i),
                assistant: format!("Bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_1).await;

        let pending_1 = fetch_turns_for_compaction(&conn, session_id, 1, u32::MAX)
            .await
            .unwrap();
        assert_eq!(pending_1.len(), 5);

        let run1_id = record_compaction_start(&conn, session_id, "soft", 1, 5)
            .await
            .unwrap();
        let facts1 = vec![(
            "personal".to_string(),
            "User prefers concise answers.".to_string(),
        )];
        commit_compaction_output(
            &conn,
            run1_id,
            r#"{"personal": ["User prefers concise answers."]}"#,
            &facts1,
            session_id,
        )
        .await
        .unwrap();

        let run1 = fetch_latest_compaction_run(&conn, session_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run1.status, "completed");
        assert_eq!(run1.to_turn_id, 5);

        let turns_2 = (6..=10)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User {}", i),
                assistant: format!("Bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_2).await;

        let pending_2 =
            fetch_turns_for_compaction(&conn, session_id, run1.to_turn_id + 1, u32::MAX)
                .await
                .unwrap();
        assert_eq!(pending_2.len(), 5);
        assert_eq!(pending_2.first().unwrap().turn_id, 6);
        assert_eq!(pending_2.last().unwrap().turn_id, 10);
    })
    .await
    .expect("compaction_slice_covers_only_the_turns_past_the_watermark timed out");
}

/// PURPOSE:  Every fact extracted by a compaction must land in the ingestion
///           queue; a fact that never reaches the queue is never stored and
///           the user's memory silently loses it.
/// SCENARIO: Commit two compaction runs with one fact each and count the
///           pending queue rows for the session.
/// ASSERTS:  Exactly two facts are queued as `pending`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the queue insert in `commit_compaction_output` — the count
///           assertion would fail.
#[tokio::test]
async fn compaction_commit_stages_every_fact_in_the_ingestion_queue() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9102;

        let turns_1 = (1..=5)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User {}", i),
                assistant: format!("Bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_1).await;

        let run1_id = record_compaction_start(&conn, session_id, "soft", 1, 5)
            .await
            .unwrap();
        let facts1 = vec![(
            "personal".to_string(),
            "User prefers concise answers.".to_string(),
        )];
        commit_compaction_output(
            &conn,
            run1_id,
            r#"{"personal": ["User prefers concise answers."]}"#,
            &facts1,
            session_id,
        )
        .await
        .unwrap();

        let turns_2 = (6..=10)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User {}", i),
                assistant: format!("Bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_2).await;

        let run2_id = record_compaction_start(&conn, session_id, "manual", 6, 10)
            .await
            .unwrap();
        let facts2 = vec![(
            "workdone".to_string(),
            "Implemented compaction slice.".to_string(),
        )];
        commit_compaction_output(
            &conn,
            run2_id,
            r#"{"workdone": ["Implemented compaction slice."]}"#,
            &facts2,
            session_id,
        )
        .await
        .unwrap();

        let run2 = fetch_latest_compaction_run(&conn, session_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run2.status, "completed");
        assert_eq!(run2.from_turn_id, 6);
        assert_eq!(run2.to_turn_id, 10);

        let mut q_rows = conn.query(
            "SELECT COUNT(*) FROM memory_ingestion_queue WHERE session_id = ? AND status = 'pending'",
            (session_id,),
        ).await.unwrap();
        let count: i64 = q_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            count, 2,
            "Ingestion queue must hold exactly 2 facts across both runs"
        );
    })
    .await
    .expect("compaction_commit_stages_every_fact_in_the_ingestion_queue timed out");
}

/// PURPOSE:  db-spec §5.4 requires at most one in_progress compaction across the whole database.
/// SCENARIO: Record an in-progress compaction; try a second for the same session and for a different session.
/// ASSERTS:  Both calls fail with a `UNIQUE constraint failed` error.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Drop the partial unique index from the migration — the error
///           assertion would fail.
#[tokio::test]
async fn second_in_progress_compaction_on_a_session_is_rejected() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9103;

        let turns = (1..=2)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User {}", i),
                assistant: format!("Bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns).await;

        let run_id = record_compaction_start(&conn, session_id, "manual", 1, 2)
            .await
            .unwrap();
        assert!(run_id > 0);

        let dup_insert = record_compaction_start(&conn, session_id, "manual", 1, 2).await;
        assert!(
            dup_insert.is_err(),
            "Partial unique index must reject duplicate in_progress run"
        );
        assert!(dup_insert
            .err()
            .unwrap()
            .to_string()
            .contains("UNIQUE constraint failed"));

        // Global exclusion (db-spec §5.4/§8): a different session must also be blocked.
        let other_session = 9104i64;
        let other_turns = (1..=2)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("Other user {}", i),
                assistant: format!("Other bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, other_session, &other_turns).await;
        let cross_session = record_compaction_start(&conn, other_session, "auto", 1, 2).await;
        assert!(
            cross_session.is_err(),
            "db-spec §5.4: a second session must not start a compaction while one is in progress"
        );
    })
    .await
    .expect("second_in_progress_compaction_on_a_session_is_rejected timed out");
}

/// PURPOSE:  While a compaction is already running the coordinator must
///           decline the request instead of starting a second pass.
/// SCENARIO: Start an in-progress compaction, then ask the coordinator to run
///           a compaction slice for the same session.
/// ASSERTS:  The coordinator returns `Ok(None)`.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Remove the `has_in_progress_compaction` guard in
///           `CompactionCoordinator::run_compaction_slice` — the `is_none`
///           assertion would fail.
#[tokio::test]
async fn coordinator_declines_a_slice_while_a_compaction_is_in_progress() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9103;

        let turns = (1..=2)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User {}", i),
                assistant: format!("Bot {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns).await;
        state.pipeline.set_state(InteractionState::Ready);

        record_compaction_start(&conn, session_id, "manual", 1, 2)
            .await
            .unwrap();

        let slice_res =
            CompactionCoordinator::run_compaction_slice(&state, session_id, "manual", None)
                .await;
        assert!(slice_res.is_ok());
        assert!(
            slice_res.unwrap().is_none(),
            "Coordinator must return Ok(None) while compaction is in progress"
        );
    })
    .await
    .expect("coordinator_declines_a_slice_while_a_compaction_is_in_progress timed out");
}

/// PURPOSE:  Inline compaction must not fire on a short conversation; the
///           compaction call would cost an LLM round-trip for a summary of
///           nothing.
/// SCENARIO: Ask the compaction stage whether it can compact conversations of
///           0, 3 and 4 messages.
/// ASSERTS:  The minimum is four messages and only four or more qualifies.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Lower `MIN_MESSAGES_FOR_COMPACTION` to 1 — the boundary
///           assertion would fail.
#[test]
fn inline_compaction_requires_the_minimum_message_count() {
    let plugin = CompactionStage::new(true);

    assert_eq!(MIN_MESSAGES_FOR_COMPACTION, 4);
    assert!(!plugin.can_perform_inline_compaction(0));
    assert!(!plugin.can_perform_inline_compaction(3));
    assert!(plugin.can_perform_inline_compaction(4));
}

