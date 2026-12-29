use super::*;

// ============================================================================
// Subtest 4: test_nvidia_preset_wire_request_and_tool_stream
// ============================================================================
/// PURPOSE:  The NVIDIA preset must put the tool schema on the wire and read the tool
///           call back out of the stream.
/// SCENARIO: A recorded wire exchange is replayed through the transport.
/// ASSERTS:  The request body carries the tools and the response stream yields one
///           tool call.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the tools array when mapping the request.
#[tokio::test]
async fn nvidia_preset_maps_the_request_and_parses_the_tool_stream() {
    let test_timeout = Duration::from_secs(25);
    tokio::time::timeout(test_timeout, async {
        let captured: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"cargo test\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (base_url, server) =
            common::wire::spawn_mock_wire_server(
                sse.as_bytes().to_vec(),
                "text/event-stream",
                Arc::clone(&captured),
            );

        let config = ConnectionConfig::new(&base_url, "test-model", Some("k"), Some("nvidia"));
        let transport = RemoteTransport::new(config);
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel::<LlmStreamEvent>();

        transport
            .generate(wire_tool_request(), 1, &cancel, &tx)
            .await
            .expect("nvidia wire stream must succeed");

        let events = drain_wire_events(&rx);
        let tool_call = events.iter().find_map(|ev| match ev {
            LlmStreamEvent::ToolCall(call) => Some(call),
            _ => None,
        });
        let call = tool_call.expect("chunked SSE deltas must assemble into one ToolCall");
        assert_eq!(call.name, "bash");
        assert_eq!(
            call.arguments.get("command").and_then(|v| v.as_str()),
            Some("cargo test")
        );
        assert!(
            events.iter().any(|ev| matches!(ev, LlmStreamEvent::Finished)),
            "stream must terminate with Finished"
        );

        let body = captured.lock().clone().expect("mock must capture request body");
        assert_eq!(body.get("model").and_then(|v| v.as_str()), Some("test-model"));
        assert_eq!(body.get("max_tokens").and_then(|v| v.as_u64()), Some(120));
        assert_eq!(
            body.get("reasoning_effort").and_then(|v| v.as_str()),
            Some("none"),
            "NIM disables thinking via reasoning_effort, not think",
        );
        assert!(body.get("think").is_none(), "think must not be sent to NIM");
        assert!(body.get("reasoning").is_none(), "reasoning.enabled must not be sent to NIM");
        assert_eq!(body.get("tool_choice").and_then(|v| v.as_str()), Some("auto"));
        assert!(body.get("stream_options").is_none(), "NIM 503s on stream_options");
        assert_eq!(
            body
                .get("tools")
                .and_then(|t| t.get(0))
                .and_then(|t| t.get("function"))
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str()),
            Some("bash")
        );

        server.join().expect("mock wire server must exit cleanly");
    })
    .await
    .expect("nvidia_preset_maps_the_request_and_parses_the_tool_stream timed out");
}

// ============================================================================
// Subtest 5: test_ollama_native_wire_request_and_tool_stream
// ============================================================================
/// PURPOSE:  The Ollama native preset must map the tool schema and parse the tool call
///           out of its own response shape.
/// SCENARIO: A recorded wire exchange is replayed through the transport.
/// ASSERTS:  The request body carries the tools and the response stream yields one
///           tool call.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the tools array when mapping the request.
#[tokio::test]
async fn ollama_native_maps_the_request_and_parses_the_tool_stream() {
    let test_timeout = Duration::from_secs(25);
    tokio::time::timeout(test_timeout, async {
        let captured: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
        let ndjson = concat!(
            "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"bash\",\"arguments\":{\"command\":\"cargo test\"}}}]},\"done\":false}\n",
            "{\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n",
        );
        let (base_url, server) = common::wire::spawn_mock_wire_server(
            ndjson.as_bytes().to_vec(),
            "application/x-ndjson",
            Arc::clone(&captured),
        );

        let config = ConnectionConfig::new(&base_url, "qwen3.5:9b", None, Some("ollama"));
        let transport = RemoteTransport::new(config);
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel::<LlmStreamEvent>();

        transport
            .generate(wire_tool_request(), 1, &cancel, &tx)
            .await
            .expect("ollama native wire stream must succeed");

        let events = drain_wire_events(&rx);
        let tool_call = events.iter().find_map(|ev| match ev {
            LlmStreamEvent::ToolCall(call) => Some(call),
            _ => None,
        });
        let call = tool_call.expect("NDJSON tool_calls must surface as ToolCall");
        assert_eq!(call.name, "bash");
        assert_eq!(
            call.arguments.get("command").and_then(|v| v.as_str()),
            Some("cargo test")
        );

        let body = captured.lock().clone().expect("mock must capture request body");
        assert_eq!(body.get("think"), Some(&serde_json::json!(false)));
        assert_eq!(
            body.get("options").and_then(|o| o.get("num_predict")).and_then(|v| v.as_u64()),
            Some(120)
        );
        assert!(body.get("tool_choice").is_none(), "Ollama rejects tool_choice");
        assert!(body.get("stream_options").is_none(), "NDJSON has no stream_options");
        assert_eq!(
            body
                .get("tools")
                .and_then(|t| t.get(0))
                .and_then(|t| t.get("function"))
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str()),
            Some("bash")
        );

        server.join().expect("mock wire server must exit cleanly");
    })
    .await
    .expect("ollama_native_maps_the_request_and_parses_the_tool_stream timed out");
}

/// PURPOSE:  Verify ChatCompletions SSE wire parser demuxes reasoning_content and <think> tags into Thinking events.
/// SCENARIO: Mock SSE stream delivers reasoning_content in delta, followed by <think> tags in content, then spoken tokens.
/// ASSERTS:  LlmStreamEvent::Thinking carries the reasoning deltas without leaking into Token events;
///           LlmStreamEvent::Token carries only clean conversational tokens;
///           Stream terminates with LlmStreamEvent::Finished.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   chat_completions.rs: Ignore delta.reasoning_content or route directly to content tokens.
#[tokio::test]
async fn chat_completions_wire_demuxes_reasoning_content_and_think_tags() {
    let test_timeout = Duration::from_secs(25);
    tokio::time::timeout(test_timeout, async {
        let captured: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Analyzing system parameters.\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<think>Evaluating memory bounds.</think>All systems nominal.\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (base_url, server) = common::wire::spawn_mock_wire_server(
            sse.as_bytes().to_vec(),
            "text/event-stream",
            Arc::clone(&captured),
        );

        let config = ConnectionConfig::new(&base_url, "test-model", Some("k"), Some("openai"));
        let transport = RemoteTransport::new(config);
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel::<LlmStreamEvent>();

        let mut request = wire_tool_request();
        request.options.reasoning = ReasoningMode::Enabled;

        transport
            .generate(request, 1, &cancel, &tx)
            .await
            .expect("openai reasoning wire stream must succeed");

        let events = drain_wire_events(&rx);

        let thinking_parts: Vec<String> = events
            .iter()
            .filter_map(|ev| match ev {
                LlmStreamEvent::Thinking(t) => Some(t.clone()),
                _ => None,
            })
            .collect();

        let token_parts: Vec<String> = events
            .iter()
            .filter_map(|ev| match ev {
                LlmStreamEvent::Token(t) => Some(t.clone()),
                _ => None,
            })
            .collect();

        assert!(!thinking_parts.is_empty(), "Must emit Thinking stream events");
        let full_thinking = thinking_parts.join("");
        assert!(
            full_thinking.contains("Analyzing system parameters"),
            "Thinking must contain reasoning_content: {}",
            full_thinking
        );
        assert!(
            full_thinking.contains("Evaluating memory bounds"),
            "Thinking must contain <think> tag content: {}",
            full_thinking
        );

        let full_tokens = token_parts.join("");
        assert!(
            full_tokens.contains("All systems nominal"),
            "Tokens must contain spoken content: {}",
            full_tokens
        );
        assert!(
            !full_tokens.contains("Analyzing system parameters"),
            "reasoning_content must NOT leak into Token events"
        );
        assert!(
            !full_tokens.contains("Evaluating memory bounds"),
            "<think> tags must NOT leak into Token events"
        );

        assert!(
            events.iter().any(|ev| matches!(ev, LlmStreamEvent::Finished)),
            "Stream must terminate with Finished"
        );

        server.join().expect("mock wire server must exit cleanly");
    })
    .await
    .expect("chat_completions_wire_demuxes_reasoning_content_and_think_tags timed out");
}

/// PURPOSE:  Verify Ollama native NDJSON wire parser demuxes message.thinking and <think> tags into Thinking events.
/// SCENARIO: Mock NDJSON stream delivers message.thinking in chunk 1, <think> tags in message.content in chunk 2, then tokens.
/// ASSERTS:  LlmStreamEvent::Thinking carries the reasoning content;
///           LlmStreamEvent::Token carries only clean conversational tokens without reasoning contamination;
///           Stream terminates with LlmStreamEvent::Finished.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   ollama.rs: Ignore message.thinking or omit ThinkTagDemuxer on content.
#[tokio::test]
async fn ollama_native_wire_demuxes_thinking_field_and_think_tags() {
    let test_timeout = Duration::from_secs(25);
    tokio::time::timeout(test_timeout, async {
        let captured: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
        let ndjson = concat!(
            "{\"message\":{\"role\":\"assistant\",\"thinking\":\"Formulating strategy.\",\"content\":\"\"},\"done\":false}\n",
            "{\"message\":{\"role\":\"assistant\",\"content\":\"<think>Validating cache lines.</think>Execution ready.\"},\"done\":false}\n",
            "{\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n",
        );
        let (base_url, server) = common::wire::spawn_mock_wire_server(
            ndjson.as_bytes().to_vec(),
            "application/x-ndjson",
            Arc::clone(&captured),
        );

        let config = ConnectionConfig::new(&base_url, "deepseek-r1:8b", None, Some("ollama"));
        let transport = RemoteTransport::new(config);
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel::<LlmStreamEvent>();

        let mut request = wire_tool_request();
        request.options.reasoning = ReasoningMode::Enabled;

        transport
            .generate(request, 1, &cancel, &tx)
            .await
            .expect("ollama reasoning wire stream must succeed");

        let events = drain_wire_events(&rx);

        let thinking_parts: Vec<String> = events
            .iter()
            .filter_map(|ev| match ev {
                LlmStreamEvent::Thinking(t) => Some(t.clone()),
                _ => None,
            })
            .collect();

        let token_parts: Vec<String> = events
            .iter()
            .filter_map(|ev| match ev {
                LlmStreamEvent::Token(t) => Some(t.clone()),
                _ => None,
            })
            .collect();

        assert!(!thinking_parts.is_empty(), "Must emit Thinking stream events");
        let full_thinking = thinking_parts.join("");
        assert!(
            full_thinking.contains("Formulating strategy"),
            "Thinking must contain message.thinking: {}",
            full_thinking
        );
        assert!(
            full_thinking.contains("Validating cache lines"),
            "Thinking must contain <think> tag content: {}",
            full_thinking
        );

        let full_tokens = token_parts.join("");
        assert!(
            full_tokens.contains("Execution ready"),
            "Tokens must contain spoken content: {}",
            full_tokens
        );
        assert!(
            !full_tokens.contains("Formulating strategy"),
            "message.thinking must NOT leak into Token events"
        );
        assert!(
            !full_tokens.contains("Validating cache lines"),
            "<think> tags must NOT leak into Token events"
        );

        assert!(
            events.iter().any(|ev| matches!(ev, LlmStreamEvent::Finished)),
            "Stream must terminate with Finished"
        );

        server.join().expect("mock wire server must exit cleanly");
    })
    .await
    .expect("ollama_native_wire_demuxes_thinking_field_and_think_tags timed out");
}

/// PURPOSE:  A provider 400 `exceed_context_size_error` (server `n_ctx` far below the requested prompt) must be parsed, answered with exactly one FIFO-trimmed retry, and succeed — never a hard HTTP 400 crash (ISS-05).
/// SCENARIO: First wire response is a 400 overflow body (`n_ctx: 40`, `n_prompt_tokens: 9999`); the prompt carries two bloated historical turn units plus the active question. The retry streams a normal completion.
/// ASSERTS:  `generate` succeeds with the recovered token; exactly two requests hit the wire; the retry body drops the oldest turn units (`alpha`/`bravo` gone) while keeping the active question, and the first body proves both were originally sent.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Remove the overflow branch in `RemoteTransport::generate` (400 propagates), or retry without trimming (second 400), or trim the active trailing unit.
#[tokio::test]
async fn context_overflow_400_trims_oldest_turns_and_retries_once() {
    let test_timeout = Duration::from_secs(25);
    tokio::time::timeout(test_timeout, async {
        let overflow_body = serde_json::json!({
            "error": {
                "message": "the request exceeds the available context size (exceed_context_size_error)",
                "n_ctx": 40,
                "n_prompt_tokens": 9999,
                "type": "invalid_request_error"
            }
        })
        .to_string()
        .into_bytes();
        let recovered_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let captured: common::wire::CapturedBodies = Arc::new(Mutex::new(Vec::new()));
        let (base_url, server) = common::wire::spawn_mock_wire_server_sequence(
            vec![
                (400, "application/json", overflow_body),
                (200, "text/event-stream", recovered_sse.as_bytes().to_vec()),
            ],
            Arc::clone(&captured),
        );

        let config = ConnectionConfig::new(&base_url, "test-model", Some("k"), Some("openai"));
        let transport = RemoteTransport::new(config);
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel::<LlmStreamEvent>();

        let request = GenerationRequest {
            input: ConversationInput {
                messages: vec![
                    vox_core::harness::ChatMessage::new(Role::System, "You are Vox.".to_string()),
                    vox_core::harness::ChatMessage::new(
                        Role::User,
                        format!("{}please remember alpha ", "alpha ".repeat(60)),
                    ),
                    vox_core::harness::ChatMessage::new(Role::Assistant, "noted".to_string()),
                    vox_core::harness::ChatMessage::new(
                        Role::User,
                        format!("{}also bravo ", "bravo ".repeat(60)),
                    ),
                    vox_core::harness::ChatMessage::new(Role::Assistant, "noted".to_string()),
                    vox_core::harness::ChatMessage::new(
                        Role::User,
                        "current question please".to_string(),
                    ),
                ],
            },
            options: GenerationOptions {
                max_output_tokens: Some(120),
                context_window: Some(131072),
                reasoning: ReasoningMode::Disabled,
                ..Default::default()
            },
            output: OutputConstraint::Text,
            purpose: GenerationPurpose::Conversation,
            tools: None,
        };

        transport
            .generate(request, 1, &cancel, &tx)
            .await
            .expect("overflow must recover via one trimmed retry, not propagate the 400");

        let events = drain_wire_events(&rx);
        let tokens: String = events
            .iter()
            .filter_map(|ev| match ev {
                LlmStreamEvent::Token(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            tokens.contains("recovered"),
            "retry stream must deliver the recovered token, got {tokens:?}"
        );
        assert!(
            events.iter().any(|ev| matches!(ev, LlmStreamEvent::Finished)),
            "retry stream must terminate with Finished"
        );

        let bodies = captured.lock().clone();
        assert_eq!(
            bodies.len(),
            2,
            "overflow must produce exactly one retry (2 wire requests), got {}",
            bodies.len()
        );
        let first_wire = bodies[0].to_string();
        assert!(
            first_wire.contains("alpha") && first_wire.contains("bravo"),
            "first request must carry both historical turn units (positive control)"
        );
        let retry_wire = bodies[1].to_string();
        assert!(
            !retry_wire.contains("alpha"),
            "retry must FIFO-trim the oldest turn unit (alpha): {retry_wire}"
        );
        assert!(
            !retry_wire.contains("bravo"),
            "retry must FIFO-trim down to the 65% budget (bravo): {retry_wire}"
        );
        assert!(
            retry_wire.contains("current question please"),
            "retry must keep the active trailing turn unit untouched: {retry_wire}"
        );

        server.join().expect("mock wire server must exit cleanly");
    })
    .await
    .expect("context_overflow_400_trims_oldest_turns_and_retries_once timed out");
}
