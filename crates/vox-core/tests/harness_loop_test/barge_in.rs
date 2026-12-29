use super::*;

/// PURPOSE:  Scenario A (Step 0 Thinking, phase != Committed) barge-in discards the staged query, stashes it as continuation prefix, and merges with new speech.
/// SCENARIO: User speaks "search for"; model streams interim tokens in Step 0 Thinking; user interrupts with " the budget report".
/// ASSERTS:  On TranscriptFinal the scripted second pass receives the merged query and the turn completes.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In Scenario A (`interrupt.rs`), omit `take_staged_query()`.
#[tokio::test]
async fn pre_working_thinking_barge_in_aborts_stream_and_merges_prompt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1203;

        // Verify Step 0 uncommitted provenance (staged query has not committed to messages)
        assert!(
            !rig.state
                .harness
                .lock()
                .as_ref()
                .unwrap()
                .messages()
                .iter()
                .any(|m| m.role == Role::User),
            "user query must remain staged and uncommitted to history at turn onset"
        );

        // Model starts streaming in Step 0 Thinking (streaming paused to simulate in-flight thinking)
        let (stream_pause_tx, stream_pause_rx) = std::sync::mpsc::channel();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Token("Searching".to_string()));
            let _ = stream_pause_rx.recv();
            let _ = tx.send(LlmResponse::Finished);
        });

        // Push second step for when merged prompt arrives
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Found the budget report.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("search for", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle =
            tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        // Wait until pipeline enters Thinking and stream begins
        assert!(
            rig.wait_for_state(InteractionState::Thinking, Duration::from_millis(500))
                .await,
            "pipeline must enter Thinking in Step 0"
        );

        // Trigger SpeechStart during Step 0 Thinking (Scenario A)
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });

        assert!(
            rig.wait_for_state(InteractionState::Listening, Duration::from_millis(500))
                .await,
            "pipeline must transition to Listening on SpeechStart"
        );

        // Release first LLM stream
        let _ = stream_pause_tx.send(());

        // Send TranscriptFinal with continuation; turn_id is not advanced until Stage 2 TranscriptFinal
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text: " the budget report".to_string(),
        });

        // Assert merged turn dispatched to LLM
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline && rig.dispatch_count() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            rig.dispatch_count(),
            2,
            "merged query must dispatch to LLM in Thinking"
        );

        // Verify history holds merged query
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            let found = {
                let guard = rig.state.harness.lock();
                guard
                    .as_ref()
                    .map(|h| {
                        h.messages().iter().any(|m| {
                            m.role == Role::User && m.content == "search for the budget report"
                        })
                    })
                    .unwrap_or(false)
            };
            if found {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            assert!(
                harness
                    .messages()
                    .iter()
                    .any(|m| m.role == Role::User && m.content == "search for the budget report"),
                "history must record merged prompt as single Role::User message"
            );
        }
        let _ = turn_handle.await.expect("turn task panicked");
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Scenario B (Step K >= 1 Thinking, phase Committed) barge-in preserves committed tool steps, clears accumulator without continuation prefix, and appends standalone Role::User.
/// SCENARIO: Turn executes Step 0 tool; in Step 1 Thinking, user interrupts with "Also check the weather".
/// ASSERTS:  Step 1 stream aborts; Step 0 [User, Assistant(call), Tool(result)] preserved in history; continuation_prefix is EMPTY; new speech commits as standalone Role::User on top of tool history.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In interrupt.rs, call stash_for_continuation() unconditionally during Thinking.
#[tokio::test]
async fn mid_turn_thinking_barge_in_preserves_committed_tools_and_pushes_standalone_user_message() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1204;

        let simple_tool = Arc::new(SimpleTestTool {
            name: "simple_scen_b".to_string(),
        });
        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(simple_tool);
        }

        // Step 0: model issues a tool call that commits
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-mid-turn-scen-b".to_string(),
                name: "simple_scen_b".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 1: pause LLM in Thinking
        let (step1_pause_tx, step1_pause_rx) = std::sync::mpsc::channel();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Token("I found the notes.".to_string()));
            let _ = step1_pause_rx.recv();
            let _ = tx.send(LlmResponse::Finished);
        });

        // Step 2: for when steering speech is dispatched
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Here is the weather.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Initial query for Scenario B", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle =
            tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        // Wait until Step 0 completes tool execution and advances to Step 1 Thinking (500ms max)
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            let committed = {
                let guard = rig.state.harness.lock();
                guard
                    .as_ref()
                    .map(|h| h.messages().iter().any(|m| matches!(m.role, Role::Tool)))
                    .unwrap_or(false)
            };
            if committed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            assert!(
                harness
                    .messages()
                    .iter()
                    .any(|m| matches!(m.role, Role::Tool)),
                "tool steps must be committed to history after Step 0 commits tool"
            );
        }

        // Trigger SpeechStart during Step 1 Thinking (Scenario B)
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });

        assert!(
            rig.wait_for_state(InteractionState::Listening, Duration::from_millis(500))
                .await,
            "pipeline must transition to Listening on Scenario B interrupt"
        );

        // Assert Step 0 committed tool steps remain preserved in history
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            let messages = harness.messages();
            assert!(
                messages
                    .iter()
                    .any(|m| m.role == Role::User && m.content == "Initial query for Scenario B"),
                "Step 0 user query must remain in history"
            );
            assert!(
                messages.iter().any(|m| m.role == Role::Assistant
                    && m.tool_calls
                        .as_ref()
                        .map(|c| !c.is_empty())
                        .unwrap_or(false)),
                "Step 0 tool call must remain in history"
            );
            assert!(
                messages.iter().any(|m| m.role == Role::Tool),
                "Step 0 tool result must remain in history"
            );
        }

        // Assert continuation_prefix was NOT stashed (preventing prompt duplication)
        {
            let acc = rig.state.pipeline_accumulator.lock();
            assert!(
                acc.continuation_prefix.is_empty(),
                "Scenario B must call acc.clear(); continuation_prefix must be empty, but was '{}'",
                acc.continuation_prefix
            );
        }

        let _ = step1_pause_tx.send(());

        // Send TranscriptFinal with steering text
        let new_turn_id = rig.state.pipeline.peek_turn_id();
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id: new_turn_id,
            text: "Also check the weather".to_string(),
        });

        // Wait for steering turn to dispatch
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline && rig.dispatch_count() < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Assert new speech committed as standalone Role::User without Step 0 prepended
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            let messages = harness.messages();
            let standalone_user = messages
                .iter()
                .find(|m| m.role == Role::User && m.content == "Also check the weather");
            assert!(
                standalone_user.is_some(),
                "Scenario B must append new speech as standalone Role::User, not merged with Step 0"
            );
        }
        let _ = turn_handle.await.expect("turn task panicked");
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Scenario C (Working) user voice barge-in mutes audio, preserves in-flight tools during SpeechStart, and on non-empty TranscriptFinal cancels the turn, advances turn_id, and does not pollute StepInbox per RULE-HARN-18.
/// SCENARIO: Turn is executing tool in Working; user speaks; tool finishes; non-empty TranscriptFinal arrives.
/// ASSERTS:  turn_token is NOT cancelled on SpeechStart in Working; non-empty TranscriptFinal cancels the prior turn (TurnOutcome::Cancelled) and leaves StepInbox empty of voice transcripts.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   transcript.rs: Inject voice transcript into StepInbox during Working instead of cancelling turn and advancing turn_id.
#[tokio::test]
async fn active_working_speech_cancels_turn_and_advances_dialogue_without_inbox_injection() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1205;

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
        }

        // Pass 0: tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-scen-c-working".to_string(),
                name: "hold_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Scenario C query", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle =
            tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        // Wait until tool is executing in Working
        entered_rx.recv().await.expect("tool entered");
        assert_eq!(rig.state.pipeline.state(), InteractionState::Working);

        // User begins speaking during Working (Scenario C Stage 1)
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });

        tokio::time::sleep(Duration::from_millis(50)).await;

        // Stage 1 invariant: in-flight tool execution was NOT cancelled on SpeechStart (RULE-EVT-08C)
        assert!(
            !rig.state.pipeline.turn_cancel_token().is_cancelled(),
            "turn_token must NOT be cancelled during Working SpeechStart"
        );

        // Release the hold tool so it finishes
        let _ = release_tx.send(()).await;

        // Stage 2: Send non-empty TranscriptFinal (real barge-in per RULE-EVT-08 §2b)
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text: "New user interruption query".to_string(),
        });

        let outcome = turn_handle.await.expect("turn join");
        assert!(
            matches!(outcome, TurnOutcome::Cancelled { .. }),
            "prior turn must resolve to Cancelled upon real barge-in, got {:?}",
            outcome
        );

        // Invariant RULE-HARN-18: StepInbox must NOT have voice transcripts injected
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().unwrap();
        assert_eq!(
            harness.inbox().len(),
            0,
            "StepInbox must remain empty; voice barge-in must never inject synthetic messages into inbox"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Fast tool completing in Working while user speech is in progress waits at step boundary via wait_if_speech_held until TranscriptFinal arrives.
/// SCENARIO: Tool finishes quickly (e.g. 10ms); speech hold is active; coordinator holds at step boundary; when TranscriptFinal pushes message, hold releases and Step 1 dispatches.
/// ASSERTS:  Coordinator does not dispatch Step 1 while is_speech_held is true; dispatches Step 1 immediately upon TranscriptFinal.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In StepInbox::wait_if_speech_held, return immediately without awaiting notify.
#[tokio::test]
async fn active_working_fast_tool_waits_at_step_boundary_until_user_speech_finalizes() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1206;

        let simple_tool = Arc::new(SimpleTestTool {
            name: "simple_fast_tool".to_string(),
        });
        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(simple_tool);
        }

        // Pass 0: fast tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-fast-tool".to_string(),
                name: "simple_fast_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 1: response after hold released
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Step 1 response after hold.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Engage speech hold on StepInbox before turn boundary
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            harness.inbox().engage_speech_hold();
        }

        let req = rig.turn_request("Fast tool with speech hold", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle = tokio::spawn(async move {
            Harness::execute_turn(&harness_arc, req).await
        });

        // Wait a short duration: tool completes fast, but coordinator must be held by wait_if_speech_held
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Assert Step 1 has NOT dispatched yet because speech hold is active
        assert_eq!(
            rig.dispatch_count(), 1,
            "coordinator must hold at step boundary while speech hold is active; dispatch_count must be 1"
        );

        // Now user speech finalizes, pushing message to inbox and releasing hold
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            harness.inbox().push(InboxMessage::new(
                "Late arriving speech".to_string(),
                QueuedMessageDelivery::Immediate,
                1700000000000,
            ));
        }

        // Held coordinator must wake and dispatch Step 1
        let outcome = turn_handle.await.expect("turn join");
        assert!(matches!(outcome, TurnOutcome::Completed { .. }));
        assert_eq!(
            rig.dispatch_count(), 2,
            "coordinator must resume and dispatch Step 1 once speech hold is released"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().unwrap();
        let messages = harness.messages();
        assert!(
            messages
                .iter()
                .any(|m| m.role == Role::User && m.content == "Late arriving speech"),
            "steering instruction 'Late arriving speech' must be present in history as Role::User"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Empty speech transcript (cough / false VAD trigger) during Working releases speech hold and resumes ReAct loop without aborting to Ready.
/// SCENARIO: SpeechStart occurs in Working; TranscriptFinal("") arrives; hold releases; pipeline remains active in Working/Thinking and completes turn with zero lost work.
/// ASSERTS:  release_speech_hold() releases hold; pipeline does not abort to Ready; loop completes turn cleanly.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In on_transcript_final, let empty speech during a held turn transition to InteractionState::Ready.
#[tokio::test]
async fn active_working_empty_speech_releases_hold_and_resumes_react_loop_without_aborting() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1207;

        let simple_tool = Arc::new(SimpleTestTool {
            name: "simple_cough_tool".to_string(),
        });
        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(simple_tool);
        }

        // Pass 0: tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-cough-tool".to_string(),
                name: "simple_cough_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 1: final response
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Turn finished after cough.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Engage speech hold on inbox simulating SpeechStart in Working
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            harness.inbox().engage_speech_hold();
        }

        // Set pipeline state to Listening as speech is active
        rig.state.pipeline.set_state(InteractionState::Listening);

        let req = rig.turn_request("Query with false VAD cough", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle =
            tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        // Empty speech arrives on event channel
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text: "".to_string(),
        });

        // Poll for speech hold release (500ms max)
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            let released = {
                let guard = rig.state.harness.lock();
                guard
                    .as_ref()
                    .map(|h| !h.inbox().is_speech_held())
                    .unwrap_or(false)
            };
            if released {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            assert!(
                !harness.inbox().is_speech_held(),
                "speech hold must be released upon empty transcript"
            );
        }

        assert_ne!(
            rig.state.pipeline.state(),
            InteractionState::Ready,
            "pipeline must not abort to Ready on false VAD / cough during active tool turn"
        );

        let outcome = turn_handle.await.expect("turn join");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "loop must complete turn with zero lost work, got {:?}",
            outcome
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Ensure false barge-in (noise/cough) during Thinking does not wedge or abort the cognitive loop, but resumes token streaming at Step 4.
/// SCENARIO: Turn is in Step 0 Thinking streaming tokens; user coughs (SpeechStart -> Listening); STT yields empty transcript (Stage 2 false barge-in).
/// ASSERTS:  Pipeline transitions Thinking -> Listening -> Thinking and the cognitive loop completes with the full response.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   transcript.rs: In empty transcript path, transition unconditionally to Ready instead of resuming Thinking when llm_done == false.
#[tokio::test]
async fn cognitive_loop_resumes_on_false_barge_in_in_thinking() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1401;

        // Model pass 0: first token then pause (simulate in-flight thinking)
        let (pause_tx, pause_rx) = std::sync::mpsc::channel();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Token("Thinking...".to_string()));
            let _ = pause_rx.recv();
            let _ = tx.send(LlmResponse::Token(" and answered.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("What is the speed of sound?", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle =
            tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        // Wait until pipeline enters Thinking
        assert!(
            rig.wait_for_state(InteractionState::Thinking, Duration::from_millis(500))
                .await,
            "pipeline must enter Thinking at onset"
        );

        // Acoustic interruption (Stage 1: cough/noise)
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });

        assert!(
            rig.wait_for_state(InteractionState::Listening, Duration::from_millis(500))
                .await,
            "SpeechStart must transition state to Listening"
        );

        // Semantic resolution (Stage 2: empty transcript = false barge-in per RULE-EVT-08 §2a)
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text: "".to_string(),
        });

        // Loop must resume in Thinking!
        assert!(
            rig.wait_for_state(InteractionState::Thinking, Duration::from_millis(500))
                .await,
            "Empty transcript with llm_done == false must resume state to Thinking"
        );

        // Unpause LLM stream
        let _ = pause_tx.send(());

        let outcome = turn_handle.await.expect("turn join");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "resumed turn must complete successfully, got {:?}",
            outcome
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  A stale-turn PlaybackFinished must not transition the active Speaking turn.
/// SCENARIO: Active turn 1403 is Speaking; stale finish for 1402 arrives, followed by an
///           active-turn LlmFinished FIFO sentinel and a valid active PlaybackFinished.
/// ASSERTS:  The stale event is dropped (state stays Speaking after the sentinel proves it
///           was consumed); the valid active event transitions Speaking -> Ready (RULE-EVT-09 §2).
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   pipeline/assistant/playback.rs: Drop the active_turn_id epoch guard on PlaybackFinished.
#[tokio::test]
async fn stale_playback_finished_is_dropped_and_active_turn_is_resolved() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let stale_turn_id = 1402;
        let active_turn_id = 1403;

        rig.state
            .pipeline
            .turn_id
            .store(active_turn_id, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Speaking);
        // Keep audio outstanding so the LlmFinished sentinel cannot itself close the turn.
        rig.state
            .pipeline
            .pending_tts_jobs
            .store(1, Ordering::Relaxed);

        rig.send_event(VoxEvent::PlaybackFinished {
            turn_id: stale_turn_id,
        });
        // FIFO sentinel: when llm_done latches, the stale event ahead of it was consumed.
        rig.send_event(VoxEvent::LlmFinished {
            turn_id: active_turn_id,
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !rig.state.pipeline.is_llm_done() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            rig.state.pipeline.is_llm_done(),
            "the active-turn sentinel must reach the router before quiescence is asserted"
        );
        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Speaking,
            "a stale-turn PlaybackFinished must NOT transition the active Speaking turn"
        );

        // With audio drained, the epoch guard is the only remaining barrier. A stale
        // PlaybackFinished must still leave the active turn in Speaking.
        // The positive control below then accepts the same event for the active turn.
        rig.state
            .pipeline
            .pending_tts_jobs
            .store(0, Ordering::Relaxed);
        rig.send_event(VoxEvent::PlaybackFinished {
            turn_id: stale_turn_id,
        });
        common::harness::assert_pipeline_state_stable(
            || rig.state.pipeline.state(),
            InteractionState::Speaking,
            Duration::from_millis(300),
            "a stale PlaybackFinished with drained audio must not transition the active turn",
        )
        .await;

        // Positive control: the same event with the active turn_id must be accepted.
        rig.send_event(VoxEvent::PlaybackFinished {
            turn_id: active_turn_id,
        });
        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5))
                .await,
            "active-turn PlaybackFinished with drained audio must transition Speaking -> Ready"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch loss of current_activity envelope when recovering from a Stage 2 false barge-in during tool execution.
/// SCENARIO: Turn is in Working with current_activity set to an ActivityEnvelope; SpeechStart transitions to Listening; TranscriptFinal arrives empty.
/// ASSERTS:  Pipeline transitions Working -> Listening -> Working; current_activity is preserved and NOT wiped per RULE-EVT-08 §1 and §2a.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   interrupt.rs: Clear current_activity or pass None when returning to Working on empty transcript.
#[tokio::test]
async fn tool_active_false_barge_in_restores_working_with_intact_activity() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1404;

        rig.state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);
        let envelope = vox_core::core::events::ActivityEnvelope {
            kind: vox_core::core::events::ActivityKind::Tool,
            name: "search_memory".to_string(),
            call_id: Some("call-1404".to_string()),
        };

        // Set initial Working state with activity envelope
        *rig.state.pipeline.current_activity.write() = Some(envelope.clone());
        rig.state.pipeline.set_state(InteractionState::Working);

        // Stage 1: User coughs / acoustic onset during Working
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });

        assert!(
            rig.wait_for_state(InteractionState::Listening, Duration::from_millis(500))
                .await,
            "SpeechStart must transition state to Listening"
        );

        // RULE-EVT-08 §1 invariant: current_activity is PRESERVED through Listening
        assert!(
            rig.state.pipeline.current_activity.read().is_some(),
            "current_activity must be preserved through Listening transition"
        );

        // Stage 2: STT yields empty transcript (false barge-in)
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text: "   ".to_string(),
        });

        assert!(
            rig.wait_for_state(InteractionState::Working, Duration::from_millis(500))
                .await,
            "Empty transcript with tool active must restore Working state"
        );

        let restored_activity = rig.state.pipeline.current_activity.read().clone();
        assert_eq!(
            restored_activity,
            Some(envelope),
            "current_activity must remain intact with original activity envelope upon return to Working"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  A duplicate non-held `TranscriptFinal` for the active turn while `Thinking` must never spawn a second concurrent loop on the same `turn_id` (ISS-02).
/// SCENARIO: Turn 1601 is in flight in `Thinking` (stream paused mid-pass, no speech hold engaged); a second `TranscriptFinal` for 1601 arrives without `SpeechStart`.
/// ASSERTS:  The in-flight pass is cancelled and rotated exactly once: one dispatch under 1601 and one under the new turn id 1602 (never two under 1601), the peeked turn advances to 1602, and the original handle resolves `Cancelled`.
/// CLASS:    concurrency
/// REQUIRES: none
/// MUTANT:   `on_transcript_final`: drop the `turn_in_flight` single-flight rotation and dispatch the duplicate as a fresh loop under the same `turn_id`.
#[tokio::test]
async fn duplicate_final_while_thinking_rotates_once_without_second_loop_on_same_turn() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let turn_id = 1601;
        let (stream_pause_tx, stream_pause_rx) = std::sync::mpsc::channel();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::Token("Searching".to_string()));
            let _ = stream_pause_rx.recv();
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Rotated answer.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let harness_arc = Arc::clone(&rig.state.harness);
        let request = rig.turn_request("original query", turn_id);
        let turn_handle =
            tokio::spawn(async move { Harness::execute_turn(&harness_arc, request).await });

        assert!(
            rig.wait_for_state(InteractionState::Thinking, Duration::from_secs(5))
                .await,
            "pipeline must enter Thinking for the in-flight turn"
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && rig.dispatch_count() < 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(rig.dispatch_count(), 1, "exactly one pass must be in flight");
        assert!(
            !rig.state
                .harness
                .lock()
                .as_ref()
                .expect("Harness mounted")
                .inbox()
                .is_speech_held(),
            "scenario requires a non-held duplicate final (no SpeechStart hold)"
        );

        // Duplicate final for the ACTIVE turn, no SpeechStart (non-held).
        rig.send_event(VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Assistant,
            turn_id,
            text: "duplicate final".to_string(),
        });

        // Wait for the router to rotate the turn id first, then release the
        // paused step so the single-threaded scripted worker can accept turn+1.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline
            && rig.state.pipeline.peek_turn_id() != turn_id + 1
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            rig.state.pipeline.peek_turn_id(),
            turn_id + 1,
            "rotation must advance the active turn exactly once"
        );

        // Release the paused first pass; it must resolve Cancelled, not complete.
        let _ = stream_pause_tx.send(());
        let outcome = turn_handle.await.expect("turn task panicked");
        assert!(
            matches!(outcome, TurnOutcome::Cancelled { .. }),
            "the superseded in-flight turn must resolve Cancelled, got {outcome:?}"
        );

        // Rotation dispatches exactly once under the next turn id.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && rig.dispatch_count() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            rig.dispatch_count(),
            2,
            "the duplicate final must rotate and dispatch exactly once more"
        );

        // Quiescence: both producers are done (original resolved, rotation
        // dispatched). Per-turn dispatch counts prove no second concurrent
        // loop ever ran on the same turn_id.
        let requests = rig.requests();
        assert_eq!(
            requests.iter().filter(|(tid, _)| *tid == turn_id).count(),
            1,
            "turn {turn_id} must have exactly one dispatch: {requests:?}"
        );
        assert_eq!(
            requests.iter().filter(|(tid, _)| *tid == turn_id + 1).count(),
            1,
            "rotated turn {} must have exactly one dispatch: {requests:?}",
            turn_id + 1
        );
        assert_eq!(rig.dispatch_count(), 2, "no third dispatch may appear");
    })
    .await
    .expect("duplicate_final_while_thinking_rotates_once_without_second_loop_on_same_turn timed out");
}

// ============================================================================
// Section 14: Domain 5 — Background Tasks, Timeout Promotion & Router Wake-Up
// ============================================================================
