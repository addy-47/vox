use super::*;

/// PURPOSE:  Deleting a project that still owns sessions must be refused;
///           cascading the delete would destroy the user's conversation
///           history without warning.
/// SCENARIO: Create a session under project `default`, then delete the
///           project.
/// ASSERTS:  `delete_project` returns an error.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Change the `sessions.project_id` foreign key to `ON DELETE
///           CASCADE` — the error assertion would fail.
#[tokio::test]
async fn project_delete_is_restricted_while_sessions_exist() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_restrict.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        create_session_with_id(&conn, 20201, Some("default"))
            .await
            .expect("Failed to create session");

        let delete_proj_res = delete_project(&conn, "default").await;
        assert!(
            delete_proj_res.is_err(),
            "delete_project must fail due to ON DELETE RESTRICT when child sessions exist"
        );
    })
    .await
    .expect("project_delete_is_restricted_while_sessions_exist timed out");
}

/// PURPOSE:  Deleting a session must delete its dependent rows; leaving
///           orphaned turns, notifications, compactions or tool calls behind
///           corrupts the history view.
/// SCENARIO: Populate a session with a turn, a notification, a compaction and
///           a tool call, then hard-delete the session.
/// ASSERTS:  All four child tables report zero rows for that session.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Change the `turns.session_id` foreign key to `ON DELETE SET
///           NULL` — the turn-count assertion would fail.
#[tokio::test]
async fn session_delete_cascades_to_its_child_rows() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_cascades.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("Failed migrations");

        let session_id = 20201i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");

        conn.execute(
            "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES \
             (?, 1, 'Question', 'Answer', 1000);",
            (session_id,),
        )
        .await
        .expect("Failed to insert turn");

        let notif = NewNotification {
            id: "notif_cascade_test".to_string(),
            group_key: format!("session:{}", session_id),
            category: "pipeline".to_string(),
            severity: Severity::Info,
            action_type: "receipt".to_string(),
            action_payload: "{}".to_string(),
            title: "Turn Finished".to_string(),
            message: "Turn completed".to_string(),
            status: "unread".to_string(),
            session_id: Some(session_id),
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &notif)
            .await
            .expect("Failed to insert notification");

        let session_compaction_id = record_compaction_start(&conn, session_id, "critical", 1, 1)
            .await
            .expect("Failed to record session-specific compaction");
        assert!(session_compaction_id > 0);

        conn.execute(
            "INSERT INTO session_tool_calls (id, session_id, turn_id, tool_name, arguments, result, is_error, duration_ms, created_at) \
             VALUES ('call_cascade_test', ?, 1, 'set_title', '{}', 'ok', 0, 5, 1000);",
            (session_id,),
        )
        .await
        .expect("Failed to insert tool call");

        delete_session(&conn, session_id, true, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to delete session");

        for (table, label) in [
            ("turns", "Turns must be deleted on session delete (CASCADE)"),
            (
                "notifications",
                "Notifications must be deleted on session delete (CASCADE)",
            ),
            (
                "session_compactions",
                "Compactions must be deleted on session delete (CASCADE)",
            ),
            (
                "session_tool_calls",
                "Tool calls must be deleted on session delete (CASCADE)",
            ),
        ] {
            let mut rows = conn
                .query(
                    &format!("SELECT COUNT(*) FROM {} WHERE session_id = ?;", table),
                    (session_id,),
                )
                .await
                .unwrap();
            let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
            assert_eq!(count, 0, "{}", label);
        }
    })
    .await
    .expect("session_delete_cascades_to_its_child_rows timed out");
}

/// PURPOSE:  A deleted session must not delete the facts it produced; the
///           facts are long-lived memory and their provenance is decoupled,
///           not destroyed.
/// SCENARIO: Insert a fact tied to a session, delete the session and read
///           the fact's `session_id` and vector count.
/// ASSERTS:  The fact survives with a NULL `session_id` and its vector row
///           is still present.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Change the `memory_facts.session_id` foreign key to `ON DELETE
///           CASCADE` — the survival assertion would fail.
#[tokio::test]
async fn session_delete_preserves_fact_and_its_vector() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_setnull.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let source_session_id = 20200i64;
        create_session_with_id(&conn, source_session_id, Some("default"))
            .await
            .expect("Failed to create source session");
        let compaction_id = record_compaction_start(&conn, source_session_id, "manual", 1, 1)
            .await
            .expect("Failed to record compaction");

        let session_id = 20201i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");

        let observation_id = "fact_cascade_20201".to_string();
        let observation_rec = ObservationRecord {
            id: observation_id.clone(),
            session_id: Some(session_id),
            compaction_id,
            observation_type: "objective".to_string(),
            text: "User is building integration tests".to_string(),
            status: "active".to_string(),
            created_at: 1000,
            updated_at: 1000,
        };
        insert_observation(&conn, &observation_rec)
            .await
            .expect("Failed to insert fact");

        insert_vector(
            &conn,
            &observation_id,
            "objective",
            "active",
            Some("default"),
            &vec![0.5f32; 384],
        )
        .await
        .expect("Failed to insert vector");

        delete_session(&conn, session_id, true, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to delete session");

        let mut fact_rows = conn
            .query(
                "SELECT session_id FROM memory_facts WHERE id = ?;",
                (observation_id.clone(),),
            )
            .await
            .unwrap();
        let row = fact_rows
            .next()
            .await
            .unwrap()
            .expect("Fact must survive session deletion");
        let fact_session: Option<i64> = row.get(0).unwrap();
        assert!(
            fact_session.is_none(),
            "Fact session_id must be SET NULL upon session deletion to preserve history"
        );

        let mut vec_rows = conn
            .query(
                "SELECT COUNT(*) FROM memory_facts_vectors WHERE fact_id = ?;",
                (observation_id,),
            )
            .await
            .unwrap();
        let vec_count: i64 = vec_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(vec_count, 1, "Vector must still exist while fact exists");
    })
    .await
    .expect("session_delete_preserves_fact_and_its_vector timed out");
}

/// PURPOSE:  Deleting a fact must delete its embedding; an orphan vector
///           pollutes the similarity search with a fact that no longer
///           exists.
/// SCENARIO: Insert a fact and its vector, delete the fact and count the
///           remaining vector rows.
/// ASSERTS:  Zero vector rows remain for that fact.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Change the `memory_facts_vectors.fact_id` foreign key to `ON
///           DELETE SET NULL` — the zero-count assertion would fail.
#[tokio::test]
async fn fact_delete_cascades_to_its_vector() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_fact_cascade.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let source_session_id = 20200i64;
        create_session_with_id(&conn, source_session_id, Some("default"))
            .await
            .expect("Failed to create source session");
        let compaction_id = record_compaction_start(&conn, source_session_id, "manual", 1, 1)
            .await
            .expect("Failed to record compaction");

        let observation_id = "fact_cascade_20201".to_string();
        insert_observation(
            &conn,
            &ObservationRecord {
                id: observation_id.clone(),
                session_id: Some(source_session_id),
                compaction_id,
                observation_type: "objective".to_string(),
                text: "User is building integration tests".to_string(),
                status: "active".to_string(),
                created_at: 1000,
                updated_at: 1000,
            },
        )
        .await
        .expect("Failed to insert fact");

        insert_vector(
            &conn,
            &observation_id,
            "objective",
            "active",
            Some("default"),
            &vec![0.5f32; 384],
        )
        .await
        .expect("Failed to insert vector");

        conn.execute(
            "DELETE FROM memory_facts WHERE id = ?;",
            (observation_id.clone(),),
        )
        .await
        .expect("Failed to delete fact");

        let mut vec_after = conn
            .query(
                "SELECT COUNT(*) FROM memory_facts_vectors WHERE fact_id = ?;",
                (observation_id,),
            )
            .await
            .unwrap();
        let vec_count_after: i64 = vec_after.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            vec_count_after, 0,
            "Vector must be deleted on fact delete (CASCADE)"
        );
    })
    .await
    .expect("fact_delete_cascades_to_its_vector timed out");
}

/// PURPOSE:  Catch orphaned rows in `session_steps` or `session_tool_calls` when a parent session is hard-deleted (`RULE-DB-10`).
/// SCENARIO: Persist a session with 1 turn, 2 `session_steps`, and 3 `session_tool_calls`, then execute hard session deletion.
/// ASSERTS:  `SELECT COUNT(*) FROM session_steps WHERE session_id = ?` is 0, and `SELECT COUNT(*) FROM session_tool_calls WHERE session_id = ?` is 0.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `persistence/schema.rs`, omit `ON DELETE CASCADE` from `session_steps.session_id` or `session_tool_calls.step_id`.
#[tokio::test]
async fn session_hard_delete_cascades_to_session_steps_and_session_tool_calls() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("test_cascade.db");

        let db = VoxDb::open(&db_path).await.expect("open db");
        let conn = db.connect().expect("connect");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("migrations");

        let session_id = 999222i64;
        let now = 1700000000000i64;

        conn.execute(
            "INSERT INTO sessions (id, project_id, title, created_at, updated_at) VALUES (?, 'default', 'Test Cascade', ?, ?);",
            (session_id, now, now),
        )
        .await
        .expect("insert session");

        conn.execute(
            "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES (?, 1, 'Hello', 'World', ?);",
            (session_id, now),
        )
        .await
        .expect("insert turn");

        // Insert 2 session_steps
        conn.execute(
            "INSERT INTO session_steps (id, session_id, turn_id, step_index, content, tool_count, duration_ms, created_at)
             VALUES ('step-cas-0', ?, 1, 0, 'Preamble', 2, 100, ?);",
            (session_id, now),
        )
        .await
        .expect("insert step 0");

        conn.execute(
            "INSERT INTO session_steps (id, session_id, turn_id, step_index, content, tool_count, duration_ms, created_at)
             VALUES ('step-cas-1', ?, 1, 1, NULL, 1, 50, ?);",
            (session_id, now),
        )
        .await
        .expect("insert step 1");

        // Insert 3 session_tool_calls referencing session_steps
        conn.execute(
            "INSERT INTO session_tool_calls (id, session_id, turn_id, step_id, step_index, tool_name, arguments, result, is_error, duration_ms, created_at)
             VALUES ('tc-1', ?, 1, 'step-cas-0', 0, 'search_memory', '{}', 'ok', 0, 40, ?);",
            (session_id, now),
        )
        .await
        .expect("insert tc 1");

        conn.execute(
            "INSERT INTO session_tool_calls (id, session_id, turn_id, step_id, step_index, tool_name, arguments, result, is_error, duration_ms, created_at)
             VALUES ('tc-2', ?, 1, 'step-cas-0', 0, 'web_search', '{}', 'ok', 0, 50, ?);",
            (session_id, now),
        )
        .await
        .expect("insert tc 2");

        conn.execute(
            "INSERT INTO session_tool_calls (id, session_id, turn_id, step_id, step_index, tool_name, arguments, result, is_error, duration_ms, created_at)
             VALUES ('tc-3', ?, 1, 'step-cas-1', 1, 'set_title', '{}', 'ok', 0, 30, ?);",
            (session_id, now),
        )
        .await
        .expect("insert tc 3");

        // Delete session (hard delete)
        delete_session(&conn, session_id, true, &common::paths::resolve_env_paths()).await.expect("delete_session");

        // Assert session_steps rows are 0
        let mut step_rows = conn
            .query("SELECT COUNT(*) FROM session_steps WHERE session_id = ?;", (session_id,))
            .await
            .expect("query session_steps count");
        let step_count: i64 = step_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(step_count, 0, "session_steps rows must cascade delete with session");

        // Assert session_tool_calls rows are 0
        let mut tc_rows = conn
            .query("SELECT COUNT(*) FROM session_tool_calls WHERE session_id = ?;", (session_id,))
            .await
            .expect("query session_tool_calls count");
        let tc_count: i64 = tc_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(tc_count, 0, "session_tool_calls rows must cascade delete with session");
    })
    .await
    .expect("session_hard_delete_cascades_to_session_steps_and_session_tool_calls timed out");
}

/// PURPOSE:  Catch disk space leaks in tool output cache when sessions are deleted or orphaned on disk.
/// SCENARIO: Create spillover files under paths::session_tool_outputs_dir(session_a) and paths::session_tool_outputs_dir(orphan_b); call delete_session(&conn, session_a, true) and run_startup_sweeps(&conn).
/// ASSERTS:  Both directories no longer exist on disk.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In delete_session (sessions.rs), omit the remove_dir_all call.
#[tokio::test]
async fn session_deletion_and_startup_sweep_purge_tier4_tool_output_cache_directories() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_cache_purge.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to execute schema migrations");

        let session_a = 28001i64;
        let orphan_b = 28002i64;

        create_session_with_id(&conn, session_a, None)
            .await
            .expect("Failed to create session_a");
        // orphan_b is deliberately NOT created in db to simulate orphaned session folder

        let dir_a = _paths.paths().session_tool_outputs_dir(session_a);
        let dir_b = _paths.paths().session_tool_outputs_dir(orphan_b);

        std::fs::create_dir_all(&dir_a).expect("create dir_a");
        std::fs::write(dir_a.join("call_a.txt"), "spillover output for session_a")
            .expect("write file a");

        std::fs::create_dir_all(&dir_b).expect("create dir_b");
        std::fs::write(dir_b.join("call_b.txt"), "spillover output for orphan_b")
            .expect("write file b");

        assert!(dir_a.exists(), "dir_a must exist on disk before deletion");
        assert!(
            dir_b.exists(),
            "dir_b must exist on disk before startup sweep"
        );

        // 1. Delete session_a
        delete_session(&conn, session_a, true, &_paths.paths())
            .await
            .expect("Failed to hard delete session_a");

        assert!(
            !dir_a.exists(),
            "session_tool_outputs_dir for session_a must be purged upon delete_session"
        );

        // 2. Spawn persistence worker to run startup sweeps on boot
        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let private_mode = Arc::new(AtomicBool::new(false));

        let persist_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            _paths.paths(),
            Arc::new(db),
            is_healthy,
            rate,
            private_mode,
        );

        let _ = persist_tx.send(PersistenceEvent::Shutdown);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && dir_b.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            !dir_b.exists(),
            "orphaned tool outputs directory orphan_b must be purged by startup sweeps"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 13: Domain 5 — Background Tasks & Session Tasks Lifecycle Persistence
// ============================================================================

/// PURPOSE:  Catch zero-turn cleanup deleting artifact-only sessions (cascading their rows and orphaning Brain files) or an artifact insert that skips its session parent.
/// SCENARIO: An old session with one artifact and no turns runs through `cleanup_zero_turn_sessions`; a second artifact targets a session id that does not exist.
/// ASSERTS:  The artifact-only session and its artifact row survive cleanup; the missing session is created by `insert_artifact` and the artifact is stored.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   (Wiring) drop the `session_artifacts` exclusion from the cleanup SQL; (Behavioral) remove `ensure_session_exists` from `insert_artifact`.
#[tokio::test]
async fn artifact_only_sessions_survive_zero_turn_cleanup_and_artifacts_ensure_their_session() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db = VoxDb::open(dir.path().join("test_artifact_guard.db"))
            .await
            .expect("open db");
        let conn = db.connect().expect("connect db");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("run migrations");

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let old = now - 120_000;
        let artifact_only_session = 93_001i64;
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
            (artifact_only_session, old, old),
        )
        .await
        .expect("seed artifact-only session");

        let kept = SessionArtifactSummary {
            artifact_id: "artifact-keep".to_string(),
            session_id: artifact_only_session,
            turn_id: 1,
            call_id: None,
            title: "Keep".to_string(),
            kind: "report".to_string(),
            filename: "artifact-keep.md".to_string(),
            version: 1,
            byte_size: 10,
            created_at: old,
            updated_at: old,
        };
        insert_artifact(&conn, &kept).await.expect("insert artifact");

        let orphan_session = 93_002i64;
        let orphan = SessionArtifactSummary {
            artifact_id: "artifact-orphan".to_string(),
            session_id: orphan_session,
            ..kept.clone()
        };
        insert_artifact(&conn, &orphan)
            .await
            .expect("insert_artifact must ensure the session parent");

        let mut rows = conn
            .query("SELECT COUNT(*) FROM sessions WHERE id = ?;", (orphan_session,))
            .await
            .expect("query orphan session");
        let orphan_rows: i64 = rows
            .next()
            .await
            .expect("read orphan row")
            .expect("orphan count row")
            .get(0)
            .expect("orphan count");
        assert_eq!(orphan_rows, 1, "insert_artifact must create its session row");

        cleanup_zero_turn_sessions(&conn).await.expect("cleanup");

        let mut rows = conn
            .query("SELECT COUNT(*) FROM sessions WHERE id = ?;", (artifact_only_session,))
            .await
            .expect("query surviving session");
        let surviving: i64 = rows
            .next()
            .await
            .expect("read surviving row")
            .expect("surviving count row")
            .get(0)
            .expect("surviving count");
        assert_eq!(
            surviving, 1,
            "artifact-only sessions must not be deleted by zero-turn cleanup"
        );

        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM session_artifacts WHERE artifact_id = ?;",
                ("artifact-keep",),
            )
            .await
            .expect("query surviving artifact");
        let artifacts: i64 = rows
            .next()
            .await
            .expect("read artifact row")
            .expect("artifact count row")
            .get(0)
            .expect("artifact count");
        assert_eq!(artifacts, 1, "the artifact row must not cascade away");
    })
    .await
    .expect("test timed out");
}
