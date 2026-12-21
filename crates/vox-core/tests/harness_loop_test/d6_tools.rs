use super::*;

/// PURPOSE:  Catch a return to sequential batch dispatch: a two-party barrier deadlocks when calls run one at a time.
/// SCENARIO: Two barrier tools rendezvous at `Barrier::new(2)` while a third instant tool runs in the same batch.
/// ASSERTS:  The batch returns in under 2s, all 3 outcomes stay in declaration order, and no outcome is an error.
/// CLASS:    concurrency
/// REQUIRES: none
/// MUTANT:   (Wiring) `execute_batch` loops sequentially over `calls`; (Behavioral) sort outcomes by completion instead of declaration index.
#[tokio::test]
async fn test_d6_01_parallel_batch_executes_concurrently_without_barrier() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let rig = Rig::new().await;

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let trace = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(BarrierTraceTool::new(
            "BarrierA",
            Some(barrier.clone()),
            trace.clone(),
        )));
        registry.register(Arc::new(BarrierTraceTool::new(
            "BarrierB",
            Some(barrier.clone()),
            trace.clone(),
        )));
        registry.register(Arc::new(SimpleTestTool {
            name: "Filler".to_string(),
        }));

        let ctx = ToolExecutionContext::new(
            Arc::clone(&rig.state),
            rig.session_id,
            1,
            rig.state.pipeline.turn_cancel_token(),
        );
        let calls = vec![
            CanonicalToolCall {
                id: "call-barrier-a".to_string(),
                name: "BarrierA".to_string(),
                arguments: serde_json::json!({}),
            },
            CanonicalToolCall {
                id: "call-barrier-b".to_string(),
                name: "BarrierB".to_string(),
                arguments: serde_json::json!({}),
            },
            CanonicalToolCall {
                id: "call-filler".to_string(),
                name: "Filler".to_string(),
                arguments: serde_json::json!({}),
            },
        ];

        let started = tokio::time::Instant::now();
        let outcomes =
            ToolExecutor::execute_batch(&registry, PipelineMode::Modular, calls, &ctx).await;
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(2),
            "a sequential batch deadlocks on the barrier: {elapsed:?}"
        );
        let order: Vec<&str> = outcomes.iter().map(|o| o.tool_name.as_str()).collect();
        assert_eq!(
            order,
            ["BarrierA", "BarrierB", "Filler"],
            "outcomes must preserve declaration order"
        );
        assert!(
            outcomes.iter().all(|outcome| !outcome.is_error),
            "all three tools must succeed: {:?}",
            outcomes
                .iter()
                .map(|o| (&o.tool_name, &o.result.content))
                .collect::<Vec<_>>()
        );
        let trace = trace.lock();
        assert_eq!(
            trace
                .iter()
                .filter(|entry| entry.starts_with("start:"))
                .count(),
            2,
            "both barrier tools must start: {trace:?}"
        );
        assert_eq!(
            trace
                .iter()
                .filter(|entry| entry.starts_with("end:"))
                .count(),
            2,
            "both barrier tools must end: {trace:?}"
        );
    })
    .await
    .expect("D6-01 timed out");
}

/// PURPOSE:  Catch trailing tool calls running after `ask_user` suspends, or a lost tool-call/tool-observation pairing.
/// SCENARIO: The model emits `[before_probe, ask_user, after_probe]` in one step; the user skips the question.
/// ASSERTS:  `after_probe` never starts, the skipped call gets an error fallback, and 3 calls yield exactly 3 `Role::Tool` rows.
/// CLASS:    safety-path
/// REQUIRES: none
/// MUTANT:   (Wiring) launch every call in `join_all` before checking for `ask_user`; (Behavioral) omit the skipped fallback outcome.
#[tokio::test]
async fn test_d6_02_ask_user_pre_scan_halts_trailing_calls_and_preserves_bijection() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        *rig.state.event_tx.lock() = Some(rig.pipeline_tx.clone());
        let trace = Arc::new(parking_lot::Mutex::new(Vec::new()));

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(BarrierTraceTool::new(
                "BeforeAsk",
                None,
                trace.clone(),
            )));
            harness.register_tool(Arc::new(AskUserTool));
            harness.register_tool(Arc::new(BarrierTraceTool::new(
                "AfterAsk",
                None,
                trace.clone(),
            )));
        }

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-before".to_string(),
                name: "BeforeAsk".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ask".to_string(),
                name: "ask_user".to_string(),
                arguments: serde_json::json!({
                    "questions": [{ "header": "Target", "question": "Which engine?" }]
                }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-after".to_string(),
                name: "AfterAsk".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("pre-scan complete".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let harness = Arc::clone(&rig.state.harness);
        let request = rig.turn_request("pre-scan", 401);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness, request).await });

        let prompt = rig
            .wait_for_event(
                |event| matches!(event, VoxEvent::QuestionPrompted { .. }),
                Duration::from_secs(5),
            )
            .await
            .expect("ask_user must emit QuestionPrompted before trailing calls run");
        let (turn_id, call_id) = match prompt {
            VoxEvent::QuestionPrompted {
                turn_id, call_id, ..
            } => (turn_id, call_id),
            other => panic!("unexpected event {other:?}"),
        };
        rig.send_event(VoxEvent::UserAnswerSubmitted {
            session_id: rig.session_id,
            turn_id,
            call_id,
            answers: Vec::new(),
            skipped: true,
        });

        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("turn must resume after the skip")
            .expect("turn task panicked");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "turn must complete after the skip, got {outcome:?}"
        );
        assert!(
            trace
                .lock()
                .iter()
                .any(|entry| entry == "start:BeforeAsk"),
            "the call before ask_user must execute: {:?}",
            trace.lock()
        );
        assert!(
            !trace
                .lock()
                .iter()
                .any(|entry| entry == "start:AfterAsk"),
            "a call after ask_user must never execute: {:?}",
            trace.lock()
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness mounted");
        let assistant_calls: Vec<&CanonicalToolCall> = harness
            .messages()
            .iter()
            .filter(|message| message.role == Role::Assistant)
            .filter_map(|message| message.tool_calls.as_ref())
            .flatten()
            .collect();
        assert_eq!(
            assistant_calls.len(),
            3,
            "the model declared exactly 3 tool calls"
        );
        let tool_messages: Vec<_> = harness
            .messages()
            .iter()
            .filter(|message| message.role == Role::Tool)
            .collect();
        assert_eq!(
            tool_messages.len(),
            3,
            "3 declared calls must produce exactly 3 Role::Tool observations"
        );
        for call in &assistant_calls {
            assert!(
                tool_messages
                    .iter()
                    .any(|message| message.tool_call_id.as_deref() == Some(call.id.as_str())),
                "call {} lost its Role::Tool observation",
                call.id
            );
        }
        let skipped = tool_message(harness, "call-after");
        assert!(
            skipped.contains("skipped"),
            "trailing call must receive a skipped fallback observation, got: {skipped}"
        );
    })
    .await
    .expect("D6-02 timed out");
}

/// PURPOSE:  Catch `ask_user` ending the turn or voice input barging in while the pipeline is `AwaitingInput`.
/// SCENARIO: Turn 1 asks a question; SpeechStart and TranscriptFinal arrive; then the user submits an answer and the model finishes the same turn.
/// ASSERTS:  The turn is not cancelled, exactly 2 LLM passes run, one clean `turns` row exists, and the ask_user call keeps a 1:1 tool observation.
/// CLASS:    state-machine
/// REQUIRES: none
/// MUTANT:   (Wiring) treat `AwaitingInput` SpeechStart as a barge-in; (Behavioral) resolve the oneshot without continuing the same turn.
#[tokio::test]
async fn test_d6_07_ask_user_same_turn_awaiting_input_voice_draft_and_submit() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        *rig.state.event_tx.lock() = Some(rig.pipeline_tx.clone());
        {
            let mut guard = rig.state.harness.lock();
            guard
                .as_mut()
                .expect("Harness mounted")
                .register_tool(Arc::new(AskUserTool));
        }
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ask".to_string(),
                name: "ask_user".to_string(),
                arguments: serde_json::json!({
                    "questions": [{
                        "header": "Engine",
                        "question": "Which database engine?",
                        "options": [{ "label": "Turso" }, { "label": "Other" }]
                    }]
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("All set.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let harness = Arc::clone(&rig.state.harness);
        let request = rig.turn_request("ask a question", 701);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness, request).await });

        let prompt = rig
            .wait_for_event(
                |event| matches!(event, VoxEvent::QuestionPrompted { .. }),
                Duration::from_secs(5),
            )
            .await
            .expect("ask_user must emit QuestionPrompted");
        let (turn_id, call_id) = match prompt {
            VoxEvent::QuestionPrompted {
                turn_id, call_id, ..
            } => (turn_id, call_id),
            other => panic!("unexpected event {other:?}"),
        };
        assert!(
            rig.wait_for_state(InteractionState::AwaitingInput, Duration::from_secs(2))
                .await,
            "QuestionPrompted must enter AwaitingInput, got {:?}",
            rig.state.pipeline.state()
        );

        let cancel = rig.state.pipeline.turn_cancel_token();
        let turn_before = rig.state.pipeline.peek_turn_id();
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });
        rig.send_event(VoxEvent::TranscriptFinal {
            turn_id: turn_before,
            text: "use Turso".to_string(),
            owner: InteractionOwner::Assistant,
        });
        rig.send_event(VoxEvent::UserAnswerSubmitted {
            session_id: rig.session_id,
            turn_id,
            call_id,
            answers: vec![UserQuestionAnswer {
                question_index: 0,
                header: "Engine".to_string(),
                selected: vec!["Turso".to_string()],
                custom_text: Some("use Turso".to_string()),
            }],
            skipped: false,
        });

        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("turn must complete after the answer")
            .expect("turn task panicked");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "ask_user must continue the same turn, got {outcome:?}"
        );
        assert!(
            !cancel.is_cancelled(),
            "voice input in AwaitingInput must not cancel the turn"
        );
        assert_eq!(
            rig.dispatch_count(),
            2,
            "voice draft must not start a third LLM pass"
        );

        let conn = rig.state.db.connect().expect("db connect");
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM turns WHERE session_id = ?;",
                (rig.session_id,),
            )
            .await
            .expect("count turns");
        let count: i64 = rows
            .next()
            .await
            .expect("read count")
            .expect("count row")
            .get(0)
            .expect("count column");
        assert_eq!(
            count, 1,
            "ask_user must not split the turn into a second row"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness mounted");
        assert!(
            harness
                .messages()
                .iter()
                .any(|message| message.role == Role::Tool
                    && message.tool_call_id.as_deref() == Some("call-ask")),
            "the ask_user call must commit one Role::Tool observation"
        );
        assert!(
            harness
                .messages()
                .iter()
                .any(|message| message.role == Role::Assistant
                    && message.content.contains("All set.")),
            "the final assistant answer must land in the same turn history"
        );
    })
    .await
    .expect("D6-07 timed out");
}

/// PURPOSE:  Catch PTT in `AwaitingInput` cancelling the suspended turn, changing state, or dropping the draft audio.
/// SCENARIO: Turn 1 asks a question; the user holds PTT, speaks a real clip, releases, then opens and cancels a second PTT hold.
/// ASSERTS:  PttStart/PttStop/PttCancel send the real VAD window commands, PttStop dispatches one SttCommand::Final with non-empty audio for the same turn, the pipeline stays AwaitingInput, the turn token stays uncancelled, turn_id never increments, the final transcript reaches the drawer draft IPC path, and PttCancel dispatches no STT audio.
/// CLASS:    state-machine
/// REQUIRES: none (Earshot VAD needs no weights)
/// MUTANT:   (Wiring) in `ptt.rs`, treat `AwaitingInput` like `Listening` in `on_ptt_stop` so it transitions to Thinking; (Behavioral) skip `dispatch_ptt_final` in the `awaiting` branch so the draft never reaches STT.
#[tokio::test]
async fn test_d6_07b_ptt_awaiting_input_draft_dispatches_stt_final_without_interrupt() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let rig = Rig::new().await;
        *rig.state.event_tx.lock() = Some(rig.pipeline_tx.clone());
        rig.state.settings.write().unwrap().interaction.mode = InteractionMode::PTT;
        {
            let mut guard = rig.state.harness.lock();
            guard
                .as_mut()
                .expect("Harness mounted")
                .register_tool(Arc::new(AskUserTool));
        }

        // Real VAD actor (Earshot needs no weights) behind a pass-through tap, so the
        // test observes the exact VadCommand the production PTT path dispatches.
        let vad_config = VadActorConfig {
            paths: rig.state.paths.clone(),
            initial_threshold: vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
            initial_silence_duration_ms: vox_core::core::defaults::DEFAULT_VAD_SILENCE_DURATION_MS,
            initial_speech_onset_ms: vox_core::core::defaults::DEFAULT_VAD_SPEECH_ONSET_MS,
            initial_mode: InteractionMode::PTT,
            initial_audio_mode: AudioOutputMode::Headset,
        };
        let (stt_tx, stt_rx) = mpsc::channel();
        let vad_shutdown = Arc::new(AtomicBool::new(false));
        let (vad_cmd_tx, mut producer, vad_join) = common::harness::setup_vad_actor(
            common::harness::create_test_vad_backend(
                VadBackendOption::SileroVad,
                vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
            ),
            stt_tx.clone(),
            vad_config,
            rig.state.pipeline.assistant_state_atomic.clone(),
            rig.state.pipeline.turn_id.clone(),
            Arc::new(AtomicBool::new(false)),
            rig.state.pipeline.ingestion_gate.clone(),
            vad_shutdown.clone(),
            rig.pipeline_tx.clone(),
        );
        let (vad_tap_tx, vad_tap_rx) = mpsc::channel::<VadCommand>();
        let observed = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let observed_clone = Arc::clone(&observed);
        let vad_tap_join = std::thread::Builder::new()
            .name("d6-vad-command-tap".to_string())
            .spawn(move || {
                while let Ok(command) = vad_tap_rx.recv() {
                    observed_clone.lock().push(vad_command_label(&command));
                    if vad_cmd_tx.send(command).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn the VAD command tap thread");
        common::harness::attach_mock_engine_with_llm_vad_to_state(
            &rig.state,
            stt_tx,
            vad_tap_tx,
            Some(rig.llm_tx.clone()),
        );

        // Production emits the draft `transcript_final` through the injected
        // EventSink; capture it at that boundary (the former main-webview
        // listener could only observe the same payload via the Tauri bus).
        let draft_ipc = rig.sink.value_capture("transcript_final");

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ptt-ask".to_string(),
                name: "ask_user".to_string(),
                arguments: serde_json::json!({
                    "questions": [{ "header": "Engine", "question": "Which database engine?" }]
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Draft received.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let harness = Arc::clone(&rig.state.harness);
        let request = rig.turn_request("ptt draft", 450);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness, request).await });

        let prompt = rig
            .wait_for_event(
                |event| matches!(event, VoxEvent::QuestionPrompted { .. }),
                Duration::from_secs(5),
            )
            .await
            .expect("ask_user must emit QuestionPrompted");
        let (question_turn_id, call_id) = match prompt {
            VoxEvent::QuestionPrompted {
                turn_id, call_id, ..
            } => (turn_id, call_id),
            other => panic!("unexpected event {other:?}"),
        };
        assert!(
            rig.wait_for_state(InteractionState::AwaitingInput, Duration::from_secs(2))
                .await,
            "prompt must enter AwaitingInput"
        );
        let turn_before = rig.state.pipeline.peek_turn_id();
        let cancel = rig.state.pipeline.turn_cancel_token();

        // Hold 1: PTT start, real speech, PTT stop -> draft Final.
        rig.send_event(VoxEvent::PttStart {
            owner: InteractionOwner::Assistant,
        });
        assert_eq!(
            wait_for_vad_command(
                &observed,
                "StartWindowValidation",
                1,
                Duration::from_secs(2)
            )
            .await,
            1,
            "PttStart in AwaitingInput must open a VAD window: {:?}",
            observed.lock()
        );
        common::audio::stream_test_clip(common::ASSET_SUPERTONIC_01_EN_FILENAME, &mut producer);
        rig.send_event(VoxEvent::PttStop {
            owner: InteractionOwner::Assistant,
        });
        assert_eq!(
            wait_for_vad_command(&observed, "StopWindowValidation", 1, Duration::from_secs(2))
                .await,
            1,
            "PttStop in AwaitingInput must validate the VAD window: {:?}",
            observed.lock()
        );
        match stt_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("PttStop must dispatch SttCommand::Final for the draft")
        {
            SttCommand::Final {
                turn_id,
                audio,
                owner,
                ..
            } => {
                assert_eq!(owner, InteractionOwner::Assistant);
                assert_eq!(turn_id, turn_before, "draft Final must keep the turn id");
                assert!(
                    !audio.is_empty(),
                    "draft Final must carry the validated audio"
                );
            }
            _ => panic!("expected SttCommand::Final for the PTT draft"),
        }
        assert_eq!(
            rig.state.pipeline.state(),
            InteractionState::AwaitingInput,
            "PttStop draft must not change state"
        );
        assert!(!cancel.is_cancelled(), "PTT draft must not cancel the turn");
        assert_eq!(rig.state.pipeline.peek_turn_id(), turn_before);

        // The STT worker's final transcript must land on the drawer draft IPC path.
        rig.send_event(VoxEvent::TranscriptFinal {
            turn_id: turn_before,
            text: "use Turso".to_string(),
            owner: InteractionOwner::Assistant,
        });
        let draft_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while draft_ipc.lock().is_empty() && tokio::time::Instant::now() < draft_deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let draft = draft_ipc.lock().clone();
        assert_eq!(draft.len(), 1, "one draft transcript IPC must be emitted");
        assert_eq!(draft[0]["text"], "use Turso");
        assert_eq!(draft[0]["owner"], "Assistant");

        // Hold 2: PTT start + cancel -> window closed, no STT audio, no state change.
        rig.send_event(VoxEvent::PttStart {
            owner: InteractionOwner::Assistant,
        });
        assert_eq!(
            wait_for_vad_command(
                &observed,
                "StartWindowValidation",
                2,
                Duration::from_secs(2)
            )
            .await,
            2,
            "second PttStart must open a second VAD window"
        );
        rig.send_event(VoxEvent::PttCancel {
            owner: InteractionOwner::Assistant,
        });
        assert_eq!(
            wait_for_vad_command(&observed, "StopWindowValidation", 2, Duration::from_secs(2))
                .await,
            2,
            "PttCancel in AwaitingInput must close the VAD window: {:?}",
            observed.lock()
        );
        assert!(
            stt_rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "PttCancel must not dispatch STT audio"
        );
        assert_eq!(rig.state.pipeline.state(), InteractionState::AwaitingInput);
        assert!(
            !cancel.is_cancelled(),
            "PttCancel draft must not cancel the turn"
        );
        assert_eq!(rig.state.pipeline.peek_turn_id(), turn_before);

        rig.send_event(VoxEvent::UserAnswerSubmitted {
            session_id: rig.session_id,
            turn_id: question_turn_id,
            call_id,
            answers: Vec::new(),
            skipped: true,
        });
        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("turn must resume after the skip")
            .expect("turn task panicked");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "the ask_user turn must complete, got {outcome:?}"
        );

        vad_shutdown.store(true, Ordering::Relaxed);
        *rig.state.engine.lock().await = None;
        // Mirror production stop_audio_engine: drop the sync-channel
        // clones too, or the tap sender stays alive and its thread
        // blocks on recv forever.
        *rig.state.sync_engine_channels.lock() = None;
        vad_tap_join.join().expect("vad tap thread panicked");
        vad_join.join().expect("vad actor thread panicked");
    })
    .await
    .expect("D6-07b timed out");
}

/// PURPOSE:  Catch a double-resumed `PendingQuestion` or a dangling oneshot when the turn is stopped while awaiting input.
/// SCENARIO: (a) two `submit_user_answer` calls race on one prompt; (b) `StopTurn` arrives on a second prompt.
/// ASSERTS:  The first submit resolves, the duplicate is rejected, `StopTurn` emits a dismissed resolution, commits a cancelled observation, and returns to Ready.
/// CLASS:    concurrency
/// REQUIRES: none
/// MUTANT:   (Wiring) leave `pending_question` set on `StopTurn`; (Behavioral) read-then-clear instead of an atomic `.take()`.
#[tokio::test]
async fn test_d6_08_ask_user_double_submit_and_stop_turn_teardown() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let rig = Rig::new().await;
        *rig.state.event_tx.lock() = Some(rig.pipeline_tx.clone());
        let (activity, activity_notify) = capture_tool_activity(&rig.sink);
        {
            let mut guard = rig.state.harness.lock();
            guard
                .as_mut()
                .expect("Harness mounted")
                .register_tool(Arc::new(AskUserTool));
        }
        for turn in [801u32, 802u32] {
            rig.scripted_llm.push_step(move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: format!("call-ask-{turn}"),
                    name: "ask_user".to_string(),
                    arguments: serde_json::json!({
                        "questions": [{ "header": "Choice", "question": "Pick one" }]
                    }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            });
            rig.scripted_llm.push_step(|tx| {
                let _ = tx.send(LlmResponse::Token("answered".to_string()));
                let _ = tx.send(LlmResponse::Finished);
            });
        }

        let harness = Arc::clone(&rig.state.harness);
        let request = rig.turn_request("double submit", 801);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness, request).await });
        let prompt = rig
            .wait_for_event(
                |event| matches!(event, VoxEvent::QuestionPrompted { .. }),
                Duration::from_secs(5),
            )
            .await
            .expect("ask_user must emit QuestionPrompted");
        let (turn_id, call_id) = match prompt {
            VoxEvent::QuestionPrompted {
                turn_id, call_id, ..
            } => (turn_id, call_id),
            other => panic!("unexpected event {other:?}"),
        };
        let answer = UserQuestionAnswer {
            question_index: 0,
            header: "Choice".to_string(),
            selected: vec!["A".to_string()],
            custom_text: None,
        };
        let state = Arc::clone(&rig.state);
        let first = submit_user_answer(
            rig.session_id,
            turn_id,
            call_id.clone(),
            vec![answer.clone()],
            false,
            &state,
        )
        .await;
        assert!(
            first.is_ok(),
            "first submit must resolve the pending question: {first:?}"
        );
        let second = submit_user_answer(
            rig.session_id,
            turn_id,
            call_id,
            vec![answer],
            false,
            &state,
        )
        .await;
        assert!(
            second.is_err(),
            "duplicate submit must be rejected, not double-resume the oneshot"
        );
        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("first turn must finish")
            .expect("first turn panicked");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "first ask_user turn must complete, got {outcome:?}"
        );
        assert_eq!(rig.dispatch_count(), 2, "duplicate submit must not add a pass");

        let harness = Arc::clone(&rig.state.harness);
        let request = rig.turn_request("stop turn", 802);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness, request).await });
        let prompt = rig
            .wait_for_event(
                |event| matches!(event, VoxEvent::QuestionPrompted { call_id, .. } if call_id == "call-ask-802"),
                Duration::from_secs(5),
            )
            .await
            .expect("second ask_user must emit QuestionPrompted");
        let call_id = match prompt {
            VoxEvent::QuestionPrompted { call_id, .. } => call_id,
            other => panic!("unexpected event {other:?}"),
        };
        assert!(
            rig.wait_for_state(InteractionState::AwaitingInput, Duration::from_secs(2))
                .await,
            "second prompt must enter AwaitingInput"
        );

        rig.send_event(VoxEvent::StopTurn);
        let resolved = wait_for_activity(
            &activity,
            &activity_notify,
            |value| {
                value["type"] == "question_resolved"
                    && value["callId"] == serde_json::json!(call_id)
                    && value["status"] == "dismissed"
            },
            Duration::from_secs(5),
        )
        .await
        .expect("StopTurn must emit QuestionResolved { status: dismissed }");
        assert_eq!(resolved["status"], "dismissed");

        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("stopped turn must finish")
            .expect("stopped turn panicked");
        assert!(
            matches!(outcome, TurnOutcome::Cancelled { .. }),
            "StopTurn must cancel the suspended turn, got {outcome:?}"
        );
        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_secs(5))
                .await,
            "StopTurn must return the pipeline to Ready"
        );
        let guard = rig.state.harness.lock();
        let observation = tool_message(guard.as_ref().expect("Harness mounted"), &call_id);
        assert!(
            observation.contains("Tool execution cancelled"),
            "the stopped call must commit a cancelled observation, got: {observation}"
        );
    })
    .await
    .expect("D6-08 timed out");
}

/// PURPOSE:  Catch `RealtimeActor` dropping tool activity/persistence or leaking `ask_user` into a full-duplex realtime setup.
/// SCENARIO: A mock Gemini Live provider delivers two `manage_task` tool calls in Realtime mode.
/// ASSERTS:  The setup frame hides `ask_user` and declares `manage_task`/`search_memory`; both calls emit CallStarted/CallFinished, persist rows, and send tool responses.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) drop `tool_activity` emission in `RealtimeActor`; (Behavioral) include `ask_user` in the Realtime setup frame.
#[tokio::test]
async fn test_d6_09_realtime_actor_executes_tools_emits_activity_and_hides_ask_user() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let realtime_tools =
            ToolRegistry::with_default_tools().canonical_definitions(PipelineMode::Realtime);
        assert!(
            realtime_tools.iter().any(|tool| tool.name == "manage_task"),
            "manage_task must be declared in the Realtime setup frame, got {:?}",
            realtime_tools
                .iter()
                .map(|tool| &tool.name)
                .collect::<Vec<_>>()
        );
        assert!(
            realtime_tools.iter().any(|tool| tool.name == "search_memory"),
            "search_memory must be declared in the Realtime setup frame"
        );
        assert!(
            !realtime_tools.iter().any(|tool| tool.name == "ask_user"),
            "ask_user must never leak into the Realtime setup frame"
        );

        let rig = Rig::new().await;
        rig.state
            .conversation_id
            .store(rig.session_id as u64, Ordering::Relaxed);
        rig.state.pipeline.turn_id.store(9001, Ordering::Relaxed);
        let (activity, activity_notify) = capture_tool_activity(&rig.sink);

        let responses = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let provider = MockRealtimeProvider {
            events: Arc::new(parking_lot::Mutex::new(None)),
            responses: Arc::clone(&responses),
        };
        let provider_events = Arc::clone(&provider.events);
        let (engine, _consumer) =
            common::harness::create_mock_playback_engine_with_event_tx(rig.pipeline_tx.clone());
        let mut actor = RealtimeActor::new(Box::new(provider), tokio::runtime::Handle::current());
        actor
            .start(
                InteractionMode::Passive,
                engine,
                rig.pipeline_tx.clone(),
                Arc::clone(&rig.state),
                Arc::clone(&rig.sink) as Arc<dyn vox_core::core::events::EventSink>,
            )
            .expect("realtime actor must start");

        let sender = provider_events
            .lock()
            .clone()
            .expect("mock provider must connect");
        sender
            .send(RealtimeProviderEvent::ToolCall {
                id: "rt-task-1".to_string(),
                name: "manage_task".to_string(),
                args: serde_json::json!({ "action": "list" }),
            })
            .await
            .expect("send manage_task tool call");
        sender
            .send(RealtimeProviderEvent::ToolCall {
                id: "rt-task-2".to_string(),
                name: "manage_task".to_string(),
                args: serde_json::json!({ "action": "list" }),
            })
            .await
            .expect("send second manage_task tool call");

        let call_started = wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "call_started" && value["callId"] == "rt-task-1",
            Duration::from_secs(5),
        )
        .await
        .expect("RealtimeActor must emit CallStarted");
        assert_eq!(call_started["toolName"], "manage_task");
        assert!(
            call_started.get("toolName").is_some(),
            "tool activity payloads must be camelCase"
        );
        assert!(
            call_started.get("description").is_none(),
            "only bash carries an activity description: {call_started}"
        );
        let call_finished = wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "call_finished" && value["callId"] == "rt-task-1",
            Duration::from_secs(5),
        )
        .await
        .expect("RealtimeActor must emit CallFinished");
        assert_eq!(call_finished["status"], "completed");

        let response_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while responses.lock().len() < 2 && tokio::time::Instant::now() < response_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let responses = responses.lock().clone();
        assert_eq!(
            responses.len(),
            2,
            "both realtime tool calls must receive a toolResponse: {responses:?}"
        );

        let conn = rig.state.db.connect().expect("db connect");
        let mut persisted = Vec::new();
        let db_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while persisted.len() < 2 && tokio::time::Instant::now() < db_deadline {
            let mut rows = conn
                .query(
                    "SELECT tool_name FROM session_tool_calls WHERE session_id = ?;",
                    (rig.session_id,),
                )
                .await
                .expect("query session_tool_calls");
            let mut names = Vec::new();
            while let Some(row) = rows.next().await.expect("read tool call row") {
                names.push(row.get::<String>(0).expect("tool name"));
            }
            persisted = names;
            if persisted.len() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        assert_eq!(
            persisted.len(),
            2,
            "RealtimeActor must persist both session_tool_calls, got {persisted:?}"
        );
        assert!(
            persisted.iter().all(|name| name == "manage_task"),
            "RealtimeActor must persist the executed tool names, got {persisted:?}"
        );

        actor.stop();
    })
    .await
    .expect("D6-09 timed out");
}

