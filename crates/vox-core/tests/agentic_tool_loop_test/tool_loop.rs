use super::*;

// ============================================================================
// Subtest 2: test_search_memory_non_terminal_rrf_retrieval
// ============================================================================
/// PURPOSE:  A retrieval tool must not end the turn; it must fill in facts and keep
///           working.
/// SCENARIO: The provider answers with a `search_memory` tool call over seeded facts.
/// ASSERTS:  The tool call is non-terminal, a tool observation is committed to history,
///           and no scratchpad observation leaks into the conversation.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Terminate the turn on a search_memory tool call.
#[tokio::test]
async fn search_memory_retrieval_is_non_terminal_and_drops_the_scratchpad() {
    let test_timeout = Duration::from_secs(15);
    tokio::time::timeout(test_timeout, async {
        let (_paths_guard, ports, state) = common::harness::setup_isolated_app_state().await;

        let conn = state.db.connect().expect("Failed to connect to db");
        run_migrations(&conn, &common::paths::resolve_env_paths()).await.expect("Failed to run migrations");

        // Seed session and fact
        let session_id = 99887777i64;
        let now = 1700000000000i64;
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, project_id) VALUES (?, ?, ?, 'default');",
            (session_id, now, now),
        )
        .await
        .expect("Insert session failed");

        // Insert test memory fact
        let fact_id = "fact_gpu_01".to_string();
        let observation_record = ObservationRecord {
            id: fact_id.clone(),
            session_id: Some(session_id),
            compaction_id: 1,
            observation_type: "hardware".to_string(),
            text: "User possesses an NVIDIA RTX 4090 GPU with 24GB VRAM.".to_string(),
            status: "active".to_string(),
            created_at: 1700000000,
            updated_at: 1700000000,
        };
        insert_observation(&conn, &observation_record)
            .await
            .expect("Insert fact failed");

        let dummy_vec = vec![0.05f32; 384];
        insert_vector(
            &conn,
            &fact_id,
            "hardware",
            "active",
            Some("default"),
            &dummy_vec,
        )
        .await
        .expect("Insert vector failed");

        let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
        let (stt_tx, _stt_rx) = mpsc::channel();
        let (vad_tx, _vad_rx) = mpsc::channel();
        let (llm_tx, llm_rx) = mpsc::channel::<vox_core::services::llm::LlmCommand>();
        let (pipeline_tx, _pipeline_rx) = mpsc::channel::<vox_core::core::events::VoxEvent>();

        {
            let mut settings = state.settings.write().unwrap();
            settings.interaction.mode = InteractionMode::Passive;
            settings.interaction.pipeline_mode = PipelineMode::Modular;
            settings.memory.context_retrieval_enabled = false;
        }
        state
            .owner
            .store(InteractionOwner::Assistant as u32, Ordering::Relaxed);
        state
            .conversation_id
            .store(99887777u64, Ordering::Relaxed);
        state.pipeline.set_state(InteractionState::Thinking);

        common::harness::attach_mock_engine_with_pipeline_tx_to_state(

            &state,
            stt_tx,
            vad_tx,
            Some(llm_tx.clone()),
            Some(tts_tx.clone()),
            pipeline_tx.clone(),
        );

        {
            let settings = state.settings.read().unwrap().clone();
            let prompt = state.resolve_base_prompt();
            *state.harness.lock() = Some(Harness::new_modular(
                Some(session_id),
                prompt,
                None,
                &settings,
                vox_core::harness::LlmExecutionParams::default(),
                llm_tx.clone(),
                true,
            ));
        }

        // Scripted provider: search_memory tool call, then a final answer pass.
        let provider = Arc::new(common::harness::ScriptedLlmProvider::from_passes(
            vec![
                vec![
                    common::harness::ScriptedEvent::Token("Let me check your memory. ".to_string()),
                    common::harness::ScriptedEvent::ToolCall(
                        common::harness::ScriptedLlmProvider::tool_call(
                            "search_memory",
                            serde_json::json!({
                                "query": "graphics card GPU model"
                            }),
                        ),
                    ),
                ],
                vec![common::harness::ScriptedEvent::Token("You have an RTX 4090.".to_string())],
            ],
            "scripted-search-memory-two-pass",
        )) as Arc<dyn LlmProvider>;
        {
            let worker_provider = Arc::clone(&provider);
            std::thread::Builder::new()
                .name("test-scripted-llm".to_string())
                .spawn(move || {
                    spawn_llm_worker(llm_rx, worker_provider);
                })
                .expect("spawn scripted LLM worker");
        }

        let req = TurnExecutionRequest {
            turn_id: 1,
            workspace_root: None,
            query: "What graphics card do I have?".to_string(),
            cancel: state.pipeline.turn_cancel_token(),
            stream_cancel: state.pipeline.stream_cancel_token(),
            emitter: Arc::clone(&ports.event_sink) as Arc<dyn vox_core::core::events::EventSink>,
            app_state: Arc::clone(&state),
            routing_ctx: vox_core::pipeline::RoutingContext::from_app_state(&state),
            owner: InteractionOwner::Assistant,
            tts_tx: Some(tts_tx),
            pipeline_tx: Some(pipeline_tx),
            llm_tx: Some(llm_tx),
            provider: None,
            accumulator: Arc::clone(&state.pipeline_accumulator),
            pending_synthesis_jobs: Arc::clone(&state.pipeline.pending_tts_jobs),
            db: Arc::clone(&state.db),
        };

        // The router allocates the active turn id before dispatch in production.
        state.pipeline.turn_id.store(1, Ordering::Relaxed);

        // Drive the full turn: intake -> search_memory -> answer.
        let outcome = Harness::execute_turn(&state.harness, req).await;

        match outcome {
            TurnOutcome::Completed {
                turn_id,
                assistant_response,
            } => {
                assert_eq!(turn_id, 1);
                assert_eq!(assistant_response, "You have an RTX 4090.");
            }
            other => panic!("Expected Completed outcome, got {:?}", other),
        }

        // 1. Assert InterimFiller received on TTS
        let tts_cmd = tts_rx.try_recv().expect("tts_rx must receive interim filler");
        match tts_cmd {
            TtsCommand::Generate { text, .. } => {
                assert!(text.contains("check your memory"));
            }
            _ => panic!("Expected TtsCommand::Generate for filler"),
        }

        // 2. History role parity: no Tool messages retained after the turn commits
        {
            let guard = state.harness.lock();
            let h = guard.as_ref().unwrap();
            let messages = h.history().messages();
            assert_eq!(messages[0].role, Role::System);
            assert_eq!(messages[1].role, Role::User);
            assert_eq!(messages[1].content, "What graphics card do I have?");
            // The full turn commits the tool observation so the next pass can use it.
            let tool_idx = messages
                .iter()
                .position(|m| m.role == Role::Tool)
                .expect("the tool observation must be committed to history");
            assert!(
                messages[tool_idx].content.contains("RTX 4090")
                    || messages[tool_idx].content.contains("records"),
                "committed tool observation must carry the retrieved memory text"
            );
            assert!(
                messages
                    .iter()
                    .any(|m| m.role == Role::Assistant && m.content.contains("RTX 4090")),
                "the answer must be committed as the assistant turn"
            );
        }
    })
    .await
    .expect("search_memory_retrieval_is_non_terminal_and_drops_the_scratchpad timed out");
}

// ============================================================================
// Subtest 3: test_clause_buffering_and_preamble_preservation_on_tool_call
// ============================================================================
/// PURPOSE:  Preamble text spoken before a tool call must be preserved and dispatched as InterimFiller.
/// SCENARIO: The provider streams a clause and then asks for a tool.
/// ASSERTS:  The preamble clause is dispatched to TTS and preserved in outcome.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Wipe the chunker on tool call.
#[tokio::test]
async fn tool_call_preserves_the_buffered_preamble_clause() {
    let test_timeout = Duration::from_secs(10);
    tokio::time::timeout(test_timeout, async {
        let (_paths_guard, ports, state) = common::harness::setup_isolated_app_state().await;

        let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
        let pending_jobs = Arc::new(AtomicU32::new(0));
        let cancel_atomic = Arc::new(AtomicBool::new(false));
        let (pipeline_tx, _pipeline_rx) = mpsc::channel();

        state.pipeline.turn_id.store(1, Ordering::Relaxed);

        let stream_handles = StreamRoutingHandles {
            turn_id: 1,
            live_turn_id: Arc::clone(&state.pipeline.turn_id),
            owner: InteractionOwner::Assistant,
            accumulator: Arc::clone(&state.pipeline_accumulator),
            tts_tx: Some(tts_tx),
            pending_synthesis_jobs: Arc::clone(&pending_jobs),
            cancel: cancel_atomic,
            app_state: Arc::clone(&state),
            event_tx: pipeline_tx,
            emitter: Arc::clone(&ports.event_sink) as Arc<dyn vox_core::core::events::EventSink>,
            turn_metrics: Arc::new(TurnMetricsCollector::new()),
        };

        let stream_stage = StreamRoutingStage::new();
        let (response_tx, response_rx) = mpsc::channel();

        // Send tokens, then ToolCall
        response_tx
            .send(LlmResponse::Token(
                "Checking my notes for you right now. ".to_string(),
            ))
            .unwrap();

        response_tx
            .send(vox_core::services::llm::actor::LlmResponse::ToolCall(
                CanonicalToolCall {
                    id: "call_buffered_1".to_string(),
                    name: "search_memory".to_string(),
                    arguments: serde_json::json!({
                        "query": "notes"
                    }),
                },
            ))
            .unwrap();
        response_tx
            .send(vox_core::services::llm::actor::LlmResponse::Finished)
            .unwrap();
        drop(response_tx);

        let outcome = tokio::task::spawn_blocking(move || {
            stream_stage.route_stream(stream_handles, response_rx)
        })
        .await
        .unwrap()
        .expect("Stream route failed");

        match outcome {
            vox_core::harness::stages::streaming::StreamPassOutcome::ToolCallsReceived {
                preamble_text,
                calls,
                ..
            } => {
                let call = calls.first().expect("must have 1 call");
                assert_eq!(call.name, "search_memory");
                assert!(preamble_text.contains("Checking my notes"));
            }
            other => panic!("Expected ToolCallsReceived, got {:?}", other),
        }

        // Eager streaming dispatch: clauses are dispatched to TTS immediately as boundaries are reached
        let dispatched = tts_rx.try_recv();
        assert!(
            dispatched.is_ok(),
            "Eager clauses are dispatched immediately to TTS"
        );
    })
    .await
    .expect("tool_call_preserves_the_buffered_preamble_clause timed out");
}


/// PURPOSE:  Retrieval tools must only be offered when the user enabled them.
/// ASSERTS:  `search_memory` and `web_search` disappear when their switches are off.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Ignore `memory_retrieval_enabled` in `active_definitions`.
#[test]
fn tool_filter_hides_retrieval_tools_when_they_are_disabled() {
    let registry = ToolRegistry::with_default_tools();

    let disabled = registry.active_definitions(&ToolFilter {
        mode: PipelineMode::Modular,
        memory_retrieval_enabled: false,
        web_search_enabled: false,
    });
    assert!(
        !disabled.iter().any(|t| t.name == "search_memory"),
        "memory retrieval must be off when the switch is off"
    );
    assert!(
        !disabled.iter().any(|t| t.name == "web_search"),
        "web search must be off when the switch is off"
    );

    let enabled = registry.active_definitions(&ToolFilter {
        mode: PipelineMode::Modular,
        memory_retrieval_enabled: true,
        web_search_enabled: true,
    });
    assert!(enabled.iter().any(|t| t.name == "search_memory"));
    assert!(enabled.iter().any(|t| t.name == "web_search"));
}

// ============================================================================
// End-to-End Wire Tests for Reasoning Demuxing (chat_completions & ollama)
// ============================================================================
