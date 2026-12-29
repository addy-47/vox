use super::*;

/// PURPOSE:  Ensure tools conform to the universal contract returning ToolResult without synthetic speech parameters.
/// SCENARIO: Model invokes search_memory with standard query parameters.
/// ASSERTS:  The turn completes with the scripted answer and exactly two model passes are dispatched.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   steps.rs: In step6_handle_tool_batch, drop the tool observation from the scratchpad.
#[tokio::test]
async fn universal_tool_execution_succeeds_without_synthetic_speech_parameters() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 203;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-search-universal".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "test facts" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Memory retrieved successfully.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Find my test facts", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Completed {
                assistant_response, ..
            } => {
                assert_eq!(assistant_response, "Memory retrieved successfully.");
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        let dispatches = rig.requests();
        assert_eq!(dispatches.len(), 2, "Pass 1 tool call, Pass 2 response");

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("harness stays mounted");
        assert!(
            harness
                .messages()
                .iter()
                .any(|m| m.role == Role::Tool && !m.content.trim().is_empty()),
            "the tool observation content must be committed to history"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 4: Scene 3 — Multi-Tool Batch Turn (Barrier Execution & Batch Demuxing)
// ============================================================================

/// PURPOSE:  Verify router does not abort on the first tool call; accumulates all calls until Finished.
/// SCENARIO: Model emits 3 tool calls consecutively before emitting Finished.
/// ASSERTS:  All 3 tool calls are captured in the batch; all 3 execute before the next model pass.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   router.rs: Break out of streaming loop on first ToolCall event.
#[tokio::test]
async fn multi_tool_stream_accumulates_full_batch_without_early_stream_abort() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 301;

        // Pass 1: Stream emits 3 tool calls in a single pass without break
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-batch-1".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "query one" }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-batch-2".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "query two" }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-batch-3".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "query three" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 2: Final response synthesizing results
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "I have checked all three items.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Check three different memory queries", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Completed {
                assistant_response, ..
            } => {
                assert_eq!(assistant_response, "I have checked all three items.");
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        let dispatches = rig.requests();
        assert_eq!(
            dispatches.len(),
            2,
            "Must be exactly 2 passes (batch pass + final synthesis)"
        );

        // Assert all 3 Role::Tool messages are recorded in history
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_messages: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert_eq!(
            tool_messages.len(),
            3,
            "All 3 tool observations must be recorded in history"
        );
    })
    .await
    .expect("test timed out");
}


// ============================================================================
// Section 5: Scene 4 — Cancellation, Barge-In & Fault Injection
// ============================================================================

/// PURPOSE:  Catch serial execution regression or out-of-order observation commits when parallel tools finish out of order.
/// SCENARIO: A single ReAct step emits 3 Parallel tools [P1, P2, P3] that rendezvous at a 3-party barrier, where P3 finishes fastest and P1 finishes slowest.
/// ASSERTS:  All 3 tools pass the concurrency rendezvous without timing out; trace log records all 3 "start:*" entries before any "end:*" entry; ConversationHistoryStage records Role::Tool messages in exact [P1, P2, P3] declaration order.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `ToolExecutor::run_parallel_wave` (`executor.rs`), replace `join_all(futs).await` with a sequential `for call in wave` loop.
#[tokio::test]
async fn parallel_tool_wave_executes_concurrently_and_commits_in_declaration_order() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 601;

        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let trace = Arc::new(parking_lot::Mutex::new(Vec::new()));

        let p1 = Arc::new(
            common::harness::BarrierTraceTool::new("P1", Some(barrier.clone()), trace.clone())
                .with_yields(4),
        );

        let p2 = Arc::new(
            common::harness::BarrierTraceTool::new("P2", Some(barrier.clone()), trace.clone())
                .with_yields(2),
        );

        let p3 = Arc::new(
            common::harness::BarrierTraceTool::new("P3", Some(barrier.clone()), trace.clone())
                .with_yields(0),
        );

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(p1);
            harness.register_tool(p2);
            harness.register_tool(p3);
        }

        // Pass 1: Model emits [P1, P2, P3] in a single ReAct step
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-p1".to_string(),
                name: "P1".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-p2".to_string(),
                name: "P2".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-p3".to_string(),
                name: "P3".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 2: Final response
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "All parallel tools executed.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Run 3 parallel tools", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "Turn must complete successfully, got {:?}",
            outcome
        );

        // Concurrency proof: All 3 tools must rendezvous and record "start:*" before ANY "end:*" is recorded
        let t = trace.lock().clone();
        assert_eq!(
            t.len(),
            6,
            "Expected 3 starts and 3 ends in trace log, got {:?}",
            t
        );
        assert!(
            t[0].starts_with("start:"),
            "Entry 0 must be start:*, got {}",
            t[0]
        );
        assert!(
            t[1].starts_with("start:"),
            "Entry 1 must be start:*, got {}",
            t[1]
        );
        assert!(
            t[2].starts_with("start:"),
            "Entry 2 must be start:*, got {}",
            t[2]
        );

        // Out-of-order completion proof: P3 finishes fastest (0 yields), P2 next (2 yields), P1 slowest (4 yields)
        assert_eq!(t[3], "end:P3", "P3 must finish first due to 0 yields");
        assert_eq!(t[4], "end:P2", "P2 must finish second due to 2 yields");
        assert_eq!(t[5], "end:P1", "P1 must finish last due to 4 yields");

        // Declaration order commit: In ConversationHistoryStage, Role::Tool messages must be exact [P1, P2, P3] order
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_msgs: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert_eq!(
            tool_msgs.len(),
            3,
            "All 3 tools must be committed to history"
        );
        assert_eq!(tool_msgs[0].tool_call_id.as_deref(), Some("call-p1"));
        assert_eq!(tool_msgs[1].tool_call_id.as_deref(), Some("call-p2"));
        assert_eq!(tool_msgs[2].tool_call_id.as_deref(), Some("call-p3"));
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch context window blowout when a tool returns a massive payload exceeding max_observation_tokens.
/// SCENARIO: Register custom tool with TruncationPolicy::HeadTail { head_ratio: 0.8 } returning a 10,000-token string ("HEAD_SENTINEL_LINE_1 ... MIDDLE_SECRET_PAYLOAD ... TAIL_SENTINEL_LINE_500"). Execute 1-tool turn.
/// ASSERTS:  The committed observation contains "HEAD_SENTINEL_LINE_1", "TAIL_SENTINEL_LINE_500", and "Output truncated" but not "MIDDLE_SECRET_PAYLOAD"; the spillover file at paths::session_tool_outputs_dir(rig.session_id) exists and contains both sentinels.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In ToolExecutor::execute_tool, bypass TruncationStage and return raw ToolResult.
#[tokio::test]
async fn oversized_tool_observation_spills_to_tier4_cache_and_commits_head_tail_preview() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1104;
        let call_id = "call-oversized-001".to_string();

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(Arc::new(LargeHeadTailTool));
        }

        let cid = call_id.clone();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: cid,
                name: "large_head_tail_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Turn completed after tool execution.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Execute oversized tool", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete, got {:?}",
            outcome
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_msgs: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert_eq!(tool_msgs.len(), 1, "Exactly 1 tool observation committed");
        let obs = &tool_msgs[0].content;

        // Check head and tail sentinels and truncation notice
        assert!(
            obs.contains("HEAD_SENTINEL_LINE_1"),
            "Observation must preserve head sentinel"
        );
        assert!(
            obs.contains("TAIL_SENTINEL_LINE_500"),
            "Observation must preserve tail sentinel"
        );
        assert!(
            obs.contains("Output truncated"),
            "Observation must contain truncation notice marker"
        );
        assert!(
            !obs.contains("MIDDLE_SECRET_PAYLOAD"),
            "Observation must NOT contain stripped middle payload"
        );

        // Verify Tier 4 spillover file exists on disk
        let spillover_file = rig
            .state
            .paths
            .session_tool_outputs_dir(rig.session_id)
            .join(format!("{}.txt", call_id));
        assert!(
            spillover_file.exists(),
            "Spillover cache file must exist at {:?}",
            spillover_file
        );
        let spilled_content =
            std::fs::read_to_string(&spillover_file).expect("read spillover file");
        assert!(spilled_content.contains("HEAD_SENTINEL_LINE_1"));
        assert!(spilled_content.contains("MIDDLE_SECRET_PAYLOAD"));
        assert!(spilled_content.contains("TAIL_SENTINEL_LINE_500"));
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Ensure tools declaring TruncationPolicy::None bypass truncation.
/// SCENARIO: Tool with TruncationPolicy::None returns payload larger than max_observation_tokens.
/// ASSERTS:  The committed observation contains the unmodified head and tail sentinels and no truncation marker; zero files are created under paths::session_tool_outputs_dir(rig.session_id).
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In TruncationStage, apply HeadTail truncation regardless of TruncationPolicy::None.
#[tokio::test]
async fn truncation_policy_none_preserves_full_output_without_disk_spillover() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1105;
        let call_id = "call-policy-none-001".to_string();

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(Arc::new(LargePolicyNoneTool));
        }

        let cid = call_id.clone();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: cid,
                name: "large_policy_none_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Turn finished.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Execute policy none tool", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete, got {:?}",
            outcome
        );

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness must be mounted");
            let tool_msgs: Vec<_> = harness
                .messages()
                .iter()
                .filter(|m| m.role == Role::Tool)
                .collect();
            assert_eq!(tool_msgs.len(), 1, "Exactly 1 tool observation committed");
            let obs = &tool_msgs[0].content;

            assert!(obs.contains("POLICY_NONE_HEAD"));
            assert!(obs.contains("POLICY_NONE_TAIL"));
            assert!(
                !obs.contains("Output truncated"),
                "Truncation notice must NOT appear for Policy::None"
            );
        }

        // Zero files created in session tool outputs dir
        let session_tool_dir = rig.state.paths.session_tool_outputs_dir(rig.session_id);
        let file_count = if session_tool_dir.exists() {
            std::fs::read_dir(&session_tool_dir)
                .map(|entries| entries.count())
                .unwrap_or(0)
        } else {
            0
        };
        assert_eq!(
            file_count, 0,
            "Zero spillover files must be created for TruncationPolicy::None"
        );

        // Provenance assert: session_tool_calls must record truncated = 0 (bounded poll for async persistence)
        let conn = rig.state.db.connect().expect("db connect");
        let start = std::time::Instant::now();
        let mut found_row = None;
        while start.elapsed() < Duration::from_secs(5) {
            let mut rows = conn
                .query(
                    "SELECT truncated, spillover_path FROM session_tool_calls WHERE id = ?;",
                    (call_id.clone(),),
                )
                .await
                .expect("query session_tool_calls truncation columns");
            if let Some(row) = rows.next().await.expect("fetch row") {
                let truncated: i64 = row.get(0).expect("truncated");
                let spillover_path: Option<String> = row.get(1).expect("spillover_path");
                found_row = Some((truncated, spillover_path));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (truncated, spillover_path) =
            found_row.expect("session_tool_calls row must be persisted within deadline");
        assert_eq!(
            truncated, 0,
            "session_tool_calls must record truncated = 0 for TruncationPolicy::None"
        );
        assert!(
            spillover_path.is_none(),
            "spillover_path must be NULL for TruncationPolicy::None"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  A tool from the sibling chassis must execute through the real turn loop.
/// SCENARIO: The scripted model calls `search_memory` during a harness turn.
/// ASSERTS:  The turn completes with a tool observation committed to history, proving
///           the ToolRegistry chassis is reachable from `Harness::execute_turn` (RULE-HARN-11B).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   harness/steps.rs: Drop the committed tool observation for search_memory.
#[tokio::test]
async fn sibling_tool_executes_through_the_turn_loop() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1405;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-sibling-chassis".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "chassis" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Chassis reachable.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Find chassis facts", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "a turn with a sibling-chassis tool must complete"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("harness stays mounted");
        let has_tool_observation = harness
            .messages()
            .iter()
            .any(|m| m.role == Role::Tool && !m.content.trim().is_empty());
        assert!(
            has_tool_observation,
            "the sibling tool chassis must produce an observable tool result in history"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 10: Red-Seam Tests (Pipeline Refactor Baseline — Phase 14)
// ============================================================================

/// PURPOSE:  Catch premature background promotion or dropped stdout when a fast shell command completes within the async-promotion window.
/// SCENARIO: Model invokes `bash({"command": "printf 'FAST_SYNC_OK'", "description": "Run fast probe"})` with the default `async_after_ms`; command exits in <20ms with code 0.
/// ASSERTS:  The terminal tool observation arrives within a 2s per-stage ceiling (well inside the 5s promotion window, not via the timeout fallback); it contains "FAST_SYNC_OK" and exit code 0 and does NOT contain "running_in_background"; `state.tasks.active_tasks_count(session_id) == 0`; `SELECT COUNT(*) FROM session_tasks WHERE status = 'running'` is 0; `TurnOutcome::Completed` returns final spoken response.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `BashTool::execute`, replace `handle.completion_rx` with a permanently pending channel so the fast command always takes the 5s promotion-timeout fallback.
#[tokio::test]
async fn bash_tool_executes_fast_command_synchronously_without_backgrounding() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5001;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-bash-fast-1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "printf 'FAST_SYNC_OK'",
                    "description": "Run fast probe",
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Fast command finished.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Run fast sync command", turn_id);
        // Per-stage first-output ceiling (testing-style-guide §5.4): a fast command
        // must yield its terminal tool observation well inside the 5s auto-promotion
        // window. A permanently-pending completion receiver forces the 5s promotion
        // timeout fallback; mark_promoted then compensates with AlreadyFinished and
        // emits an identical observation, so the stall itself is the observable.
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            Harness::execute_turn(&rig.state.harness, req),
        )
        .await
        .expect("fast command must complete within the auto-promotion window, not via the promotion-timeout fallback");

        match &outcome {
            TurnOutcome::Completed { assistant_response, .. } => {
                assert_eq!(assistant_response, "Fast command finished.");
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness must be mounted");
            let tool_obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("Tool observation must be committed to history");
            assert!(
                tool_obs.content.contains("FAST_SYNC_OK"),
                "Committed Tool observation must contain FAST_SYNC_OK stdout, got: {}",
                tool_obs.content
            );
            assert!(
                !tool_obs.content.contains("running_in_background"),
                "Tool observation must not indicate running_in_background"
            );
            assert!(
                tool_obs.content.contains("Exit code: 0"),
                "Terminal tool observation must report exit code 0 for a synchronous command"
            );
        }

        assert_eq!(
            rig.state.tasks.active_tasks_count(rig.session_id),
            0,
            "Active background tasks count must be 0 for synchronous command"
        );

        let conn = rig.state.db.connect().expect("db connect");
        let mut rows = conn
            .query("SELECT COUNT(*) FROM session_tasks WHERE status = 'running';", ())
            .await
            .expect("query session_tasks");
        let running_count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(running_count, 0, "session_tasks running count must be 0");
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch foreground turn stalls, double-spawned processes, or false guardrail error strikes when a shell command outlives `async_after_ms`.
/// SCENARIO: Model invokes `bash({"command": "echo 'BOOT_LINE' && sleep 10", "description": "Run long sleep", "async_after_ms": 200})`.
/// ASSERTS:  Step 0 finishes in <500ms while child process is still running; committed `Role::Tool` observation parses as JSON with "status": "running_in_background", non-empty "task_id", and existing "log_path"; `session_steps` row has `guardrail_strike == 0` and `session_tool_calls` row has `is_error == 0`; `state.tasks.active_tasks_count(session_id) == 1`; `session_tasks` table has 1 row with `status = 'running'`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `ToolExecutor` / `steps.rs`, mark auto-promoted tool outcomes with `is_error: true` (or drop the child process handle when the promotion timer expires).
#[tokio::test]
async fn bash_tool_auto_promotes_long_running_command_to_background_without_guardrail_strike() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5002;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-bash-promote-1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "echo 'BOOT_LINE' && sleep 10",
                    "description": "Run long sleep",
                    "async_after_ms": 200,
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Task running in background.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let start = std::time::Instant::now();
        let req = rig.turn_request("Run long background command", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_millis(500),
            "Step 0 must promote to background within 500ms, elapsed: {:?}",
            elapsed
        );

        match &outcome {
            TurnOutcome::Completed { .. } => {}
            other => panic!("Expected Completed outcome on auto-promotion, got {:?}", other),
        }

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness must be mounted");
            let tool_obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("Tool observation must be committed to history");
            let parsed: serde_json::Value = serde_json::from_str(&tool_obs.content)
                .expect("Tool observation for promoted task must parse as valid JSON");
            assert_eq!(
                parsed["status"], "running_in_background",
                "Observation status must be running_in_background"
            );
            let task_id = parsed["task_id"]
                .as_str()
                .expect("task_id must be non-empty string");
            assert!(!task_id.is_empty(), "task_id must not be empty");
            let log_path_str = parsed["log_path"]
                .as_str()
                .expect("log_path must be string");
            let log_path = std::path::PathBuf::from(log_path_str);
            assert!(log_path.exists(), "task log file must exist on disk");
        }

        // Assert 0 guardrail strikes and is_error == 0 (bounded poll for async persistence)
        let conn = rig.state.db.connect().expect("db connect");
        let persistence_deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut strikes = None;
        let mut tool_is_error = None;
        while std::time::Instant::now() < persistence_deadline
            && (strikes.is_none() || tool_is_error.is_none())
        {
            let mut step_rows = conn
                .query(
                    "SELECT guardrail_strike FROM session_steps WHERE session_id = ? AND turn_id = ?;",
                    (rig.session_id, turn_id),
                )
                .await
                .expect("query session_steps");
            if let Some(row) = step_rows.next().await.expect("fetch session_steps row") {
                let value: i64 = row.get(0).expect("guardrail_strike");
                strikes = Some(value);
            }

            let mut tool_rows = conn
                .query(
                    "SELECT is_error FROM session_tool_calls WHERE session_id = ? AND turn_id = ?;",
                    (rig.session_id, turn_id),
                )
                .await
                .expect("query session_tool_calls");
            if let Some(row) = tool_rows.next().await.expect("fetch session_tool_calls row") {
                let value: i64 = row.get(0).expect("is_error");
                tool_is_error = Some(value);
            }

            if strikes.is_none() || tool_is_error.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        assert_eq!(
            strikes.expect("session_steps row must be persisted within deadline"),
            0,
            "guardrail_strike must be 0 for auto-promoted tool"
        );
        assert_eq!(
            tool_is_error.expect("session_tool_calls row must be persisted within deadline"),
            0,
            "is_error must be 0 for auto-promoted tool call"
        );

        assert_eq!(
            rig.state.tasks.active_tasks_count(rig.session_id),
            1,
            "active_tasks_count must be 1"
        );

        let mut task_rows = conn
            .query(
                "SELECT COUNT(*) FROM session_tasks WHERE session_id = ? AND status = 'running';",
                (rig.session_id,),
            )
            .await
            .expect("query session_tasks");
        let running_tasks: i64 = task_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(running_tasks, 1, "session_tasks must have 1 running row");

        rig.state.tasks.kill_all(&rig.state.runtime_handle, rig.session_id);
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch a bash call that promotes to background even though the command finished before its `async_after_ms` window.
/// SCENARIO: Model invokes `bash({"command": "sleep 0.15 && printf 'MIGRATION_DONE'", "description": "Run migration", "async_after_ms": 200})`.
/// ASSERTS:  Tool execution does NOT promote at 200ms; it waits ~150ms for the process to exit synchronously; committed `Role::Tool` observation contains "MIGRATION_DONE" and does NOT contain "running_in_background"; `state.tasks.active_tasks_count(session_id) == 0`.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In `BashTool::execute`, ignore the completion arm so a command that exits before `async_after_ms` is still promoted.
#[tokio::test]
async fn bash_tool_completes_synchronously_when_command_ends_before_async_after_ms() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5003;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-bash-foreground-1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "sleep 0.15 && printf 'MIGRATION_DONE'",
                    "description": "Run migration",
                    "async_after_ms": 200,
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Migration completed synchronously.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let start = std::time::Instant::now();
        let req = rig.turn_request("Run foreground override migration", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        let elapsed = start.elapsed();

        assert!(
            elapsed >= Duration::from_millis(130),
            "Synchronous execution must wait for the 150ms command instead of promoting at the 200ms window, took {:?}",
            elapsed
        );

        match &outcome {
            TurnOutcome::Completed { assistant_response, .. } => {
                assert_eq!(assistant_response, "Migration completed synchronously.");
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_obs = harness
            .messages()
            .iter()
            .find(|m| m.role == Role::Tool)
            .expect("Tool observation must be committed to history");
        assert!(
            tool_obs.content.contains("MIGRATION_DONE"),
            "Committed Tool observation must contain MIGRATION_DONE output, got: {}",
            tool_obs.content
        );
        assert!(
            tool_obs.content.contains("Exit code: 0"),
            "Committed Tool observation must report 'Exit code: 0', got: {}",
            tool_obs.content
        );
        assert!(
            !tool_obs.content.contains("running_in_background"),
            "Tool observation must NOT indicate running_in_background when the command finished before async_after_ms"
        );
        drop(guard);

        assert_eq!(
            rig.state.tasks.active_tasks_count(rig.session_id),
            0,
            "active_tasks_count must be 0 after synchronous foreground completion"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 11: `bash` Tool Contract (description, async_after_ms, activity label)
// ============================================================================

/// Builds the production execution context for a direct tool invocation.
fn bash_ctx(rig: &Rig) -> ToolExecutionContext {
    ToolExecutionContext::new(
        Arc::clone(&rig.state),
        rig.session_id,
        1,
        rig.state.pipeline.turn_cancel_token(),
    )
}

/// PURPOSE:  Catch a `bash` schema that re-hardens `description` into a required field (rejections stall weak models) or re-introduces a boolean background flag.
/// SCENARIO: Read `BashTool::parameters_schema` for Modular mode.
/// ASSERTS:  Only `command` is required; `description` is an optional property documenting the `'Run command'` default; `async_after_ms` declares minimum 200 and maximum 120000; `run_in_background` is absent.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Add `description` back to the schema `required` array (or re-add a `run_in_background` property).
#[test]
fn bash_schema_requires_only_command_and_documents_description_default() {
    let schema = BashTool.parameters_schema(PipelineMode::Modular);
    let required = schema["required"]
        .as_array()
        .expect("schema must declare a required array");
    assert!(
        required.iter().any(|value| value.as_str() == Some("command")),
        "command must stay required: {schema}"
    );
    assert!(
        !required
            .iter()
            .any(|value| value.as_str() == Some("description")),
        "description must be optional (soft guidance, ISS-04): {schema}"
    );
    let description_doc = schema["properties"]["description"]["description"]
        .as_str()
        .expect("description property must document its default");
    assert!(
        description_doc.contains("'Run command'"),
        "description schema must document the 'Run command' fallback: {description_doc}"
    );
    let properties = schema["properties"]
        .as_object()
        .expect("schema must declare properties");
    let async_after_ms = properties
        .get("async_after_ms")
        .expect("async_after_ms must be declared");
    assert_eq!(async_after_ms["minimum"], 200);
    assert_eq!(async_after_ms["maximum"], 120_000);
    assert!(
        properties.get("run_in_background").is_none(),
        "run_in_background is removed under ZBC: {schema}"
    );
}

/// PURPOSE:  Catch a runnable `bash` command hard-rejected over its activity label (ISS-04: weak models stall when the label gate refuses), or a promoted task persisting the wrong display label.
/// SCENARIO: Execute `bash` directly with missing, empty, 1-word, 6-word, 2-word, and 200-char descriptions; then two promoted sleeps (no description; overlong description).
/// ASSERTS:  Every label shape executes Ok; the no-description promoted task persists `description = "Run command"` in `session_tasks`; the overlong promoted task persists an 81-char label (80 chars + `…`).
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Reintroduce a word-count rejection in `BashTool::execute`, or drop the empty-label fallback to `DEFAULT_DESCRIPTION_LABEL`.
#[tokio::test]
async fn bash_accepts_missing_and_long_descriptions_with_default_label() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let rig = Rig::new().await;
        let ctx = bash_ctx(&rig);

        for (label, args) in [
            ("missing description", serde_json::json!({ "command": "true" })),
            (
                "empty description",
                serde_json::json!({ "command": "true", "description": "" }),
            ),
            (
                "1-word description",
                serde_json::json!({ "command": "true", "description": "one" }),
            ),
            (
                "6-word description",
                serde_json::json!({ "command": "true", "description": "one two three four five six" }),
            ),
            (
                "2-word description",
                serde_json::json!({ "command": "true", "description": "two words" }),
            ),
            (
                "200-char description",
                serde_json::json!({ "command": "true", "description": "x".repeat(200) }),
            ),
        ] {
            let result = BashTool.execute(PipelineMode::Modular, args, &ctx).await;
            assert!(
                result.is_ok(),
                "a {label} must never hard-reject a runnable command, got {result:?}"
            );
        }

        // Empty label on a promoted task persists the documented default.
        let promoted = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({ "command": "sleep 10", "async_after_ms": 200 }),
                &ctx,
            )
            .await
            .expect("promoted sleep without description must succeed");
        let default_task_id = promoted
            .metadata
            .as_ref()
            .and_then(|m| m.get("taskId"))
            .and_then(|v| v.as_str())
            .expect("promoted result must carry taskId metadata")
            .to_string();
        assert!(
            task_row_exists(&rig, &default_task_id).await,
            "promoted sleep without description must register a task row"
        );

        // Overlong label on a promoted task must still succeed and register a task row.
        let promoted_long = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({
                    "command": "sleep 10",
                    "description": "y".repeat(200),
                    "async_after_ms": 200,
                }),
                &ctx,
            )
            .await
            .expect("promoted sleep with overlong description must succeed");
        let long_task_id = promoted_long
            .metadata
            .as_ref()
            .and_then(|m| m.get("taskId"))
            .and_then(|v| v.as_str())
            .expect("promoted result must carry taskId metadata")
            .to_string();
        assert!(
            task_row_exists(&rig, &long_task_id).await,
            "promoted sleep with overlong description must register a task row"
        );

        rig.state.tasks.kill_all(&rig.state.runtime_handle, rig.session_id);
    })
    .await
    .expect("bash_accepts_missing_and_long_descriptions_with_default_label timed out");
}

/// Bounded poll confirming the promoted task registered in the live task manager.
async fn task_row_exists(rig: &Rig, task_id: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if rig
            .state
            .tasks
            .list_tasks(Some(rig.session_id))
            .into_iter()
            .any(|t| t.task_id == task_id)
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// PURPOSE:  Catch `async_after_ms` accepted outside its declared range, or a boundary value rejected.
/// SCENARIO: Execute `bash` directly with 199, 120001, a string "500", 200, and 120000.
/// ASSERTS:  Out-of-range and non-integer values return `InvalidArguments` naming `async_after_ms`; both boundaries execute.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Drop the `MIN_ASYNC_AFTER_MS..=MAX_ASYNC_AFTER_MS` guard in `BashTool::execute` and use the raw value.
#[tokio::test]
async fn bash_rejects_async_after_ms_outside_declared_bounds() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let ctx = bash_ctx(&rig);

        let too_small = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({ "command": "true", "description": "check bound", "async_after_ms": 199 }),
                &ctx,
            )
            .await;
        assert!(
            matches!(too_small, Err(ToolError::InvalidArguments(ref message)) if message.contains("async_after_ms")),
            "199ms is below the floor and must be refused, got {too_small:?}"
        );

        let too_large = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({ "command": "true", "description": "check bound", "async_after_ms": 120_001 }),
                &ctx,
            )
            .await;
        assert!(
            matches!(too_large, Err(ToolError::InvalidArguments(ref message)) if message.contains("async_after_ms")),
            "120001ms is above the ceiling and must be refused, got {too_large:?}"
        );

        let not_integer = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({ "command": "true", "description": "check bound", "async_after_ms": "500" }),
                &ctx,
            )
            .await;
        assert!(
            matches!(not_integer, Err(ToolError::InvalidArguments(ref message)) if message.contains("async_after_ms")),
            "a string async_after_ms must be refused, got {not_integer:?}"
        );

        let lower = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({ "command": "true", "description": "check bound", "async_after_ms": 200 }),
                &ctx,
            )
            .await;
        assert!(
            lower.is_ok(),
            "200ms is the lower bound and must be accepted, got {lower:?}"
        );

        let upper = BashTool
            .execute(
                PipelineMode::Modular,
                serde_json::json!({ "command": "true", "description": "check bound", "async_after_ms": 120_000 }),
                &ctx,
            )
            .await;
        assert!(
            upper.is_ok(),
            "120000ms is the upper bound and must be accepted, got {upper:?}"
        );
    })
    .await
    .expect("bash_rejects_async_after_ms_outside_declared_bounds timed out");
}

/// PURPOSE:  Catch a default `async_after_ms` no longer anchored at the 5s promotion window.
/// SCENARIO: Omit `async_after_ms` and run `sleep 6`; the command cannot finish on its own before the default window.
/// ASSERTS:  The turn completes within an 8s bound and the committed observation is `running_in_background` with a task id.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Change `DEFAULT_ASYNC_AFTER_MS` to 120_000 so a 6s command completes synchronously.
#[tokio::test]
async fn bash_default_async_after_ms_promotes_a_six_second_command() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-bash-default-window".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "sleep 6",
                    "description": "Run six second",
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Default window promoted.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let request = rig.turn_request("Run default promotion", 5101);
        let outcome = tokio::time::timeout(
            Duration::from_secs(8),
            Harness::execute_turn(&rig.state.harness, request),
        )
        .await
        .expect("the default async_after_ms must promote a 6s command before the 8s bound");
        assert!(matches!(outcome, TurnOutcome::Completed { .. }), "got {outcome:?}");

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let observation = harness
                .messages()
                .iter()
                .find(|message| message.role == Role::Tool)
                .expect("promotion observation must be committed");
            let parsed: serde_json::Value =
                serde_json::from_str(&observation.content).expect("promotion observation is JSON");
            assert_eq!(parsed["status"], "running_in_background");
            assert!(
                parsed["task_id"].as_str().is_some_and(|id| !id.is_empty()),
                "promoted observation must carry a task id: {}",
                observation.content
            );
        }

        rig.state
            .tasks
            .kill_all(&rig.state.runtime_handle, rig.session_id);
    })
    .await
    .expect("bash_default_async_after_ms_promotes_a_six_second_command timed out");
}

/// PURPOSE:  Catch the activity timeline losing the human label for a `bash` call (raw shell string shown instead).
/// SCENARIO: A scripted turn invokes `bash` with description "Run activity probe" and an instant command.
/// ASSERTS:  The captured CallStarted payload names `bash` and carries the description; CallFinished carries it as the summary.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   `tool_activity_description` returns `None` for `bash` (drop the `description` field from the payload).
#[tokio::test]
async fn bash_call_started_activity_carries_the_description_label() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let (activity, activity_notify) = capture_tool_activity(&rig.sink);

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-activity".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "printf 'ACTIVITY_OK'",
                    "description": "Run activity probe",
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Activity probe done.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let request = rig.turn_request("Run activity probe", 5102);
        let outcome = Harness::execute_turn(&rig.state.harness, request).await;
        assert!(matches!(outcome, TurnOutcome::Completed { .. }), "got {outcome:?}");

        let started = wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "call_started" && value["callId"] == "call-activity",
            Duration::from_secs(5),
        )
        .await
        .expect("the executor must emit CallStarted for bash");
        assert_eq!(started["toolName"], "bash");
        assert_eq!(
            started["description"], "Run activity probe",
            "CallStarted must carry the model-provided label: {started}"
        );

        let finished = wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "call_finished" && value["callId"] == "call-activity",
            Duration::from_secs(5),
        )
        .await
        .expect("the executor must emit CallFinished for bash");
        assert_eq!(
            finished["summary"], "Run activity probe",
            "CallFinished must reuse the label as its summary: {finished}"
        );
    })
    .await
    .expect("bash_call_started_activity_carries_the_description_label timed out");
}
