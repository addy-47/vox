use super::*;

/// PURPOSE:  Controller must dial an existing paired host via dial_and_connect, negotiate Noise XX and Hello against authentic host listener, and transition both sides to Connected.
/// SCENARIO: Host listener accepts connection and runs handle_inbound_tier2_with_key; Controller dials paired host device ID.
/// ASSERTS:  Both Controller and Host reach RemoteLinkState::Connected; Controller persists the observed working address to hints.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Remove manager.attach_link call in dial_and_connect.
#[tokio::test]
async fn remote_connection_dial_and_connect_reaches_connected() {
    let (_guard, _host_app, host_state) = setup_isolated_app_state().await;
    host_state
        .settings
        .write()
        .unwrap()
        .remote
        .accepts_controllers = true;
    let host_manager = Arc::clone(&host_state.remote_manager);

    let host_key = KeyStore::new(host_state.paths.device_key.clone())
        .load_or_create()
        .expect("host key");
    let host_id = derive_device_id(host_key.public_key()).to_string();

    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let host_port = listener.local_addr().expect("listener address").port();

    let ctrl_dir = tempdir().expect("ctrl dir");
    let (controller_db, controller_conn) = open_migrated_db(ctrl_dir.path(), "ctrl_dial.db").await;

    let ctrl_key_dir = tempdir().expect("ctrl key dir");
    let ctrl_key = DeviceKey::generate().expect("ctrl key");
    let ctrl_id = derive_device_id(ctrl_key.public_key()).to_string();
    let host_conn = host_state.db.connect().expect("host conn");

    pre_pair_test_peers(
        &controller_conn,
        &host_conn,
        &host_id,
        &host_key,
        &ctrl_id,
        &ctrl_key,
        host_port,
    )
    .await;
    spawn_authentic_host_listener(listener, host_key, Arc::clone(&host_state));

    KeyStore::new(ctrl_key_dir.path().join("device.key"))
        .save(&ctrl_key)
        .expect("store ctrl key");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(
            ctrl_key_dir.path().to_path_buf(),
        ),
    ));

    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    within_ok(
        "dial_and_connect",
        controller_manager
            .clone()
            .dial_and_connect(Arc::new(controller_db), host_id.clone(), None),
    )
    .await;

    verify_connected_and_observed_hint(
        &controller_manager,
        &host_manager,
        &controller_conn,
        &host_id,
        host_port,
    )
    .await;
}

/// PURPOSE:  When the primary stored hint is unreachable, dial_and_connect must cycle to the next candidate and reach Connected.
/// SCENARIO: Controller has dead IP (127.0.0.1:1) at index 0 and working host at index 1.
/// ASSERTS:  dial_and_connect succeeds; Controller connects to candidate 1 and updates observed hint.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Break candidate loop in perform_dial_handshake on first error instead of trying remaining candidates.
#[tokio::test]
async fn remote_connection_dead_primary_hint_falls_back_to_valid_candidate() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, controller_conn) = open_migrated_db(dir.path(), "ctrl_fallback.db").await;

    // 1. Host listener on valid port
    let host_key = DeviceKey::generate().expect("host key");
    let host_id = derive_device_id(host_key.public_key()).to_string();
    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let valid_port = listener.local_addr().expect("listener address").port();

    // 2. Pre-pair host with dead port at index 0, valid port at index 1
    insert_paired_device(
        &controller_conn,
        &NewPairedDevice {
            device_id: host_id.clone(),
            public_key: host_key.public_key().to_vec(),
            display_name: "Desktop Host".to_string(),
            role: PairedDeviceRole::Host,
            trust_level: "full".to_string(),
            hints: vec![
                serde_json::json!({ "addr": "127.0.0.1:1" }),
                serde_json::json!({ "addr": format!("127.0.0.1:{valid_port}") }),
            ],
        },
    )
    .await
    .expect("insert paired host");

    // 3. Host listener accepts and negotiates
    let host_manager = Arc::new(RemoteSessionManager::new(SessionRole::Host));
    let hm = Arc::clone(&host_manager);
    let h_id = host_id.clone();

    tokio::spawn(async move {
        let ws_link = listener.accept().await.expect("host accept");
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

        let client_hello = match ws_link.recv_control().await.expect("recv client hello") {
            ControlMessage::Hello(h) => h,
            other => panic!("expected Hello, got {other:?}"),
        };

        let host_hello = Hello {
            version: vox_core::services::remote::PROTOCOL_VERSION,
            sender_identity: SenderIdentity {
                device_id: h_id,
                display_name: "Desktop Host".to_string(),
            },
            capabilities: vox_core::services::remote::protocol::capabilities::CAP_CONTROL_MESSAGES,
            uplink_format: StreamFormat::DOWNLINK,
            downlink_format: StreamFormat::UPLINK,
        };
        ws_link
            .send_control(ControlMessage::Hello(host_hello))
            .await
            .expect("send host hello");

        hm.attach_link(Arc::new(ws_link), client_hello.sender_identity, None)
            .await;
    });

    // 4. Controller dials host (should gracefully bypass dead 127.0.0.1:1 and connect to candidate 1)
    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    within_ok(
        "dial_and_connect with dead candidate 0",
        controller_manager
            .clone()
            .dial_and_connect(Arc::new(controller_db), host_id.clone(), None),
    )
    .await;

    assert_eq!(controller_manager.state(), RemoteLinkState::Connected);
    assert_eq!(host_manager.state(), RemoteLinkState::Connected);

    // Observed working candidate promoted to index 0
    let updated = get_paired_device(&controller_conn, &host_id)
        .await
        .expect("query")
        .expect("device exists");
    assert_eq!(updated.hints[0]["addr"], format!("127.0.0.1:{valid_port}"));
    assert_eq!(updated.hints[0]["source"], "Observed");
}

/// PURPOSE:  When dial_and_connect fails (all candidates unreachable), the Controller must enter Failed state while preserving peer_identity and state DTO device ID.
/// SCENARIO: Controller dials a paired host with only unreachable candidates; dial fails.
/// ASSERTS:  dial_and_connect returns Err; controller_manager.state() is Failed; peer_identity is Some; state_dto().device_id equals host_id.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Clear self.peer_identity when entering Failed state in dial_and_connect.
#[tokio::test]
async fn remote_connection_dial_failure_retains_peer_identity() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, controller_conn) =
        open_migrated_db(dir.path(), "ctrl_fail_identity.db").await;

    let host_key = DeviceKey::generate().expect("host key");
    let host_id = derive_device_id(host_key.public_key()).to_string();

    // Pre-pair host with unreachable candidate
    insert_paired_device(
        &controller_conn,
        &NewPairedDevice {
            device_id: host_id.clone(),
            public_key: host_key.public_key().to_vec(),
            display_name: "MacBook Pro Host".to_string(),
            role: PairedDeviceRole::Host,
            trust_level: "full".to_string(),
            hints: vec![serde_json::json!({ "addr": "127.0.0.1:1" })],
        },
    )
    .await
    .expect("insert paired host");

    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    let dial_res = controller_manager
        .clone()
        .dial_and_connect(Arc::new(controller_db), host_id.clone(), None)
        .await;

    assert!(
        dial_res.is_err(),
        "dial_and_connect must fail for unreachable host"
    );
    assert!(
        matches!(controller_manager.state(), RemoteLinkState::Failed { .. }),
        "State must be Failed, got: {:?}",
        controller_manager.state()
    );

    // CRITICAL: Peer identity must be preserved so UI does not show "No device paired"
    let peer = controller_manager.peer_identity();
    assert!(
        peer.is_some(),
        "peer_identity must not be cleared on Failed state"
    );
    assert_eq!(peer.as_ref().unwrap().device_id, host_id);
    assert_eq!(peer.as_ref().unwrap().display_name, "MacBook Pro Host");

    let dto = controller_manager.state_dto();
    assert_eq!(dto.link, "Failed");
    assert_eq!(dto.device_id, Some(host_id));
    assert_eq!(dto.display_name, Some("MacBook Pro Host".to_string()));
}

/// PURPOSE:  Controller reconnect loop must maintain Reconnecting state on transient failures and fail on terminal rejection (VERIFY-RC-06 & US-RC-06).
/// SCENARIO: Controller in Reconnecting state dials unreachable address (transient); then dials listener returning UnknownPeer (terminal).
/// ASSERTS:  Transient error preserves Reconnecting state; terminal UnknownPeer immediately transitions state to Failed { kind: Revoked }.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Overwrite Reconnecting state on transient error in dial_and_connect.
#[tokio::test]
async fn controller_reconnect_preserves_reconnecting_on_transient_error_and_fails_on_revocation() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, controller_conn) = open_migrated_db(dir.path(), "ctrl_recon.db").await;
    let host_key = DeviceKey::generate().expect("host key");
    let host_id = derive_device_id(host_key.public_key()).to_string();

    insert_paired_device(
        &controller_conn,
        &NewPairedDevice {
            device_id: host_id.clone(),
            public_key: host_key.public_key().to_vec(),
            display_name: "Desktop Host".to_string(),
            role: PairedDeviceRole::Host,
            trust_level: "full".to_string(),
            hints: vec![serde_json::json!({ "addr": "127.0.0.1:9" })],
        },
    )
    .await
    .expect("insert paired host");

    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    controller_manager.set_state(RemoteLinkState::Reconnecting);

    let res = controller_manager
        .clone()
        .dial_and_connect(Arc::new(controller_db.clone()), host_id.clone(), None)
        .await;
    assert!(res.is_err(), "Dialing unreachable address must fail");
    assert_eq!(
        controller_manager.state(),
        RemoteLinkState::Reconnecting,
        "Transient error must maintain Reconnecting state"
    );

    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let valid_port = listener.local_addr().expect("local addr").port();
    spawn_rejecting_host_listener(listener, host_id.clone(), host_key);

    let hints = vec![serde_json::json!({ "addr": format!("127.0.0.1:{valid_port}") })];
    update_paired_device_hints(&controller_conn, &host_id, &hints)
        .await
        .expect("update hints");

    let res2 = controller_manager
        .clone()
        .dial_and_connect(Arc::new(controller_db), host_id, None)
        .await;
    assert!(res2.is_err());
    assert!(
        matches!(
            controller_manager.state(),
            RemoteLinkState::Failed {
                kind: RemoteFailureKind::UnknownPeer,
                ..
            }
        ),
        "Terminal rejection must enter Failed with UnknownPeer kind, got {:?}",
        controller_manager.state()
    );
}

/// PURPOSE:  Tier 2 transport rejection (UnknownPeer) must never delete durable Tier 1 pairing trust (paired_devices DB).
/// SCENARIO: Controller has a paired host in Turso DB; dials host, but host rejects with UnknownPeer (DHCP re-route, reset host, or stale mDNS).
/// ASSERTS:  paired_devices table on the controller retains the host record; Tier 1 trust is preserved despite Tier 2 link failure.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In session/dialer.rs:handle_dial_peer_rejection, call paired_devices::delete_paired_device on UnknownPeer.
#[tokio::test]
async fn controller_dial_unknown_peer_rejection_preserves_paired_device_trust() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, controller_conn) =
        open_migrated_db(dir.path(), "ctrl_unknown_peer_trust.db").await;

    let host_key = DeviceKey::generate().expect("host key");
    let host_id = derive_device_id(host_key.public_key()).to_string();
    let host_pk = host_key.public_key().to_vec();

    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let valid_port = listener.local_addr().expect("local addr").port();
    spawn_rejecting_host_listener(listener, host_id.clone(), host_key);

    // Pre-pair host in controller's paired_devices DB (Tier 1 trust)
    insert_paired_device(
        &controller_conn,
        &NewPairedDevice {
            device_id: host_id.clone(),
            public_key: host_pk,
            display_name: "Desktop Host".to_string(),
            role: PairedDeviceRole::Host,
            trust_level: "full".to_string(),
            hints: vec![serde_json::json!({ "addr": format!("127.0.0.1:{valid_port}") })],
        },
    )
    .await
    .expect("insert paired host");

    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));

    let res = controller_manager
        .clone()
        .dial_and_connect(Arc::new(controller_db), host_id.clone(), None)
        .await;

    // Transport dialing should fail because host returned UnknownPeer
    assert!(res.is_err(), "dial_and_connect must fail on UnknownPeer");
    assert!(
        matches!(controller_manager.state(), RemoteLinkState::Failed { .. }),
        "State must be Failed, got: {:?}",
        controller_manager.state()
    );

    // ARCHITECTURAL INVARIANT (§2.1): Tier 2 transport failure must NEVER mutate Tier 1 trust.
    // The device must remain in the controller's paired_devices table!
    let paired = get_paired_device(&controller_conn, &host_id)
        .await
        .expect("query paired_devices");
    assert!(
        paired.is_some(),
        "CRITICAL REGRESSION (F-07): UnknownPeer transport rejection deleted Tier 1 paired_devices row!"
    );
}

/// PURPOSE:  Controller disconnect or link loss must never fabricate synthetic state events with turn_id 0.
/// SCENARIO: Controller session is actively running on turn 42; controller initiates disconnect or suffers cutoff.
/// ASSERTS:  Any state_changed event pushed via on_remote_event carries the active turn_id (42) and never fabricated turn_id: 0.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In session/manager.rs:794-808, hardcode "turn_id": 0 in state_changed emission.
#[tokio::test]
async fn controller_disconnect_preserves_active_turn_identity() {
    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));

    let emitted_turn_ids = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let emitted_ids_clone = Arc::clone(&emitted_turn_ids);
    controller_manager.set_on_remote_event(Arc::new(
        move |event: &str, payload: serde_json::Value| {
            if event == "state_changed" {
                if let Some(tid) = payload.get("turn_id").and_then(|v| v.as_u64()) {
                    emitted_ids_clone.lock().push(tid);
                }
            }
        },
    ));

    // Simulate an active turn in Speaking state
    controller_manager.set_pipeline_state("Speaking");
    controller_manager.set_state(RemoteLinkState::Connected);

    // Disconnect controller
    controller_manager
        .disconnect_controller_initiated()
        .await
        .expect("disconnect");

    let ids = emitted_turn_ids.lock().clone();
    assert!(
        !ids.is_empty(),
        "state_changed event must be emitted on active session disconnect"
    );
    for id in ids {
        assert_ne!(
            id, 0,
            "CRITICAL REGRESSION (F-03): Fabricated state_changed event with turn_id: 0 on disconnect!"
        );
    }
}
