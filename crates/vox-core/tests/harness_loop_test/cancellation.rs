use super::*;

/// PURPOSE:  A cancelled turn must never reach the model.
/// SCENARIO: The turn token is cancelled before the turn starts.
/// ASSERTS:  Nothing is dispatched and the outcome is Cancelled.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Ignore the cancelled token in the intake step.
#[tokio::test]
async fn a_cancelled_turn_never_dispatches() {
    let rig = Rig::new().await;
    rig.state.pipeline.turn_cancel_token().cancel();
    let request = rig.turn_request("never sent", 2);

    let outcome = Harness::execute_turn(&rig.state.harness, request).await;

    assert!(
        matches!(outcome, TurnOutcome::Cancelled { .. }),
        "a cancelled turn must not complete, got {:?}",
        outcome
    );
    assert_eq!(
        rig.dispatch_count(),
        0,
        "a cancelled turn must not dispatch"
    );
}

/// PURPOSE:  Ensure turn cancellation during tool execution aborts the turn cleanly without history corruption.
/// SCENARIO: Turn token is cancelled while tool batch execution is pending.
/// ASSERTS:  TurnOutcome is Cancelled; VoxEvent::Cancelled is emitted; pipeline state resets to Ready.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   steps.rs: Ignore cancellation token check prior to tool execution.
#[tokio::test]
async fn turn_cancellation_during_tool_execution_aborts_cleanly_and_clears_turn_open() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 401;

        // Initialize turn_open to true to verify that cancellation resets it on the router thread

        let cancel_token = rig.state.pipeline.turn_cancel_token();
        let cancel_clone = cancel_token.clone();

        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-cancel-mid-tool".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "cancel test" }),
            }));
            cancel_clone.cancel();
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Query that gets cancelled during tool exec", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Cancelled { .. } => {}
            other => panic!("Expected Cancelled outcome, got {:?}", other),
        }

        // Wait for router thread to process VoxEvent::Cancelled and reset turn_open
        let _ = rig
            .wait_for_event(
                |ev| matches!(ev, VoxEvent::Cancelled { turn_id: tid, .. } if *tid == turn_id),
                Duration::from_secs(5),
            )
            .await
            .expect("VoxEvent::Cancelled must be emitted on event channel");

        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5))
                .await,
            "terminal event must drive the pipeline to Ready"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Barge-in with spoken partial speech must commit user query and partial assistant text.
/// SCENARIO: User cancels turn after assistant has emitted partial speech.
/// ASSERTS:  The interrupted turn's partial assistant text is recorded in the DB turns table.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   loop.rs: Drop assistant partial text on cancellation when partial_text is non-empty.
#[tokio::test]
async fn turn_cancellation_with_partial_spoken_text_commits_interrupted_turn() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 402;
        let cancel_token = rig.state.pipeline.turn_cancel_token();
        let cancel_token_clone = cancel_token.clone();
        let acc = Arc::clone(&rig.state.pipeline_accumulator);

        let cancel_task = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                if !acc.lock().assistant_response.is_empty() {
                    cancel_token_clone.cancel();
                    return;
                }
                tokio::task::yield_now().await;
            }
            panic!("Timed out waiting for partial token in accumulator");
        });

        let cancel_flag = cancel_token.clone();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Token(
                "Partial sentence before interruption.".to_string(),
            ));
            while !cancel_flag.is_cancelled() {
                std::thread::yield_now();
            }
            let _ = tx.send(LlmResponse::Cancelled);
        });

        let req = rig.turn_request("Interrupt mid-sentence test", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        cancel_task.await.expect("cancel task ok");

        match outcome {
            TurnOutcome::Cancelled { turn_id: tid } => {
                assert_eq!(tid, turn_id);
            }
            other => panic!("Expected Cancelled outcome, got {:?}", other),
        }

        let recorded_text = rig
            .wait_for_turn_assistant_text(Duration::from_secs(5))
            .await;
        assert!(
            recorded_text
                .as_deref()
                .map(|t| t.contains("Partial sentence"))
                .unwrap_or(false),
            "Database turns table must record the interrupted partial speech; saw {:?}",
            recorded_text
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Barge-in before any speech or tokens must roll back history with zero DB artifacts.
/// SCENARIO: Turn token is cancelled before any tokens are emitted by the model.
/// ASSERTS:  TurnOutcome is Cancelled; zero user or assistant turns in DB turns table.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   loop.rs: Commit turn even if partial_text is empty on cancellation.
#[tokio::test]
async fn turn_cancellation_before_speech_rolls_back_history_with_zero_db_artifacts() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 403;

        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Cancelled);
        });

        rig.state.pipeline.turn_cancel_token().cancel();

        let req = rig.turn_request("Prompt cancelled before speech", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Cancelled { turn_id: tid } => {
                assert_eq!(tid, turn_id);
            }
            other => panic!("Expected Cancelled outcome, got {:?}", other),
        }

        let conn = rig.state.db.connect().expect("db connect");
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM turns WHERE session_id = ? AND turn_id = ?;",
                (rig.session_id, turn_id as i64),
            )
            .await
            .expect("query turns");
        let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            count, 0,
            "Zero turns must be persisted when cancelled before speech"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Verify stream errors release pipeline state to Ready and dispatch VoxEvent::Error.
/// SCENARIO: Model returns LlmResponse::Error due to upstream failure.
/// ASSERTS:  TurnOutcome is Error with matching message; VoxEvent::Error is emitted on event channel; pipeline state resets to Ready.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   router.rs: Omit VoxEvent::Error on stream error.
#[tokio::test]
async fn stream_error_clears_turn_open_and_dispatches_error_event() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 404;

        // Initialize turn_open to true to verify that error handling resets it on the router thread

        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Error(PipelineError {
                turn_id,
                message: "Upstream model service timeout".to_string(),
                source: "LlmActor".to_string(),
                impact: PipelineImpact::TurnAborted,
            }));
        });

        let req = rig.turn_request("Fault injection query", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Error {
                turn_id: tid,
                message,
            } => {
                assert_eq!(tid, turn_id);
                assert!(
                    message.contains("Upstream model service timeout")
                        || message.contains("LLM stream error")
                );
            }
            other => panic!("Expected Error outcome, got {:?}", other),
        }

        // Assert: VoxEvent::Error must be emitted on the event channel!
        let err_event = rig
            .wait_for_event(
                |ev| matches!(ev, VoxEvent::Error(err) if err.turn_id == turn_id),
                Duration::from_secs(5),
            )
            .await
            .expect("VoxEvent::Error must be emitted on pipeline stream upon stream failure");

        if let VoxEvent::Error(err) = err_event {
            assert_eq!(err.turn_id, turn_id);
            assert_eq!(err.impact, PipelineImpact::TurnAborted);
            assert!(err.message.contains("Upstream model service timeout"));
        }

        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5))
                .await,
            "terminal event must drive the pipeline to Ready"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 7: Domain 2 — Cognitive Loop, Concurrency & Immediate Step Commits
// ============================================================================

/// PURPOSE:  Catch loss of completed tool observations or accidental deletion of the user prompt when a turn is cancelled after Step 1 completes.
/// SCENARIO: Step 1 executes [set_title, search_memory] and commits; during Step 2 tool execution, `cancel_token.cancel()` fires.
/// ASSERTS:  TurnOutcome is Cancelled; `harness.messages()` retains the User message, Step 1 Assistant(tool_calls) + 2 Tool observations, and Step 2 Assistant(tool_calls) + synthesized cancelled Tool observation (zero orphaned tool_call_ids); pipeline reaches Ready after router processes VoxEvent::Cancelled.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `Harness::commit_tool_step` (`chassis.rs`), delete the `flush_staged_user_query()` call.
#[tokio::test]
async fn mid_turn_cancellation_on_step_two_preserves_step_one_history_and_forbids_user_rollback() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 501;

        let cancel_token = rig.state.pipeline.turn_cancel_token();
        let cancel_clone = cancel_token.clone();

        // Pass 1 (Step 1): Emits 2 tool calls (set_title and search_memory)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-s1-title".to_string(),
                name: "set_title".to_string(),
                arguments: serde_json::json!({ "title": "Preserved History Title" }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-s1-search".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "preserved facts" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 2 (Step 2): Emits 1 tool call and triggers cancellation
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-s2-search".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "interrupted search" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
            cancel_clone.cancel();
        });

        let query = "Multi-step query that gets cancelled during step two";
        let req = rig.turn_request(query, turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Cancelled { .. } => {}
            other => panic!("Expected Cancelled outcome on mid-turn cancel, got {:?}", other),
        }

        // Wait for router thread to process VoxEvent::Cancelled and clear turn_open
        let _ = rig
            .wait_for_event(
                |ev| matches!(ev, VoxEvent::Cancelled { turn_id: tid, .. } if *tid == turn_id),
                Duration::from_secs(5),
            )
            .await
            .expect("VoxEvent::Cancelled must be emitted on event channel");

        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5)).await,
            "terminal event must drive the pipeline to Ready"
        );

        // Assert conversation history invariants
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let messages = harness.messages();

        // 1. User message must be preserved (rollback forbidden after step 1 execution!)
        let user_msg = messages.iter().find(|m| m.role == Role::User);
        assert!(
            user_msg.is_some(),
            "Staged user query must be committed with the first tool step and never rolled back!"
        );
        assert_eq!(user_msg.unwrap().content, query);

        // 2. Step 1 Assistant message with tool calls must exist
        let s1_assistant = messages.iter().find(|m| {
            m.role == Role::Assistant
                && m.tool_calls
                    .as_ref()
                    .map(|calls| calls.iter().any(|c| c.id == "call-s1-title"))
                    .unwrap_or(false)
        });
        assert!(s1_assistant.is_some(), "Step 1 Assistant message with tool calls must be committed");
        assert_eq!(s1_assistant.unwrap().tool_calls.as_ref().unwrap().len(), 2);

        // 3. Step 1 Tool observation messages must exist in declaration order
        let tool_msgs: Vec<_> = messages.iter().filter(|m| m.role == Role::Tool).collect();
        assert!(
            tool_msgs.len() >= 2,
            "Step 1 tool observations must be preserved in history, got {}",
            tool_msgs.len()
        );
        assert_eq!(tool_msgs[0].tool_call_id.as_deref(), Some("call-s1-title"));
        assert_eq!(tool_msgs[1].tool_call_id.as_deref(), Some("call-s1-search"));

        // 4. Step 2 Assistant message + synthesized Tool observation must prevent orphaned tool_call_id
        assert_eq!(
            tool_msgs.len(),
            3,
            "Step 2 cancelled tool must synthesize a Tool observation so tool_calls <-> Role::Tool is 1:1, got {}",
            tool_msgs.len()
        );
        assert_eq!(tool_msgs[2].tool_call_id.as_deref(), Some("call-s2-search"));
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch a staged user query leaking into canonical history when a Step 0 turn is cancelled before any artifact exists.
/// SCENARIO: Model streams Thinking tokens in Step 0 and `cancel_token.cancel()` triggers before any Token or ToolCall is emitted.
/// ASSERTS:  TurnOutcome is Cancelled; `harness.messages()` contains only Role::System; the staged query never entered history; pipeline reaches Ready.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   In `Harness::stage_user_query` (`chassis.rs`), call `self.history.push_user_turn(query)` instead of staging it.
#[tokio::test]
async fn step_zero_cancellation_discards_staged_query_without_touching_history() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 502;

        let cancel_token = rig.state.pipeline.turn_cancel_token();
        let cancel_clone = cancel_token.clone();

        // Step 0: Model streams thinking tokens and gets cancelled before any token or tool call
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Thinking(
                "Thinking deeply in Step 0...".to_string(),
            ));
            cancel_clone.cancel();
            let _ = tx.send(LlmResponse::Finished);
        });

        let query = "Unanswered query cancelled during Step 0 thinking";
        let req = rig.turn_request(query, turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Cancelled { .. } => {}
            other => panic!(
                "Expected Cancelled outcome on step 0 cancel, got {:?}",
                other
            ),
        }

        // Wait for router thread to process VoxEvent::Cancelled
        let _ = rig
            .wait_for_event(
                |ev| matches!(ev, VoxEvent::Cancelled { turn_id: tid, .. } if *tid == turn_id),
                Duration::from_secs(5),
            )
            .await
            .expect("VoxEvent::Cancelled must be emitted on event channel");

        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5))
                .await,
            "terminal event must drive the pipeline to Ready"
        );

        // Assert the staged query never entered canonical history.
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let messages = harness.messages();

        let has_user_msg = messages.iter().any(|m| m.role == Role::User);
        assert!(
            !has_user_msg,
            "A Step 0 query must stay staged until an assistant artifact exists!"
        );
        assert!(
            messages.iter().any(|m| m.role == Role::System),
            "System prompt must be retained"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  StopTurn event aborts active Working turn, clears StepInbox, cancels playback, and returns pipeline to Ready without unmounting harness.
/// SCENARIO: Turn is executing tools in Working state with messages in StepInbox; user triggers StopTurn (Esc step 1).
/// ASSERTS:  Pipeline transitions to Ready, the harness remains mounted (Some), and StepInbox is cleared.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In on_stop_turn, transition pipeline to InteractionState::Idle and take() harness.
#[tokio::test]
async fn stop_turn_aborts_active_turn_and_transitions_to_ready_without_ending_session() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1201;

        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::channel(1);
        let (release_tx, release_rx) = tokio::sync::mpsc::channel(1);
        let tool = Arc::new(HoldTool {
            entered_tx,
            release_rx: tokio::sync::Mutex::new(release_rx),
        });

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(tool);
            harness.inbox().push(InboxMessage::new(
                "stale steering".to_string(),
                QueuedMessageDelivery::Immediate,
                1700000000000,
            ));
        }

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-stop-turn".to_string(),
                name: "hold_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Active query before StopTurn", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        // Wait until tool starts executing in Working
        entered_rx.recv().await.expect("tool entered");
        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Working,
            "pipeline must be in Working state while tool executes"
        );

        // Esc Step 1: send StopTurn event
        rig.send_event(VoxEvent::StopTurn);

        // Assert pipeline transitions to Ready (bounded 500ms check)
        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_millis(500))
                .await,
            "pipeline must transition to Ready on StopTurn"
        );

        // Assert harness remains mounted and inbox is cleared
        {
            let guard = rig.state.harness.lock();
            let harness = guard
                .as_ref()
                .expect("Harness must remain mounted in app_state");
            assert!(
                harness.inbox().is_empty(),
                "StepInbox must be synchronously cleared on StopTurn"
            );
        }

        let _ = release_tx.send(()).await;
        let outcome = handle.await.expect("turn join");
        assert!(
            matches!(outcome, TurnOutcome::Cancelled { .. }),
            "turn outcome must be Cancelled, got {:?}",
            outcome
        );
    })
    .await
    .expect("test timed out");
}

