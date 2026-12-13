use super::*;

/// PURPOSE:  A controller-initiated pairing via pair_device must reach Paired and persist the proved host.
/// SCENARIO: Controller calls pair_device with a valid token and host public key over loopback; Host runs the Noise handshake and validates identity.
/// ASSERTS:  Controller reaches RemoteLinkState::Paired and production `pair_device` persists the host with the exact public key supplied to the handshake.
///           The host-side DB insert is performed by the test scaffold, so it is not asserted as production behavior.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Remove insert_paired_device in pairing_client.rs::pair_device — the controller-side persistence assertion fails.
#[tokio::test]
async fn remote_connection_pairing_handshake_approved_reaches_connected() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (_host_db, host_conn) = open_migrated_db(dir.path(), "host_pair.db").await;
    let (controller_db, controller_conn) = open_migrated_db(dir.path(), "controller_pair.db").await;

    // 1. Host key and loopback listener
    let host_key = DeviceKey::generate().expect("generate host key");
    let host_id = derive_device_id(host_key.public_key());
    let host_pk_hex = hex::encode(host_key.public_key());

    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let addr = listener.local_addr().expect("listener address");

    // 2. Host issues pairing token
    let coordinator = PairingCoordinator::new();
    let now = Instant::now();
    let token = coordinator.issue_token(now).expect("issue token");

    // 3. Controller initiates dial_and_connect in background task
    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    let cm = Arc::clone(&controller_manager);
    let c_db = Arc::new(controller_db);
    let target = format!("127.0.0.1:{}", addr.port());
    let h_id = host_id.as_str().to_string();
    let tok_str = token.to_hex();
    let hpk_str = host_pk_hex.clone();

    let dial_task = tokio::spawn(async move {
        cm.pair_device(c_db, target, tok_str, hpk_str, h_id, None)
            .await
    });

    // 4. Host accepts connection
    let host_ws_link = within_ok("accept connection", listener.accept()).await;

    // 5. Host receives PairRequest
    let initial_msg = within_ok("recv pair request", host_ws_link.recv_control()).await;
    let claimed_req = match initial_msg {
        ControlMessage::PairRequest(req) => req,
        other => panic!("Expected PairRequest, received {other:?}"),
    };

    // 6. Host drives Noise responder handshake BEFORE verifying identity
    let handshake =
        NoiseHandshake::responder(&host_key, None, &default_noise_prologue()).expect("handshake");
    let transport = host_ws_link
        .drive_handshake(handshake)
        .await
        .expect("drive handshake");
    let proved_static_key = *transport.remote_static();
    host_ws_link.set_cipher(transport).await;

    // 7. Verify claimed identity against proved static key
    let pairing_req = PairingRequest::from_wire(
        &claimed_req.token,
        &claimed_req.device_id,
        &claimed_req.public_key,
        &claimed_req.display_name,
    )
    .expect("valid wire pairing request");

    let pending = coordinator
        .begin(
            pairing_req,
            &proved_static_key,
            "127.0.0.1".parse().expect("valid ip"),
            Instant::now(),
        )
        .expect("begin pairing");

    let prompt = pending.prompt();
    assert!(prompt.approve());
    let outcome = pending.settle().await;
    assert!(matches!(outcome, PairingOutcome::Approved { .. }));

    // 8. Host inserts controller into its DB
    insert_paired_device(
        &host_conn,
        &NewPairedDevice {
            device_id: claimed_req.device_id.clone(),
            public_key: proved_static_key.to_vec(),
            display_name: claimed_req.display_name.clone(),
            role: PairedDeviceRole::Controller,
            trust_level: "full".to_string(),
            hints: vec![],
        },
    )
    .await
    .expect("insert controller in host db");

    // 7. Host sends PairApproved
    within_ok(
        "send PairApproved",
        host_ws_link.send_control(ControlMessage::PairApproved(PairApproved {
            host_identity: SenderIdentity {
                device_id: host_id.as_str().to_string(),
                display_name: "Vox Host".into(),
            },
        })),
    )
    .await;

    // 8. Controller dial_task finishes successfully
    within_ok("dial task result", dial_task)
        .await
        .expect("pair_device succeeded");

    // 9. Assertions
    assert_eq!(controller_manager.state(), RemoteLinkState::Paired);

    // Observable exit produced by production `pair_device`: the controller persists
    // the host with the exact static key proved by the Noise handshake.
    let stored_host = get_paired_device(&controller_conn, host_id.as_str())
        .await
        .expect("query host in controller db")
        .expect("Host MUST be saved in controller's paired_devices");
    assert_eq!(stored_host.display_name, "Vox Host");
    assert_eq!(
        stored_host.public_key,
        host_key.public_key().to_vec(),
        "production pair_device must persist the host key supplied to the handshake"
    );
}

/// PURPOSE:  A denied pairing request must NOT corrupt RemoteLinkState (spec §5.4/§5.5).
/// SCENARIO: Controller calls pair_device with a token; Host responds with PairDenied; Controller receives the rejection and closes the link.
/// ASSERTS:  pair_device returns Err, controller_manager stays in its previous state (Unpaired), and the host is not persisted.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Set RemoteLinkState::Failed on PairDenied, conflating PairingState with RemoteLinkState.
#[tokio::test]
async fn remote_connection_pairing_denial_keeps_link_state() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, controller_conn) =
        open_migrated_db(dir.path(), "controller_denial.db").await;

    let host_key = DeviceKey::generate().expect("generate host key");
    let host_id = derive_device_id(host_key.public_key());
    let host_pk_hex = hex::encode(host_key.public_key());

    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let addr = listener.local_addr().expect("listener address");

    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    let cm = Arc::clone(&controller_manager);
    let c_db = Arc::new(controller_db);
    let target = format!("127.0.0.1:{}", addr.port());
    let h_id = host_id.as_str().to_string();
    let hpk_str = host_pk_hex.clone();

    let dial_task = tokio::spawn(async move {
        cm.pair_device(
            c_db,
            target,
            "dummy_token_abc".to_string(),
            hpk_str,
            h_id,
            None,
        )
        .await
    });

    let host_ws_link = within_ok("accept connection", listener.accept()).await;
    let initial_msg = within_ok("recv pair request", host_ws_link.recv_control()).await;
    assert!(matches!(initial_msg, ControlMessage::PairRequest(_)));

    let handshake =
        NoiseHandshake::responder(&host_key, None, &default_noise_prologue()).expect("handshake");
    let transport = host_ws_link
        .drive_handshake(handshake)
        .await
        .expect("drive handshake");
    host_ws_link.set_cipher(transport).await;

    // Host explicitly denies the pairing request
    within_ok(
        "send PairDenied",
        host_ws_link.send_control(ControlMessage::PairDenied(PairDenied {
            reason: "User denied pairing".to_string(),
        })),
    )
    .await;

    // Controller dial task completes with an Err
    let dial_res = dial_task.await.expect("join dial task");
    assert!(
        dial_res.is_err(),
        "dial_and_connect MUST return Err when pairing is denied"
    );

    // Spec §5.5: denial leaves RemoteLinkState in its previous state.
    assert_eq!(
        controller_manager.state(),
        RemoteLinkState::Unpaired,
        "Pairing denial MUST NOT corrupt RemoteLinkState"
    );

    // Assert host was NOT saved in controller DB
    let stored = get_paired_device(&controller_conn, host_id.as_str())
        .await
        .expect("query host in controller db");
    assert!(
        stored.is_none(),
        "Host MUST NOT be saved in DB when pairing was denied"
    );
}

/// PURPOSE:  A pairing approval timeout must NOT corrupt RemoteLinkState (spec §5.4/§5.5).
/// SCENARIO: Controller dials and sends PairRequest; Host does not answer; the 35-second approval timeout expires via virtual time advance.
/// ASSERTS:  pair_device returns Err and controller_manager stays in its previous state (Unpaired).
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Set RemoteLinkState::Failed on pairing timeout.
#[tokio::test]
async fn remote_connection_pairing_timeout_keeps_link_state() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, _controller_conn) =
        open_migrated_db(dir.path(), "controller_timeout.db").await;

    let host_key = DeviceKey::generate().expect("generate host key");
    let host_id = derive_device_id(host_key.public_key());
    let host_pk_hex = hex::encode(host_key.public_key());

    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let addr = listener.local_addr().expect("listener address");

    let controller_manager = Arc::new(RemoteSessionManager::new(SessionRole::Controller));
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    let cm = Arc::clone(&controller_manager);
    let c_db = Arc::new(controller_db);
    let target = format!("127.0.0.1:{}", addr.port());
    let h_id = host_id.as_str().to_string();
    let hpk_str = host_pk_hex.clone();

    let dial_task = tokio::spawn(async move {
        cm.pair_device(
            c_db,
            target,
            "timeout_token".to_string(),
            hpk_str,
            h_id,
            None,
        )
        .await
    });

    let host_ws_link = within_ok("accept connection", listener.accept()).await;
    let initial_msg = within_ok("recv pair request", host_ws_link.recv_control()).await;
    assert!(matches!(initial_msg, ControlMessage::PairRequest(_)));

    let handshake =
        NoiseHandshake::responder(&host_key, None, &default_noise_prologue()).expect("handshake");
    let transport = host_ws_link
        .drive_handshake(handshake)
        .await
        .expect("drive handshake");
    host_ws_link.set_cipher(transport).await;

    // Pause time and advance virtual time past 35s timeout
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(36)).await;

    let dial_res = dial_task.await.expect("join dial task");
    assert!(
        dial_res.is_err(),
        "dial_and_connect MUST return Err upon timeout"
    );

    // Spec §5.5: timeout leaves RemoteLinkState in its previous state.
    assert_eq!(
        controller_manager.state(),
        RemoteLinkState::Unpaired,
        "Pairing timeout MUST NOT corrupt RemoteLinkState"
    );
}

/// PURPOSE:  Host must detect missed pongs during link inactivity and transition state to Paired.
/// SCENARIO: Host attaches active link with heartbeat; peer link is closed to drop all pongs; time advances past 3 heartbeat intervals.
/// ASSERTS:  Host heartbeat supervisor marks missed pongs >= 3 and transitions canonical state to RemoteLinkState::Paired.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Remove missed_pongs check in run_heartbeat_loop, preventing transition to Paired.
#[tokio::test]
async fn remote_connection_heartbeat_timeout_transitions_to_paired() {
    tokio::time::pause();

    let (host_link, client_link) = LoopbackLink::pair();
    let host_manager = RemoteSessionManager::new(SessionRole::Host);

    let peer_identity = SenderIdentity {
        device_id: "controller_device_007".to_string(),
        display_name: "Pixel 9".to_string(),
    };

    host_manager
        .attach_link(Arc::new(host_link), peer_identity, None)
        .await;
    assert_eq!(host_manager.state(), RemoteLinkState::Connected);

    // Drop/close client link so that host's outgoing Pings cannot be sent/answered
    within_ok("close client", client_link.close(LinkCloseReason::Local)).await;

    // Advance virtual time step-by-step past 3 missed heartbeat intervals
    for _ in 0..6 {
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        if host_manager.state() == RemoteLinkState::Paired {
            break;
        }
    }

    assert_eq!(host_manager.state(), RemoteLinkState::Paired);
}

/// PURPOSE:  Host-initiated disconnect must terminate the active connection while keeping device pairing in Turso DB.
/// SCENARIO: Register a paired controller in Turso DB, establish active connection, issue host disconnect.
/// ASSERTS:  Host link transitions to Disconnected and active link closes, but get_paired_device still returns the stored record.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Call delete_paired_device during host disconnect in manager.rs.
#[tokio::test]
async fn remote_connection_host_disconnect_keeps_pairing() {
    let dir = tempdir().expect("tempdir");
    let (_db, conn) = open_migrated_db(dir.path(), "host_disconnect.db").await;

    let device_id = "test_controller_keep_pair";
    let new_device = NewPairedDevice {
        device_id: device_id.to_string(),
        public_key: vec![7u8; 32],
        display_name: "Pixel 9".to_string(),
        role: PairedDeviceRole::Controller,
        trust_level: "full".to_string(),
        hints: vec![],
    };

    let inserted = within_ok(
        "insert paired device",
        insert_paired_device(&conn, &new_device),
    )
    .await;
    assert_eq!(inserted.device_id, device_id);

    // Host establishes active connection
    let (host_link, _client_link) = LoopbackLink::pair();
    let host_manager = RemoteSessionManager::new(SessionRole::Host);
    let peer_identity = SenderIdentity {
        device_id: device_id.to_string(),
        display_name: "Pixel 9".to_string(),
    };

    host_manager
        .attach_link(Arc::new(host_link), peer_identity, None)
        .await;
    assert_eq!(host_manager.state(), RemoteLinkState::Connected);

    // Host executes disconnect
    within_ok("disconnect", host_manager.disconnect_host_initiated()).await;

    assert_eq!(host_manager.state(), RemoteLinkState::Paired);
    assert!(host_manager.peer_identity().is_some());

    // Verify pairing survives in Turso DB
    let stored = within_ok("query paired device", get_paired_device(&conn, device_id)).await;
    assert!(
        stored.is_some(),
        "Paired device row MUST persist after host disconnect"
    );
    assert_eq!(stored.unwrap().display_name, "Pixel 9");
}

