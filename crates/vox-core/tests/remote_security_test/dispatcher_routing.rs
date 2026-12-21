use super::*;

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
///           `required_string(args, "artifact_id")` instead of "artifactId".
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

    // read_artifact: the arm queries the DB and reports the missing id.
    let artifact = CommandGateway::dispatch(
        &state,
        "read_artifact",
        &json!({ "artifactId": "missing-artifact" }),
    )
    .await
    .expect_err("an unknown artifact must be refused");
    assert!(matches!(artifact, VoxIpcError::NotFound(_)));
    assert!(
        artifact.to_string().contains("missing-artifact"),
        "the arm must consume the camelCase artifactId, got {artifact}"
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
}

/// PURPOSE:  Catch a snake_case `tool_activity` wire key or an unregistered/gated Domain 6 IPC command.
/// SCENARIO: Serialize every `ToolActivityPayload` variant and classify the 5 new timeline/artifact commands.
/// ASSERTS:  No JSON key contains `_`, every variant carries `turnId`, all 5 commands classify Remote, and only `submit_user_answer` is desktop-blocked.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) remove `submit_user_answer` from `ROUTING_TABLE`; (Behavioral) drop `#[serde(rename_all = "camelCase")]` from a payload struct.
#[test]
fn test_d6_11_ipc_camel_case_and_remote_routing_completeness() {
    use vox_core::{
        core::events::{
            ActivityCallStatus, ActivityCallSummary, ArtifactReadyPayload, CallFinishedPayload,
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
        artifact_id: "artifact-1".to_string(),
        session_id: 7,
        turn_id: 3,
        call_id: Some("call-1".to_string()),
        title: "Report".to_string(),
        kind: "report".to_string(),
        filename: "artifact-1.md".to_string(),
        version: 1,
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
        ToolActivityPayload::ArtifactReady(ArtifactReadyPayload {
            turn_id: 3,
            call_id: "call-1".to_string(),
            artifact,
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
