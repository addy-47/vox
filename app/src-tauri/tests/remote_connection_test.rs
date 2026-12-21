//! ============================================================================
//! tests/remote_connection_test.rs — Remote Control Connection Seam (shell fanout)
//! ============================================================================
//! Category  : Integration (Seam 03, shell-retained subtest)
//! Component : src/services/remote/{session, link} via CoreEventBus + TauriEventSink
//! Binary    : remote_connection_test
//! Prereqs   : none
//! Run       : cargo nextest run --test remote_connection_test --release --nocapture --test-threads=1
//! ============================================================================
//! The remaining remote-connection subtests moved to crates/vox-core/tests/
//! remote_connection_test.rs (Phase 15 Layer 1). Only the fanout subtest
//! stays here: it drives the real shell TauriEventSink through a mock app,
//! which no vox-core test can construct.

mod common;

use std::{future::Future, sync::Arc, time::Duration};

use common::harness::setup_isolated_app_state;
use tauri::{Listener, WebviewWindowBuilder};
use vox_lib::{
    core::events::{CallStartedPayload, EventSink, IpcEvent, ToolActivityPayload},
    services::remote::{
        link::{LoopbackLink, RemoteLink},
        protocol::messages::{ControlMessage, SenderIdentity},
        session::RemoteLinkState,
    },
};

/// Bounded timeout for asynchronous operations in this seam.
const TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Bounds an async future with TEST_TIMEOUT.
async fn within<F: Future>(label: &str, future: F) -> F::Output {
    match tokio::time::timeout(TEST_TIMEOUT, future).await {
        Ok(value) => value,
        Err(_) => panic!("[{label}] operation did not complete within {TEST_TIMEOUT:?}"),
    }
}

/// PURPOSE:  Catch `tool_activity` being dropped from the pipeline-event fanout, which both leaks live tool activity onto the host desktop during a remote session and starves the controller.
/// SCENARIO: A Connected host manager with an attached loopback controller link; emit one `tool_activity` IPC event and one non-pipeline `sessions_changed` event through the production `CoreEventBus` wrapping the real shell `TauriEventSink` (the suppress-and-forward policy lives in the core bus since E5; the shell sink is dumb dispatch).
/// ASSERTS:  The controller receives both forwarded events in order, and the host desktop webview receives `sessions_changed` but never `tool_activity`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   (Wiring) remove `"tool_activity"` from `is_pipeline_event`; (Behavioral) return false from `should_suppress_and_forward` for tool activity while connected.
#[tokio::test]
async fn tool_activity_fans_out_to_the_controller_and_is_suppressed_on_the_host_desktop() {
    let (_guard, _ports, state) = setup_isolated_app_state().await;
    // Retained shell seam: the suppress-and-forward policy is implemented by
    // the production `CoreEventBus` (E5) around the shell `TauriEventSink`,
    // mirroring the boot wiring in `VoxRuntime::boot`. The shell sink emits
    // to real (mock) webviews off the managed `AppHandle`. Driving the mock
    // sink instead would bypass the policy under test.
    let app = common::harness::get_test_shell_app(&state);
    let shell_sink = Arc::new(vox_lib::adapters::TauriEventSink::new(
        app.clone(),
        common::harness::test_runtime_handle(),
    ));
    let sink = vox_lib::core::bus::CoreEventBus::new(shell_sink, Arc::clone(&state.remote_manager));

    let (host_link, controller_link) = LoopbackLink::pair();
    state
        .remote_manager
        .attach_link(
            Arc::new(host_link),
            SenderIdentity {
                device_id: "test-ctrl".into(),
                display_name: "Phone".into(),
            },
            None,
        )
        .await;
    state.remote_manager.set_state(RemoteLinkState::Connected);

    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("mock main webview");
    let desktop = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let desktop_tool = Arc::clone(&desktop);
    webview.listen("tool_activity", move |_| {
        desktop_tool.lock().push("tool_activity".to_string())
    });
    let desktop_sessions = Arc::clone(&desktop);
    webview.listen("sessions_changed", move |_| {
        desktop_sessions.lock().push("sessions_changed".to_string())
    });

    sink.emit(IpcEvent::ToolActivity(ToolActivityPayload::CallStarted(
        CallStartedPayload {
            turn_id: 3,
            step_index: 0,
            group_id: "group-1".to_string(),
            call_id: "call-1".to_string(),
            tool_name: "bash".to_string(),
            args: serde_json::json!({ "command": "ls" }),
            description: Some("List files".to_string()),
            started_at: 1,
        },
    )))
    .expect("emit tool_activity");
    sink.emit(IpcEvent::SessionsChanged)
        .expect("emit sessions_changed");

    let first = within("recv tool_activity", controller_link.recv_control())
        .await
        .expect("controller must receive tool_activity");
    match first {
        ControlMessage::Event(ev) => {
            assert_eq!(ev.event_name, "tool_activity");
            assert_eq!(
                ev.payload.get("type").and_then(|v| v.as_str()),
                Some("call_started")
            );
            assert_eq!(
                ev.payload.get("callId").and_then(|v| v.as_str()),
                Some("call-1")
            );
        }
        other => panic!("expected forwarded tool_activity, got {other:?}"),
    }
    let second = within("recv sessions_changed", controller_link.recv_control())
        .await
        .expect("controller must receive sessions_changed");
    assert!(matches!(second, ControlMessage::Event(ref ev) if ev.event_name == "sessions_changed"));

    assert_eq!(
        desktop.lock().clone(),
        vec!["sessions_changed".to_string()],
        "tool_activity must be suppressed on the host desktop while the controller is connected"
    );
}
