use super::*;

/// PURPOSE:  Ensure thinking/reasoning tokens do not leak into speech synthesis or unthrottled IPC events.
/// SCENARIO: Model streams LlmResponse::Thinking followed by conversational tokens and Finished.
/// ASSERTS:  tts_rx receives only the spoken clauses without thinking text; the accumulator holds only assistant response text.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   router.rs: Route Thinking deltas directly into handle_token.
#[tokio::test]
async fn zero_tool_turn_demuxes_thinking_tokens_away_from_tts() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 101;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Thinking(
                "Step 1: Analyzing user query.\nStep 2: Formulating response.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Token(
                "The weather today is sunny and clear.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("How is the weather today?", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Completed {
                turn_id: tid,
                assistant_response,
            } => {
                assert_eq!(tid, turn_id);
                assert_eq!(assistant_response, "The weather today is sunny and clear.");
                assert!(
                    !assistant_response.contains("Analyzing user query"),
                    "thinking tokens leaked into assistant_response"
                );
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        let tts_cmds = rig.drain_tts_commands();
        assert!(
            !tts_cmds.is_empty(),
            "Spoken text must be dispatched to TTS"
        );
        for cmd in tts_cmds {
            if let TtsCommand::Generate { text, .. } = cmd {
                assert!(
                    !text.contains("Analyzing user query"),
                    "Thinking text leaked into TTS: {}",
                    text
                );
                assert!(
                    !text.contains("Step 1"),
                    "Reasoning leaked into TTS: {}",
                    text
                );
            }
        }

        let acc_text = rig
            .state
            .pipeline_accumulator
            .lock()
            .assistant_response
            .clone();
        assert_eq!(acc_text, "The weather today is sunny and clear.");
        assert!(
            !acc_text.contains("Step 1"),
            "Accumulator must quarantine thinking tokens"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Ensure a 0-tool turn in allow_tools mode latches to Ready only after all audio has drained.
/// SCENARIO: Stream finishes with 0 tools (Key 1 satisfied: turn_open == false); audio is still active.
/// ASSERTS:  State remains Speaking while jobs > 0; transitions to Ready when pending jobs reaches 0 (Key 2 satisfied).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   llm.rs: In on_llm_finished, transition to Ready unconditionally without checking audio_active.
#[tokio::test]
async fn zero_tool_turn_with_interim_filler_latches_to_ready_only_after_playback_drains() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 102;

        rig.state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Thinking);
        rig.state
            .pipeline
            .pending_tts_jobs
            .store(1, Ordering::Relaxed);

        // Signal LlmFinished via authentic production routing while 1 pending synthesis job is active
        rig.send_event(VoxEvent::LlmFinished { turn_id });
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::LlmFinished { turn_id: tid } if *tid == turn_id),
            Duration::from_secs(5),
        )
        .await
        .expect("LlmFinished routed");

        // RULE-EVT-09 §3: LlmFinished marks llm_done = true; state remains in Thinking until PlaybackStarted
        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Thinking,
            "State must remain in Thinking on LlmFinished while pending audio synthesis has not started"
        );

        // Sound card begins playback -> transitions to Speaking (RULE-EVT-09 §1)
        rig.send_event(VoxEvent::PlaybackStarted { turn_id });
        assert!(
            rig.wait_for_state(InteractionState::Speaking, Duration::from_secs(5))
                .await,
            "PlaybackStarted must transition state to Speaking"
        );

        // Calling playback_finished via authentic VoxEvent while 1 job is pending must defer Ready
        rig.send_event(VoxEvent::PlaybackFinished {
            turn_id,
        });
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::PlaybackFinished { turn_id: tid, .. } if *tid == turn_id),
            Duration::from_secs(5),
        )
        .await
        .expect("PlaybackFinished routed");
        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::Speaking,
            "State must remain Speaking while pending_synthesis_jobs > 0"
        );

        // Now clear pending jobs (Key 2 satisfied) and signal sound card playback finished
        rig.state
            .pipeline
            .pending_tts_jobs
            .store(0, Ordering::Relaxed);
        rig.send_event(VoxEvent::PlaybackFinished {
            turn_id,
        });

        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5))
                .await,
            "Two-Key Latch must transition deterministically to Ready when audio drains"
        );
    })
    .await
    .expect("test timed out");
}

// ============================================================================
// Section 3: Scene 2 — 1-Tool Preamble Turn (Preamble Preservation & Universal Tools)
// ============================================================================

/// PURPOSE:  Ensure spoken preamble text emitted before tool calls is preserved in conversation history.
/// SCENARIO: Model outputs "Checking your calendar..." followed by search_memory tool call.
/// ASSERTS:  History holds assistant message containing the preamble text without chunker buffer discard.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   router.rs: Clear accumulator or discard preamble upon ToolCall.
#[tokio::test]
async fn preamble_tokens_before_tool_call_are_preserved_in_history_without_chunker_clear() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 201;

        // Step 1: Model streams spoken preamble, then issues search_memory tool call
        // Pass 0: Preamble speech + search_memory tool call
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Let me look that up in your notes.".to_string(),
            ));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-search-1".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "meeting notes" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        // Pass 1: Terminal answer after tool observation
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "You have a meeting with Sarah tomorrow.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("When is my meeting?", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;

        match outcome {
            TurnOutcome::Completed {
                assistant_response, ..
            } => {
                assert_eq!(
                    assistant_response,
                    "You have a meeting with Sarah tomorrow."
                );
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        // Verify preamble was dispatched to TTS as InterimFiller
        let tts_cmds = rig.drain_tts_commands();
        let preamble_cmd = tts_cmds.iter().find(|cmd| {
            if let TtsCommand::Generate { text, .. } = cmd {
                text.contains("look that up")
            } else {
                false
            }
        });
        assert!(
            preamble_cmd.is_some(),
            "Preamble speech must be dispatched to TTS as InterimFiller"
        );

        // Verify preamble text is committed in history as the initiating assistant message
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness must be mounted");
        let messages = harness.messages();
        let preamble_msg = messages.iter().find(|m| {
            m.role == Role::Assistant
                && m.content.contains("look that up")
                && m.tool_calls.is_some()
        });
        assert!(
            preamble_msg.is_some(),
            "Preamble text must be recorded in assistant history initiating tools"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Ensure Duplex state cycling transitions Working -> Speaking on playback start, and Speaking -> Working on playback finish when LLM is active.
/// SCENARIO: Preamble playback fires PlaybackStarted and PlaybackFinished while llm_done == false.
/// ASSERTS:  Pipeline transitions to Speaking on PlaybackStarted, and back to Working on PlaybackFinished per RULE-EVT-09.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   playback.rs: In on_playback_started, do not transition from Working to Speaking.
#[tokio::test]
async fn preamble_audio_playback_retains_working_state_during_tool_execution() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 202;

        rig.state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Working);
        rig.state
            .pipeline
            .set_current_activity(Some(&vox_core::core::events::ActivityEnvelope {
                kind: vox_core::core::events::ActivityKind::Tool,
                name: "test_tool".to_string(),
                call_id: Some("call-1".to_string()),
            }));

        // Onset of interim filler audio must transition state to Speaking (RULE-EVT-09 §1)
        rig.send_event(VoxEvent::PlaybackStarted { turn_id });
        assert!(
            rig.wait_for_state(InteractionState::Speaking, Duration::from_secs(5))
                .await,
            "PlaybackStarted must transition state to Speaking"
        );

        // Completion of interim filler audio while llm_done == false must return to Working (RULE-EVT-09 §2)
        rig.send_event(VoxEvent::PlaybackFinished { turn_id });
        assert!(
            rig.wait_for_state(InteractionState::Working, Duration::from_secs(5))
                .await,
            "PlaybackFinished while llm_done == false and tools active must return to Working"
        );
    })
    .await
    .expect("test timed out");
}

