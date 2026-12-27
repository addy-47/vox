//! ============================================================================
//! control_protocol_test.rs — vox.sock JSON-line control seam
//! ============================================================================
//! Category  : Integration (Seam — VoxRuntime::boot Exclusive server surface,
//!             RULE-CLI-04/05/07/08/11, RULE-ARCH-04/10)
//! Component : core/control.rs (ControlRequest/ControlResponse wire types,
//!             server loop), core/runtime.rs (boot spawn, BootOverride,
//!             shutdown), commands/gateway.rs (domain dispatch),
//!             setup/health.rs (check_dictation_models)
//! Binary    : control_protocol_test
//! Prereqs   : none (temp roots, mock ports, no models, no engine launch)
//! Run       : cargo test -p vox-core --test control_protocol_test --release
//! ============================================================================
//!
//! Pattern A red seams: every socket subtest boots through the permanent
//! `VoxRuntime::boot` surface (VoiceHost + Exclusive on a temp root) and
//! speaks only the wire protocol on `paths.socket`. The C0 stub server is
//! never invoked directly, so these seams go green unchanged when C2
//! respawns the real server inside boot. At C1 every socket subtest must
//! fail behaviorally (no listener bound in boot while dictation is
//! disabled on disk) and the model-check subtests must fail against the
//! unconditional-`Ready` stub.

mod common;

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use vox_core::{
    config::VoxSettings,
    core::{
        events::{Severity, VoxEvent},
        runtime::{BootOverride, HostMode, RuntimeProfile},
        state::InteractionState,
    },
    persistence::notifications::{
        create_notification, fetch_active_notifications, fetch_notification_by_id, NewNotification,
    },
    pipeline::dictation::{DictationInteractionMode, DictationOutputMode},
    services::{
        stt::{MODEL_FILE_ASR_ENCODER, NEMOTRON_MODEL_DIR},
        vad::{MODEL_DIR_VAD, MODEL_FILE_VAD},
    },
    setup::{check_dictation_models, DictationModelsCheck},
    utils::paths::{HostPathsConfig, VoxPaths},
};

use common::{
    harness::{
        attach_mock_engine_with_llm_vad_to_state, boot_runtime_test,
        boot_runtime_test_with_override, TestPorts,
    },
    paths::assert_within_test_root,
};

const SEEDED_HOTKEY: &str = "Ctrl+Alt+9";
const SOCKET_DEADLINE: Duration = Duration::from_secs(5);

/// Fresh temp root with paths pinned via `from_app_data_dir` (own
/// `<root>/run` runtime dir; socket paths stay under the Unix limit).
fn temp_paths() -> (tempfile::TempDir, Arc<VoxPaths>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    (dir, Arc::new(paths))
}

/// Seeds settings with dictation disabled on disk (hotkey listener never
/// inits at C1, so the legacy plaintext listener cannot bind the socket
/// and mask the red proof). Stands in for a user who never enabled
/// dictation but runs `vox serve` for status/shutdown (RULE-CLI-08).
fn seed_settings_dictation_disabled(paths: &VoxPaths) {
    paths.ensure_dirs().expect("ensure dirs");
    let mut settings = VoxSettings::default();
    settings.dictation.enabled = false;
    settings.dictation.hotkey = SEEDED_HOTKEY.to_string();
    settings.save(paths).expect("seed settings file");
}

/// One synchronous socket round-trip: wait for the socket file to appear
/// (boot spawns the server asynchronously), connect, send one raw line,
/// read one response line. Stands in for the `vox-trigger` / CLI client
/// half of RULE-CLI-05 framing.
fn round_trip_sync(socket: &Path, raw_line: &str) -> Result<String, String> {
    let deadline = Instant::now() + SOCKET_DEADLINE;
    while !socket.exists() {
        if Instant::now() >= deadline {
            return Err(format!(
                "control socket {} never appeared within {:?} of boot",
                socket.display(),
                SOCKET_DEADLINE
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut stream = UnixStream::connect(socket)
        .map_err(|e| format!("connect to {} failed: {e}", socket.display()))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("set read timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("set write timeout failed: {e}"))?;
    stream
        .write_all(raw_line.as_bytes())
        .map_err(|e| format!("write request failed: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("read response failed: {e}"))?;
    Ok(line)
}

/// Async wrapper keeping blocking socket I/O off the test runtime thread.
async fn exchange(socket: &Path, raw_line: &str) -> String {
    let socket: PathBuf = socket.to_path_buf();
    let raw_line = raw_line.to_string();
    tokio::task::spawn_blocking(move || round_trip_sync(&socket, &raw_line))
        .await
        .expect("socket exchange task panicked")
        .unwrap_or_else(|e| panic!("socket exchange failed: {e}"))
}

fn request_line(id: &str, command: &str, args: Value) -> String {
    format!(
        "{}\n",
        json!({ "id": id, "command": command, "args": args })
    )
}

/// Sends one JSON-line request and parses the JSON-line response.
async fn exchange_json(socket: &Path, raw_line: &str) -> Value {
    let line = exchange(socket, raw_line).await;
    serde_json::from_str(&line)
        .unwrap_or_else(|e| panic!("response line is not JSON: {line:?} ({e})"))
}

fn error_code(response: &Value) -> Option<&str> {
    response.pointer("/error/code").and_then(Value::as_str)
}

fn error_message(response: &Value) -> Option<&str> {
    response.pointer("/error/message").and_then(Value::as_str)
}

/// Boots VoiceHost + Exclusive on the seeded temp root with dictation
/// disabled on disk; the server must bind independent of that setting.
async fn boot_exclusive(
    paths: &Arc<VoxPaths>,
    ports: &TestPorts,
) -> vox_core::core::runtime::VoxRuntime {
    boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        ports,
        Arc::clone(paths),
    )
    .await
    .expect("VoiceHost+Exclusive boot must succeed")
}

/// PURPOSE:  A Wayland shortcut firing `hotkey toggle` must get an ok
///           reply, or `vox-trigger` reports presses as failures and
///           dictation can never start headless.
/// SCENARIO: VoiceHost+Exclusive boot (dictation disabled on disk); send
///           one `hotkey` toggle JSON-line over `vox.sock`.
/// SEAM:     VoxRuntime::boot -> vox.sock ControlResponse.
/// USES:     permanent boot surface only; never the stub server fn.
/// ASSERTS:  Response id echoes the request, `ok == true`, and
///           `payload.status == "ok"` (cli-spec §5.1 example reply).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Delete the `hotkey` arm in control dispatch so toggle falls
///           through to the unknown-command error (`ok:false`).
#[tokio::test]
async fn hotkey_toggle_over_socket_replies_ok_payload() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let response = exchange_json(
        &paths.socket,
        &request_line("hotkey-1", "hotkey", json!({ "action": "toggle" })),
    )
    .await;

    assert_eq!(
        response.get("id"),
        Some(&json!("hotkey-1")),
        "response id must echo request id: {response}"
    );
    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "hotkey toggle must reply ok:true: {response}"
    );
    assert_eq!(
        response.pointer("/payload/status"),
        Some(&json!("ok")),
        "hotkey payload must carry status ok: {response}"
    );

    drop(runtime);
}

/// PURPOSE:  `vox status` must be able to read the live snapshot over the
///           socket while dictation is Idle, or headless hosts are
///           invisible to operators.
/// SCENARIO: VoiceHost+Exclusive boot (dictation disabled on disk); poll
///           `get_runtime_snapshot` until the monitoring collector has
///           produced a snapshot (5 s per-stage ceiling).
/// SEAM:     VoxRuntime::boot -> vox.sock -> CommandGateway snapshot arm.
/// USES:     permanent boot surface; gateway snapshot shape from
///           monitoring::RuntimeSnapshot serialized fields.
/// ASSERTS:  A reply arrives with `ok == true` whose payload is a
///           snapshot object carrying a non-empty string
///           `pipeline_state` and a numeric `timestamp_ms`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Return `json!({})` instead of the serialized snapshot in the
///           `get_runtime_snapshot` dispatch arm (no `pipeline_state`).
#[tokio::test]
async fn runtime_snapshot_over_socket_returns_recognized_snapshot() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut attempt = 0u32;
    let mut response: Value;
    loop {
        attempt += 1;
        response = exchange_json(
            &paths.socket,
            &request_line(
                &format!("snap-{attempt}"),
                "get_runtime_snapshot",
                json!({}),
            ),
        )
        .await;
        let recognized = response.get("ok") == Some(&json!(true))
            && response
                .pointer("/payload/pipeline_state")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        if recognized || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "snapshot request must reply ok:true: {response}"
    );
    let pipeline_state = response
        .pointer("/payload/pipeline_state")
        .and_then(Value::as_str)
        .expect("snapshot payload must carry a string pipeline_state");
    assert!(
        !pipeline_state.is_empty(),
        "pipeline_state must be non-empty: {response}"
    );
    assert!(
        response
            .pointer("/payload/timestamp_ms")
            .and_then(Value::as_u64)
            .is_some(),
        "snapshot payload must carry numeric timestamp_ms: {response}"
    );

    drop(runtime);
}

/// PURPOSE:  A typo'd or future command must fail loudly with a machine
///           code, or clients mistake silence for success and drift.
/// SCENARIO: VoiceHost+Exclusive boot; send command `bogus_command_xyz`.
/// SEAM:     vox.sock -> control dispatch unknown-command arm.
/// USES:     gateway unknown-command error (`InvalidArgument`) mapped by
///           ControlError::from_ipc_error.
/// ASSERTS:  `ok == false`, `error.code == "InvalidArgument"`, and
///           `error.message` names the bogus command verbatim.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   In the unknown-command arm, reply `ControlResponse::ok`
///           with a default payload instead of the error.
#[tokio::test]
async fn unknown_socket_command_replies_error_with_code() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let response = exchange_json(
        &paths.socket,
        &request_line("unknown-1", "bogus_command_xyz", json!({})),
    )
    .await;

    assert_eq!(
        response.get("id"),
        Some(&json!("unknown-1")),
        "response id must echo request id: {response}"
    );
    assert_eq!(
        response.get("ok"),
        Some(&json!(false)),
        "unknown command must reply ok:false: {response}"
    );
    assert_eq!(
        error_code(&response),
        Some("InvalidArgument"),
        "unknown command must carry InvalidArgument code: {response}"
    );
    assert!(
        error_message(&response).is_some_and(|m| m.contains("bogus_command_xyz")),
        "error message must name the unknown command: {response}"
    );

    drop(runtime);
}

/// PURPOSE:  Garbage bytes on the socket must be rejected per-line, or
///           one corrupt write kills the listener for every later call.
/// SCENARIO: VoiceHost+Exclusive boot; send a truncated JSON object line.
/// SEAM:     vox.sock framing -> parse-failure response.
/// USES:     RULE-CLI-05 JSON-line framing contract.
/// ASSERTS:  A JSON response line arrives with `ok == false` and a
///           non-empty `error.code` string.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   On parse failure, drop the connection silently (`continue`
///           without writing a response) in the server read loop.
#[tokio::test]
async fn malformed_json_over_socket_replies_not_ok() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let response = exchange_json(&paths.socket, "{\"id\":\"bad-1\",\"command\":\n").await;

    assert_eq!(
        response.get("ok"),
        Some(&json!(false)),
        "malformed JSON must reply ok:false: {response}"
    );
    assert!(
        error_code(&response).is_some_and(|c| !c.is_empty()),
        "malformed JSON reply must carry a non-empty error code: {response}"
    );

    drop(runtime);
}

/// PURPOSE:  The legacy plaintext `trigger` protocol is deleted (ZBC);
///           if it still answers ok, old scripts keep a phantom voice
///           entry point alive beside the real protocol.
/// SCENARIO: VoiceHost+Exclusive boot; send the bare line `trigger`.
/// SEAM:     vox.sock framing -> parse-failure response (no legacy arm).
/// USES:     RULE-CLI-05 ZBC deletion of plaintext trigger messages.
/// ASSERTS:  A JSON response line arrives and its `ok` is not `true`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Restore the legacy fallback: line `trigger` dispatches a
///           hotkey toggle and replies `ok:true`.
#[tokio::test]
async fn plaintext_trigger_over_socket_is_not_ok() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let response = exchange_json(&paths.socket, "trigger\n").await;

    assert_ne!(
        response.get("ok"),
        Some(&json!(true)),
        "plaintext trigger must never reply ok:true: {response}"
    );

    drop(runtime);
}

/// PURPOSE:  camelCase wire args must reach the domain command with
///           their values intact, or every CLI session lookup silently
///           operates on the wrong session.
/// SCENARIO: VoiceHost+Exclusive boot on a temp DB; send `continue_session`
///           twice with distinct bogus `sessionId` values. Traced cheap
///           choice: gateway `continue_session` reads snake `session_id`
///           (control server translates camelCase per cli-spec §5.1) and
///           the domain replies `NotFound("Session {id} not found")` —
///           the echoed id proves the exact value arrived.
/// SEAM:     vox.sock camelCase args -> CommandGateway::dispatch ->
///           pipeline::continue_session.
/// USES:     temp Turso DB opened by boot; no session seeding, no engine.
/// ASSERTS:  Both replies are `ok:false` with code `NotFound`, and each
///           message contains its own sent id (987654321, then 123456789)
///           instead of a defaulted 0.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Drop camelCase-to-snake_case arg translation in the control
///           server so `sessionId` never reaches the gateway arm (the
///           domain then sees the default id 0).
#[tokio::test]
async fn camel_case_session_id_arg_reaches_domain_command() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let first = exchange_json(
        &paths.socket,
        &request_line(
            "arg-1",
            "continue_session",
            json!({ "sessionId": 987654321 }),
        ),
    )
    .await;
    assert_eq!(
        first.get("ok"),
        Some(&json!(false)),
        "bogus session must reply ok:false: {first}"
    );
    assert_eq!(
        error_code(&first),
        Some("NotFound"),
        "bogus session must carry NotFound code: {first}"
    );
    assert!(
        error_message(&first).is_some_and(|m| m.contains("987654321")),
        "error must echo the exact sessionId sent: {first}"
    );

    let second = exchange_json(
        &paths.socket,
        &request_line(
            "arg-2",
            "continue_session",
            json!({ "sessionId": 123456789 }),
        ),
    )
    .await;
    assert_eq!(
        second.get("ok"),
        Some(&json!(false)),
        "bogus session must reply ok:false: {second}"
    );
    assert_eq!(
        error_code(&second),
        Some("NotFound"),
        "bogus session must carry NotFound code: {second}"
    );
    assert!(
        error_message(&second).is_some_and(|m| m.contains("123456789")),
        "second error must echo the second sessionId sent: {second}"
    );

    drop(runtime);
}

/// PURPOSE:  Camel-case-reading gateway arms must receive the wire key
///           untranslated, or a blanket camel-to-snake rename turns every
///           timeline read into a missing-argument error.
/// SCENARIO: VoiceHost+Exclusive boot on a temp DB; send
///           `get_session_timeline` with bogus `sessionId` values, then
///           once with no `sessionId` at all. Traced choice: the gateway
///           arm reads camelCase via `required_i64(args, "sessionId")`
///           (gateway.rs:253) and the control translation table has no
///           entry for this command (identity passthrough,
///           control.rs:275-281); the domain returns an empty timeline
///           for unknown sessions (pipeline.rs:465-489), so a translated
///           key is the only way the required-arg error can appear on
///           the bogus-id calls.
/// SEAM:     vox.sock camelCase args (identity) -> CommandGateway
///           timeline arm -> pipeline::get_session_timeline.
/// USES:     temp Turso DB opened by boot; no session seeding, no engine.
/// ASSERTS:  Both bogus-id replies are `ok:true` with empty
///           `payload.activities`, `payload.artifacts`, and
///           `payload.activityGroups`; the missing-key reply is
///           `ok:false`, code `InvalidArgument`, message naming
///           `sessionId`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Add a `("sessionId", "session_id")` rename for
///           `get_session_timeline` in `translate_args`, so the camel
///           key never reaches the arm and the bogus-id calls reply
///           `InvalidArgument` instead of the empty timeline.
#[tokio::test]
async fn get_session_timeline_camel_session_id_returns_empty_timeline() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let first = exchange_json(
        &paths.socket,
        &request_line(
            "timeline-1",
            "get_session_timeline",
            json!({ "sessionId": 987654321 }),
        ),
    )
    .await;
    assert_eq!(
        first.get("id"),
        Some(&json!("timeline-1")),
        "response id must echo request id: {first}"
    );
    assert_eq!(
        first.get("ok"),
        Some(&json!(true)),
        "camel sessionId must reach the timeline arm: {first}"
    );
    assert_eq!(
        first.pointer("/payload/activities"),
        Some(&json!([])),
        "unknown session timeline activities must be empty: {first}"
    );
    assert_eq!(
        first.pointer("/payload/artifacts"),
        Some(&json!([])),
        "unknown session timeline artifacts must be empty: {first}"
    );
    assert_eq!(
        first.pointer("/payload/activityGroups"),
        Some(&json!([])),
        "unknown session timeline activityGroups must be empty: {first}"
    );

    let second = exchange_json(
        &paths.socket,
        &request_line(
            "timeline-2",
            "get_session_timeline",
            json!({ "sessionId": 123456789 }),
        ),
    )
    .await;
    assert_eq!(
        second.get("ok"),
        Some(&json!(true)),
        "second bogus sessionId must also reach the timeline arm: {second}"
    );
    assert_eq!(
        second.pointer("/payload/activities"),
        Some(&json!([])),
        "second unknown session timeline must be empty: {second}"
    );

    let missing = exchange_json(
        &paths.socket,
        &request_line("timeline-3", "get_session_timeline", json!({})),
    )
    .await;
    assert_eq!(
        missing.get("ok"),
        Some(&json!(false)),
        "missing sessionId must reply ok:false: {missing}"
    );
    assert_eq!(
        error_code(&missing),
        Some("InvalidArgument"),
        "missing sessionId must carry InvalidArgument code: {missing}"
    );
    assert!(
        error_message(&missing).is_some_and(|m| m.contains("sessionId")),
        "missing-key error must name the camelCase key: {missing}"
    );

    drop(runtime);
}

/// PURPOSE:  A hotkey ack that never reaches the dictation listener
///           leaves `vox-trigger` pressing into a void while reporting
///           success — the toggle must drive the listener, not just the
///           reply line.
/// SCENARIO: Seed dictation disabled on disk; boot VoiceHost+Exclusive
///           with an ephemeral override arming dictation (PTT + Paste);
///           pre-attach the mock engine and event channel (the
///           dictation_headless rig precedent, which skips production
///           engine boot) with the production router consuming that
///           channel; send one socket `hotkey` toggle.
/// SEAM:     vox.sock hotkey arm -> HotkeyAction channel ->
///           dictation listener loop -> PttToggle to the router ->
///           DictationFeedbackActor Listening alert + dictation
///           Listening state.
/// USES:     permanent boot surface with override; mock ports; existing
///           harness engine-attach helper. No audio engine, no models.
/// ASSERTS:  The reply is `ok:true`; the mock alert sink records a
///           ("Dictation", "Listening...") delivery; and dictation
///           reaches Listening on the booted state.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `hotkey_response`, delete the `tx.send(action)` call so
///           the socket still acks `ok:true` but the listener channel
///           never receives the action.
#[tokio::test]
async fn hotkey_toggle_over_socket_reaches_dictation_listener() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_runtime_test_with_override(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
        BootOverride {
            dictation_arm: Some(true),
            dictation_interaction_mode: Some(DictationInteractionMode::Ptt),
            dictation_output_mode: Some(DictationOutputMode::Paste),
        },
    )
    .await
    .expect("VoiceHost+Exclusive boot with override must succeed");
    let state = Arc::clone(runtime.state());

    // Pre-attach mock engine + event channel so the listener dispatches
    // to this channel instead of booting the production audio engine
    // (dictation_headless rig precedent). The production router owns
    // the channel: it resolves the toggle and drives the feedback
    // actor's Listening alert.
    let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
    let (stt_tx, _stt_rx) = mpsc::channel();
    let (vad_tx, _vad_rx) = mpsc::channel();
    attach_mock_engine_with_llm_vad_to_state(&state, stt_tx, vad_tx, None);
    *state.event_tx.lock() = Some(event_tx.clone());
    let router_join = vox_core::pipeline::router::spawn_router(Arc::clone(&state), event_rx)
        .expect("spawn production router");

    let response = exchange_json(
        &paths.socket,
        &request_line("hotkey-2", "hotkey", json!({ "action": "toggle" })),
    )
    .await;
    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "hotkey toggle must reply ok:true: {response}"
    );

    // The router enqueues the Listening feedback on session open; poll
    // the capture sink until it lands (5 s per-stage ceiling).
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut listening_alert = false;
    while !listening_alert && Instant::now() < deadline {
        listening_alert = ports
            .alert_sink
            .delivered
            .lock()
            .iter()
            .any(|(title, message)| title == "Dictation" && message.starts_with("Listening"));
        if !listening_alert {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert!(
        listening_alert,
        "socket toggle must reach the listener and fire the Listening alert, delivered so far: {:?}",
        ports.alert_sink.delivered.lock()
    );

    // The router resolved the toggle into an open dictation session.
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.pipeline.dictation_state() != InteractionState::Listening {
        assert!(
            Instant::now() < deadline,
            "socket toggle must drive dictation to Listening via the router, saw {:?}",
            state.pipeline.dictation_state()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let _ = event_tx.send(VoxEvent::Shutdown);
    router_join.join().expect("router thread panicked");
    drop(runtime);
}

/// PURPOSE:  `vox service stop` depends on the shutdown RPC plus socket
///           unlink, or a stopped host leaves a stale socket that the
///           next boot and every client misread as live.
/// SCENARIO: VoiceHost+Exclusive boot; send `shutdown`, then run
///           `VoxRuntime::shutdown()` (the CLI shell's teardown entry).
/// SEAM:     vox.sock shutdown arm -> runtime teardown unlink.
/// USES:     permanent boot surface; shutdown consumed on a blocking
///           thread because teardown may block on the runtime handle.
/// ASSERTS:  The shutdown reply is `ok:true` with echoed id, and after
///           `shutdown()` the socket path no longer exists.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `VoxRuntime::shutdown`, delete the `unlink vox.sock`
///           step (drop-only teardown leaves the socket file behind).
#[tokio::test]
async fn shutdown_command_replies_ok_and_socket_unlinked_after_shutdown() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let response = exchange_json(
        &paths.socket,
        &request_line("shut-1", "shutdown", json!({})),
    )
    .await;
    assert_eq!(
        response.get("id"),
        Some(&json!("shut-1")),
        "response id must echo request id: {response}"
    );
    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "shutdown must reply ok:true: {response}"
    );

    tokio::task::spawn_blocking(move || runtime.shutdown())
        .await
        .expect("runtime shutdown task panicked");

    assert!(
        !paths.socket.exists(),
        "socket file must be unlinked after shutdown: {}",
        paths.socket.display()
    );
}

/// PURPOSE:  `vox serve --mode/--output` must arm dictation for one run
///           without rewriting the user's settings file, or an ephemeral
///           flag silently becomes permanent user state (RULE-CLI-07).
/// SCENARIO: Seed settings with `dictation.enabled=false` and record the
///           file bytes; boot VoiceHost+Exclusive with
///           `BootOverride{ dictation_arm: Some(true) }`; shut down.
/// SEAM:     VoxRuntime::boot override application -> HotkeyDriver.
/// USES:     additive boot-with-override harness helper; mock driver
///           registration as the observable arming exit.
/// ASSERTS:  The mock driver recorded exactly the seeded hotkey string,
///           and the on-disk settings file is byte-identical after
///           boot+shutdown.
/// CLASS:    contract
/// REQUIRES: a non-GNOME session. On GNOME Wayland production intentionally
///           skips in-process driver registration once the media-keys sync
///           succeeds (`dictation/hotkey.rs`), so the mock-driver exit cannot
///           be observed there; that skip is already logged production behavior.
/// MUTANT:   After applying the override in boot, call
///           `settings.save(paths)` (persisting the ephemeral arm).
#[tokio::test]
async fn boot_override_arms_dictation_without_mutating_settings_file() {
    let gnome_wayland =
        common::env_guard::display_server() == common::env_guard::DisplayServer::Wayland
            && common::env_guard::gnome_session_available().is_ok();
    if common::env_guard::skip_if_unavailable(match gnome_wayland {
        true => Err(
            "GNOME Wayland session: media-keys owns the shortcut, so in-process \
             hotkey-driver registration is intentionally skipped"
                .to_string(),
        ),
        false => Ok(()),
    }) {
        return;
    }

    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let settings_before = std::fs::read(&paths.settings).expect("seeded settings file must exist");

    let ports = TestPorts::new();
    let runtime = boot_runtime_test_with_override(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
        BootOverride {
            dictation_arm: Some(true),
            ..BootOverride::default()
        },
    )
    .await
    .expect("VoiceHost+Exclusive boot with override must succeed");

    assert_eq!(
        ports.hotkey_driver.registered.lock().clone(),
        vec![SEEDED_HOTKEY.to_string()],
        "override must arm dictation through the seeded hotkey registration"
    );

    tokio::task::spawn_blocking(move || runtime.shutdown())
        .await
        .expect("runtime shutdown task panicked");

    let settings_after =
        std::fs::read(&paths.settings).expect("settings file must survive shutdown");
    assert_eq!(
        settings_after, settings_before,
        "ephemeral boot override must never rewrite the settings file"
    );
}

/// PURPOSE:  Armed dictation against an empty models root must fail
///           closed with the typed missing variant, or `vox serve`
///           enters its wait loop unable to transcribe (RULE-CLI-08).
/// SCENARIO: Resolve paths on an empty temp root; call the pure check.
/// SEAM:     setup::check_dictation_models (unit-level pure fn seam).
/// USES:     production VAD/STT path constants as the oracle inputs.
/// ASSERTS:  The result is exactly `MissingVadAndStt`, not `Ready`.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Return `DictationModelsCheck::Ready` unconditionally in
///           `check_dictation_models` (the C0 stub itself).
#[test]
fn empty_models_root_reports_missing_dictation_models() {
    let (_dir, paths) = temp_paths();

    assert_eq!(
        check_dictation_models(&paths),
        DictationModelsCheck::MissingVadAndStt,
        "empty models root must report both VAD and STT missing"
    );
}

/// PURPOSE:  With only VAD+STT present the dictation gate must open —
///           requiring LLM/TTS weights at serve boot would contradict
///           RULE-CLI-08 and block voice-less-config dictation hosts.
/// SCENARIO: Create empty VAD and Nemotron encoder files under the temp
///           models root (no LLM/TTS files anywhere); call the check.
/// SEAM:     setup::check_dictation_models (unit-level pure fn seam).
/// USES:     production constants MODEL_DIR_VAD/MODEL_FILE_VAD and
///           NEMOTRON_MODEL_DIR/MODEL_FILE_ASR_ENCODER (existence only,
///           mirroring check_setup_health).
/// ASSERTS:  The result is exactly `Ready`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Add an LLM-file conjunct (Qwen model file exists) to the
///           `Ready` condition in `check_dictation_models`.
#[test]
fn vad_and_stt_files_present_reports_ready_dictation_models() {
    let (_dir, paths) = temp_paths();
    let vad_file = paths.models.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD);
    let stt_file = paths
        .models
        .join(NEMOTRON_MODEL_DIR)
        .join(MODEL_FILE_ASR_ENCODER);
    assert_within_test_root(&paths, &vad_file);
    assert_within_test_root(&paths, &stt_file);
    std::fs::create_dir_all(vad_file.parent().expect("vad parent")).expect("create vad dir");
    std::fs::create_dir_all(stt_file.parent().expect("stt parent")).expect("create stt dir");
    std::fs::write(&vad_file, b"").expect("plant VAD file");
    std::fs::write(&stt_file, b"").expect("plant STT encoder file");

    assert_eq!(
        check_dictation_models(&paths),
        DictationModelsCheck::Ready,
        "VAD+STT present must report Ready without LLM/TTS files"
    );
}

/// PURPOSE:  An ephemeral boot override must never reach disk through
///           a later debounced or shutdown save, or one `--mode` run
///           silently rewrites the user's dictation settings forever
///           (M-2, RULE-CLI-07) — while unrelated settings must still
///           persist (scrub is not a freeze).
/// SCENARIO: Seed settings with a known dictation trio
///           (enabled=false, interaction=passive, output=legacy
///           "tray" on disk, which loads as Paste per RULE-DICT-05);
///           boot with an override flipping all three in memory; send one
///           unrelated `update_setting` (interaction.web_search_enabled
///           true->false) over the socket; poll the settings file until
///           the debounced save lands (1.5 s debounce, 5 s bound);
///           then shut down.
/// SEAM:     vox.sock update_setting -> debounced save (scrubbed
///           snapshot) -> settings.jsonc on disk.
/// USES:     permanent boot surface with override; existing seed-save
///           rig; file content as the observable exit.
/// ASSERTS:  After the debounced save lands AND after shutdown, the
///           on-disk dictation trio still equals the seeded values as
///           loaded (false/passive/paste — the legacy tray seed
///           migrates to paste and is never written back as tray),
///           while /interaction/web_search_enabled == false in both
///           reads.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `schedule_debounced_save` (config/dispatch.rs), replace
///           `state.scrubbed_settings_snapshot()` with a raw
///           `state.settings.read()` clone — the override trio then
///           persists on the debounced save.
#[tokio::test]
async fn boot_override_trio_stays_scrubbed_after_midrun_setting_save() {
    fn assert_seeded_trio(file: &Value, phase: &str) {
        assert_eq!(
            file.pointer("/dictation/enabled"),
            Some(&json!(false)),
            "{phase}: dictation.enabled must stay seeded false: {file}"
        );
        assert_eq!(
            file.pointer("/dictation/interaction_mode"),
            Some(&json!("passive")),
            "{phase}: dictation.interaction_mode must stay seeded passive: {file}"
        );
        assert_eq!(file.pointer("/dictation/output_mode"), Some(&json!("paste")), "{phase}: dictation.output_mode must stay seeded paste (legacy tray seed migrated): {file}");
        assert_eq!(
            file.pointer("/interaction/web_search_enabled"),
            Some(&json!(false)),
            "{phase}: unrelated key must persist its new value: {file}"
        );
    }

    let (_dir, paths) = temp_paths();
    paths.ensure_dirs().expect("ensure dirs");
    let mut seeded = VoxSettings::default();
    seeded.dictation.enabled = false;
    seeded.dictation.interaction_mode = DictationInteractionMode::Passive;
    seeded.dictation.output_mode = DictationOutputMode::Paste;
    seeded.dictation.hotkey = SEEDED_HOTKEY.to_string();
    seeded.save(&paths).expect("seed settings file");
    // Legacy seed: rewrite the just-saved output value to the pre-G1
    // persisted string; load must migrate it to Paste on boot.
    let seed_text = std::fs::read_to_string(&paths.settings).expect("seeded settings file re-read");
    let mut seed_file: Value =
        serde_json::from_str(&seed_text).expect("seeded settings must parse");
    seed_file["dictation"]["output_mode"] = json!("tray");
    std::fs::write(
        &paths.settings,
        serde_json::to_string_pretty(&seed_file).expect("serialize legacy seed"),
    )
    .expect("write legacy tray seed");

    let ports = TestPorts::new();
    let runtime = boot_runtime_test_with_override(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
        BootOverride {
            dictation_arm: Some(true),
            dictation_interaction_mode: Some(DictationInteractionMode::Ptt),
            dictation_output_mode: Some(DictationOutputMode::Clipboard),
        },
    )
    .await
    .expect("VoiceHost+Exclusive boot with override must succeed");

    let response = exchange_json(
        &paths.socket,
        &request_line(
            "scrub-1",
            "update_setting",
            json!({ "domain": "interaction", "key": "web_search_enabled", "value": false }),
        ),
    )
    .await;
    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "update_setting must reply ok:true: {response}"
    );
    assert_eq!(
        response.pointer("/payload/applied"),
        Some(&json!(true)),
        "update_setting must report applied: {response}"
    );

    // Poll until the debounced save lands on disk (content-based, 5 s
    // bound over the 1.5 s debounce): proves scrub is not a freeze.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut persisted = Value::Null;
    loop {
        if let Ok(text) = std::fs::read_to_string(&paths.settings) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                persisted = parsed;
            }
        }
        if persisted.pointer("/interaction/web_search_enabled") == Some(&json!(false)) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "debounced save must land within 5s; last settings content: {persisted}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_seeded_trio(&persisted, "after debounced save");

    tokio::task::spawn_blocking(move || runtime.shutdown())
        .await
        .expect("runtime shutdown task panicked");

    let final_text =
        std::fs::read_to_string(&paths.settings).expect("settings file must survive shutdown");
    let final_file: Value =
        serde_json::from_str(&final_text).expect("settings file must stay parseable JSON");
    assert_seeded_trio(&final_file, "after shutdown");
}

/// PURPOSE:  A nested camelCase notification filter must dismiss only
///           its group; if `groupKey` is dropped in translation the
///           filter degenerates to match-all and wipes every group
///           (M-4 silent widening).
/// SCENARIO: VoiceHost+Exclusive boot; seed one notification in group
///           alpha and one in group beta via the production
///           persistence API; send socket `dismiss_notifications` with
///           `{"filter":{"groupKey":"e2e-group-alpha"}}`; read back
///           through the same persistence API.
/// SEAM:     vox.sock nested filter arg -> gateway dismiss arm ->
///           notifications table.
/// USES:     notifications_crud seeding precedent
///           (create_notification/NewNotification); read-back via
///           fetch_active_notifications/fetch_notification_by_id.
/// ASSERTS:  Reply ok:true; afterwards exactly the beta record is
///           active, and the alpha record's status is "dismissed".
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove the `("groupKey", "group_key")` rename from the
///           `dismiss_notifications` nested-filter table in
///           `translate_args` — groupKey then parses as absent and
///           the empty filter dismisses both groups.
#[tokio::test]
async fn dismiss_notifications_group_key_filter_dismisses_only_that_group() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;
    let state = Arc::clone(runtime.state());
    let conn = state.db.connect().expect("connect to boot database");

    let make_notification = |id: &str, group_key: &str| NewNotification {
        id: id.to_string(),
        group_key: group_key.to_string(),
        category: "e2e_filter_probe".to_string(),
        severity: Severity::Info,
        action_type: "receipt".to_string(),
        action_payload: "{}".to_string(),
        title: "E2E probe".to_string(),
        message: "filter probe".to_string(),
        status: "unread".to_string(),
        session_id: None,
        metadata: "{}".to_string(),
    };
    create_notification(&conn, &make_notification("notif-alpha", "e2e-group-alpha"))
        .await
        .expect("seed alpha notification");
    create_notification(&conn, &make_notification("notif-beta", "e2e-group-beta"))
        .await
        .expect("seed beta notification");

    let response = exchange_json(
        &paths.socket,
        &request_line(
            "filter-1",
            "dismiss_notifications",
            json!({ "filter": { "groupKey": "e2e-group-alpha" } }),
        ),
    )
    .await;
    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "dismiss must reply ok:true: {response}"
    );
    assert_eq!(
        response.pointer("/payload/status"),
        Some(&json!("ok")),
        "dismiss payload must confirm: {response}"
    );

    let active = fetch_active_notifications(&conn)
        .await
        .expect("fetch active notifications after dismiss");
    assert_eq!(
        active.len(),
        1,
        "exactly one notification must survive: {active:?}"
    );
    assert_eq!(
        active[0].id, "notif-beta",
        "the surviving record must be beta: {active:?}"
    );
    assert_eq!(
        active[0].group_key, "e2e-group-beta",
        "the surviving group must be beta: {active:?}"
    );

    let alpha = fetch_notification_by_id(&conn, "notif-alpha")
        .await
        .expect("fetch alpha record")
        .expect("alpha record must still exist");
    assert_eq!(
        alpha.status, "dismissed",
        "alpha record must be dismissed: {alpha:?}"
    );

    drop(runtime);
}

/// PURPOSE:  A nested camelCase provider `baseUrl` must reach the LLM
///           health check as the explicit server target; if it is
///           dropped, the provider silently falls back to the active
///           (embedded) config and reports on the wrong target (M-4).
/// SCENARIO: VoiceHost+Exclusive boot on an empty temp DB; pick a
///           closed loopback port (bind ephemeral, drop listener);
///           send socket `check_provider_health` kind=llm with
///           provider {"kind":"server","baseUrl":"http://127.0.0.1:<closed>/v1",...}.
///           Traced discriminator: a recognized Server target always
///           returns a non-empty dialect string (health.rs:181),
///           while the silent active fallback resolves to Embedded
///           and returns dialect=null with reason "Model file not
///           found: ..." (health.rs:102-115) on this empty root.
/// SEAM:     vox.sock nested provider arg -> PROVIDER_RENAMES ->
///           gateway check_provider_health -> check_llm_health.
/// USES:     closed loopback port (connection refused is immediate
///           and deterministic; no external network); temp root.
/// ASSERTS:  Reply ok:true; payload.healthy == false (closed port);
///           payload.dialect is a non-empty string; payload.reason
///           does NOT contain "Model file not found".
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Delete the `check_provider_health` PROVIDER_RENAMES
///           post-step (`rename_inside(... "provider" ...)`) in
///           `translate_args` — baseUrl then never parses, provider
///           falls back to Embedded, dialect comes back null.
#[tokio::test]
async fn check_provider_health_nested_base_url_reaches_server_target() {
    let (_dir, paths) = temp_paths();
    seed_settings_dictation_disabled(&paths);
    let ports = TestPorts::new();
    let runtime = boot_exclusive(&paths, &ports).await;

    let closed_port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
        listener.local_addr().expect("loopback addr").port()
    };
    let base_url = format!("http://127.0.0.1:{closed_port}/v1");

    let response = exchange_json(
        &paths.socket,
        &request_line(
            "provider-1",
            "check_provider_health",
            json!({
                "kind": "llm",
                "provider": {
                    "kind": "server",
                    "baseUrl": base_url,
                    "model": "e2e-closed-port-model",
                    "providerId": "e2e-probe"
                }
            }),
        ),
    )
    .await;

    assert_eq!(
        response.get("id"),
        Some(&json!("provider-1")),
        "response id must echo request id: {response}"
    );
    assert_eq!(
        response.get("ok"),
        Some(&json!(true)),
        "health check must reply ok:true: {response}"
    );
    assert_eq!(
        response.pointer("/payload/healthy"),
        Some(&json!(false)),
        "closed loopback port must report unhealthy: {response}"
    );
    assert!(
        response
            .pointer("/payload/dialect")
            .and_then(Value::as_str)
            .is_some_and(|d| !d.is_empty()),
        "recognized server target must return a dialect string (silent fallback returns null): {response}"
    );
    assert!(
        !response
            .pointer("/payload/reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("Model file not found"),
        "recognized server target must not fall back to the embedded model-file reason: {response}"
    );

    drop(runtime);
}
