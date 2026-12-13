use super::*;

/// PURPOSE:  A continuation must carry the personal memory document, or the
///           resumed session loses everything the assistant knew about the
///           user.
/// SCENARIO: Save a personal memory document, commit a compaction and fetch
///           the continuation for that session.
/// ASSERTS:  The continuation's personal memory markdown equals the document
///           rendered as markdown.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop `personal_memory_markdown` from the continuation payload —
///           the assertion would fail.
#[tokio::test]
async fn session_continuation_hydrates_personal_memory_markdown() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let session_id = 14501i64;
        seed_turns(&conn, session_id, 10).await;

        let fact_1 = "User prefers Rust for systems programming.";
        let fact_2 = "User lives in Chicago.";
        let personal_doc = format!(
            r#"{{"sections":[{{"id":"sec_t1","title":"Profile","blocks":[{{"id":"blk_t1","text":"{fact_1}"}},{{"id":"blk_t2","text":"{fact_2}"}}]}}]}}"#
        );
        save_personal_memory(&conn, None, &personal_doc, 1)
            .await
            .unwrap();

        let run_id = record_compaction_start(&conn, session_id, "manual", 1, 5)
            .await
            .unwrap();
        let expected_summary =
            "User discussed software architecture and async pipeline invariants.";
        let compaction_json = serde_json::json!({
            "context_summary": expected_summary,
            "personal": [fact_1],
            "objective": [],
            "workdone": [],
            "blocker": [],
            "next_step": [],
            "pitfall": []
        })
        .to_string();
        commit_compaction_output(
            &conn,
            run_id,
            &compaction_json,
            &[("personal".to_string(), fact_1.to_string())],
            session_id,
        )
        .await
        .unwrap();

        let continuation = fetch_session_continuation(&conn, session_id).await.unwrap();

        let expected_markdown = vox_core::services::memory::personal::PersonalMemory::from_json(
            &personal_doc,
        )
        .unwrap()
        .render_to_markdown();
        assert_eq!(
            continuation.personal_memory_markdown.as_deref(),
            Some(expected_markdown.as_str()),
            "Continuation must contain personal memory document rendered as markdown"
        );
    })
    .await
    .expect("session_continuation_hydrates_personal_memory_markdown timed out");
}

/// PURPOSE:  A continuation must carry only the turns that were not already
///           compacted; replaying compacted turns duplicates history and
///           wastes the context window.
/// SCENARIO: Seed ten turns, compact turns 1..5, then fetch the continuation.
/// ASSERTS:  The continuation holds exactly turns 6..10, excludes turn 5, and
///           carries the compaction's context summary.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Change the watermark query to start at turn 0 — the turn-id
///           assertion would fail.
#[tokio::test]
async fn session_continuation_excludes_compacted_turns() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let session_id = 14502i64;
        seed_turns(&conn, session_id, 10).await;

        let fact_1 = "User prefers Rust for systems programming.";
        let run_id = record_compaction_start(&conn, session_id, "manual", 1, 5)
            .await
            .unwrap();
        let expected_summary =
            "User discussed software architecture and async pipeline invariants.";
        let compaction_json = serde_json::json!({
            "context_summary": expected_summary,
            "personal": [fact_1],
            "objective": [],
            "workdone": [],
            "blocker": [],
            "next_step": [],
            "pitfall": []
        })
        .to_string();
        commit_compaction_output(
            &conn,
            run_id,
            &compaction_json,
            &[("personal".to_string(), fact_1.to_string())],
            session_id,
        )
        .await
        .unwrap();

        let continuation = fetch_session_continuation(&conn, session_id).await.unwrap();

        assert_eq!(
            continuation.latest_summary.as_deref(),
            Some(expected_summary),
            "Continuation must extract context_summary from latest completed compaction"
        );

        assert_eq!(
            continuation.turns.len(),
            5,
            "Continuation turns must strictly contain uncompacted turns (turns 6..10), got {}",
            continuation.turns.len()
        );
        let turn_ids: Vec<u32> = continuation.turns.iter().map(|t| t.turn_id).collect();
        assert_eq!(
            turn_ids,
            vec![6, 7, 8, 9, 10],
            "Continuation turns must be exactly [6, 7, 8, 9, 10], got {:?}",
            turn_ids
        );

        for t in &continuation.turns {
            assert!(
                t.turn_id >= 6,
                "Compacted turn {} must not appear in continuation payload",
                t.turn_id
            );
        }
        assert!(
            !continuation.turns.iter().any(|t| t.turn_id == 5),
            "Turn 5 (already compacted) must NOT appear in continuation turns"
        );
    })
    .await
    .expect("session_continuation_excludes_compacted_turns timed out");
}

