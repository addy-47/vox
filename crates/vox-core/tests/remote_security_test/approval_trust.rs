use super::*;

/// PURPOSE:  The pairing coordinator prompt must transition to Rejected when the user declines pairing.
/// SCENARIO: Begin pairing, invoke prompt.reject(), and await pending.settle().
/// ASSERTS:  settle() resolves to PairingOutcome::Rejected.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Force prompt.reject() to transition state to Approved.
#[tokio::test]
async fn approval_prompt_can_be_rejected() {
    let coordinator = PairingCoordinator::new();
    let peer = DeviceKey::generate().expect("peer key");
    let now = Instant::now();

    let token = coordinator.issue_token(now).expect("token");
    let request = request_for(&token.to_hex(), &peer, "Ada's Phone");
    let pending = coordinator
        .begin(request, peer.public_key(), source(60), now)
        .expect("begin");
    pending.prompt().reject();
    assert_eq!(pending.settle().await, PairingOutcome::Rejected);
}

/// PURPOSE:  A pairing prompt with no user interaction must cleanly time out after 30 seconds.
/// SCENARIO: Begin pairing under paused Tokio clock; advance clock past PAIRING_APPROVAL_TIMEOUT.
/// ASSERTS:  settle() resolves to PairingOutcome::TimedOut deterministically without scheduler spins.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Hardcode approval timeout to Duration::MAX.
#[tokio::test]
async fn approval_prompt_times_out_deterministically() {
    tokio::time::pause();

    let coordinator = PairingCoordinator::new();
    let peer = DeviceKey::generate().expect("peer key");
    let now = Instant::now();

    let token = coordinator.issue_token(now).expect("token");
    let request = request_for(&token.to_hex(), &peer, "Ada's Phone");
    let pending = coordinator
        .begin(request, peer.public_key(), source(61), now)
        .expect("begin");

    let handle = tokio::spawn(async move { pending.settle().await });

    // Deterministically advance virtual time past the timeout
    tokio::time::advance(PAIRING_APPROVAL_TIMEOUT + Duration::from_secs(1)).await;

    let outcome = handle.await.expect("settle task completed");
    assert_eq!(outcome, PairingOutcome::TimedOut);
}

/// PURPOSE:  Unauthenticated pre-authentication pairing requests exceeding 4 KB must be refused.
/// SCENARIO: Construct pairing request with payload length > MAX_PREAUTH_MESSAGE_BYTES.
/// ASSERTS:  from_wire returns Err(SecurityError::PreauthMessageTooLarge).
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Disable size check in PairingRequest::from_wire.
#[test]
fn oversized_pre_authentication_request_is_refused() {
    let coordinator = PairingCoordinator::new();
    let peer = DeviceKey::generate().expect("peer key");
    let token = coordinator.issue_token(Instant::now()).expect("token");

    let oversized = "x".repeat(MAX_PREAUTH_MESSAGE_BYTES + 1);
    let refused = PairingRequest::from_wire(
        &token.to_hex(),
        derive_device_id(peer.public_key()).as_str(),
        &hex::encode(peer.public_key()),
        &oversized,
    );
    assert!(matches!(
        refused,
        Err(SecurityError::PreauthMessageTooLarge { .. })
    ));
}

/// PURPOSE:  Trust store must validate paired peers, reject unknown/mismatched peers, and enforce revocation.
/// SCENARIO: Query TrustStore with paired peer, unknown id, role contradiction, corrupted id, and after revoke.
/// ASSERTS:  Trusted on match; Refused(UnknownPeer); Refused(RoleMismatch); Refused(KeyMismatch); Refused(Revoked).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Omit key derivation check in TrustStore::lookup.
#[tokio::test]
async fn trust_store_evaluates_peer_validity_and_revocation() {
    within(
        "trust_store_evaluates_peer_validity_and_revocation",
        async {
            let dir = tempdir().expect("tempdir");
            let (_db, conn) = open_migrated_db(dir.path(), "trust.db").await;

            let peer = DeviceKey::generate().expect("peer key");
            let other = DeviceKey::generate().expect("other key");
            let device_id = derive_device_id(peer.public_key());
            let store = TrustStore::new();

            insert_paired_device(
                &conn,
                &NewPairedDevice {
                    device_id: device_id.as_str().to_string(),
                    public_key: peer.public_key().to_vec(),
                    display_name: "Ada's Phone".to_string(),
                    role: PairedDeviceRole::Controller,
                    trust_level: "full".to_string(),
                    hints: Vec::new(),
                },
            )
            .await
            .expect("insert paired");

            match store
                .lookup(&conn, device_id.as_str(), PairedDeviceRole::Controller)
                .await
                .expect("lookup")
            {
                TrustDecision::Trusted(device) => {
                    assert_eq!(device.role, PairedDeviceRole::Controller);
                    assert_eq!(device.display_name, "Ada's Phone");
                }
                other => panic!("expected trusted, got {other:?}"),
            }

            assert_eq!(
                store
                    .lookup(&conn, &"0".repeat(64), PairedDeviceRole::Controller)
                    .await
                    .expect("lookup"),
                TrustDecision::Refused(TrustRefusal::UnknownPeer)
            );

            assert_eq!(
                store
                    .lookup(&conn, device_id.as_str(), PairedDeviceRole::Host)
                    .await
                    .expect("lookup"),
                TrustDecision::Refused(TrustRefusal::RoleMismatch {
                    stored_role: PairedDeviceRole::Controller
                })
            );

            let wrong_id = derive_device_id(other.public_key());
            insert_paired_device(
                &conn,
                &NewPairedDevice {
                    device_id: wrong_id.as_str().to_string(),
                    public_key: peer.public_key().to_vec(),
                    display_name: "Corrupted Row".to_string(),
                    role: PairedDeviceRole::Controller,
                    trust_level: "full".to_string(),
                    hints: Vec::new(),
                },
            )
            .await
            .expect("insert corrupted");

            assert_eq!(
                store
                    .lookup(&conn, wrong_id.as_str(), PairedDeviceRole::Controller)
                    .await
                    .expect("lookup"),
                TrustDecision::Refused(TrustRefusal::KeyMismatch)
            );

            assert!(store
                .revoke(&conn, device_id.as_str())
                .await
                .expect("revoke"));
            assert_eq!(
                store
                    .lookup(&conn, device_id.as_str(), PairedDeviceRole::Controller)
                    .await
                    .expect("lookup"),
                TrustDecision::Refused(TrustRefusal::Revoked)
            );
        },
    )
    .await;
}

/// PURPOSE:  The device key path must be isolated outside the database directory.
/// SCENARIO: Initialize test paths root; compare device_key_path against parent of db_path.
/// ASSERTS:  device_key_path does not reside inside the database directory.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Set device_key_path to db_path.parent().join("device.key").
#[test]
fn device_key_path_is_isolated_from_database_directory() {
    let dir = tempdir().expect("tempdir");
    let paths = vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    );

    let key_path = paths.device_key.clone();
    let database_path = paths.db.clone();
    let database_directory = database_path.parent().expect("db parent");

    assert!(!key_path.starts_with(database_directory));
    assert!(key_path.is_absolute());
}

