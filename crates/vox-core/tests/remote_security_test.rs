//! ============================================================================
//! tests/remote_security_test.rs — Remote Security & Trust Seam (Seam 01)
//! ============================================================================
//! Category     : Integration Test (Seam 01 — security, noise & trust)
//! Component    : src/services/remote/security/{noise,pairing,trust,identity,key_store}.rs
//! Binary       : remote_security_test
//! Prerequisites: Turso embedded engine; isolated temporary databases
//! Run          : cargo nextest run --test remote_security_test --release --nocapture --test-threads=1
//! ============================================================================

#[path = "remote_security_test/approval_trust.rs"]
mod approval_trust;
mod common;
#[path = "remote_security_test/dispatcher_routing.rs"]
mod dispatcher_routing;
#[path = "remote_security_test/handshake_transport.rs"]
mod handshake_transport;
#[path = "remote_security_test/tokens_identity.rs"]
mod tokens_identity;

use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};

use common::remote_noise::{completed_transport, drive_handshake, peer_pair, try_drive_handshake};
use tempfile::tempdir;
use vox_core::{
    persistence::{
        paired_devices::{insert_paired_device, NewPairedDevice, PairedDeviceRole},
        schema::run_migrations,
        VoxDb,
    },
    services::remote::{
        security::{
            default_noise_prologue, derive_device_id, noise_prologue, DeviceKey, NoiseHandshake,
            PairingCoordinator, PairingOutcome, PairingRefusal, PairingRequest, SecurityError,
            TrustDecision, TrustRefusal, TrustStore, MAX_PREAUTH_MESSAGE_BYTES,
            NOISE_MAX_HANDSHAKE_MESSAGE_BYTES, NOISE_MAX_HANDSHAKE_PAYLOAD_BYTES,
            PAIRING_APPROVAL_TIMEOUT, PAIRING_ATTEMPTS_PER_WINDOW, PAIRING_MAX_FAILED_ATTEMPTS,
            PAIRING_RATE_LIMIT_WINDOW, PAIRING_TOKEN_MIN_ENTROPY_BITS, PAIRING_TOKEN_TTL,
            X25519_KEY_BYTES,
        },
        MAX_CONTROL_MESSAGE_BYTES,
    },
};

/// The size of one uplink audio frame in bytes.
const AUDIO_FRAME_BYTES: usize = 320;

/// The size of a large payload in bytes.
const LARGE_PAYLOAD_BYTES: usize = 60 * 1024;

/// Number of handshake messages produced by Noise_XX.
const EXPECTED_HANDSHAKE_MESSAGES: usize = 3;

/// Number of handshake messages written by the initiator.
const EXPECTED_INITIATOR_MESSAGES: usize = 2;

/// Size of the Noise Poly1305 authentication tag.
const NOISE_TAG_BYTES: usize = 16;

/// Largest Noise message size.
const NOISE_MAX_MESSAGE_BYTES: usize = 65535;

/// Number of bytes a pairing token carries.
const TOKEN_BYTES: usize = PAIRING_TOKEN_MIN_ENTROPY_BITS / 8;

/// Bound on async operations.
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Builds an IPv4 test address.
fn source(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 168, 1, last))
}

/// Bounds an async future with TEST_TIMEOUT.
async fn within<F: Future>(label: &str, future: F) -> F::Output {
    match tokio::time::timeout(TEST_TIMEOUT, future).await {
        Ok(value) => value,
        Err(_) => panic!("[{label}] operation did not complete within {TEST_TIMEOUT:?}"),
    }
}

/// Opens an isolated migrated database.
async fn open_migrated_db(dir: &std::path::Path, file_name: &str) -> (VoxDb, turso::Connection) {
    let db = VoxDb::open(dir.join(file_name))
        .await
        .expect("database open failed");
    let conn = db.connect().expect("connection vend failed");
    run_migrations(&conn, &common::paths::resolve_root_paths(dir.to_path_buf()))
        .await
        .expect("migrations failed");
    (db, conn)
}

/// Builds a valid pairing request for a given key.
fn request_for(token: &str, key: &DeviceKey, display_name: &str) -> PairingRequest {
    PairingRequest::from_wire(
        token,
        derive_device_id(key.public_key()).as_str(),
        &hex::encode(key.public_key()),
        display_name,
    )
    .expect("request build failed")
}

/// Helper to check if a byte slice contains a sub-slice.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

// ============================================================================
// Noise Handshake & Transport Subtests
// ============================================================================
