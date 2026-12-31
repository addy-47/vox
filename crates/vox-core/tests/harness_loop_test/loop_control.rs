use super::*;

/// PURPOSE:  The loop must stop asking the model for another pass after the tool budget is spent.
/// SCENARIO: The model always answers with a tool call, so every pass asks for another.
/// ASSERTS:  The loop dispatches 20 passes and then finishes with one tool-free pass (21 total).
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Raise MAX_TOOL_STEPS or drop the tool-free final pass.
#[tokio::test]
async fn the_tool_loop_stops_at_the_tool_budget() {
    let rig = Rig::new().await;
    // Turn 2 keeps background titling (Turn 0 only) out of the dispatch count.
    let request = rig.turn_request("keep asking", 2);

    let outcome = Harness::execute_turn(&rig.state.harness, request).await;

    assert!(
        matches!(outcome, TurnOutcome::Completed { .. }),
        "the loop must finish with a completed turn, got {:?}",
        outcome
    );
    let requests = rig.requests();
    let expected_dispatches = MAX_TOOL_STEPS + 1;
    assert_eq!(
        requests.len(),
        expected_dispatches,
        "20 tool rounds plus one tool-free pass, got {} dispatches",
        requests.len()
    );
    assert!(
        requests[..MAX_TOOL_STEPS].iter().all(|(_, tools)| *tools),
        "the first 20 passes must offer the tools"
    );
    assert!(
        !requests[MAX_TOOL_STEPS].1,
        "the final pass must be tool-free"
    );
}

/// PURPOSE:  The same question twice must not start a second turn.
/// SCENARIO: The harness history holds the user turn, then the identical question is asked again.
/// ASSERTS:  The turn is refused before dispatch and nothing is sent to the model.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Remove the duplicate check in the intake step.
#[tokio::test]
async fn a_duplicate_query_is_refused_before_the_dispatch() {
    let rig = Rig::new().await;
    {
        let mut guard = rig.state.harness.lock();
        let harness = guard.as_mut().expect("Harness must be mounted");
        harness.push_user_turn("the same question".to_string());
    }

    let request = rig.turn_request("the same question", 4);
    let outcome = Harness::execute_turn(&rig.state.harness, request).await;

    assert!(
        matches!(outcome, TurnOutcome::DuplicateIgnored { .. }),
        "the duplicate must be refused, got {:?}",
        outcome
    );
    assert_eq!(rig.dispatch_count(), 0, "the duplicate must not dispatch");
}

/// PURPOSE:  A turn without a mounted harness must fail loudly.
/// ASSERTS:  The outcome is an error, not a silent success.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Return a completed turn when the harness is missing.
#[tokio::test]
async fn an_unmounted_harness_reports_an_error() {
    let rig = Rig::new().await;
    *rig.state.harness.lock() = None;
    let request = rig.turn_request("no harness", 5);

    let outcome = Harness::execute_turn(&rig.state.harness, request).await;

    assert!(
        matches!(outcome, TurnOutcome::Error { .. }),
        "a missing harness must be an error, got {:?}",
        outcome
    );
    assert_eq!(rig.dispatch_count(), 0);
}

/// PURPOSE:  A finished turn must commit both messages to the history.
/// ASSERTS:  The history holds the user query and the assistant response.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the history commit in the completion path.
#[tokio::test]
async fn a_finished_turn_commits_both_messages() {
    let rig = Rig::new().await;
    let request = rig.turn_request("what happened", 6);

    let outcome = Harness::execute_turn(&rig.state.harness, request).await;
    assert!(matches!(outcome, TurnOutcome::Completed { .. }));

    let guard = rig.state.harness.lock();
    let harness = guard.as_ref().expect("Harness must be mounted");
    let messages = harness.messages();
    assert!(
        messages.iter().any(|m| m.content == "what happened"),
        "the user query must be committed"
    );
    assert!(
        messages.iter().any(|m| m.content == "done"),
        "the assistant response must be committed"
    );
}

/// PURPOSE:  At critical token utilization the turn plays a compaction filler and enters Working before compaction.
/// SCENARIO: The harness history is seeded past the critical threshold (> 85%) and the user speaks again.
/// ASSERTS:  TtsCommand::Generate{InterimFiller} is dispatched with the turn id; pipeline state is Working.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Drop the enter_non_terminal_phase call in step3_execute_compaction.
#[tokio::test]
async fn critical_threshold_plays_the_compaction_filler() {
    let rig = Rig::new().await;
    {
        let mut settings = rig.state.settings.write().unwrap();
        settings.memory.auto_compaction = true;
        settings.memory.context_retrieval_enabled = false;
    }
    {
        let settings = rig.state.settings.read().unwrap().clone();
        let prompt = rig.state.resolve_base_prompt();
        *rig.state.harness.lock() = Some(Harness::new_modular(
            Some(rig.session_id),
            prompt,
            None,
            &settings,
            vox_core::harness::LlmExecutionParams {
                context_window: 8192,
                wire_context_window: Some(8192),
                max_output_tokens: Some(512),
                reasoning_enabled: false,
                temperature: 0.7,
            },
            rig.llm_tx.clone(),
            true,
        ));
    }
    rig.state.pipeline.set_state(InteractionState::Thinking);
    rig.state
        .pipeline
        .pending_tts_jobs
        .store(0, Ordering::Relaxed);

    // Seed enough history to cross the critical threshold (>85% of ~7680 usable tokens).
    {
        let mut guard = rig.state.harness.lock();
        let harness = guard.as_mut().expect("Harness must be mounted");
        for i in 0..105 {
            harness.push_user_turn(format!(
                "Turn {} user statement with sufficient length and detail to accumulate tokens in accountant memory buffer. We are discussing neural networks, integration testing, and long context tracking across conversational agents.",
                i
            ));
            harness.push_assistant_turn(format!(
                "Turn {} assistant response describing system operations, memory compaction protocols, and pipeline states in detail. High token utilization will trigger inline compaction and transition filler phrase dispatch.",
                i
            ));
        }
    }

    rig.state.pipeline.set_state(InteractionState::Thinking);

    let (release_tx, release_rx) = std::sync::mpsc::channel();
    rig.scripted_llm.push_step(move |tx| {
        let _ = release_rx.recv();
        let _ = tx.send(LlmResponse::Token("Compaction response".to_string()));
        let _ = tx.send(LlmResponse::Finished);
    });

    let req = rig.turn_request("Final query exceeding threshold", 46);
    let harness_arc = Arc::clone(&rig.state.harness);
    let execute_handle =
        tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

    let tts_rx = Arc::clone(&rig.tts_rx);
    let filler_cmd =
        tokio::task::spawn_blocking(move || tts_rx.lock().recv_timeout(Duration::from_secs(10)))
            .await
            .expect("join")
            .expect("Expected filler TtsCommand::Generate on critical threshold");

    match filler_cmd {
        vox_core::services::tts::TtsCommand::Generate { turn_id, text } => {
            assert_eq!(turn_id, 46);
            assert!(
                vox_core::harness::TRANSITION_MESSAGES_EN.contains(&text.as_str()),
                "filler text '{}' must be from TRANSITION_MESSAGES_EN",
                text
            );
        }
        other => panic!("Expected TtsCommand::Generate for filler, got {:?}", other),
    }

    assert_eq!(
        rig.state.pipeline.state(),
        InteractionState::Working,
        "state must transition to Working when critical compaction filler is dispatched"
    );
    assert!(
        rig.state.pipeline.pending_tts_jobs.load(Ordering::Relaxed) >= 1,
        "pending_synthesis_jobs must be incremented when filler is dispatched"
    );

    let _ = release_tx.send(());
    let _ = execute_handle.await.expect("join ok");
}

// ============================================================================
// Section 2: Scene 1 — 0-Tool Conversational Turn (3-Stream Demuxing & Two-Key Latch)
// ============================================================================

/// PURPOSE:  Catch hard turn abort on reaching MAX_TOOL_STEPS instead of synthesizing a final tool-free spoken answer.
/// SCENARIO: Configure Harness with `max_steps = 3`; scripted LLM emits a tool call on Steps 0, 1, and 2, then on the forced summary pass (`allow_tools == false`) emits final spoken text.
/// ASSERTS:  LLM worker receives 4 requests total; requests 0..=2 have non-empty `tools`, request 3 has `tools.is_empty()` (or `None`); TurnOutcome is Completed with final summary text dispatched to TTS; all 3 tool steps (6 messages) + final Assistant message are in `harness.messages()`.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In `execute_loop_iterations` (`loop.rs`), return `TurnOutcome::Error` when `step_index >= max_steps` instead of setting `allow_tools = false`.
#[tokio::test]
async fn step_ceiling_breach_disables_tools_and_forces_spoken_summary_pass() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 605;

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.set_max_steps(3);
        }

        // Pass 0 (Step 0): tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-step-0".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "step 0" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 1 (Step 1): tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-step-1".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "step 1" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 2 (Step 2): tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-step-2".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "step 2" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 3 (Forced Summary Pass with allow_tools == false): Final spoken summary
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Final synthesized summary after reaching step limit.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Exhaust tool step limit", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Completed {
                ref assistant_response,
                ..
            } => {
                assert_eq!(
                    assistant_response,
                    "Final synthesized summary after reaching step limit."
                );
            }
            other => panic!(
                "Expected Completed outcome after forced summary pass, got {:?}",
                other
            ),
        }

        // Assert: LLM worker received 4 requests total; requests 0..=2 have non-empty tools, request 3 has false (tool-free)
        let requests = rig.requests();
        assert_eq!(
            requests.len(),
            4,
            "Expected 4 dispatches (3 tool steps + 1 summary pass), got {}",
            requests.len()
        );
        assert!(requests[0].1, "Pass 0 must offer tools");
        assert!(requests[1].1, "Pass 1 must offer tools");
        assert!(requests[2].1, "Pass 2 must offer tools");
        assert!(
            !requests[3].1,
            "Pass 3 (summary pass) must be tool-free (allow_tools == false)"
        );

        // Assert: TTS received final synthesized summary
        let tts_cmds = rig.drain_tts_commands();
        let turn_response_cmd = tts_cmds.iter().find(|cmd| {
            matches!(cmd, TtsCommand::Generate { text, .. }
                if text.contains("Final synthesized summary"))
        });
        assert!(
            turn_response_cmd.is_some(),
            "Summary pass must dispatch final synthesized summary to TTS"
        );

        // Assert: Conversation history holds all 3 tool steps (3 Assistant + 3 Tool) + final Assistant summary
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
            "All 3 tool observations must be committed"
        );
        let assistant_msgs: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Assistant)
            .collect();
        assert_eq!(
            assistant_msgs.len(),
            4,
            "3 intermediate tool calls + 1 final summary pass"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 7: Domain 3 Guardrails, Observation Truncation & Mid-Loop Compaction
// ============================================================================

/// PURPOSE:  Catch infinite or 20-step runaway loops when model repeats exact same tool call and arguments.
/// SCENARIO: Model calls search_memory({"query": "same"}) repeatedly. Strike 1 triggers on 3rd identical call, injecting [SYSTEM WARNING: into Role::Tool observation. Model calls it 4th time (Strike 2), forcing allow_tools = false and synthesizing spoken summary on pass 5.
/// ASSERTS:  Total dispatches = 5 (not 21); passes 0..=3 have tools enabled; pass 4 has allow_tools == false; 3rd observation contains [SYSTEM WARNING: and identical; outcome is Completed.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In GuardrailsStage, return GuardrailAction::Proceed unconditionally without checking identical fingerprints.
#[tokio::test]
async fn identical_tool_call_loop_triggers_strike_one_warning_then_strike_two_circuit_breaker() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1101;

        // Pass 0 (Call 1)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-1".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "same query" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 1 (Call 2)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-2".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "same query" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 2 (Call 3 -> Strike 1 warning injected into observation)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-3".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "same query" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 3 (Call 4 -> Strike 2 circuit breaker strips tools)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-4".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "same query" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 4 (Forced Summary Pass with allow_tools == false)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Synthesized summary after circuit break.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Trigger identical tool loop", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete successfully, got {:?}",
            outcome
        );

        let requests = rig.requests();
        assert_eq!(
            requests.len(),
            5,
            "Expected 5 dispatches total (4 tool passes + 1 summary pass), got {}",
            requests.len()
        );
        assert!(requests[0].1, "Pass 0 must offer tools");
        assert!(requests[1].1, "Pass 1 must offer tools");
        assert!(requests[2].1, "Pass 2 must offer tools");
        assert!(requests[3].1, "Pass 3 must offer tools");
        assert!(
            !requests[4].1,
            "Pass 4 (summary pass) must be tool-free (allow_tools == false)"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_msgs: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert!(
            tool_msgs.len() >= 3,
            "At least 3 tool observations must be committed"
        );
        let third_obs = &tool_msgs[2].content;
        assert!(
            third_obs.contains("[SYSTEM WARNING:") && third_obs.contains("identical"),
            "3rd observation must contain Strike 1 warning for identical call loop, got: {}",
            third_obs
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch alternating A -> B -> A -> B tool oscillation loops.
/// SCENARIO: Model alternates search_memory({"query": "alpha"}) and web_search({"query": "beta"}) across steps (A, B, A, B -> Strike 1 warning on 4th call; then A -> Strike 2 circuit break -> tool-free summary pass).
/// ASSERTS:  4th observation contains [SYSTEM WARNING: and ping_pong; pass following Strike 2 has allow_tools == false; outcome is Completed.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In GuardrailsStage, disable the ping-pong pattern matcher.
#[tokio::test]
async fn ping_pong_alternating_tool_loop_triggers_two_strike_circuit_breaker() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1102;

        // Step 0: Tool A (search_memory)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ping-1".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "alpha" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 1: Tool B (web_search)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-pong-1".to_string(),
                name: "web_search".to_string(),
                arguments: serde_json::json!({ "query": "beta" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 2: Tool A (search_memory)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ping-2".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "alpha" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 3: Tool B (web_search) -> Strike 1 warning on 4th alternating call!
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-pong-2".to_string(),
                name: "web_search".to_string(),
                arguments: serde_json::json!({ "query": "beta" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 4: Tool A (search_memory) -> Strike 2 circuit breaker!
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ping-3".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "alpha" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 5: Summary pass (allow_tools == false)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Summary after ping pong break.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Trigger ping pong loop", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete successfully, got {:?}",
            outcome
        );

        let requests = rig.requests();
        assert_eq!(
            requests.len(),
            6,
            "Expected 6 dispatches (5 tool steps + 1 summary pass), got {}",
            requests.len()
        );
        assert!(
            requests[0..=4].iter().all(|(_, tools)| *tools),
            "Steps 0..=4 must offer tools"
        );
        assert!(
            !requests[5].1,
            "Pass following Strike 2 must have allow_tools == false"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_msgs: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert!(
            tool_msgs.len() >= 4,
            "At least 4 tool observations must be committed"
        );
        let fourth_obs = &tool_msgs[3].content;
        assert!(
            fourth_obs.contains("[SYSTEM WARNING:") && fourth_obs.contains("ping_pong"),
            "4th observation must contain Strike 1 ping_pong warning, got: {}",
            fourth_obs
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch cascading tool failure loops across consecutive steps without recovery.
/// SCENARIO: Model invokes a failing tool across 3 consecutive steps (Strike 1 warning on Step 2), and fails a 4th time on Step 3 (Strike 2 forces summary pass on Step 4).
/// ASSERTS:  Step 2 observation contains [SYSTEM WARNING: and error_cascade; request 4 has allow_tools == false; outcome is Completed.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In GuardrailsStage, ignore is_error when evaluating error cascade strikes.
#[tokio::test]
async fn consecutive_error_steps_trigger_two_strike_guardrail_and_force_summary() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1103;

        // Step 0: Failing tool call 1
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-err-0".to_string(),
                name: "nonexistent_failing_tool".to_string(),
                arguments: serde_json::json!({ "arg": 0 }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 1: Failing tool call 2
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-err-1".to_string(),
                name: "nonexistent_failing_tool".to_string(),
                arguments: serde_json::json!({ "arg": 1 }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 2: Failing tool call 3 -> 3 consecutive failing steps -> Strike 1 warning!
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-err-2".to_string(),
                name: "nonexistent_failing_tool".to_string(),
                arguments: serde_json::json!({ "arg": 2 }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 3: Failing tool call 4 -> 4th failing step -> Strike 2 circuit break!
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-err-3".to_string(),
                name: "nonexistent_failing_tool".to_string(),
                arguments: serde_json::json!({ "arg": 3 }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 4: Summary pass (allow_tools == false)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Summary after consecutive error circuit break.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Trigger consecutive error cascade", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete successfully, got {:?}",
            outcome
        );

        let requests = rig.requests();
        assert_eq!(
            requests.len(),
            5,
            "Expected 5 dispatches (4 failing steps + 1 summary pass), got {}",
            requests.len()
        );
        assert!(
            requests[0..=3].iter().all(|(_, tools)| *tools),
            "Steps 0..=3 must offer tools"
        );
        assert!(!requests[4].1, "Pass 4 must have allow_tools == false");

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let tool_msgs: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert!(
            tool_msgs.len() >= 3,
            "At least 3 tool observations must be committed"
        );
        let step2_obs = &tool_msgs[2].content;
        assert!(
            step2_obs.contains("[SYSTEM WARNING:") && step2_obs.contains("error_cascade"),
            "Step 2 observation must contain Strike 1 error_cascade warning, got: {}",
            step2_obs
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch mid-loop context overflow and prevent erasure of in-flight active turn steps during inline compaction.
/// SCENARIO: Seed prior turns to ~80% context budget; on Turn N Step 0, model executes tool pushing context >= 85% (Critical); before Step 1 LLM dispatch, inline compaction triggers.
/// ASSERTS:  Older prior turns compacted into <session_context>, while Turn N's Role::User query, Step 0 Role::Assistant(tool_calls), and Step 0 Role::Tool observation remain intact in harness.messages(); session_steps records is_compacted = 1.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In apply_session_context (chassis.rs), wipe the active turn's committed tool steps during mid-loop reset.
#[tokio::test]
async fn mid_loop_critical_budget_triggers_compaction_while_preserving_active_turn_steps() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1106;

        {
            let mut settings = rig.state.settings.write().unwrap();
            settings.memory.auto_compaction = true;
            settings.memory.context_retrieval_enabled = false;
        }

        {
            let settings = rig.state.settings.read().unwrap().clone();
            let prompt = rig.state.resolve_base_prompt();
            *rig.state.harness.lock() = Some(Harness::new_modular(
                Some(rig.session_id),
                prompt,
                None,
                &settings,
                vox_core::harness::LlmExecutionParams {
                    context_window: 8192,
                    wire_context_window: Some(8192),
                    max_output_tokens: Some(512),
                    reasoning_enabled: false,
                    temperature: 0.7,
                },
                rig.llm_tx.clone(),
                true,
            ));
        }

        // Seed prior turns to ~80% context budget (usable budget = 7680; 80% is ~6144 tokens)
        // 90 turns of ~68 tokens each ≈ 6120 tokens (just below 85% Critical threshold of 6528 tokens)
        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(Arc::new(LargeHeadTailTool));
            for i in 0..90 {
                harness.push_user_turn(format!(
                    "Turn {} user statement with sufficient length and detail to accumulate tokens in accountant memory buffer. We are discussing neural networks, integration testing, and long context tracking across conversational agents.",
                    i
                ));
                harness.push_assistant_turn(format!(
                    "Turn {} assistant response describing system operations, memory compaction protocols, and pipeline states in detail. High token utilization will trigger inline compaction and transition filler phrase dispatch.",
                    i
                ));
            }
        }

        // Turn N Step 0: model calls a tool returning an observation that pushes total tokens >= 85% (Critical)
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-step0-mid".to_string(),
                name: "large_head_tail_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Turn N Step 1: LLM dispatch after inline compaction
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Summary after inline compaction.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Turn N active query needing tool investigation", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete, got {:?}",
            outcome
        );

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness must be mounted");
            let messages = harness.messages();

            // 1. Verify older prior turns were compacted into session_context prompt
            let has_old_turn_0 = messages.iter().any(|m| m.content.contains("Turn 0 user statement"));
            assert!(
                !has_old_turn_0,
                "Older historical turns must be compacted and removed from active message history"
            );

            // 2. Verify Turn N's active User query remains intact
            let active_user_msg = messages.iter().find(|m| m.role == Role::User && m.content.contains("Turn N active query"));
            assert!(
                active_user_msg.is_some(),
                "Turn N active user query must be preserved intact after mid-loop compaction"
            );

            // 3. Verify Step 0's Role::Assistant tool call remains intact
            let step0_assistant_msg = messages.iter().find(|m| m.role == Role::Assistant && m.tool_calls.as_ref().map(|c| !c.is_empty()).unwrap_or(false));
            assert!(
                step0_assistant_msg.is_some(),
                "Step 0 Role::Assistant tool call must be preserved intact after mid-loop compaction"
            );

            // 4. Verify Step 0's Role::Tool observation remains intact
            let step0_tool_msg = messages.iter().find(|m| m.role == Role::Tool);
            assert!(
                step0_tool_msg.is_some(),
                "Step 0 Role::Tool observation must be preserved intact after mid-loop compaction"
            );
        }

        // 5. Provenance assert: session_compactions must record the completed compaction
        let conn = rig.state.db.connect().expect("db connect");
        let start = std::time::Instant::now();
        let mut found_compacted = false;
        while start.elapsed() < Duration::from_secs(5) {
            let mut rows = conn
                .query(
                    "SELECT COUNT(*) FROM session_compactions WHERE session_id = ? AND status = 'completed';",
                    (rig.session_id,),
                )
                .await
                .expect("query session_compactions");
            if let Some(row) = rows.next().await.expect("fetch row") {
                let count: i64 = row.get(0).expect("count");
                if count >= 1 {
                    found_compacted = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            found_compacted,
            "session_compactions must record completed compaction when mid-loop compaction triggers"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 13: Domain 4 — Two-Phase Mid-Work Interruption, Step Steering & Architectural Clean Boundaries
// ============================================================================

/// PURPOSE:  A completed turn must enqueue exactly one canonical `TurnCompleted` persistence event (single-writer contract).
/// SCENARIO: One scripted turn runs to completion through `Harness::execute_turn`; emissions are counted at the rig's persist-proxy seam, not inferred from the worker's idempotent row.
/// ASSERTS:  Exactly one `TurnCompleted` event for `(session_id, turn_id)` is recorded, and the worker still persists exactly one `turns` row (positive control that the emission reached durable storage).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Pipeline writes its own `TurnCompleted` in addition to the harness canonical write (double enqueue, masked by INSERT OR IGNORE).
#[tokio::test]
async fn completed_turn_enqueues_exactly_one_turn_completed_event() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let turn_id = 1701;
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Single write answer.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let request = rig.turn_request("count my persistence events", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, request).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete, got {outcome:?}"
        );

        // `execute_turn` returns only after finalize flushes the persist
        // queue, so the proxy seam has already recorded every emission.
        {
            let recorded = rig.recorded_persist_events.lock();
            let emissions = recorded
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        vox_core::persistence::PersistenceEvent::TurnCompleted {
                            session_id,
                            turn_id: tid,
                            ..
                        } if *session_id == rig.session_id && *tid == turn_id
                    )
                })
                .count();
            assert_eq!(
                emissions, 1,
                "exactly one TurnCompleted event must be enqueued per completed turn, recorded: {recorded:?}"
            );
        }

        let conn = rig.state.db.connect().expect("db connect");
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM turns WHERE session_id = ? AND turn_id = ?;",
                (rig.session_id, turn_id),
            )
            .await
            .expect("query turns count");
        let persisted: i64 = rows
            .next()
            .await
            .expect("read turns count row")
            .expect("turns count row must exist")
            .get(0)
            .expect("turns count");
        assert_eq!(
            persisted, 1,
            "the single TurnCompleted emission must persist exactly one turns row"
        );
    })
    .await
    .expect("completed_turn_enqueues_exactly_one_turn_completed_event timed out");
}
