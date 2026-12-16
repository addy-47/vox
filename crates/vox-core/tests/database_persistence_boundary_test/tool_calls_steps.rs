use super::*;

/// PURPOSE:  The tool-call table must carry the indexes the history view
///           queries; without them the drawer loads every tool call in the
///           database.
/// SCENARIO: Run the migrations and list the indexes on `session_tool_calls`.
/// ASSERTS:  `idx_tool_calls_session_turn` and `idx_tool_calls_created` both
///           exist.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Drop `idx_tool_calls_created` from the migration — the index
///           assertion would fail.
#[tokio::test]
async fn tool_call_indexes_exist_on_session_tool_calls() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_tool_call_indexes.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("Failed to run migrations");

        let mut idx_rows = conn
            .query(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'session_tool_calls';",
                (),
            )
            .await
            .expect("Failed to query indexes");

        let mut indexes = Vec::new();
        while let Ok(Some(row)) = idx_rows.next().await {
            let name: String = row.get(0).unwrap();
            indexes.push(name);
        }
        assert!(
            indexes.contains(&"idx_tool_calls_session_turn".to_string()),
            "Index idx_tool_calls_session_turn must exist"
        );
        assert!(
            indexes.contains(&"idx_tool_calls_created".to_string()),
            "Index idx_tool_calls_created must exist"
        );
    })
    .await
    .expect("tool_call_indexes_exist_on_session_tool_calls timed out");
}

/// PURPOSE:  A tool call for a session the database does not know yet must
///           still be stored; losing the record means the agent's actions
///           vanish from the history.
/// SCENARIO: Send a `ToolCallExecuted` event for an unregistered session id
///           and read the row back.
/// ASSERTS:  The row exists with the tool name, kind and duration that were
///           sent.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Remove the self-healing parent insert from the persistence
///           worker — the row would never appear.
#[tokio::test]
async fn tool_call_event_self_heals_a_missing_session() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_tool_calls.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to run migrations");

        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let is_private = Arc::new(AtomicBool::new(false));

        let persist_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            common::paths::resolve_env_paths(),
            Arc::new(db),
            is_healthy,
            rate,
            Arc::clone(&is_private),
        );

        let orphan_sid = 999111222i64;
        let call_id = "call_test_123".to_string();
        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: call_id.clone(),
                session_id: orphan_sid,
                turn_id: 1,
                step_id: None,
                step_index: 0,
                tool_name: "set_title".to_string(),
                arguments: serde_json::json!({
                    "title": "Self Healing Session"
                }),
                result: "Session title updated".to_string(),
                is_error: false,
                duration_ms: 45,
                truncated: false,
                spillover_path: None,
                created_at: 1700000000100,
            })
            .expect("Failed to send ToolCallExecuted");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut tool_call_found = false;
        while std::time::Instant::now() < deadline {
            let mut rows = conn
                .query(
                    "SELECT tool_name, duration_ms FROM session_tool_calls WHERE id = ?;",
                    (call_id.clone(),),
                )
                .await
                .expect("Failed to query session_tool_calls");

            if let Ok(Some(row)) = rows.next().await {
                let name: String = row.get(0).unwrap();
                let dur: i64 = row.get(1).unwrap();
                assert_eq!(name, "set_title");
                assert_eq!(dur, 45);
                tool_call_found = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            tool_call_found,
            "session_tool_calls record must be inserted with self-healed session"
        );
    })
    .await
    .expect("tool_call_event_self_heals_a_missing_session timed out");
}

/// PURPOSE:  In private mode nothing about the user may reach the database;
///           a stored tool call leaks the conversation contents on disk.
/// SCENARIO: Enable private mode, send a tool call, then send a second
///           public tool call and wait for it to appear — because the worker
///           processes its channel in order, the private event has been
///           handled by then.
/// ASSERTS:  The private tool call has zero rows while the public one is
///           stored.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Ignore the private-mode flag in the persistence worker — the
///           zero-count assertion would fail.
#[tokio::test]
async fn tool_call_is_not_persisted_in_private_mode() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_tool_calls_private.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to run migrations");

        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let is_private = Arc::new(AtomicBool::new(false));

        let persist_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            common::paths::resolve_env_paths(),
            Arc::new(db),
            is_healthy,
            rate,
            Arc::clone(&is_private),
        );

        let orphan_sid = 999111222i64;

        // 1. A public tool call proves the worker is alive and the table works.
        let public_call_id = "call_public_001".to_string();
        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: public_call_id.clone(),
                session_id: orphan_sid,
                turn_id: 1,
                step_id: None,
                step_index: 0,
                tool_name: "set_title".to_string(),
                arguments: serde_json::json!({ "title": "Public" }),
                result: "ok".to_string(),
                is_error: false,
                duration_ms: 10,
                truncated: false,
                spillover_path: None,
                created_at: 1700000000000,
            })
            .expect("Failed to send public ToolCallExecuted");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut public_found = false;
        while std::time::Instant::now() < deadline {
            let mut rows = conn
                .query(
                    "SELECT COUNT(*) FROM session_tool_calls WHERE id = ?;",
                    (public_call_id.clone(),),
                )
                .await
                .expect("Failed to query session_tool_calls");
            let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
            if count > 0 {
                public_found = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            public_found,
            "the public tool call must be stored — otherwise the test proves nothing"
        );

        // 2. Private mode on: the next tool call must not be written.
        //
        //    Quiescence mechanism: the worker's own acknowledgement. When the
        //    persistence worker consumes an event in private mode it logs
        //    "Private Mode active: skipping tool call record". Waiting for
        //    that line proves the worker has handled the private event, so
        //    the absence assertion below is not a race against the worker.
        common::log_capture::install();
        let _ = common::log_capture::take();

        is_private.store(true, Ordering::Relaxed);
        let private_call_id = "call_private_456".to_string();
        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: private_call_id.clone(),
                session_id: orphan_sid,
                turn_id: 2,
                step_id: None,
                step_index: 0,
                tool_name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "secret" }),
                result: "None".to_string(),
                is_error: false,
                duration_ms: 20,
                truncated: false,
                spillover_path: None,
                created_at: 1700000000200,
            })
            .expect("Failed to send private ToolCallExecuted");

        let ack_deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut captured = String::new();
        loop {
            captured.push_str(&common::log_capture::take_text());
            if captured.contains("skipping tool call record") {
                break;
            }
            assert!(
                std::time::Instant::now() < ack_deadline,
                "the persistence worker never acknowledged the private event; captured log:\n{}",
                captured
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM session_tool_calls WHERE id = ?;",
                (private_call_id,),
            )
            .await
            .expect("Query failed");
        let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            count, 0,
            "Tool call record must NOT be inserted into SQLite when private mode is active"
        );
    })
    .await
    .expect("tool_call_is_not_persisted_in_private_mode timed out");
}

// ============================================================================
// Subtest 12: Paired Devices Schema & Storage Constraints
// ============================================================================

/// PURPOSE:  Catch foreign key constraint failures (`step_id REFERENCES session_steps(id)`) or missing step trajectories in Turso DB during multi-step tool execution.
/// SCENARIO: Execute a 2-step turn through `PersistenceWorker` where Step 0 runs 2 tools (`search_memory`, `web_search`) with preamble "Checking notes." and Step 1 runs 1 tool (`set_title`).
/// ASSERTS:  `session_steps` contains 2 rows for `(session_id, turn_id)` with `step_index = 0` (`tool_count = 2`, `preamble_text = "Checking notes."`) and `step_index = 1` (`tool_count = 1`); `session_tool_calls` contains 3 rows whose `step_id` foreign keys match the respective `session_steps.id` rows.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `step6_execute_tool_batch` (`steps.rs`), dispatch `PersistenceEvent::ToolCallExecuted` before `PersistenceEvent::StepCompleted` so the foreign key lookup fails.
#[tokio::test]
async fn multi_step_turn_persists_session_steps_and_foreign_key_linked_tool_calls() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("test_steps.db");

        let db = VoxDb::open(&db_path).await.expect("open db");
        let conn = db.connect().expect("connect");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("migrations");

        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let is_private = Arc::new(AtomicBool::new(false));

        let persist_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            common::paths::resolve_env_paths(),
            Arc::new(db),
            is_healthy,
            rate,
            Arc::clone(&is_private),
        );

        let session_id = 888001i64;
        let turn_id = 1u32;
        let step0_id = "step-0-uuid".to_string();
        let step1_id = "step-1-uuid".to_string();

        let now = 1700000000000u64;
        persist_tx
            .send(PersistenceEvent::SessionStarted {
                session_id,
                timestamp_ms: now,
            })
            .expect("SessionStarted");

        // Step 0: 2 tools (search_memory, web_search), preamble "Checking notes."
        persist_tx
            .send(PersistenceEvent::StepCompleted {
                id: step0_id.clone(),
                session_id,
                turn_id,
                step_index: 0,
                content: Some("Checking notes.".to_string()),
                tool_count: 2,
                duration_ms: Some(120),
                prompt_tokens: None,
                completion_tokens: None,
                guardrail_strike: 0,
                created_at: now + 10,
            })
            .expect("StepCompleted 0");

        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: "call-search-0".to_string(),
                session_id,
                turn_id,
                step_id: Some(step0_id.clone()),
                step_index: 0,
                tool_name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "notes" }),
                result: "Found note".to_string(),
                is_error: false,
                duration_ms: 50,
                truncated: false,
                spillover_path: None,
                created_at: now + 20,
            })
            .expect("ToolCallExecuted 0a");

        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: "call-web-0".to_string(),
                session_id,
                turn_id,
                step_id: Some(step0_id.clone()),
                step_index: 0,
                tool_name: "web_search".to_string(),
                arguments: serde_json::json!({ "query": "current status" }),
                result: "Web result".to_string(),
                is_error: false,
                duration_ms: 60,
                truncated: false,
                spillover_path: None,
                created_at: now + 30,
            })
            .expect("ToolCallExecuted 0b");

        // Step 1: 1 tool (set_title)
        persist_tx
            .send(PersistenceEvent::StepCompleted {
                id: step1_id.clone(),
                session_id,
                turn_id,
                step_index: 1,
                content: None,
                tool_count: 1,
                duration_ms: Some(40),
                prompt_tokens: None,
                completion_tokens: None,
                guardrail_strike: 0,
                created_at: now + 100,
            })
            .expect("StepCompleted 1");

        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: "call-title-1".to_string(),
                session_id,
                turn_id,
                step_id: Some(step1_id.clone()),
                step_index: 1,
                tool_name: "set_title".to_string(),
                arguments: serde_json::json!({ "title": "New Title" }),
                result: "Title updated".to_string(),
                is_error: false,
                duration_ms: 35,
                truncated: false,
                spillover_path: None,
                created_at: now + 110,
            })
            .expect("ToolCallExecuted 1");

        // Quiescence: wait until worker has processed all events
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut steps_persisted = false;
        while std::time::Instant::now() < deadline {
            if let Ok(mut rows) = conn
                .query(
                    "SELECT COUNT(*) FROM session_steps WHERE session_id = ? AND turn_id = ?;",
                    (session_id, turn_id),
                )
                .await
            {
                if let Ok(Some(row)) = rows.next().await {
                    let count: i64 = row.get(0).unwrap_or(0);
                    if count == 2 {
                        steps_persisted = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            steps_persisted,
            "session_steps must contain 2 rows for session {} turn {}",
            session_id, turn_id
        );

        // Verify Step 0 details
        let mut s0_rows = conn
            .query(
                "SELECT tool_count, content FROM session_steps WHERE id = ?;",
                (step0_id.clone(),),
            )
            .await
            .expect("query step 0");
        let s0_row = s0_rows.next().await.unwrap().expect("step 0 row");
        let s0_tool_count: i64 = s0_row.get(0).unwrap();
        let s0_content: Option<String> = s0_row.get(1).unwrap();
        assert_eq!(s0_tool_count, 2);
        assert_eq!(s0_content.as_deref(), Some("Checking notes."));

        // Verify Step 1 details
        let mut s1_rows = conn
            .query(
                "SELECT tool_count, content FROM session_steps WHERE id = ?;",
                (step1_id.clone(),),
            )
            .await
            .expect("query step 1");
        let s1_row = s1_rows.next().await.unwrap().expect("step 1 row");
        let s1_tool_count: i64 = s1_row.get(0).unwrap();
        assert_eq!(s1_tool_count, 1);

        // Verify session_tool_calls links to session_steps.id
        let mut tc_rows = conn
            .query(
                "SELECT step_id FROM session_tool_calls WHERE session_id = ? ORDER BY created_at ASC;",
                (session_id,),
            )
            .await
            .expect("query tool calls");
        let mut linked_step_ids = Vec::new();
        while let Ok(Some(row)) = tc_rows.next().await {
            let sid: Option<String> = row.get(0).unwrap();
            linked_step_ids.push(sid);
        }
        assert_eq!(linked_step_ids.len(), 3);
        assert_eq!(linked_step_ids[0].as_deref(), Some(step0_id.as_str()));
        assert_eq!(linked_step_ids[1].as_deref(), Some(step0_id.as_str()));
        assert_eq!(linked_step_ids[2].as_deref(), Some(step1_id.as_str()));
    })
    .await
    .expect("multi_step_turn_persists_session_steps_and_foreign_key_linked_tool_calls timed out");
}
