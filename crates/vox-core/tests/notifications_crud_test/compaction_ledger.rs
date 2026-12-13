use super::*;

/// PURPOSE:  A second notification for the same entity must roll up into the
///           existing card; inserting a duplicate floods the drawer with the
///           same task.
/// SCENARIO: Dispatch two interactive notifications with the same group key
///           and different content, then list the active records.
/// ASSERTS:  The second dispatch returns the first notification's ID, there
///           is still exactly one active record, and its message and metadata
///           carry the newest content.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Always insert a new row in `notify` for a group key — the
///           active-count assertion would fail.
#[tokio::test]
async fn group_key_rollup_updates_existing_notification_in_place() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let group_key = "session_compaction:18401";

        let params_1 = NotificationParams {
            group_key: Some(group_key),
            category: NotificationCategory::SessionCompaction,
            severity: Severity::Info,
            impact: None,
            action: Action::Interactive(ActionPayload::CompactSession { session_id: 18401 }),
            title: "Session #18401 Needs Compaction",
            message: "Session has 5 uncompacted turns",
            session_id: Some(18401),
            metadata: Some("{\"uncompacted_turns\": 5, \"resolution\": \"pending\"}"),
            duration_ms: None,
        };

        let id_1 = notify(&state.event_sink, &state.alert_sink, &state.db, params_1)
            .await
            .expect("Initial notify must succeed")
            .expect("Must return notification ID for interactive action");

        let active_1 = fetch_active_notifications(&conn)
            .await
            .expect("Query failed");
        assert_eq!(
            active_1.len(),
            1,
            "Must have exactly 1 active notification after first dispatch"
        );
        assert_eq!(active_1[0].id, id_1);
        assert_eq!(active_1[0].message, "Session has 5 uncompacted turns");

        let params_2 = NotificationParams {
            group_key: Some(group_key),
            category: NotificationCategory::SessionCompaction,
            severity: Severity::Warning,
            impact: None,
            action: Action::Interactive(ActionPayload::CompactSession { session_id: 18401 }),
            title: "Session #18401 Needs Compaction",
            message: "Session has 12 uncompacted turns (high memory)",
            session_id: Some(18401),
            metadata: Some("{\"uncompacted_turns\": 12, \"resolution\": \"pending\"}"),
            duration_ms: None,
        };

        let id_2 = notify(&state.event_sink, &state.alert_sink, &state.db, params_2)
            .await
            .expect("Second notify must succeed")
            .expect("Must return notification ID");

        assert_eq!(
            id_2, id_1,
            "Group-key rollup must return the existing notification ID"
        );

        let active_2 = fetch_active_notifications(&conn)
            .await
            .expect("Query failed");
        assert_eq!(
            active_2.len(),
            1,
            "Group-key rollup failed: duplicate notification row was inserted instead of in-place update"
        );
        assert_eq!(active_2[0].id, id_1);
        assert_eq!(
            active_2[0].message,
            "Session has 12 uncompacted turns (high memory)",
            "Notification message must be updated to newest content"
        );
        assert!(active_2[0].metadata.contains("\"uncompacted_turns\": 12"));
    })
    .await
    .expect("group_key_rollup_updates_existing_notification_in_place timed out");
}

/// PURPOSE:  The compaction ledger must list sessions that still have
///           uncompacted turns; an empty list means the user never gets the
///           "this session needs compaction" card.
/// SCENARIO: Create a session with three turns and query the uncompacted
///           sessions and the pending compaction turns.
/// ASSERTS:  The session is listed with turn count 3 and last compacted turn
///           id 0, and three turns are pending for compaction.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Return an empty list from `fetch_uncompacted_sessions` — the
///           listing assertion would fail.
#[tokio::test]
async fn compaction_ledger_lists_uncompacted_session_and_its_turns() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let session_id = 18201i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to insert session");

        conn.execute(
            "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES \
             (?, 1, 'Hello', 'Hi there', 1001), \
             (?, 2, 'My name is Alice', 'Nice to meet you Alice', 1002), \
             (?, 3, 'I love Rust', 'Rust is awesome', 1003)",
            (session_id, session_id, session_id),
        )
        .await
        .expect("Failed to insert turns");

        let uncompacted = fetch_uncompacted_sessions(&conn)
            .await
            .expect("Failed to fetch uncompacted");
        assert_eq!(uncompacted.len(), 1);
        assert_eq!(uncompacted[0].session_id, session_id);
        assert_eq!(uncompacted[0].turn_count, 3);
        assert_eq!(uncompacted[0].last_compacted_turn_id, 0);

        let turns = fetch_turns_for_compaction(&conn, session_id, 0, u32::MAX)
            .await
            .expect("Failed to fetch turns");
        assert_eq!(turns.len(), 3);
    })
    .await
    .expect("compaction_ledger_lists_uncompacted_session_and_its_turns timed out");
}

/// PURPOSE:  After a compaction is committed the session must leave the
///           uncompacted list; otherwise the app nags the user about a
///           session it already compacted.
/// SCENARIO: Record a compaction run for the session, commit its facts, then
///           re-query the uncompacted sessions.
/// ASSERTS:  Two facts are committed and the session is no longer listed.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Do not advance the compaction watermark in
///           `commit_compaction_results` — the empty-list assertion would
///           fail.
#[tokio::test]
async fn committed_compaction_removes_session_from_uncompacted_list() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let session_id = 18201i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to insert session");

        conn.execute(
            "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES \
             (?, 1, 'Hello', 'Hi there', 1001), \
             (?, 2, 'My name is Alice', 'Nice to meet you Alice', 1002), \
             (?, 3, 'I love Rust', 'Rust is awesome', 1003)",
            (session_id, session_id, session_id),
        )
        .await
        .expect("Failed to insert turns");

        let run_id = record_compaction_start(&conn, session_id, "manual", 1, 3)
            .await
            .expect("Failed to record start");
        assert!(run_id > 0);

        let mut facts = HashMap::new();
        facts.insert(
            "personal".to_string(),
            vec![
                "User's name is Alice".to_string(),
                "User loves Rust".to_string(),
            ],
        );

        let committed_count = commit_compaction_results(
            &conn,
            run_id,
            &session_id.to_string(),
            "Conversation about user name and programming language preference.",
            facts,
            true,
        )
        .await
        .expect("Failed to commit compaction results");
        assert_eq!(committed_count, 2);

        let uncompacted_after = fetch_uncompacted_sessions(&conn)
            .await
            .expect("Failed to fetch uncompacted");
        assert!(
            uncompacted_after.is_empty(),
            "Session should now be fully compacted"
        );
    })
    .await
    .expect("committed_compaction_removes_session_from_uncompacted_list timed out");
}

/// PURPOSE:  A failed compaction must be recorded with its error message; a
///           run that is silently dropped hides the reason the user's
///           session never compacts.
/// SCENARIO: Record a compaction run, finish it with status `failed` and an
///           error message, then read the latest run.
/// ASSERTS:  The latest run has status `failed` and the recorded error
///           message.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Drop the `error_msg` write in `record_compaction_finish` — the
///           error-message assertion would fail.
#[tokio::test]
async fn failed_compaction_run_records_its_error_message() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let session_id = 18202i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to insert session");

        let fail_run_id = record_compaction_start(&conn, session_id, "manual", 4, 5)
            .await
            .expect("Failed to record start");
        record_compaction_finish(&conn, fail_run_id, "", "failed", Some("LLM timed out"))
            .await
            .expect("Failed to record finish");

        let latest = fetch_latest_compaction_run(&conn, session_id)
            .await
            .expect("Failed to fetch latest")
            .expect("Expected latest run");
        assert_eq!(latest.status, "failed");
        assert_eq!(latest.error_msg.as_deref(), Some("LLM timed out"));
    })
    .await
    .expect("failed_compaction_run_records_its_error_message timed out");
}

/// PURPOSE:  Executing a notification action must resolve the card in place
///           and describe the retry; a card that stays `pending` makes the
///           user believe the action never ran.
/// SCENARIO: Create a retry card, execute the action through the production
///           entry seam, then read the record back.
/// ASSERTS:  The metadata resolution becomes `resolved` and the message names
///           the retried operation.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the in-place resolution in `execute_notification_action` —
///           the metadata assertion would fail.
#[tokio::test]
async fn retry_action_execution_resolves_the_card_in_place() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let notif_id = "notif_retry_18501";
        let retry_notif = NewNotification {
            id: notif_id.to_string(),
            group_key: "model_load:failed".to_string(),
            category: "models".to_string(),
            severity: Severity::Warning,
            action_type: "interactive".to_string(),
            action_payload: serde_json::to_string(&ActionPayload::Retry {
                operation: "load_model".to_string(),
                resource_id: Some("qwen_gguf".to_string()),
            })
            .unwrap(),
            title: "Model Load Failed".to_string(),
            message: "Failed to allocate memory for Qwen GGUF".to_string(),
            status: "unread".to_string(),
            session_id: None,
            metadata: "{\"resolution\": \"pending\"}".to_string(),
        };

        create_notification(&conn, &retry_notif)
            .await
            .expect("Failed to create retry notification");

        let before = fetch_notification_by_id(&conn, notif_id)
            .await
            .expect("Query failed")
            .expect("Notification must exist");
        assert!(before.metadata.contains("\"resolution\": \"pending\""));

        execute_notification_action(&state, notif_id)
            .await
            .expect("execute_notification_action must succeed");

        let after = fetch_notification_by_id(&conn, notif_id)
            .await
            .expect("Query failed")
            .expect("Notification must exist");

        assert!(
            after.metadata.contains("\"resolution\":\"resolved\""),
            "Action execution must mark resolution as 'resolved' in metadata, got: {}",
            after.metadata
        );
        assert!(
            after.message.contains("Retried operation: load_model"),
            "Action execution must update notification message, got: {}",
            after.message
        );
    })
    .await
    .expect("retry_action_execution_resolves_the_card_in_place timed out");
}
