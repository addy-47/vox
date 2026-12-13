//! ============================================================================
//! tests/remote_connection_test.rs — Remote Control Connection Seam (Seam 03)
//! ============================================================================
//! Category  : Integration (Seam 03)
//! Component : src/services/remote/{session, security, control, link}
//! Binary    : remote_connection_test
//! Prereqs   : none
//! Run       : cargo nextest run --test remote_connection_test --release --nocapture --test-threads=1
//! ============================================================================

mod common;
#[path = "remote_connection_test/audio_tokens_events.rs"]
mod audio_tokens_events;
#[path = "remote_connection_test/dial_reconnect.rs"]
mod dial_reconnect;
#[path = "remote_connection_test/pairing.rs"]
mod pairing;
#[path = "remote_connection_test/revocation_settings.rs"]
mod revocation_settings;

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use common::harness::setup_isolated_app_state;
use tempfile::tempdir;
use vox_core::{
    core::events::{CallStartedPayload, EventSink, IpcEvent, ToolActivityPayload},
    persistence::{
        paired_devices::{
            get_paired_device, insert_paired_device, list_paired_devices,
            update_paired_device_hints, NewPairedDevice, PairedDeviceRole,
        },
        schema::run_migrations,
        VoxDb,
    },
    services::remote::{
        control::{
            guard::{is_command_permitted, is_desktop_command_permitted, ControlOrigin},
            routing::{get_routing_table, CommandClass},
        },
        link::{bind, LinkCloseReason, LoopbackLink, RemoteLink},
        protocol::{
            framing::StreamFormat,
            messages::{
                ControlMessage, Hello, LinkLossReason, PairApproved, PairDenied, SenderIdentity,
            },
        },
        security::{
            default_noise_prologue, derive_device_id, AudioTokenError, DeviceKey, KeyStore,
            NoiseHandshake, PairingCoordinator, PairingOutcome, PairingRequest,
        },
        session::{
            handle_inbound_tier2_with_key, RemoteFailureKind, RemoteLinkState,
            RemoteSessionManager, SessionRole,
        },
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

/// Bounds a fallible async operation with TEST_TIMEOUT and unwraps.
async fn within_ok<F, T, E>(label: &str, future: F) -> T
where
    F: Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    match within(label, future).await {
        Ok(value) => value,
        Err(err) => panic!("[{label}] operation failed: {err}"),
    }
}

/// Opens an isolated migrated Turso test database.
async fn open_migrated_db(dir: &std::path::Path, file_name: &str) -> (VoxDb, turso::Connection) {
    let db = VoxDb::open(dir.join(file_name))
        .await
        .expect("database open failed");
    let conn = db.connect().expect("connection vend failed");
    run_migrations(&conn, &common::paths::resolve_root_paths(dir.to_path_buf())).await.expect("migrations failed");
    (db, conn)
}

// ============================================================================
// Subtests
// ============================================================================

async fn pre_pair_test_peers(
    controller_conn: &turso::Connection,
    host_conn: &turso::Connection,
    host_id: &str,
    host_key: &DeviceKey,
    ctrl_id: &str,
    ctrl_key: &DeviceKey,
    host_port: u16,
) {
    insert_paired_device(
        controller_conn,
        &NewPairedDevice {
            device_id: host_id.to_string(),
            public_key: host_key.public_key().to_vec(),
            display_name: "Desktop Host".to_string(),
            role: PairedDeviceRole::Host,
            trust_level: "full".to_string(),
            hints: vec![serde_json::json!({ "addr": format!("127.0.0.1:{host_port}") })],
        },
    )
    .await
    .expect("insert paired host");

    insert_paired_device(
        host_conn,
        &NewPairedDevice {
            device_id: ctrl_id.to_string(),
            public_key: ctrl_key.public_key().to_vec(),
            display_name: "Mobile Phone".to_string(),
            role: PairedDeviceRole::Controller,
            trust_level: "full".to_string(),
            hints: vec![],
        },
    )
    .await
    .expect("insert paired controller");
}

fn spawn_authentic_host_listener(
    listener: vox_core::services::remote::link::WsListener,
    host_key: DeviceKey,
    host_state: Arc<vox_core::core::state::AppState>,
) {
    tokio::spawn(async move {
        let ws_link = listener.accept().await.expect("host accept");
        let first_msg = ws_link.recv_handshake_message().await.expect("recv msg1");
        handle_inbound_tier2_with_key(ws_link, first_msg, &host_key, host_state).await;
    });
}

async fn verify_connected_and_observed_hint(
    controller_manager: &RemoteSessionManager,
    host_manager: &RemoteSessionManager,
    controller_conn: &turso::Connection,
    host_id: &str,
    host_port: u16,
) {
    assert_eq!(controller_manager.state(), RemoteLinkState::Connected);
    assert_eq!(host_manager.state(), RemoteLinkState::Connected);

    let updated = get_paired_device(controller_conn, host_id)
        .await
        .expect("query")
        .expect("device exists");
    assert!(
        !updated.hints.is_empty(),
        "Hints must be updated with observed IP"
    );
    assert_eq!(updated.hints[0]["addr"], format!("127.0.0.1:{host_port}"));
    assert_eq!(updated.hints[0]["source"], "Observed");
}

fn spawn_rejecting_host_listener(
    listener: vox_core::services::remote::link::WsListener,
    host_id: String,
    host_key: DeviceKey,
) {
    tokio::spawn(async move {
        if let Ok(ws_link) = listener.accept().await {
            let first_msg = ws_link.recv_handshake_message().await.expect("recv msg1");
            let prologue = default_noise_prologue();
            let mut handshake =
                NoiseHandshake::responder(&host_key, None, &prologue).expect("responder");
            handshake.read_message(&first_msg).expect("read msg1");
            let transport = ws_link
                .drive_handshake(handshake)
                .await
                .expect("drive handshake");
            ws_link.set_cipher(transport).await;
            let _ = ws_link.recv_control().await;
            let _ = ws_link
                .send_control(ControlMessage::UnknownPeer(
                    vox_core::services::remote::protocol::messages::UnknownPeer {
                        device_id: host_id,
                    },
                ))
                .await;
        }
    });
}

