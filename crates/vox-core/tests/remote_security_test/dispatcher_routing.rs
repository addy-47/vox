use super::*;

/// Creates session row 42 so the startup brain orphan sweep
/// (`persistence/worker.rs::sweep_brain_artifacts`) never purges the
/// `brain/artifacts/42/` fixtures written by these tests.
async fn ensure_session_row_42(state: &std::sync::Arc<vox_core::core::state::AppState>) {
    let conn = state.db.connect().expect("connect to test db");
    vox_core::persistence::sessions::create_session_with_id(&conn, 42, Some("default"))
        .await
        .expect("create session row 42");
}

/// PURPOSE:  Catch a Domain 6 remote command losing its dispatcher arm or reading a snake_case argument key.
/// SCENE:    A paired controller sends each Domain 6 command to the host dispatcher.
/// SEAM:     vox_core::commands::CommandGateway::dispatch (core, state-only)
///           driven with a ports-built AppState. The Remote-classified D6
///           commands pass the remote gateway's classify step unchanged
///           (routing.rs), so dispatching the core gateway directly asserts
///           the same arms/errors the remote path surfaces.
/// ASSERTS:  Each command reaches its production implementation with a concrete Ok/Err
///           (never "Unknown command"), and snake_case arguments are refused by naming the
///           camelCase key.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) delete the `"get_task_log_tail" => {` arm; (Behavioral) read
///           `required_string(args, "file_name")` instead of "filename" in the
///           `read_artifact` arm.
#[tokio::test]
async fn test_d6_16_dispatcher_routes_d6_commands_with_camel_case_arguments() {
    use serde_json::json;
    use vox_core::commands::CommandGateway;
    use vox_core::core::error::VoxIpcError;

    let _paths = common::paths::TempPathsGuard::new();
    let (_ports, state) = common::harness::get_test_app_and_state().await;

    // submit_user_answer: the arm runs and refuses an inactive session.
    let submit = CommandGateway::dispatch(
        &state,
        "submit_user_answer",
        &json!({
            "sessionId": 999,
            "turnId": 1,
            "callId": "call-x",
            "answers": [],
            "skipped": false,
        }),
    )
    .await
    .expect_err("an inactive session must be refused");
    assert!(
        matches!(submit, VoxIpcError::InvalidState(_)),
        "submit_user_answer must reach its arm, got {submit:?}"
    );
    assert!(
        submit
            .to_string()
            .contains("Session 999 is not the active session 0"),
        "the arm must consume the camelCase sessionId, got {submit}"
    );

    // get_session_timeline: empty session hydrates empty collections.
    let timeline =
        CommandGateway::dispatch(&state, "get_session_timeline", &json!({ "sessionId": 42 }))
            .await
            .expect("timeline for an empty session must succeed");
    assert_eq!(timeline["activities"], json!([]));
    assert_eq!(timeline["artifacts"], json!([]));

    // read_artifact: the arm reads from disk and reports the missing filename.
    ensure_session_row_42(&state).await;
    std::fs::create_dir_all(state.paths.brain_artifacts_dir(42))
        .expect("create artifact dir for session 42");
    let artifact = CommandGateway::dispatch(
        &state,
        "read_artifact",
        &json!({ "sessionId": 42, "filename": "missing.md" }),
    )
    .await
    .expect_err("an unknown artifact must be refused");
    assert!(matches!(artifact, VoxIpcError::NotFound(_)));
    assert!(
        artifact.to_string().contains("missing.md"),
        "the arm must consume the camelCase filename, got {artifact}"
    );

    // list_session_artifacts: empty session lists nothing.
    let listed = CommandGateway::dispatch(
        &state,
        "list_session_artifacts",
        &json!({ "sessionId": 42 }),
    )
    .await
    .expect("listing an empty session must succeed");
    assert_eq!(listed, json!([]));

    // get_task_log_tail: the arm queries the DB and reports the missing task.
    let tail = CommandGateway::dispatch(
        &state,
        "get_task_log_tail",
        &json!({ "taskId": "missing-task", "lines": 10 }),
    )
    .await
    .expect_err("an unknown task must be refused");
    assert!(matches!(tail, VoxIpcError::NotFound(_)));
    assert!(
        tail.to_string().contains("missing-task"),
        "the arm must consume the camelCase taskId, got {tail}"
    );

    // camelCase is the wire contract: snake_case keys are not silently accepted.
    let snake_turn = CommandGateway::dispatch(
        &state,
        "submit_user_answer",
        &json!({
            "sessionId": 1,
            "turn_id": 1,
            "call_id": "c",
            "answers": [],
            "skipped": false,
        }),
    )
    .await
    .expect_err("snake_case keys must be rejected");
    assert!(matches!(snake_turn, VoxIpcError::InvalidArgument(_)));
    assert!(
        snake_turn.to_string().contains("'turnId'"),
        "the camelCase key must be named, got {snake_turn}"
    );

    let snake_task =
        CommandGateway::dispatch(&state, "get_task_log_tail", &json!({ "task_id": "t" }))
            .await
            .expect_err("snake_case keys must be rejected");
    assert!(matches!(snake_task, VoxIpcError::InvalidArgument(_)));
    assert!(
        snake_task.to_string().contains("'taskId'"),
        "the camelCase key must be named, got {snake_task}"
    );

    let snake_file = CommandGateway::dispatch(
        &state,
        "read_artifact",
        &json!({ "sessionId": 42, "file_name": "x.md" }),
    )
    .await
    .expect_err("snake_case keys must be rejected");
    assert!(matches!(snake_file, VoxIpcError::InvalidArgument(_)));
    assert!(
        snake_file.to_string().contains("'filename'"),
        "the camelCase key must be named, got {snake_file}"
    );
}

/// PURPOSE:  Catch `read_artifact` serving a file outside `brain/artifacts/<session_id>/`; a traversal or symlink escape reads arbitrary user files over a paired remote link (RULE-STORAGE-14).
/// SCENE:    A controller requests an artifact with `../`, an absolute path, and a symlink that points outside the session directory.
/// SEAM:     `CommandGateway::dispatch("read_artifact", {sessionId, filename})` against a ports-built `AppState`.
/// ASSERTS:  Traversal and absolute filenames are refused as `InvalidArgument`; an escaping symlink is refused as `InvalidArgument` and excluded from `list_session_artifacts`; a plain missing filename is `NotFound`.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   In `persistence/artifacts.rs`, replace the containment check `canonical_target.parent() != Some(canonical_dir.as_path())` with `false` — the traversal and symlink assertions would fail.
#[tokio::test]
async fn read_artifact_rejects_traversal_absolute_and_symlink_escapes() {
    use serde_json::json;
    use vox_core::{commands::CommandGateway, core::error::VoxIpcError};

    async fn dispatch_read(
        state: &std::sync::Arc<vox_core::core::state::AppState>,
        filename: &str,
    ) -> Result<serde_json::Value, VoxIpcError> {
        CommandGateway::dispatch(
            state,
            "read_artifact",
            &json!({ "sessionId": 42, "filename": filename }),
        )
        .await
    }

    let _paths = common::paths::TempPathsGuard::new();
    let (_ports, state) = common::harness::get_test_app_and_state().await;
    ensure_session_row_42(&state).await;

    let session_dir = state.paths.brain_artifacts_dir(42);
    std::fs::create_dir_all(&session_dir).expect("create session artifact dir");
    std::fs::write(session_dir.join("ok.md"), "# Ok").expect("write ok artifact");
    let secret = state.paths.brain_dir().join("secret.md");
    std::fs::write(&secret, "# Secret").expect("write outside secret");

    for bad in ["../secret.md", "..\\secret.md"] {
        let err = dispatch_read(&state, bad)
            .await
            .expect_err("traversal must be refused");
        assert!(
            matches!(err, VoxIpcError::InvalidArgument(_)),
            "{bad} must classify as InvalidArgument, got {err:?}"
        );
    }

    let absolute = secret.to_string_lossy().into_owned();
    let err = dispatch_read(&state, &absolute)
        .await
        .expect_err("an absolute path must be refused");
    assert!(
        matches!(err, VoxIpcError::InvalidArgument(_)),
        "absolute path must classify as InvalidArgument, got {err:?}"
    );

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, session_dir.join("link.md")).expect("create symlink");
        let err = dispatch_read(&state, "link.md")
            .await
            .expect_err("a symlink escape must be refused");
        assert!(
            matches!(err, VoxIpcError::InvalidArgument(_)),
            "symlink escape must classify as InvalidArgument, got {err:?}"
        );

        let listed = CommandGateway::dispatch(
            &state,
            "list_session_artifacts",
            &json!({ "sessionId": 42 }),
        )
        .await
        .expect("list must succeed");
        let filenames: Vec<&str> = listed
            .as_array()
            .expect("list is an array")
            .iter()
            .filter_map(|entry| entry["filename"].as_str())
            .collect();
        assert_eq!(
            filenames,
            vec!["ok.md"],
            "the escaping symlink must be excluded from the listing"
        );
    }

    let ok = dispatch_read(&state, "ok.md")
        .await
        .expect("a plain contained filename must be served");
    assert_eq!(ok["content"], json!("# Ok"));

    let missing = dispatch_read(&state, "missing.md")
        .await
        .expect_err("a missing filename must be refused");
    assert!(
        matches!(missing, VoxIpcError::NotFound(_)),
        "missing filename must classify as NotFound, got {missing:?}"
    );
}

/// PURPOSE:  Catch `get_session_timeline` losing its disk artifacts; History hydration depends on the timeline carrying the same scan as `list_session_artifacts` (ipc-spec §4.2).
/// SCENE:    A session directory holds an older `.md` with an `# H1`, a newer `.md` without one, and a `.txt` file.
/// SEAM:     `CommandGateway::dispatch("get_session_timeline", {sessionId})` against a ports-built `AppState`.
/// ASSERTS:  `artifacts` are newest-first with H1/stem titles, non-`.md` files are absent, and the value equals the `list_session_artifacts` dispatch result.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `commands/pipeline.rs::get_session_timeline`, replace `list_disk_artifacts(&state.paths, session_id)` with `Ok(Vec::new())` — the timeline artifacts assertion would fail.
#[tokio::test]
async fn session_timeline_artifacts_come_from_the_disk_scan() {
    use serde_json::json;
    use vox_core::commands::CommandGateway;

    use std::time::{Duration as StdDuration, UNIX_EPOCH};
    let _paths = common::paths::TempPathsGuard::new();
    let (_ports, state) = common::harness::get_test_app_and_state().await;
    ensure_session_row_42(&state).await;

    let session_dir = state.paths.brain_artifacts_dir(42);
    std::fs::create_dir_all(&session_dir).expect("create session artifact dir");
    let older = session_dir.join("older.md");
    let newer = session_dir.join("plain-newer.md");
    std::fs::write(&older, "# Older Report\nbody").expect("write older");
    std::fs::write(&newer, "no heading here").expect("write newer");
    std::fs::write(session_dir.join("notes.txt"), "# Ignored").expect("write txt");
    std::fs::File::options()
        .write(true)
        .open(&older)
        .expect("open older")
        .set_modified(UNIX_EPOCH + StdDuration::from_secs(1_700_000_000))
        .expect("set older mtime");
    std::fs::File::options()
        .write(true)
        .open(&newer)
        .expect("open newer")
        .set_modified(UNIX_EPOCH + StdDuration::from_secs(1_800_000_000))
        .expect("set newer mtime");

    let timeline = CommandGateway::dispatch(
        &state,
        "get_session_timeline",
        &json!({ "sessionId": 42 }),
    )
    .await
    .expect("timeline must succeed");
    let artifacts = timeline["artifacts"]
        .as_array()
        .expect("timeline artifacts is an array");
    let filenames: Vec<&str> = artifacts
        .iter()
        .filter_map(|entry| entry["filename"].as_str())
        .collect();
    assert_eq!(
        filenames,
        vec!["plain-newer.md", "older.md"],
        "timeline artifacts must be the disk scan, newest-first, .md only"
    );
    assert_eq!(artifacts[0]["title"], json!("plain-newer"));
    assert_eq!(artifacts[1]["title"], json!("Older Report"));

    let listed = CommandGateway::dispatch(
        &state,
        "list_session_artifacts",
        &json!({ "sessionId": 42 }),
    )
    .await
    .expect("list must succeed");
    assert_eq!(
        timeline["artifacts"], listed,
        "timeline artifacts must equal the list_session_artifacts scan"
    );
}

/// PURPOSE:  Catch a snake_case `tool_activity` wire key or an unregistered/gated Domain 6 IPC command.
/// SCENARIO: Serialize every `ToolActivityPayload` variant and classify the 5 new timeline/artifact commands.
/// ASSERTS:  No JSON key contains `_`, every variant carries `turnId`, the disk artifact summary serializes exactly its six camelCase fields with no DB-era keys, all 5 commands classify Remote, and only `submit_user_answer` is desktop-blocked.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) remove `submit_user_answer` from `ROUTING_TABLE`; (Behavioral) drop `#[serde(rename_all = "camelCase")]` from a payload struct.
#[test]
fn test_d6_11_ipc_camel_case_and_remote_routing_completeness() {
    use vox_core::{
        core::events::{
            ActivityCallStatus, ActivityCallSummary, CallFinishedPayload,
            CallStartedPayload, QuestionItem, QuestionPromptedPayload, QuestionResolvedPayload,
            SessionArtifactSummary, StepGroupStartedPayload, ToolActivityPayload,
        },
        services::remote::{
            control::{classify_command, is_desktop_command_permitted, CommandClass},
            session::RemoteLinkState,
        },
    };

    fn collect_keys(value: &serde_json::Value, keys: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, nested) in map {
                    keys.push(key.clone());
                    collect_keys(nested, keys);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect_keys(item, keys);
                }
            }
            _ => {}
        }
    }

    let call = ActivityCallSummary {
        call_id: "call-1".to_string(),
        tool_name: "read_file".to_string(),
        status: ActivityCallStatus::Completed,
        parallel_group_id: Some("group-1".to_string()),
        output_preview: Some("preview".to_string()),
        error: None,
        duration_ms: 12,
        metadata: Some("{}".to_string()),
    };
    let artifact = SessionArtifactSummary {
        session_id: 7,
        title: "Report".to_string(),
        filename: "report.md".to_string(),
        byte_size: 42,
        created_at: 1,
        updated_at: 2,
    };
    let payloads = vec![
        ToolActivityPayload::StepGroupStarted(StepGroupStartedPayload {
            turn_id: 3,
            step_index: 0,
            group_id: "group-1".to_string(),
            calls: vec![call.clone()],
        }),
        ToolActivityPayload::CallStarted(CallStartedPayload {
            turn_id: 3,
            step_index: 0,
            group_id: "group-1".to_string(),
            call_id: "call-1".to_string(),
            tool_name: "read_file".to_string(),
            args: serde_json::json!({ "path": "a.txt" }),
            description: Some("Read a file".to_string()),
            started_at: 1,
        }),
        ToolActivityPayload::CallFinished(CallFinishedPayload {
            turn_id: 3,
            step_index: 0,
            call_id: "call-1".to_string(),
            status: ActivityCallStatus::Completed,
            duration_ms: 12,
            summary: Some("read 1 line".to_string()),
            output_preview: Some("1: a".to_string()),
            spillover_path: None,
            error: None,
            metadata: Some(serde_json::json!({ "lines": 1 })),
        }),
        ToolActivityPayload::QuestionPrompted(QuestionPromptedPayload {
            turn_id: 3,
            call_id: "call-1".to_string(),
            questions: vec![QuestionItem {
                header: "Engine".to_string(),
                question: "Which engine?".to_string(),
                options: Vec::new(),
                multiple: false,
            }],
        }),
        ToolActivityPayload::QuestionResolved(QuestionResolvedPayload {
            turn_id: 3,
            call_id: "call-1".to_string(),
            status: "answered".to_string(),
            answers: Vec::new(),
        }),
    ];

    for payload in payloads {
        let value = serde_json::to_value(&payload).expect("tool activity payload serializes");
        let mut keys = Vec::new();
        collect_keys(&value, &mut keys);
        assert!(
            !keys.is_empty(),
            "payload must serialize at least one field: {value}"
        );
        assert!(
            keys.iter().all(|key| !key.contains('_')),
            "every tool_activity key must be camelCase, got {keys:?} in {value}"
        );
        assert!(
            keys.iter().any(|key| key == "turnId"),
            "every variant must expose turnId, got {keys:?}"
        );
    }

    // Disk-only DTO (RULE-STORAGE-14): exactly six camelCase fields, no DB-era keys.
    let artifact_value = serde_json::to_value(&artifact).expect("artifact summary serializes");
    let artifact_keys: Vec<&str> = artifact_value
        .as_object()
        .expect("artifact summary is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        artifact_keys.len(),
        6,
        "artifact summary must carry exactly six fields, got {artifact_keys:?}"
    );
    for expected_key in [
        "sessionId",
        "title",
        "filename",
        "byteSize",
        "createdAt",
        "updatedAt",
    ] {
        assert!(
            artifact_keys.contains(&expected_key),
            "artifact summary must expose {expected_key}, got {artifact_keys:?}"
        );
    }
    for pruned_key in ["artifactId", "turnId", "callId", "version", "kind"] {
        assert!(
            !artifact_keys.contains(&pruned_key),
            "DB-era key {pruned_key} must be pruned, got {artifact_keys:?}"
        );
    }

    let commands = [
        "submit_user_answer",
        "get_session_timeline",
        "read_artifact",
        "list_session_artifacts",
        "get_task_log_tail",
    ];
    let table = vox_core::services::remote::control::get_routing_table();
    for command in commands {
        assert!(
            table.contains_key(command),
            "{command} must be registered in the routing table"
        );
        assert_eq!(
            classify_command(command, None, None),
            CommandClass::Remote,
            "{command} must be remotely routable"
        );
    }

    let connected = RemoteLinkState::Connected;
    assert!(
        !is_desktop_command_permitted("submit_user_answer", None, None, &connected),
        "submit_user_answer mutates state and must be controller-gated"
    );
    for command in [
        "get_session_timeline",
        "read_artifact",
        "list_session_artifacts",
        "get_task_log_tail",
    ] {
        assert!(
            is_desktop_command_permitted(command, None, None, &connected),
            "{command} is read-only and must remain permitted from the desktop"
        );
    }
}
