use super::*;

/// PURPOSE:  Catch a return to sequential batch dispatch: a two-party barrier deadlocks when calls run one at a time.
/// SCENARIO: Two barrier tools rendezvous at `Barrier::new(2)` while a third `read_file` call runs in the same batch.
/// ASSERTS:  The batch returns in under 2s, all 3 outcomes stay in declaration order, and no outcome is an error.
/// CLASS:    concurrency
/// REQUIRES: none
/// MUTANT:   (Wiring) `execute_batch` loops sequentially over `calls`; (Behavioral) sort outcomes by completion instead of declaration index.
#[tokio::test]
async fn test_d6_01_parallel_batch_executes_concurrently_without_barrier() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let rig = Rig::new().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("read.txt");
        fs::write(&file, "hello\n").expect("seed read file");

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
        registry.register(Arc::new(ReadFileTool));

        let ctx = ToolExecutionContext::new(
            Arc::clone(&rig.state),
            rig.session_id,
            1,
            rig.state.pipeline.turn_cancel_token(),
            None,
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
                id: "call-read".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({ "path": file.to_string_lossy() }),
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
            ["BarrierA", "BarrierB", "read_file"],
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
/// SCENARIO: The model emits `[read_file, ask_user, write_file]` in one step; the user skips the question.
/// ASSERTS:  `write_file` never touches disk, the skipped call gets an error fallback, and 3 calls yield exactly 3 `Role::Tool` rows.
/// CLASS:    safety-path
/// REQUIRES: none
/// MUTANT:   (Wiring) launch every call in `join_all` before checking for `ask_user`; (Behavioral) omit the skipped fallback outcome.
#[tokio::test]
async fn test_d6_02_ask_user_pre_scan_halts_trailing_mutations_and_preserves_bijection() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        *rig.state.event_tx.lock() = Some(rig.pipeline_tx.clone());
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("a.txt");
        fs::write(&source, "alpha\n").expect("seed read file");
        let forbidden = dir.path().join("forbidden.txt");

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(ReadFileTool));
            harness.register_tool(Arc::new(AskUserTool));
            harness.register_tool(Arc::new(WriteFileTool));
        }

        let forbidden_for_script = forbidden.clone();
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-read".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({ "path": source.to_string_lossy() }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-ask".to_string(),
                name: "ask_user".to_string(),
                arguments: serde_json::json!({
                    "questions": [{ "header": "Target", "question": "Which engine?" }]
                }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-write".to_string(),
                name: "write_file".to_string(),
                arguments: serde_json::json!({
                    "path": forbidden_for_script.to_string_lossy(),
                    "content": "must not exist"
                }),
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
            !forbidden.exists(),
            "write_file after ask_user must never execute"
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
        let skipped = tool_message(harness, "call-write");
        assert!(
            skipped.contains("skipped"),
            "trailing call must receive a skipped fallback observation, got: {skipped}"
        );
    })
    .await
    .expect("D6-02 timed out");
}

/// PURPOSE:  Catch a no-op or non-canonicalizing `FileLockRegistry` that lets concurrent same-file edits lose updates.
/// SCENARIO: 10 concurrent read-modify-write tasks edit disjoint lines, 5 through the real path and 5 through a symlink.
/// ASSERTS:  All 10 edits survive on disk, a held write guard on the real path blocks the symlink key, and `live_lock_count()` is 0 after every guard is dropped.
/// CLASS:    concurrency
/// REQUIRES: unix symlinks
/// MUTANT:   (Wiring) make `write_lock` return a fresh lock per call; (Behavioral) skip `canonicalize` so the symlink and direct path take separate locks.
#[cfg(unix)]
#[tokio::test]
async fn test_d6_03_file_lock_registry_prevents_lost_updates_across_symlink_and_direct_path() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("data.txt");
        let link = dir.path().join("link.txt");
        let original: String = (1..=10).map(|n| format!("L{n}\n")).collect();
        fs::write(&real, &original).expect("seed file");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let registry = Arc::new(FileLockRegistry::new());
        let mut tasks = Vec::new();
        for index in 0..10usize {
            let path = if index < 5 {
                real.clone()
            } else {
                link.clone()
            };
            let registry = Arc::clone(&registry);
            let line = index + 1;
            tasks.push(tokio::spawn(async move {
                let _guard = registry.write_lock(&path).await;
                let content = tokio::fs::read_to_string(&path)
                    .await
                    .expect("read under lock");
                let updated = content.replace(&format!("L{line}\n"), &format!("L{line}-edited\n"));
                tokio::task::yield_now().await;
                tokio::fs::write(&path, updated)
                    .await
                    .expect("write under lock");
            }));
        }
        for task in tasks {
            task.await.expect("edit task panicked");
        }

        let final_content = fs::read_to_string(&real).expect("read final file");
        for line in 1..=10 {
            assert!(
                final_content.contains(&format!("L{line}-edited")),
                "lost update for line {line}: {final_content}"
            );
        }

        // Deterministic lock identity: while the real path's write guard is held,
        // the symlink key must block instead of acquiring a second, independent lock.
        let held = registry.write_lock(&real).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(250), registry.write_lock(&link))
                .await
                .is_err(),
            "the symlink and the direct path must resolve to one shared write lock"
        );
        drop(held);

        assert_eq!(
            registry.live_lock_count(),
            0,
            "every Weak lock entry must be dead after all guards drop"
        );
    })
    .await
    .expect("D6-03 timed out");
}

/// PURPOSE:  Catch `write_file` failing on bare relative names, clobbering a symlink, or dropping an executable mode.
/// SCENARIO: Write `bare_rel.txt`, `nested/dir/a.txt`, and a `0755` script through a symlink, all from a temporary cwd.
/// ASSERTS:  All writes succeed, the symlink stays a symlink, `0755` survives, and no observation echoes the file body.
/// CLASS:    contract
/// REQUIRES: unix permissions and symlinks
/// MUTANT:   (Wiring) call `create_dir_all` on the empty parent of a bare filename; (Behavioral) replace the symlink instead of its resolved target.
#[cfg(unix)]
#[tokio::test]
async fn test_d6_04_write_file_preserves_permissions_symlinks_and_handles_relative_names() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let previous = std::env::current_dir().expect("cwd");
        std::env::set_current_dir(dir.path()).expect("enter temp cwd");

        fs::write("target.sh", "old\n").expect("seed target");
        fs::set_permissions("target.sh", fs::Permissions::from_mode(0o755)).expect("chmod target");
        std::os::unix::fs::symlink("target.sh", "script.sh").expect("symlink script");

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(WriteFileTool));
        }
        rig.scripted_llm.push_step(|tx| {
            for (id, path, content) in [
                ("call-bare", "bare_rel.txt", "bare body"),
                ("call-nested", "nested/dir/a.txt", "nested body"),
                ("call-symlink", "script.sh", "SECRET_BODY\n"),
            ] {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: id.to_string(),
                    name: "write_file".to_string(),
                    arguments: serde_json::json!({ "path": path, "content": content }),
                }));
            }
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("writes complete".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let request = rig.turn_request("write files", 402);
        let outcome = Harness::execute_turn(&rig.state.harness, request).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "write turn must complete, got {outcome:?}"
        );

        assert_eq!(
            fs::read_to_string("bare_rel.txt").expect("bare file"),
            "bare body"
        );
        assert_eq!(
            fs::read_to_string("nested/dir/a.txt").expect("nested file"),
            "nested body"
        );
        let link_meta = fs::symlink_metadata("script.sh").expect("script metadata");
        assert!(
            link_meta.file_type().is_symlink(),
            "write_file must preserve the symlink"
        );
        assert_eq!(
            fs::read_to_string("target.sh").expect("target body"),
            "SECRET_BODY\n",
            "write_file must follow the symlink target"
        );
        let mode = fs::metadata("target.sh")
            .expect("target metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o755,
            "executable mode must survive the atomic rename"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness mounted");
        let observation = tool_message(harness, "call-symlink");
        assert!(
            !observation.contains("SECRET_BODY"),
            "tool observation must not echo the file body: {observation}"
        );

        std::env::set_current_dir(previous).expect("restore cwd");
    })
    .await
    .expect("D6-04 timed out");
}

/// PURPOSE:  Catch `edit_file` breaking CRLF, rejecting legacy flat arguments, or applying overlapping/ambiguous hunks.
/// SCENARIO: A CRLF file is edited with 3 hunks, then a legacy `{ old_string, new_string }` call, then overlapping spans, then an ambiguous token on lines 4 and 18.
/// ASSERTS:  The first two calls succeed keeping CRLF, the overlap call leaves bytes untouched, and the ambiguous error names lines 4 and 18.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) skip `prepare_edit_arguments`; (Behavioral) write back with unconditional LF normalization.
#[tokio::test]
async fn test_d6_05_edit_file_multi_hunk_crlf_preservation_and_ambiguity_diagnostics() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let rig = Rig::new().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let crlf = dir.path().join("crlf.txt");
        fs::write(&crlf, "alpha\r\nbeta\r\ngamma\r\ndelta\r\nepsilon\r\n").expect("seed crlf file");

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(EditFileTool));
        }

        script_tool_turn(
            &rig,
            CanonicalToolCall {
                id: "call-multi".to_string(),
                name: "edit_file".to_string(),
                arguments: serde_json::json!({
                    "path": crlf.to_string_lossy(),
                    "edits": [
                        { "old_text": "alpha", "new_text": "ALPHA" },
                        { "old_text": "gamma", "new_text": "GAMMA" },
                        { "old_text": "epsilon", "new_text": "EPSILON" }
                    ]
                }),
            },
        );
        let outcome =
            Harness::execute_turn(&rig.state.harness, rig.turn_request("multi hunk", 501)).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "multi-hunk turn must complete, got {outcome:?}"
        );
        let content = fs::read(&crlf).expect("read after multi-hunk");
        assert_only_crlf(&content);
        let text = String::from_utf8(content).expect("utf8");
        assert!(
            text.contains("ALPHA\r\n") && text.contains("GAMMA\r\n") && text.contains("delta\r\n")
        );

        script_tool_turn(
            &rig,
            CanonicalToolCall {
                id: "call-legacy".to_string(),
                name: "edit_file".to_string(),
                arguments: serde_json::json!({
                    "path": crlf.to_string_lossy(),
                    "old_string": "beta",
                    "new_string": "BETA"
                }),
            },
        );
        let outcome =
            Harness::execute_turn(&rig.state.harness, rig.turn_request("legacy edit", 502)).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "legacy edit turn must complete, got {outcome:?}"
        );
        let content = fs::read(&crlf).expect("read after legacy");
        assert_only_crlf(&content);
        assert!(String::from_utf8_lossy(&content).contains("BETA\r\n"));

        let before_overlap = fs::read(&crlf).expect("snapshot before overlap");
        script_tool_turn(
            &rig,
            CanonicalToolCall {
                id: "call-overlap".to_string(),
                name: "edit_file".to_string(),
                arguments: serde_json::json!({
                    "path": crlf.to_string_lossy(),
                    "edits": [
                        { "old_text": "ALPHA\r\nBETA", "new_text": "X" },
                        { "old_text": "BETA\r\nGAMMA", "new_text": "Y" }
                    ]
                }),
            },
        );
        let outcome =
            Harness::execute_turn(&rig.state.harness, rig.turn_request("overlap edit", 503)).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "overlap turn must still complete, got {outcome:?}"
        );
        assert_eq!(
            fs::read(&crlf).expect("read after overlap"),
            before_overlap,
            "overlapping hunks must abort before touching disk"
        );
        {
            let guard = rig.state.harness.lock();
            let observation =
                tool_message(guard.as_ref().expect("Harness mounted"), "call-overlap");
            assert!(
                observation.to_lowercase().contains("overlap"),
                "overlap rejection must be reported, got: {observation}"
            );
        }

        let ambiguous = dir.path().join("ambiguous.txt");
        let mut lines: Vec<String> = (1..=20).map(|n| format!("line {n}")).collect();
        lines[3] = "DUP".to_string();
        lines[17] = "DUP".to_string();
        fs::write(&ambiguous, lines.join("\n") + "\n").expect("seed ambiguous file");
        script_tool_turn(
            &rig,
            CanonicalToolCall {
                id: "call-ambiguous".to_string(),
                name: "edit_file".to_string(),
                arguments: serde_json::json!({
                    "path": ambiguous.to_string_lossy(),
                    "edits": [{ "old_text": "DUP", "new_text": "UNIQUE" }]
                }),
            },
        );
        let outcome =
            Harness::execute_turn(&rig.state.harness, rig.turn_request("ambiguous edit", 504))
                .await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "ambiguous turn must still complete, got {outcome:?}"
        );
        let guard = rig.state.harness.lock();
        let observation = tool_message(guard.as_ref().expect("Harness mounted"), "call-ambiguous");
        assert!(
            observation.contains('4') && observation.contains("18"),
            "ambiguity diagnostics must name lines 4 and 18, got: {observation}"
        );
    })
    .await
    .expect("D6-05 timed out");
}

/// PURPOSE:  Catch `read_file` losing its default window, truncating its pagination footer, or leaking binary/invalid bytes.
/// SCENARIO: Read a 600-line file with no limit, a NUL binary, a directory, invalid UTF-8, and `offset: 9999`.
/// ASSERTS:  Default is 500 lines with the continuation footer, and binary/directory/UTF-8/offset cases produce clear diagnostics.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) switch `read_file` to `TruncationPolicy::HeadTail`; (Behavioral) drop the NUL-byte binary guard.
#[tokio::test]
async fn test_d6_06_read_file_limits_self_truncation_directory_and_utf8_guards() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let text = dir.path().join("text.txt");
        let lines: Vec<String> = (1..=600).map(|n| format!("line{n}")).collect();
        fs::write(&text, lines.join("\n") + "\n").expect("seed text file");
        let binary = dir.path().join("binary.bin");
        fs::write(&binary, [0u8, 1, 2, 3, 0, 4]).expect("seed binary");
        let invalid = dir.path().join("invalid.txt");
        fs::write(&invalid, [0xFFu8, 0xFE, 0xFD]).expect("seed invalid utf8");

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(ReadFileTool));
        }
        let calls = [
            (
                "read-default",
                serde_json::json!({ "path": text.to_string_lossy() }),
            ),
            (
                "read-binary",
                serde_json::json!({ "path": binary.to_string_lossy() }),
            ),
            (
                "read-dir",
                serde_json::json!({ "path": dir.path().to_string_lossy() }),
            ),
            (
                "read-utf8",
                serde_json::json!({ "path": invalid.to_string_lossy() }),
            ),
            (
                "read-offset",
                serde_json::json!({ "path": text.to_string_lossy(), "offset": 9999 }),
            ),
        ];
        rig.scripted_llm.push_step(move |tx| {
            for (id, arguments) in calls {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: id.to_string(),
                    name: "read_file".to_string(),
                    arguments,
                }));
            }
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("reads complete".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let outcome =
            Harness::execute_turn(&rig.state.harness, rig.turn_request("read files", 601)).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "read turn must complete, got {outcome:?}"
        );

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness mounted");
        let default = tool_message(harness, "read-default");
        assert!(
            default.contains("500: line500"),
            "default limit must stop at line 500: {}",
            &default[..default.len().min(200)]
        );
        assert!(
            !default.contains("501: line501"),
            "default limit must not return line 501"
        );
        assert!(
            default.contains("(Showing lines 1-500 of 600. Use offset=501 to continue.)"),
            "pagination footer must survive: {}",
            &default[..default.len().min(300)]
        );

        let binary_observation = tool_message(harness, "read-binary").to_lowercase();
        assert!(
            binary_observation.contains("binary") || binary_observation.contains("nul"),
            "binary read must be refused, got: {binary_observation}"
        );
        let dir_observation = tool_message(harness, "read-dir").to_lowercase();
        assert!(
            dir_observation.contains("directory"),
            "directory read must be refused, got: {dir_observation}"
        );
        let utf8_observation = tool_message(harness, "read-utf8").to_lowercase();
        assert!(
            utf8_observation.contains("utf-8") || utf8_observation.contains("utf8"),
            "invalid UTF-8 must be refused, got: {utf8_observation}"
        );
        let offset_observation = tool_message(harness, "read-offset");
        assert!(
            offset_observation.contains("9999")
                && offset_observation.to_lowercase().contains("offset"),
            "offset past EOF must return a notice, got: {offset_observation}"
        );
    })
    .await
    .expect("D6-06 timed out");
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
            initial_noise_gate: vox_core::core::defaults::DEFAULT_VAD_PTT_NOISE_GATE,
            initial_silence_duration_ms: vox_core::core::defaults::DEFAULT_VAD_SILENCE_DURATION_MS,
            initial_speech_onset_ms: vox_core::core::defaults::DEFAULT_VAD_SPEECH_ONSET_MS,
            initial_mode: InteractionMode::PTT,
            initial_audio_mode: AudioOutputMode::Headset,
        };
        let (stt_tx, stt_rx) = mpsc::channel();
        let vad_shutdown = Arc::new(AtomicBool::new(false));
        let (vad_cmd_tx, mut producer, vad_join) = common::harness::setup_vad_actor(
            common::harness::create_test_vad_backend(
                VadBackendOption::Earshot,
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
/// SCENARIO: A mock Gemini Live provider delivers `write_file` and `artifact` tool calls in Realtime mode.
/// ASSERTS:  The setup offers exactly 9 tools without `ask_user`; both calls emit CallStarted/CallFinished/ArtifactReady, persist rows, and send tool responses.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) drop `tool_activity` emission in `RealtimeActor`; (Behavioral) include `ask_user` in the Realtime setup frame.
#[tokio::test]
async fn test_d6_09_realtime_actor_executes_tools_emits_activity_and_hides_ask_user() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let realtime_tools =
            ToolRegistry::with_default_tools().canonical_definitions(PipelineMode::Realtime);
        assert_eq!(
            realtime_tools.len(),
            9,
            "Realtime setup must declare exactly 9 tools, got {:?}",
            realtime_tools
                .iter()
                .map(|tool| &tool.name)
                .collect::<Vec<_>>()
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
        let dir = tempfile::tempdir().expect("tempdir");
        let written = dir.path().join("realtime.txt");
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
                id: "rt-write".to_string(),
                name: "write_file".to_string(),
                args: serde_json::json!({
                    "path": written.to_string_lossy(),
                    "content": "realtime"
                }),
            })
            .await
            .expect("send write_file tool call");
        sender
            .send(RealtimeProviderEvent::ToolCall {
                id: "rt-artifact".to_string(),
                name: "artifact".to_string(),
                args: serde_json::json!({
                    "action": "create",
                    "title": "Realtime Artifact",
                    "kind": "report",
                    "content": "# realtime"
                }),
            })
            .await
            .expect("send artifact tool call");

        let call_started = wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "call_started" && value["callId"] == "rt-write",
            Duration::from_secs(5),
        )
        .await
        .expect("RealtimeActor must emit CallStarted");
        assert_eq!(call_started["toolName"], "write_file");
        assert!(
            call_started.get("toolName").is_some(),
            "tool activity payloads must be camelCase"
        );
        let call_finished = wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "call_finished" && value["callId"] == "rt-write",
            Duration::from_secs(5),
        )
        .await
        .expect("RealtimeActor must emit CallFinished");
        assert_eq!(call_finished["status"], "completed");
        wait_for_activity(
            &activity,
            &activity_notify,
            |value| value["type"] == "artifact_ready" && value["callId"] == "rt-artifact",
            Duration::from_secs(5),
        )
        .await
        .expect("RealtimeActor must emit ArtifactReady");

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
        assert_eq!(
            fs::read_to_string(&written).expect("realtime write"),
            "realtime"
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
        assert!(
            persisted.iter().any(|name| name == "write_file")
                && persisted.iter().any(|name| name == "artifact"),
            "RealtimeActor must persist session_tool_calls, got {persisted:?}"
        );
        let brain_dir = rig.state.paths.brain_artifacts_dir(rig.session_id);
        assert!(
            brain_dir.exists()
                && fs::read_dir(&brain_dir)
                    .expect("brain dir")
                    .next()
                    .is_some(),
            "artifact tool must write a durable Markdown file"
        );

        actor.stop();
    })
    .await
    .expect("D6-09 timed out");
}

/// PURPOSE:  Catch soft-delete or cache wipes destroying Vox Brain artifacts, or v20 hydration losing parallel groups and statuses.
/// SCENARIO: A turn creates an artifact plus a parallel write; the cache is wiped, the session is soft-deleted, then hard-deleted.
/// ASSERTS:  Brain survives the wipe and soft delete; `continue_session`, `get_session_timeline` and `read_artifact` hydrate the exact group/status; hard delete purges.
/// CLASS:    persistence
/// REQUIRES: none
/// MUTANT:   (Wiring) purge `brain/artifacts/<session_id>/` on soft delete; (Behavioral) skip the v19 -> v20 `session_tool_calls` columns.
#[tokio::test]
async fn test_d6_10_brain_artifacts_db_v20_soft_vs_hard_delete_and_session_hydration() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let rig = Rig::new().await;
        let session_id = rig.session_id;
        let dir = tempfile::tempdir().expect("tempdir");
        let written = dir.path().join("parallel.txt");

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(ArtifactTool));
            harness.register_tool(Arc::new(WriteFileTool));
        }
        rig.scripted_llm.push_step(move |tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-artifact".to_string(),
                name: "artifact".to_string(),
                arguments: serde_json::json!({
                    "action": "create",
                    "title": "D6 Report",
                    "kind": "report",
                    "content": "# D6 Report\nbody"
                }),
            }));
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-parallel-write".to_string(),
                name: "write_file".to_string(),
                arguments: serde_json::json!({
                    "path": written.to_string_lossy(),
                    "content": "parallel"
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("artifact ready".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let outcome = Harness::execute_turn(
            &rig.state.harness,
            rig.turn_request("create artifact", 1001),
        )
        .await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "artifact turn must complete, got {outcome:?}"
        );

        assert_eq!(
            vox_core::persistence::schema::SCHEMA_VERSION,
            20,
            "the database schema must be v20"
        );
        let conn = rig.state.db.connect().expect("db connect");
        let mut table_rows = conn
            .query(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='session_artifacts';",
                (),
            )
            .await
            .expect("query sqlite_master");
        assert!(
            table_rows.next().await.expect("read table row").is_some(),
            "session_artifacts table must exist"
        );
        let mut column_rows = conn
            .query("PRAGMA table_info(session_tool_calls);", ())
            .await
            .expect("pragma table_info");
        let mut columns = Vec::new();
        while let Some(row) = column_rows.next().await.expect("read pragma row") {
            columns.push(row.get::<String>(1).expect("column name"));
        }
        for required in ["parallel_group_id", "status", "metadata"] {
            assert!(
                columns.iter().any(|column| column == required),
                "session_tool_calls must have {required}, got {columns:?}"
            );
        }

        let brain_dir = rig.state.paths.brain_artifacts_dir(session_id);
        let artifact_file = fs::read_dir(&brain_dir)
            .expect("brain artifact dir must exist")
            .next()
            .expect("artifact file")
            .expect("artifact entry")
            .path();
        assert_eq!(
            artifact_file
                .extension()
                .and_then(|extension| extension.to_str()),
            Some("md")
        );

        let cache_dir = rig.state.paths.cache.clone();
        if cache_dir.exists() {
            fs::remove_dir_all(&cache_dir).expect("wipe cache");
        }
        assert!(
            artifact_file.exists(),
            "wiping the cache must not touch Vox Brain artifacts"
        );

        // Shell command wrappers take the shared AppState directly.
        let state = Arc::clone(&rig.state);
        let resumed = continue_session(session_id, &state)
            .await
            .expect("continue_session must hydrate the session");
        assert_eq!(
            resumed.artifacts.len(),
            1,
            "continue_session must return the created artifact"
        );
        let artifact_summary = resumed.artifacts[0].clone();
        assert_eq!(artifact_summary.title, "D6 Report");
        assert!(
            resumed.activities.len() >= 2,
            "both tool calls must hydrate into activities"
        );
        let groups: Vec<_> = resumed
            .activities
            .iter()
            .map(|activity| activity.parallel_group_id.clone())
            .collect();
        assert!(
            groups.iter().all(|group| group.is_some()),
            "every hydrated activity must carry a parallel group id"
        );
        assert!(
            groups.windows(2).all(|window| window[0] == window[1]),
            "parallel calls must share one group id: {groups:?}"
        );
        assert!(
            resumed
                .activities
                .iter()
                .all(|activity| activity.status
                    == vox_core::core::events::ActivityCallStatus::Completed),
            "hydrated activities must keep their completed status"
        );

        let timeline = get_session_timeline(session_id, &state)
            .await
            .expect("get_session_timeline must hydrate");
        assert_eq!(timeline.artifacts.len(), 1);
        assert_eq!(timeline.activities.len(), resumed.activities.len());

        let document = read_artifact(artifact_summary.artifact_id.clone(), &state)
            .await
            .expect("read_artifact must load the Markdown body");
        assert!(
            document.content.contains("# D6 Report"),
            "read_artifact must return the stored Markdown, got: {}",
            document.content
        );

        let conn = rig.state.db.connect().expect("db connect");
        vox_core::persistence::sessions::delete_session(&conn, session_id, false, &rig.state.paths)
            .await
            .expect("soft delete");
        assert!(
            artifact_file.exists(),
            "soft delete must preserve Vox Brain artifacts"
        );

        vox_core::persistence::sessions::delete_session(&conn, session_id, true, &rig.state.paths)
            .await
            .expect("hard delete");
        assert!(
            !brain_dir.exists(),
            "hard delete must purge the Brain session directory"
        );
    })
    .await
    .expect("D6-10 timed out");
}
