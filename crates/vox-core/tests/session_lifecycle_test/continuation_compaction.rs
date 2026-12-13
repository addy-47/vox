use super::*;

/// PURPOSE:  Resuming a stored session must hydrate the harness with the
///           earlier turns; an empty harness makes the assistant forget the
///           conversation it is continuing.
/// SCENARIO: Seed a session with one turn and a completed compaction, then
///           start the session with that session id.
/// ASSERTS:  The mounted harness carries the seeded session id and the seeded
///           turn text in its message history.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the continuation hydration in `on_session_start` — the
///           message assertion would fail.
#[tokio::test]
async fn session_continuation_hydrates_the_harness_with_prior_turns() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) =
            common::harness::setup_isolated_app_state().await;

        vox_core::persistence::schema::run_migrations(&state.db.connect().unwrap(), &state.paths)
            .await
            .expect("Failed to run migrations");

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        // Seed existing session with turns and compaction in Turso DB
        let existing_sid = 987654321i64;
        let now = 1700000000000i64;
        let db_conn = state.db.connect().expect("Failed to connect to db");
        db_conn
            .execute(
                "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
                (existing_sid, now, now),
            )
            .await
            .expect("Failed to insert existing session");

        db_conn
            .execute(
                "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES (?, ?, ?, ?, ?);",
                (
                    existing_sid,
                    2,
                    "Prior query on neural architecture",
                    "Acknowledged neural architecture discussion",
                    now,
                ),
            )
            .await
            .expect("Failed to insert existing turn");

        db_conn
            .execute(
                "INSERT INTO session_compactions (session_id, trigger_kind, from_turn_id, to_turn_id, compaction_output, status, created_at) VALUES (?, 'periodic', ?, ?, ?, 'completed', ?);",
                (
                    existing_sid,
                    0,
                    1,
                    r#"{"context_summary": "Prior context summary of neural architecture"}"#,
                    now,
                ),
            )
            .await
            .expect("Failed to insert existing compaction");

        state.pipeline.set_state(InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle = spawn_router(Arc::clone(&state), event_rx)
            .expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: Some(existing_sid),
            })
            .expect("Failed to dispatch continuation SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        assert_eq!(
            state.conversation_id.load(Ordering::Relaxed),
            existing_sid as u64
        );

        {
            let guard = state.harness.lock();
            let harness = guard.as_ref().expect("HarnessSession must be mounted");
            assert_eq!(harness.session_id(), Some(existing_sid));

            let messages = harness.messages();
            assert!(
                messages
                    .iter()
                    .any(|m| m.content.contains("Prior query on neural architecture")),
                "Seeded database turn must be hydrated into working memory history"
            );
        }

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_continuation_hydrates_the_harness_with_prior_turns timed out");
}

/// PURPOSE:  The turn counter of a continued session must resume past the
///           highest persisted turn id; reusing an id collides with the
///           UNIQUE constraint and drops the turn.
/// SCENARIO: Continue a seeded session whose highest turn id is 2 and read
///           the turn counter and the next allocated turn.
/// ASSERTS:  The counter reads 2 and the next allocated turn id is 3.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Initialise the turn counter from zero on continuation — the
///           counter assertion would fail.
#[tokio::test]
async fn session_continuation_advances_the_turn_counter_past_the_persisted_max() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) =
            common::harness::setup_isolated_app_state().await;

        vox_core::persistence::schema::run_migrations(&state.db.connect().unwrap(), &state.paths)
            .await
            .expect("Failed to run migrations");

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        let existing_sid = 987654322i64;
        let now = 1700000000000i64;
        let db_conn = state.db.connect().expect("Failed to connect to db");
        db_conn
            .execute(
                "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
                (existing_sid, now, now),
            )
            .await
            .expect("Failed to insert existing session");
        db_conn
            .execute(
                "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES (?, ?, ?, ?, ?);",
                (
                    existing_sid,
                    2,
                    "Prior query on neural architecture",
                    "Acknowledged neural architecture discussion",
                    now,
                ),
            )
            .await
            .expect("Failed to insert existing turn");

        state.pipeline.set_state(InteractionState::Idle);

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle = spawn_router(Arc::clone(&state), event_rx)
            .expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: Some(existing_sid),
            })
            .expect("Failed to dispatch continuation SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;

        assert_eq!(
            state.pipeline.peek_turn_id(),
            2,
            "Turn counter must synchronize to max persisted turn_id (2)"
        );
        let next_bundle = state.pipeline.next_turn();
        assert_eq!(
            next_bundle.0, 3,
            "Next allocated turn must be 3, avoiding UNIQUE constraint collision"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("session_continuation_advances_the_turn_counter_past_the_persisted_max timed out");
}

/// PURPOSE:  A compaction whose output is empty must not be treated as a
///           valid summary; the continuation would lose every earlier turn.
/// SCENARIO: Seed a session with two raw turns and a `completed` compaction
///           whose output is `{}`, then fetch the continuation.
/// ASSERTS:  The continuation has no summary, carries both raw turns and
///           reports the maximum turn id of 2.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Accept an empty `compaction_output` as a summary — the summary
///           assertion would fail.
#[tokio::test]
async fn empty_compaction_output_falls_back_to_the_raw_turns() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let existing_sid = 999_888_777i64;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;

        let db_conn = state.db.connect().expect("Failed to connect to db");
        db_conn
            .execute(
                "INSERT INTO sessions (id, project_id, is_pinned, created_at, updated_at) VALUES (?, 'default', 0, ?, ?);",
                (existing_sid, now, now),
            )
            .await
            .expect("Failed to insert existing session");

        db_conn
            .execute(
                "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES (?, ?, ?, ?, ?);",
                (
                    existing_sid,
                    1,
                    "First raw turn before mock compaction",
                    "Acknowledged first turn",
                    now,
                ),
            )
            .await
            .expect("Failed to insert existing turn 1");

        db_conn
            .execute(
                "INSERT INTO turns (session_id, turn_id, user_text, assistant_text, created_at) VALUES (?, ?, ?, ?, ?);",
                (
                    existing_sid,
                    2,
                    "Second raw turn before mock compaction",
                    "Acknowledged second turn",
                    now,
                ),
            )
            .await
            .expect("Failed to insert existing turn 2");

        // Compaction with status='completed' but compaction_output='{}' (the exact mock bug)
        db_conn
            .execute(
                "INSERT INTO session_compactions (session_id, trigger_kind, from_turn_id, to_turn_id, compaction_output, status, created_at) VALUES (?, 'periodic', ?, ?, ?, 'completed', ?);",
                (existing_sid, 0, 100, "{}", now),
            )
            .await
            .expect("Failed to insert empty compaction");

        let continuation =
            vox_core::persistence::sessions::fetch_session_continuation(&db_conn, existing_sid)
                .await
                .expect("fetch_session_continuation must succeed");

        assert!(continuation.latest_summary.is_none());
        assert_eq!(continuation.turns.len(), 2, "Must fall back and load all raw turns");
        assert_eq!(continuation.max_turn_id, 2, "Max turn id must be 2");
    })
    .await
    .expect("empty_compaction_output_falls_back_to_the_raw_turns timed out");
}

