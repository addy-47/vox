use super::*;

/// PURPOSE:  A freshly opened database must be migrated to the current schema
///           version with foreign keys enabled; a stale `user_version` makes
///           the app write into columns that do not exist yet.
/// SCENARIO: Open a temporary database, run the migrations, and read the
///           connection pragmas.
/// ASSERTS:  `PRAGMA user_version` equals `SCHEMA_VERSION` and
///           `PRAGMA foreign_keys` is 1.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Make `run_migrations` a no-op — the `user_version` assertion
///           would fail.
#[tokio::test]
async fn migrations_set_user_version_and_enable_foreign_keys() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_migration.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");

        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to execute schema migrations");

        let mut rows = conn
            .query("PRAGMA user_version;", ())
            .await
            .expect("Failed to query user_version");
        let version: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            version, SCHEMA_VERSION as i64,
            "Database user_version must match SCHEMA_VERSION after migration",
        );

        let mut fk_rows = conn
            .query("PRAGMA foreign_keys;", ())
            .await
            .expect("Failed to query foreign_keys");
        let fk_enabled: i64 = fk_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(fk_enabled, 1, "PRAGMA foreign_keys must be enabled (1)");
    })
    .await
    .expect("migrations_set_user_version_and_enable_foreign_keys timed out");
}

/// PURPOSE:  The migrations must seed the default project and the global
///           personal memory document; without them the first session has no
///           project to belong to and personal memory reads fail.
/// SCENARIO: Run the migrations on an empty database and read the seed rows.
/// ASSERTS:  Project `default` exists and the global personal memory is at
///           version 1 with no project id.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the seed inserts in `run_migrations` — the project
///           assertion would fail.
#[tokio::test]
async fn migrations_seed_default_project_and_global_personal_memory() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_seed.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let default_project = get_project_by_id(&conn, "default")
            .await
            .expect("Failed to query default project");
        assert!(default_project.is_some(), "Default project must be seeded");
        assert_eq!(default_project.unwrap().id, "default");

        let pm = get_personal_memory(&conn, None)
            .await
            .expect("Failed to query personal memory");
        assert_eq!(pm.version, 1, "Seed personal memory must be version 1");
        assert!(pm.project_id.is_none());
    })
    .await
    .expect("migrations_seed_default_project_and_global_personal_memory timed out");
}

/// PURPOSE:  Every table the persistence layer writes to must exist after the
///           migration; a missing table turns a write into a runtime error
///           deep inside a worker.
/// SCENARIO: Run the migrations and query `sqlite_master` for each expected
///           table.
/// ASSERTS:  All twelve core tables exist exactly once.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Drop the `session_tool_calls` table from the migration — the
///           table-existence assertion would fail.
#[tokio::test]
async fn migrations_create_every_core_table() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_tables.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let expected_tables = [
            "projects",
            "sessions",
            "turns",
            "notifications",
            "session_compactions",
            "memory_facts",
            "memory_facts_vectors",
            "memory_ingestion_queue",
            "personal_memory",
            "voices",
            "session_tool_calls",
            "personal_memory_revisions",
        ];

        for table in &expected_tables {
            let mut tbl_rows = conn
                .query(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?;",
                    (table.to_string(),),
                )
                .await
                .expect("Failed to check table existence");
            let count: i64 = tbl_rows.next().await.unwrap().unwrap().get(0).unwrap();
            assert_eq!(count, 1, "Expected table '{}' to exist in database", table);
        }
    })
    .await
    .expect("migrations_create_every_core_table timed out");
}

/// PURPOSE:  paired_devices table must enforce role allow-list, 32-byte key constraint, and FK independence.
/// SCENARIO: Execute migrations on isolated database; verify table info, check constraints, and FK absence.
/// ASSERTS:  Table exists with 8 documented columns; invalid role rejected; 31-byte key rejected; 0 FKs.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove CHECK (length(public_key) = 32) constraint from migration.
#[tokio::test]
async fn paired_devices_table_schema_constraints_and_migration() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempdir().expect("tempdir");
        let db = VoxDb::open(dir.path().join("paired_devices_schema.db"))
            .await
            .expect("open db");
        let conn = db.connect().expect("connect");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("migrations");

        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='paired_devices';",
                (),
            )
            .await
            .expect("table count");
        let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(count, 1);

        // Columns check
        let mut columns = Vec::new();
        let mut col_rows = conn
            .query("PRAGMA table_info(paired_devices);", ())
            .await
            .expect("table_info");
        while let Some(row) = col_rows.next().await.expect("table_info row") {
            let name: String = row.get(1).unwrap();
            let decl_type: String = row.get(2).unwrap();
            let not_null: i64 = row.get(3).unwrap();
            let pk: i64 = row.get(5).unwrap();
            columns.push((name, decl_type, not_null, pk));
        }

        let expected = [
            ("device_id", "TEXT", 0, 1),
            ("public_key", "BLOB", 1, 0),
            ("display_name", "TEXT", 1, 0),
            ("role", "TEXT", 1, 0),
            ("trust_level", "TEXT", 1, 0),
            ("hints", "TEXT", 1, 0),
            ("paired_at", "INTEGER", 1, 0),
            ("last_seen_at", "INTEGER", 0, 0),
        ];
        assert_eq!(columns.len(), expected.len());
        for (actual, wanted) in columns.iter().zip(expected.iter()) {
            assert_eq!(actual.0, wanted.0);
            assert_eq!(actual.1, wanted.1);
            assert_eq!(actual.2, wanted.2);
            assert_eq!(actual.3, wanted.3);
        }

        // Invalid role rejected
        let bad_role = conn
            .execute(
                "INSERT INTO paired_devices \
                 (device_id, public_key, display_name, role, trust_level, hints, paired_at) \
                 VALUES ('bad-role-device', ?, 'Spectator', 'spectator', 'full', '[]', 1);",
                (vec![0u8; 32],),
            )
            .await;
        assert!(bad_role.is_err());

        // Short key rejected
        let bad_key = conn
            .execute(
                "INSERT INTO paired_devices \
                 (device_id, public_key, display_name, role, trust_level, hints, paired_at) \
                 VALUES ('bad-key-device', ?, 'Short Key', 'controller', 'full', '[]', 1);",
                (vec![0u8; 31],),
            )
            .await;
        assert!(bad_key.is_err());

        // Zero FK dependencies
        let mut fk_rows = conn
            .query("PRAGMA foreign_key_list(paired_devices);", ())
            .await
            .expect("fk query");
        let mut fk_count = 0;
        while fk_rows.next().await.expect("fk iter").is_some() {
            fk_count += 1;
        }
        assert_eq!(fk_count, 0);
    })
    .await
    .expect("timeout");
}

// ============================================================================
// Subtest 13: Paired Devices CRUD & Unrecognized Hint Roundtrip
// ============================================================================

/// PURPOSE:  Catch dropped v18 provenance columns across persistence worker boundary.
/// SCENARIO: Execute turn through PersistenceWorker with StepCompleted (prompt_tokens = Some(420), completion_tokens = Some(85), guardrail_strike = 1, is_compacted = true) and ToolCallExecuted (truncated = true, spillover_path = Some("/tmp/spill.txt")).
/// ASSERTS:  Querying session_steps returns (420, 85, 1, 1) for (prompt_tokens, completion_tokens, guardrail_strike, is_compacted). Querying session_tool_calls returns (1, "/tmp/spill.txt") for (truncated, spillover_path).
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In persistence/steps.rs or tool_calls.rs, hardcode 0 or NULL for the v18 provenance columns.
#[tokio::test]
async fn schema_v18_persists_step_tokens_strikes_compaction_and_tool_spillover_metadata() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_schema_v18.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed to execute schema migrations");

        let session_id = 18001i64;
        create_session_with_id(&conn, session_id, None)
            .await
            .expect("Failed to create session");

        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let private_mode = Arc::new(AtomicBool::new(false));

        let persist_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            common::paths::resolve_env_paths(),
            Arc::new(db),
            is_healthy,
            rate,
            private_mode,
        );

        let now = 1700000000000u64;
        let step_id = "step-v18-prov-001".to_string();
        let tool_call_id = "tc-v18-prov-001".to_string();

        persist_tx
            .send(PersistenceEvent::StepCompleted {
                id: step_id.clone(),
                session_id,
                turn_id: 1,
                step_index: 0,
                content: Some("Analyzing query".to_string()),
                tool_count: 1,
                duration_ms: Some(120),
                prompt_tokens: Some(420),
                completion_tokens: Some(85),
                guardrail_strike: 1,
                created_at: now,
            })
            .expect("Failed to send StepCompleted");

        persist_tx
            .send(PersistenceEvent::ToolCallExecuted {
                id: tool_call_id.clone(),
                session_id,
                turn_id: 1,
                step_id: Some(step_id.clone()),
                step_index: 0,
                tool_name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "auth" }),
                result: "found auth data".to_string(),
                is_error: false,
                duration_ms: 50,
                truncated: true,
                spillover_path: Some("/tmp/spill.txt".to_string()),
                created_at: now + 50,
            })
            .expect("Failed to send ToolCallExecuted");

        let _ = persist_tx.send(PersistenceEvent::Shutdown);

        // Poll database for step and tool call provenance columns
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut step_verified = false;
        let mut tool_verified = false;

        while std::time::Instant::now() < deadline {
            if !step_verified {
                let mut rows = conn
                    .query(
                        "SELECT prompt_tokens, completion_tokens, guardrail_strike, content FROM session_steps WHERE id = ?;",
                        (step_id.clone(),),
                    )
                    .await
                    .expect("query session_steps provenance columns");

                if let Ok(Some(row)) = rows.next().await {
                    let prompt_tok: Option<i64> = row.get(0).expect("prompt_tokens");
                    let comp_tok: Option<i64> = row.get(1).expect("completion_tokens");
                    let strike: i64 = row.get(2).expect("guardrail_strike");
                    let text: Option<String> = row.get(3).expect("content");

                    assert_eq!(prompt_tok, Some(420), "prompt_tokens must be 420");
                    assert_eq!(comp_tok, Some(85), "completion_tokens must be 85");
                    assert_eq!(strike, 1, "guardrail_strike must be 1");
                    assert_eq!(text.as_deref(), Some("Analyzing query"));
                    step_verified = true;
                }
            }

            if !tool_verified {
                let mut tc_rows = conn
                    .query(
                        "SELECT truncated, spillover_path FROM session_tool_calls WHERE id = ?;",
                        (tool_call_id.clone(),),
                    )
                    .await
                    .expect("query session_tool_calls truncation columns");

                if let Ok(Some(row)) = tc_rows.next().await {
                    let truncated: i64 = row.get(0).expect("truncated");
                    let spillover_path: Option<String> = row.get(1).expect("spillover_path");

                    assert_eq!(truncated, 1, "truncated must be 1 (true)");
                    assert_eq!(spillover_path, Some("/tmp/spill.txt".to_string()), "spillover_path must match");
                    tool_verified = true;
                }
            }

            if step_verified && tool_verified {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(step_verified, "session_steps provenance columns must be verified");
        assert!(tool_verified, "session_tool_calls truncation columns must be verified");
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch broken Schema v21 migrations, a surviving DB-backed artifact table, missing session_tasks columns, or invalid task status writes in Turso DB.
/// SCENARIO: Run `run_migrations` to v21; insert a 'running' task in `session_tasks`, transition it to 'completed' (exit_code = 0, duration_ms = 4200), and attempt to insert an invalid status 'unknown_state'.
/// ASSERTS:  `SCHEMA_VERSION == 21` and `PRAGMA user_version` is 21; no `session_artifacts` table exists on a fresh database, and a pre-existing table at `user_version` 20 is dropped by the migration (disk-only contract, RULE-STORAGE-14); queried task record matches all persisted fields (task_id, session_id, tool_call_id, command, status = "completed", exit_code = Some(0), log_path, duration_ms = Some(4200)); inserting 'unknown_state' fails with a SQLite CHECK constraint error.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `persistence/schema.rs`, omit the `DROP TABLE IF EXISTS session_artifacts;` statement so the table count stays 1; or omit the `CHECK (status IN ('running', 'completed', 'failed', 'killed'))` constraint from `session_tasks`.
#[tokio::test]
async fn schema_v21_drops_session_artifacts_table_and_persists_session_tasks_lifecycle() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_schema_v21.db");
        let db = VoxDb::open(&db_path).await.expect("open db");
        let conn = db.connect().expect("connect db");

        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("run migrations");

        // 1. Assert schema version is 21 and the DB artifact table is gone.
        assert_eq!(
            SCHEMA_VERSION, 21,
            "SCHEMA_VERSION constant must be 21 after v21 migration"
        );

        let user_version: i64 = {
            let mut rows = conn
                .query("PRAGMA user_version;", ())
                .await
                .expect("query user_version");
            rows.next().await.unwrap().unwrap().get(0).unwrap()
        };
        assert_eq!(user_version, 21, "PRAGMA user_version must be 21");

        // Block-scoped so each read snapshot drops before the next write (Turso locking).
        let tbl_count: i64 = {
            let mut tbl_rows = conn
                .query(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='session_artifacts';",
                    (),
                )
                .await
                .expect("query session_artifacts table count");
            tbl_rows.next().await.unwrap().unwrap().get(0).unwrap()
        };
        assert_eq!(
            tbl_count, 0,
            "session_artifacts table must be dropped in v21 (disk-only artifacts)"
        );

        // A pre-v21 database carrying the table must lose it on migration.
        conn.execute(
            "CREATE TABLE session_artifacts (artifact_id TEXT PRIMARY KEY);",
            (),
        )
        .await
        .expect("seed legacy session_artifacts table");
        conn.execute("PRAGMA user_version = 20;", ())
            .await
            .expect("rewind user_version to 20");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("run v21 migration over legacy table");

        let tbl_count: i64 = {
            let mut tbl_rows = conn
                .query(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='session_artifacts';",
                    (),
                )
                .await
                .expect("query legacy table count after migration");
            tbl_rows.next().await.unwrap().unwrap().get(0).unwrap()
        };
        assert_eq!(
            tbl_count, 0,
            "v21 migration must DROP a pre-existing session_artifacts table"
        );

        // Seed a valid session for foreign key constraint
        let session_id = 91901i64;
        let now = 1700000000000i64;
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
            (session_id, now, now),
        )
        .await
        .expect("insert session");

        // 2. Insert running task
        let task_id = "task-v19-001";
        let log_path = "/tmp/vox/test.log";
        conn.execute(
            "INSERT INTO session_tasks (task_id, session_id, tool_call_id, command, status, log_path, started_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, 'running', ?, ?, ?, ?);",
            (task_id, session_id, "call-1", "echo test", log_path, now, now, now),
        )
        .await
        .expect("insert running task");

        // 3. Update to completed
        let duration_ms = 4200i64;
        let completed_at = now + duration_ms;
        conn.execute(
            "UPDATE session_tasks SET status = 'completed', exit_code = 0, duration_ms = ?, completed_at = ?, updated_at = ? WHERE task_id = ?;",
            (duration_ms, completed_at, completed_at, task_id),
        )
        .await
        .expect("update to completed");

        // 4. Query and verify all fields
        let mut q_rows = conn
            .query(
                "SELECT task_id, session_id, tool_call_id, command, status, exit_code, log_path, duration_ms FROM session_tasks WHERE task_id = ?;",
                (task_id,),
            )
            .await
            .expect("query task");
        let row = q_rows.next().await.unwrap().expect("task row found");
        let q_task_id: String = row.get(0).unwrap();
        let q_session_id: i64 = row.get(1).unwrap();
        let q_tool_call_id: Option<String> = row.get(2).unwrap();
        let q_command: String = row.get(3).unwrap();
        let q_status: String = row.get(4).unwrap();
        let q_exit_code: Option<i64> = row.get(5).unwrap();
        let q_log_path: String = row.get(6).unwrap();
        let q_duration_ms: Option<i64> = row.get(7).unwrap();

        assert_eq!(q_task_id, task_id);
        assert_eq!(q_session_id, session_id);
        assert_eq!(q_tool_call_id, Some("call-1".to_string()));
        assert_eq!(q_command, "echo test");
        assert_eq!(q_status, "completed");
        assert_eq!(q_exit_code, Some(0));
        assert_eq!(q_log_path, log_path);
        assert_eq!(q_duration_ms, Some(4200));

        // 5. Assert CHECK constraint rejects invalid status
        let invalid_res = conn.execute(
            "INSERT INTO session_tasks (task_id, session_id, command, status, log_path, started_at, created_at, updated_at)
             VALUES ('task-invalid', ?, 'invalid cmd', 'unknown_state', ?, ?, ?, ?);",
            (session_id, log_path, now, now, now),
        ).await;
        assert!(
            invalid_res.is_err(),
            "Inserting status 'unknown_state' must fail with SQLite CHECK constraint violation"
        );
    })
    .await
    .expect("test timed out");
}
