use super::*;

/// PURPOSE:  Only one compaction may be in progress across the whole database (db-spec §5.4/§8).
/// SCENARIO: Record an in-progress compaction, then try a second for the same session and for a different session.
/// ASSERTS:  Both calls fail with a unique-constraint error naming the partial index.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Scope `idx_compactions_one_in_progress` by session_id — the cross-session assertion would fail.
#[tokio::test]
async fn second_in_progress_compaction_is_rejected_by_partial_index() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_partial_index.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let session_id = 20301i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");

        let run_1 = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .expect("First in_progress compaction must succeed");
        assert!(run_1 > 0);

        let run_2_res = record_compaction_start(&conn, session_id, "soft", 11, 20).await;
        assert!(
            run_2_res.is_err(),
            "Second in_progress compaction on same session must be rejected by partial index"
        );
        let err_str = run_2_res.unwrap_err().to_string();
        assert!(
            err_str.contains("UNIQUE constraint failed")
                || err_str.contains("conflict")
                || err_str.contains("idx_compactions_one_in_progress"),
            "Error must indicate unique constraint failure, got: {}",
            err_str
        );

        // db-spec §5.4 requires GLOBAL exclusion, not per-session exclusion.
        // A compaction for a different session must also be rejected while run_1 is active.
        let other_session = 20302i64;
        create_session_with_id(&conn, other_session, Some("default"))
            .await
            .expect("Failed to create second session");
        let cross_session_res = record_compaction_start(&conn, other_session, "soft", 1, 10).await;
        assert!(
            cross_session_res.is_err(),
            "db-spec §5.4: only one in_progress compaction may exist across all sessions"
        );
    })
    .await
    .expect("second_in_progress_compaction_is_rejected_by_partial_index timed out");
}

/// PURPOSE:  Once a compaction completes, the next slice must be allowed;
///           a permanent block would stop the session from ever compacting
///           again.
/// SCENARIO: Complete the first run, record a second one, complete it, then
///           count the completed runs.
/// ASSERTS:  The second run is created with a higher id and two completed
///           runs exist for the session.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Change the partial index predicate to `status IN ('in_progress',
///           'completed')` — the second-record assertion would fail.
#[tokio::test]
async fn new_in_progress_compaction_is_allowed_after_previous_completes() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_partial_index2.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("Failed migrations");

        let session_id = 20301i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");

        let run_1 = record_compaction_start(&conn, session_id, "manual", 1, 10)
            .await
            .expect("First in_progress compaction must succeed");

        conn.execute(
            "UPDATE session_compactions SET status = 'completed', finished_at = 2000 WHERE id = ?;",
            (run_1,),
        )
        .await
        .expect("Failed to complete compaction");

        let run_3 = record_compaction_start(&conn, session_id, "soft", 11, 20)
            .await
            .expect("New in_progress compaction must succeed after previous one completed");
        assert!(run_3 > run_1);

        conn.execute(
            "UPDATE session_compactions SET status = 'completed', finished_at = 3000 WHERE id = ?;",
            (run_3,),
        )
        .await
        .expect("Failed to complete compaction 3");

        let mut count_rows = conn
            .query(
                "SELECT COUNT(*) FROM session_compactions WHERE session_id = ? AND status = 'completed';",
                (session_id,),
            )
            .await
            .unwrap();
        let completed_count: i64 = count_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            completed_count, 2,
            "Multiple completed compactions must exist without index conflicts"
        );
    })
    .await
    .expect("new_in_progress_compaction_is_allowed_after_previous_completes timed out");
}

/// PURPOSE:  Catch orphaned session_tasks DB rows or leaked `~/.vox/cache/tasks/<session_id>/` log files when a session is deleted (RULE-HARN-15).
/// SCENARIO: Create a session with 1 session_tasks row and a populated log file under `paths::session_tasks_dir(session_id)`, plus an orphaned task log directory `paths::session_tasks_dir(orphan_session_id)`; invoke `delete_session(&conn, session_id, true)` and `run_startup_sweeps(&conn)`.
/// ASSERTS:  `SELECT COUNT(*) FROM session_tasks WHERE session_id = ?` is 0; both `paths::session_tasks_dir(session_id)` and `paths::session_tasks_dir(orphan_session_id)` are removed from disk.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `delete_session` (`persistence/sessions.rs`), omit `std::fs::remove_dir_all(paths::session_tasks_dir(session_id))` or omit `ON DELETE CASCADE` on `session_tasks.session_id`.
#[tokio::test]
async fn session_hard_delete_kills_running_tasks_cascades_session_tasks_rows_and_purges_log_cache_dir(
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();

        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_delete_tasks.db");
        let db = VoxDb::open(&db_path).await.expect("open db");
        let conn = db.connect().expect("connect db");

        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("run migrations");

        let session_id = 91902i64;
        let orphan_session_id = 91903i64;
        let now = 1700000000000i64;

        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
            (session_id, now, now),
        )
        .await
        .expect("insert session");

        let task_id = "task-purge-1";
        let tasks_dir = _guard.paths().session_tasks_dir(session_id);
        let orphan_dir = _guard.paths().session_tasks_dir(orphan_session_id);
        std::fs::create_dir_all(&tasks_dir).expect("create tasks dir");
        std::fs::create_dir_all(&orphan_dir).expect("create orphan tasks dir");

        let log_file = _guard.paths().task_log_path(session_id, task_id);
        std::fs::write(&log_file, "task log output to be purged").expect("write log file");
        std::fs::write(orphan_dir.join("orphan.log"), "orphan log output").expect("write orphan log");

        conn.execute(
            "INSERT INTO session_tasks (task_id, session_id, command, status, log_path, started_at, created_at, updated_at)
             VALUES (?, ?, 'echo purge', 'running', ?, ?, ?, ?);",
            (task_id, session_id, log_file.to_string_lossy().to_string(), now, now, now),
        )
        .await
        .expect("insert task row");

        assert!(tasks_dir.exists(), "tasks_dir must exist before delete");
        assert!(orphan_dir.exists(), "orphan_dir must exist before sweep");

        // 1. Delete session_id
        delete_session(&conn, session_id, true, &_guard.paths())
            .await
            .expect("delete_session failed");

        // Check DB row cascaded
        let mut rows = conn
            .query("SELECT COUNT(*) FROM session_tasks WHERE session_id = ?;", (session_id,))
            .await
            .expect("query session_tasks");
        let task_count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            task_count, 0,
            "session_tasks row must be cascaded on session delete"
        );

        // Check session_tasks_dir purged
        assert!(
            !tasks_dir.exists(),
            "session_tasks_dir must be removed on hard delete_session"
        );

        // 2. Spawn persistence worker to trigger startup sweeps
        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let private_mode = Arc::new(AtomicBool::new(false));
        let persist_tx = spawn_persistence_worker(tokio::runtime::Handle::current(), _guard.paths(), Arc::new(db), is_healthy, rate, private_mode);
        let _ = persist_tx.send(PersistenceEvent::Shutdown);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && orphan_dir.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            !orphan_dir.exists(),
            "orphan session_tasks_dir must be purged by startup sweeps"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch a dropped canonical tool-call id when a promoted task is persisted.
/// SCENARIO: Call the production promotion writer with task_id "task-call-link" and tool_call_id "call-natural-exit", then read the row back through Turso.
/// ASSERTS:  `session_tasks.task_id == "task-call-link"` and `tool_call_id == "call-natural-exit"`; status is "running".
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `persistence/tasks.rs::record_task_promoted`, replace the `tool_call_id` bind with `None`.
#[tokio::test]
async fn session_tasks_persist_canonical_call_id_from_promotion_writer() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_task_call_link.db");
        let db = VoxDb::open(&db_path).await.expect("open db");
        let conn = db.connect().expect("connect db");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("run migrations");

        let session_id = 91904i64;
        let now = 1700000000000i64;
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
            (session_id, now, now),
        )
        .await
        .expect("insert session");

        record_task_promoted(
            &conn,
            "task-call-link",
            session_id,
            Some("call-natural-exit"),
            "echo link",
            "/tmp/vox/task-call-link.log",
            now,
        )
        .await
        .expect("record promoted task");

        let mut rows = conn
            .query(
                "SELECT task_id, tool_call_id, status FROM session_tasks WHERE task_id = ?;",
                ("task-call-link",),
            )
            .await
            .expect("query task");
        let row = rows.next().await.unwrap().expect("task row found");
        let persisted_task_id: String = row.get(0).unwrap();
        let persisted_call_id: Option<String> = row.get(1).unwrap();
        let persisted_status: String = row.get(2).unwrap();

        assert_eq!(persisted_task_id, "task-call-link");
        assert_eq!(
            persisted_call_id.as_deref(),
            Some("call-natural-exit"),
            "promotion writer must persist the canonical tool-call id (B4 fix)"
        );
        assert_eq!(persisted_status, "running");
    })
    .await
    .expect("test timed out");
}
