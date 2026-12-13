use super::*;

/// PURPOSE:  After a slice is compacted the next continuation must recover
///           the earlier summary; losing it means each slice starts blind and
///           the session loses its thread.
/// SCENARIO: Commit a compaction for turns 1..3, seed turns 4..5 and fetch
///           the session continuation.
/// ASSERTS:  The continuation carries a latest summary that contains the
///           earlier compaction's objective text.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Return `None` for `latest_summary` when a compaction exists —
///           the summary assertion would fail.
#[tokio::test]
async fn continuation_recovers_the_prior_compaction_summary() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9106;

        let turns_1 = (1..=3)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User question {}", i),
                assistant: format!("Bot answer {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_1).await;

        let run1_id = record_compaction_start(&conn, session_id, "soft", 1, 3)
            .await
            .unwrap();
        let prior_json =
            r#"{"objective": ["Build rolling compaction pipeline"], "personal": ["Engineer"]}"#;
        commit_compaction_output(
            &conn,
            run1_id,
            prior_json,
            &[(
                "objective".to_string(),
                "Build rolling compaction pipeline".to_string(),
            )],
            session_id,
        )
        .await
        .unwrap();

        let turns_2 = (4..=5)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User question {}", i),
                assistant: format!("Bot answer {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_2).await;

        let continuation =
            vox_core::persistence::sessions::fetch_session_continuation(&conn, session_id)
                .await
                .unwrap();
        assert!(continuation.latest_summary.is_some());
        let summary_str = continuation.latest_summary.unwrap();
        assert!(summary_str.contains("Build rolling compaction pipeline"));
    })
    .await
    .expect("continuation_recovers_the_prior_compaction_summary timed out");
}

/// PURPOSE:  The production history assembler must lead with a System message
///           that carries the session context; a request without it drops the
///           prior summary entirely.
/// SCENARIO: Feed the pending turns and the recovered summary to
///           `build_history_messages` and inspect the produced messages.
/// ASSERTS:  The first message has role System and the history holds one
///           system plus two user plus two assistant messages.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the System message in `build_history_messages` — the role
///           assertion would fail.
#[tokio::test]
async fn production_assembler_emits_a_system_message_carrying_the_prior_summary() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9106;

        let turns_1 = (1..=3)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User question {}", i),
                assistant: format!("Bot answer {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_1).await;

        let run1_id = record_compaction_start(&conn, session_id, "soft", 1, 3)
            .await
            .unwrap();
        let prior_json =
            r#"{"objective": ["Build rolling compaction pipeline"], "personal": ["Engineer"]}"#;
        commit_compaction_output(
            &conn,
            run1_id,
            prior_json,
            &[(
                "objective".to_string(),
                "Build rolling compaction pipeline".to_string(),
            )],
            session_id,
        )
        .await
        .unwrap();

        let turns_2 = (4..=5)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User question {}", i),
                assistant: format!("Bot answer {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_2).await;

        let continuation =
            vox_core::persistence::sessions::fetch_session_continuation(&conn, session_id)
                .await
                .unwrap();
        let summary_str = continuation.latest_summary.expect("summary must exist");

        let next_turns = fetch_turns_for_compaction(&conn, session_id, 4, u32::MAX)
            .await
            .unwrap();
        assert_eq!(next_turns.len(), 2);

        let history_messages = build_history_messages(&next_turns, Some(&summary_str));

        assert_eq!(
            history_messages.first().map(|m| m.role),
            Some(vox_core::harness::Role::System),
            "production assembler must lead with a System message carrying session context"
        );
        assert_eq!(
            history_messages.len(),
            5,
            "assembler must emit 1 System + 2 User + 2 Assistant messages"
        );
    })
    .await
    .expect("production_assembler_emits_a_system_message_carrying_the_prior_summary timed out");
}

/// PURPOSE:  The compaction request must carry the prior summary inside a
///           `<prior_summary>` tag; the model can only use the earlier
///           context if it is explicitly handed over.
/// SCENARIO: Build the production compaction request from the assembled
///           history and inspect the user message.
/// ASSERTS:  The user message contains the `<prior_summary>` tag and the
///           earlier compaction's objective text.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the prior summary from `build_compaction_request` — the tag
///           assertion would fail.
#[tokio::test]
async fn compaction_request_includes_the_prior_summary_tag() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9106;

        let turns_1 = (1..=3)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User question {}", i),
                assistant: format!("Bot answer {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_1).await;

        let run1_id = record_compaction_start(&conn, session_id, "soft", 1, 3)
            .await
            .unwrap();
        let prior_json =
            r#"{"objective": ["Build rolling compaction pipeline"], "personal": ["Engineer"]}"#;
        commit_compaction_output(
            &conn,
            run1_id,
            prior_json,
            &[(
                "objective".to_string(),
                "Build rolling compaction pipeline".to_string(),
            )],
            session_id,
        )
        .await
        .unwrap();

        let turns_2 = (4..=5)
            .map(|i| DatasetTurn {
                turn: i,
                user: format!("User question {}", i),
                assistant: format!("Bot answer {}", i),
            })
            .collect::<Vec<_>>();
        seed_turns(&conn, session_id, &turns_2).await;

        let continuation =
            vox_core::persistence::sessions::fetch_session_continuation(&conn, session_id)
                .await
                .unwrap();
        let summary_str = continuation.latest_summary.expect("summary must exist");

        let next_turns = fetch_turns_for_compaction(&conn, session_id, 4, u32::MAX)
            .await
            .unwrap();
        let history_messages = build_history_messages(&next_turns, Some(&summary_str));

        let request = vox_core::services::memory::compaction::prompt::build_compaction_request(
            &history_messages,
            None,
            None,
        );
        let user_msg = request
            .input
            .messages
            .iter()
            .find(|m| m.role == vox_core::harness::Role::User)
            .expect("Must have user message in compaction request");
        assert!(
            user_msg.content.contains("<prior_summary>"),
            "Compaction request must include <prior_summary> tag"
        );
        assert!(
            user_msg
                .content
                .contains("Build rolling compaction pipeline"),
            "Compaction request must include content from prior compaction"
        );
    })
    .await
    .expect("compaction_request_includes_the_prior_summary_tag timed out");
}

/// PURPOSE:  A full 100-turn compaction against a live LLM must slice the
///           whole session, extract facts, persist the run and stage every
///           fact in the ingestion queue.
/// SCENARIO: Seed 100 dataset turns, point the settings at a remote Ollama
///           server and run the compaction slice.
/// ASSERTS:  The summary spans turns 1..100 and extracted facts, the persisted
///           run is `completed` over the same range, the output parses as the
///           six-key schema with facts, and the pending queue count equals
///           the number of enqueued facts.
/// CLASS:    happy-path
/// REQUIRES: a reachable Ollama server serving gemma3:12b at
///           http://100.67.98.126:11434/v1
/// MUTANT:   Change `fetch_turns_for_compaction` to cap the slice at 20 turns
///           — the turn-range assertions would fail.
#[tokio::test]
#[ignore = "Requires remote GPU server with Ollama gemma3:12b running. owner: test-engineer; expiry: 2026-12-18; run: cargo nextest run --test memory_compaction_test -E 'test(compaction_slice_100_turns_against_a_remote_ollama_server)' -- --ignored"]
async fn compaction_slice_100_turns_against_a_remote_ollama_server() {
    tokio::time::timeout(std::time::Duration::from_secs(600), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;

        {
            let mut settings = state.settings.write().unwrap();
            settings.llm.active = vox_core::config::ActiveSelection {
                category: "server".to_string(),
                provider: Some("ollama".to_string()),
                model: REMOTE_OLLAMA_MODEL.to_string(),
            };
            settings.providers.llm.servers = vec![LlmCustomServer {
                id: "ollama-server".to_string(),
                name: "Ollama".to_string(),
                url: REMOTE_OLLAMA_URL.to_string(),
                model: REMOTE_OLLAMA_MODEL.to_string(),
                protocol: "ollama".to_string(),
                api_key: None,
            }];
        }

        let session_id = 9101;
        let turns = load_dataset(100);
        assert_eq!(turns.len(), 100, "Must seed exactly 100 turns from dataset");
        let conn = state.db.connect().unwrap();
        seed_turns(&conn, session_id, &turns).await;
        state.pipeline.set_state(InteractionState::Ready);

        let cancel = CancellationToken::new();
        let summary = CompactionCoordinator::run_compaction_slice(
            &state,
            session_id,
            "manual",
            Some(&cancel),
        )
        .await
        .expect("run_compaction_slice must succeed")
        .expect("Must return compaction summary");

        assert_eq!(summary.from_turn_id, 1);
        assert_eq!(summary.to_turn_id, 100);
        assert!(
            summary.facts_enqueued > 0,
            "Expected facts extracted from 100 turns"
        );

        let run = fetch_latest_compaction_run(&conn, session_id)
            .await
            .unwrap()
            .expect("Compaction record must exist");
        assert_eq!(run.status, "completed");
        assert_eq!(run.from_turn_id, 1);
        assert_eq!(run.to_turn_id, 100);

        let parsed = parse_unified_compaction_json(&run.compaction_output)
            .expect("Must be valid 6-key JSON");
        let total_facts = parsed.personal.len()
            + parsed.objective.len()
            + parsed.workdone.len()
            + parsed.blocker.len()
            + parsed.next_step.len()
            + parsed.pitfall.len();
        assert!(total_facts > 0, "6-key schema must contain extracted facts");

        let mut q_rows = conn.query(
        "SELECT COUNT(*) FROM memory_ingestion_queue WHERE session_id = ? AND status = 'pending'",
        (session_id,),
    ).await.unwrap();
        let count: i64 = q_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(count as u32, summary.facts_enqueued);
    })
    .await
    .expect("compaction_slice_100_turns_against_a_remote_ollama_server timed out");
}
