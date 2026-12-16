use super::*;

/// PURPOSE:  The background persistence writer must never block or fail the
///           readers; a "database is locked" error during a write would abort
///           the user's session.
/// SCENARIO: Run four reader tasks against the database while the
///           persistence worker writes 25 turns.
/// ASSERTS:  All four readers finish, at least 120 queries succeeded and the
///           worker still reports a healthy database.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Make the persistence worker hold an exclusive lock across the
///           whole batch — the readers would fail with a busy error.
#[tokio::test]
async fn concurrent_readers_and_persistence_worker_complete_without_db_errors() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_mvcc.db");

        let db = Arc::new(VoxDb::open(&db_path).await.expect("Failed to open VoxDb"));
        let setup_conn = db.connect().expect("Failed to vend connection");
        run_migrations(&setup_conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let session_id = 20401i64;
        create_session_with_id(&setup_conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");

        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let private_mode = Arc::new(AtomicBool::new(false));

        let persistence_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            common::paths::resolve_env_paths(),
            db.clone(),
            is_healthy.clone(),
            rate.clone(),
            private_mode.clone(),
        );

        let finished_readers = Arc::new(AtomicU32::new(0));
        let total_reads = Arc::new(AtomicU32::new(0));

        // Spawn 4 concurrent reader tasks
        let mut reader_handles = Vec::new();
        for _r_id in 0..4 {
            let reader_db = db.clone();
            let finished = finished_readers.clone();
            let reads = total_reads.clone();

            let handle = tokio::spawn(async move {
                let conn = reader_db.connect().expect("Reader connection failed");
                for _ in 0..30 {
                    // Read 1: count turns
                    let mut turn_rows = conn
                        .query(
                            "SELECT COUNT(*) FROM turns WHERE session_id = ?;",
                            (session_id,),
                        )
                        .await
                        .expect("Reader turn query must never fail under MVCC");
                    let _: i64 = turn_rows.next().await.unwrap().unwrap().get(0).unwrap();

                    // Read 2: query personal memory
                    let pm = get_personal_memory(&conn, None)
                        .await
                        .expect("Reader personal memory query must never fail");
                    assert!(pm.version >= 1);

                    reads.fetch_add(2, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                finished.fetch_add(1, Ordering::SeqCst);
            });
            reader_handles.push(handle);
        }

        // Writer: send 25 turns to the background worker
        for turn in 1..=25 {
            persistence_tx
                .send(PersistenceEvent::TurnCompleted {
                    session_id,
                    turn_id: turn,
                    user_text: format!("Concurrent user text turn {}", turn),
                    assistant_text: format!("Concurrent assistant reply turn {}", turn),
                })
                .expect("Failed to enqueue turn write event");
            tokio::time::sleep(Duration::from_millis(8)).await;
        }

        // Wait for all readers to complete
        for h in reader_handles {
            h.await.unwrap();
        }

        // Shutdown persistence worker cleanly
        let _ = persistence_tx.send(PersistenceEvent::Shutdown);

        assert_eq!(
            finished_readers.load(Ordering::SeqCst),
            4,
            "All 4 reader tasks must complete without errors"
        );
        assert!(
            total_reads.load(Ordering::Relaxed) >= 120,
            "Readers must execute concurrent queries successfully"
        );
        assert!(
            is_healthy.load(Ordering::Relaxed),
            "Persistence worker must report healthy status (zero DB errors)"
        );
    })
    .await
    .expect("concurrent_readers_and_persistence_worker_complete_without_db_errors timed out");
}

/// PURPOSE:  Every turn handed to the persistence worker must reach the
///           database; a dropped event silently loses the user's transcript.
/// SCENARIO: Enqueue 25 `TurnCompleted` events and then poll the turn count
///           until the drain completes.
/// ASSERTS:  Exactly 25 turns are persisted for the session.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the last event of the channel in the worker loop — the
///           final count assertion would fail.
#[tokio::test]
async fn persistence_worker_writes_every_queued_turn() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_worker_drain.db");

        let db = Arc::new(VoxDb::open(&db_path).await.expect("Failed to open VoxDb"));
        let setup_conn = db.connect().expect("Failed to vend connection");
        run_migrations(&setup_conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        let session_id = 20402i64;
        create_session_with_id(&setup_conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");

        let is_healthy = Arc::new(AtomicBool::new(true));
        let rate = Arc::new(AtomicU32::new(0));
        let private_mode = Arc::new(AtomicBool::new(false));

        let persistence_tx = spawn_persistence_worker(
            tokio::runtime::Handle::current(),
            common::paths::resolve_env_paths(),
            db.clone(),
            is_healthy.clone(),
            rate.clone(),
            private_mode.clone(),
        );

        for turn in 1..=25 {
            persistence_tx
                .send(PersistenceEvent::TurnCompleted {
                    session_id,
                    turn_id: turn,
                    user_text: format!("user turn {}", turn),
                    assistant_text: format!("assistant turn {}", turn),
                })
                .expect("Failed to enqueue turn write event");
        }
        let _ = persistence_tx.send(PersistenceEvent::Shutdown);

        // This previously slept a fixed 100ms after Shutdown and then counted rows.
        // That is a sleep-as-proxy-for-completion (testing-style-guide.md §5.4) and it
        // was systematically too short: the worker had only drained 19-21 of 25 queued
        // events in that window, so the test failed deterministically on unmodified
        // code as well as after any change. Replaced with a deadline poll: if the worker
        // is correct this converges in milliseconds, and if it genuinely drops events the
        // deadline expires and the assertion below still fails with the true count.
        let verify_conn = db.connect().unwrap();
        let drain_deadline = std::time::Instant::now() + Duration::from_secs(10);
        let final_count: i64 = loop {
            let mut rows = verify_conn
                .query(
                    "SELECT COUNT(*) FROM turns WHERE session_id = ?;",
                    (session_id,),
                )
                .await
                .unwrap();
            let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
            if count >= 25 || std::time::Instant::now() >= drain_deadline {
                break count;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(
            final_count, 25,
            "All 25 turns must be persisted by the worker (waited up to 10s for the drain)"
        );
    })
    .await
    .expect("persistence_worker_writes_every_queued_turn timed out");
}

/// PURPOSE:  A 384-dimensional embedding must be stored and read back
///           bit-for-bit; a lossy round-trip changes the cosine similarity
///           and silently breaks semantic deduplication.
/// SCENARIO: Encode 384 floats, store them through the production helper,
///           read the raw BLOB back and decode it.
/// ASSERTS:  The BLOB is 1536 bytes, the decoded vector has 384 dimensions
///           and every float matches the original bit pattern.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Store the vector as f16 instead of f32 — the byte-length
///           assertion would fail.
#[tokio::test]
async fn f32_blob_roundtrip_preserves_every_float_bit() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempdir().expect("Failed to create tempdir");
        let db_path = dir.path().join("test_vectors.db");

        let db = VoxDb::open(&db_path).await.expect("Failed to open VoxDb");
        let conn = db.connect().expect("Failed to vend connection");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("Failed migrations");

        // 1. Generate 384 distinctive float values
        let original_vec: Vec<f32> = (0..384).map(|i| (i as f32 * 0.01234567).sin()).collect();
        assert_eq!(original_vec.len(), 384);

        // 2. Verify encoding size
        let encoded_bytes = encode_f32_blob(&original_vec);
        assert_eq!(
            encoded_bytes.len(),
            384 * 4,
            "Encoded 384-dim vector must be exactly 1536 bytes"
        );

        // 3. Insert parent fact record with valid compaction provenance
        let session_id = 20501i64;
        create_session_with_id(&conn, session_id, Some("default"))
            .await
            .expect("Failed to create session");
        let compaction_id = record_compaction_start(&conn, session_id, "manual", 1, 1)
            .await
            .expect("Failed to record compaction");

        let observation_id = "fact_vector_precision_test";
        insert_observation(
            &conn,
            &ObservationRecord {
                id: observation_id.to_string(),
                session_id: Some(session_id),
                compaction_id,
                observation_type: "objective".to_string(),
                text: "Vector precision test fact".to_string(),
                status: "active".to_string(),
                created_at: 1000,
                updated_at: 1000,
            },
        )
        .await
        .expect("Failed to insert parent fact");

        // 4. Insert vector via production helper
        insert_vector(
            &conn,
            observation_id,
            "objective",
            "active",
            None,
            &original_vec,
        )
        .await
        .expect("Failed to insert vector");

        // 5. Select raw BLOB from SQLite
        let mut rows = conn
            .query(
                "SELECT embedding FROM memory_facts_vectors WHERE fact_id = ?;",
                (observation_id,),
            )
            .await
            .expect("Query vector failed");

        let row = rows.next().await.unwrap().expect("Vector row must exist");
        let blob_data: Vec<u8> = row.get(0).expect("Failed to extract BLOB data");
        assert_eq!(blob_data.len(), 1536, "Raw BLOB must be exactly 1536 bytes");

        // 6. Decode and assert bit-for-bit float equality
        let decoded_vec = decode_f32_blob(&blob_data);
        assert_eq!(decoded_vec.len(), 384);

        for (idx, (&orig, &decoded)) in original_vec.iter().zip(decoded_vec.iter()).enumerate() {
            assert_eq!(
                orig.to_bits(),
                decoded.to_bits(),
                "Float bit-fidelity mismatch at dimension {}: original {}, decoded {}",
                idx,
                orig,
                decoded
            );
        }
    })
    .await
    .expect("f32_blob_roundtrip_preserves_every_float_bit timed out");
}

/// PURPOSE:  Paired devices persistence module must support complete CRUD without losing unrecognised hint kinds.
/// SCENARIO: Insert pairing; lookup; list; update hints with unknown json; mark last_seen; then delete.
/// ASSERTS:  All operations succeed; unrecognised hint roundtrips untouched; deleted row is gone.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Strip unrecognized fields when updating hints in update_paired_device_hints.
#[tokio::test]
async fn paired_devices_access_layer_crud_and_unrecognized_hints_roundtrip() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempdir().expect("tempdir");
        let db = VoxDb::open(dir.path().join("paired_devices_crud.db"))
            .await
            .expect("open db");
        let conn = db.connect().expect("connect");
        run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .expect("migrations");

        let device_id = "9f8c1d2b3a4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8";
        let public_key = vec![0u8; 32];

        // 1. Insert
        let inserted = insert_paired_device(
            &conn,
            &NewPairedDevice {
                device_id: device_id.to_string(),
                public_key: public_key.clone(),
                display_name: "Ada's Phone".to_string(),
                role: PairedDeviceRole::Controller,
                trust_level: "full".to_string(),
                hints: Vec::new(),
            },
        )
        .await
        .expect("insert");

        assert_eq!(inserted.device_id, device_id);
        assert_eq!(inserted.role, PairedDeviceRole::Controller);
        assert!(inserted.paired_at > 0);
        assert!(inserted.last_seen_at.is_none());

        // 2. Lookup & List
        let fetched = get_paired_device(&conn, device_id).await.unwrap().unwrap();
        assert_eq!(fetched, inserted);

        let listed = list_paired_devices(&conn).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].device_id, device_id);

        // 3. Hints update with unknown hint kind
        let known = serde_json::json!({ "kind": "lan", "addr": "192.168.1.24", "port": 51234 });
        let unknown = serde_json::json!({ "kind": "relay", "relay_id": "eu-west-3" });
        let hints = vec![known, unknown.clone()];
        assert_eq!(
            update_paired_device_hints(&conn, device_id, &hints)
                .await
                .unwrap(),
            1
        );
        let after_hints = get_paired_device(&conn, device_id).await.unwrap().unwrap();
        assert_eq!(after_hints.hints[1], unknown);

        // 4. Mark seen
        assert_eq!(mark_paired_device_seen(&conn, device_id).await.unwrap(), 1);
        let after_seen = get_paired_device(&conn, device_id).await.unwrap().unwrap();
        assert!(after_seen.last_seen_at.is_some());

        // 5. Delete
        assert!(delete_paired_device(&conn, device_id).await.unwrap());
        assert!(get_paired_device(&conn, device_id).await.unwrap().is_none());
        assert!(list_paired_devices(&conn).await.unwrap().is_empty());
        assert!(!delete_paired_device(&conn, device_id).await.unwrap());
    })
    .await
    .expect("timeout");
}

// Subtest 14: History Search matches titles and turn content with snippets
//
// PURPOSE:  search_history must find matching sessions by title or turn speech
//           and return accurate snippet extracts without client-side turn scanning.
// SCENARIO: Create sessions and turns, search for words in title and utterance.
// ASSERTS:  search_history returns matched session, match_type, and snippet.
// CLASS:    happy-path
// REQUIRES: none (temporary Turso database)
// MUTANT:   Break LIKE query or extract_snippet logic in search_history.
#[tokio::test]
async fn search_history_matches_titles_and_turns() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("test_search.db");
        let db = VoxDb::open(&db_path).await.expect("open Turso database");
        let conn = db.connect().expect("connect");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("run_migrations");

        // Seed session 1: title match
        let s1_id = 1001i64;
        conn.execute(
            "INSERT INTO sessions (id, project_id, title, is_pinned, created_at, updated_at)
             VALUES (?, 'default', 'Architecture Discussion', 0, 1000, 1000)",
            (s1_id,),
        )
        .await
        .unwrap();

        // Seed session 2: turn match
        let s2_id = 1002i64;
        conn.execute(
            "INSERT INTO sessions (id, project_id, title, is_pinned, created_at, updated_at)
             VALUES (?, 'default', 'Regular Sync', 0, 2000, 2000)",
            (s2_id,),
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at)
             VALUES (?, 1, 'Can you help me configure the Turso database engine?', 'Sure, Turso is pure Rust.', 2000)",
            (s2_id,),
        )
        .await
        .unwrap();

        // 1. Search title keyword
        let hits_title = vox_core::persistence::search_history(&conn, "Architecture", None, 10)
            .await
            .expect("search_history title");
        assert_eq!(hits_title.len(), 1);
        assert_eq!(hits_title[0].session.id, s1_id);
        assert_eq!(hits_title[0].match_type, "title");

        // 2. Search turn keyword in user utterance
        let hits_turn = vox_core::persistence::search_history(&conn, "configure the Turso", None, 10)
            .await
            .expect("search_history turn");
        assert_eq!(hits_turn.len(), 1);
        assert_eq!(hits_turn[0].session.id, s2_id);
        assert_eq!(hits_turn[0].match_type, "turn");
        assert_eq!(hits_turn[0].matched_role.as_deref(), Some("user"));
        assert!(hits_turn[0].matched_snippet.as_ref().unwrap().contains("Turso"));

        // 3. Search non-existent keyword
        let hits_none = vox_core::persistence::search_history(&conn, "nonexistent_keyword_xyz", None, 10)
            .await
            .expect("search_history empty");
        assert!(hits_none.is_empty());
    })
    .await
    .expect("timeout");
}
