use super::*;

/// PURPOSE:  Desktop mutating commands must be denied while Connected under RULE-RC-GUARD, while reads and appearance remain permitted.
/// SCENARIO: Query is_desktop_command_permitted and is_command_permitted with mutating writes, reads, appearance, and remote admin commands in Connected vs Disconnected states.
/// ASSERTS:  When Connected, mutating writes return false; reads, appearance setting, and remote admin return true. When Disconnected, all desktop writes return true. Controller origin always returns true.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Return true unconditionally for Desktop origin in is_desktop_command_permitted.
#[test]
fn remote_connection_rule_rc_guard_blocks_desktop_mutating_writes() {
    let connected = RemoteLinkState::Connected;
    let unpaired = RemoteLinkState::Unpaired;

    // 1. When Connected, Desktop mutating commands MUST be blocked
    let mutating_commands: &[(&str, Option<&str>, Option<&str>)] = &[
        ("start_session", None, None),
        ("end_session", None, None),
        ("launch_engine", None, None),
        ("stop_engine", None, None),
        ("save_personal_memory", None, None),
        ("create_project", None, None),
        ("update_setting", Some("interaction"), None),
        ("update_setting", Some("vad"), None),
        ("update_setting", Some("stt"), None),
        ("update_setting", Some("tts"), None),
        ("update_setting", Some("llm"), None),
        ("update_setting", Some("dictation"), None),
    ];

    for (cmd, domain, key) in mutating_commands {
        assert!(
            !is_desktop_command_permitted(cmd, *domain, *key, &connected),
            "Command '{cmd}' (domain: {domain:?}) must be BLOCKED on Desktop when Connected"
        );
        assert!(
            !is_command_permitted(ControlOrigin::Desktop, cmd, *domain, *key, &connected),
            "Command '{cmd}' via ControlOrigin::Desktop must be BLOCKED when Connected"
        );
        // Controller origin MUST be permitted
        assert!(
            is_command_permitted(ControlOrigin::Controller, cmd, *domain, *key, &connected),
            "Command '{cmd}' via ControlOrigin::Controller must be PERMITTED when Connected"
        );
    }

    // 2. When Connected, Desktop reads, appearance, and remote admin commands MUST be permitted
    let permitted_commands: &[(&str, Option<&str>, Option<&str>)] = &[
        ("list_audio_devices", None, None),
        ("get_model_catalog", None, None),
        ("get_personal_memory", None, None),
        ("get_settings", None, None),
        ("get_sessions", None, None),
        ("get_turns", None, None),
        ("show_main_window", None, None),
        ("update_setting", Some("appearance"), None),
        ("disconnect_device", None, None),
        ("revoke_device", None, None),
        ("pair_new_device", None, None),
        ("approve_pairing", None, None),
        ("list_paired_devices", None, None),
        (
            "update_setting",
            Some("remote"),
            Some("accepts_controllers"),
        ),
    ];

    for (cmd, domain, key) in permitted_commands {
        assert!(
            is_desktop_command_permitted(cmd, *domain, *key, &connected),
            "Command '{cmd}' (domain: {domain:?}) must be PERMITTED on Desktop when Connected"
        );
        assert!(
            is_command_permitted(ControlOrigin::Desktop, cmd, *domain, *key, &connected),
            "Command '{cmd}' via ControlOrigin::Desktop must be PERMITTED when Connected"
        );
    }

    // 3. When Unpaired, all desktop commands MUST be permitted
    for (cmd, domain, key) in mutating_commands {
        assert!(
            is_desktop_command_permitted(cmd, *domain, *key, &unpaired),
            "Command '{cmd}' must be PERMITTED on Desktop when Unpaired"
        );
    }

    // 4. Verify static routing table contains all essential commands
    let routing = get_routing_table();
    assert_eq!(routing.get("start_session"), Some(&CommandClass::Remote));
    assert_eq!(routing.get("appearance.theme"), Some(&CommandClass::Local));
    assert_eq!(
        routing.get("interaction.pipeline_mode"),
        Some(&CommandClass::Remote)
    );
    assert_eq!(routing.get("get_settings"), Some(&CommandClass::Split));
}

/// PURPOSE:  Revoking a paired device must permanently remove its row from Turso DB and terminate active link.
/// SCENARIO: Register a paired device in Turso DB, establish active connection, execute delete_paired_device and disconnect.
/// ASSERTS:  Row is deleted from paired_devices table, get_paired_device returns None, list_paired_devices is empty, and host link state is Disconnected.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Omit delete_paired_device execution when revoking device.
#[tokio::test]
async fn remote_connection_revocation_permanently_removes_device() {
    let dir = tempdir().expect("tempdir");
    let (db, conn) = open_migrated_db(dir.path(), "revocation.db").await;

    let device_id = "test_controller_revoked";
    let new_device = NewPairedDevice {
        device_id: device_id.to_string(),
        public_key: vec![9u8; 32],
        display_name: "Stolen Phone".to_string(),
        role: PairedDeviceRole::Controller,
        trust_level: "full".to_string(),
        hints: vec![],
    };

    within_ok("insert device", insert_paired_device(&conn, &new_device)).await;

    // Connect device
    let (host_link, _client_link) = LoopbackLink::pair();
    let host_manager = RemoteSessionManager::new(SessionRole::Host);
    host_manager
        .attach_link(
            Arc::new(host_link),
            SenderIdentity {
                device_id: device_id.to_string(),
                display_name: "Stolen Phone".to_string(),
            },
            None,
        )
        .await;
    assert_eq!(host_manager.state(), RemoteLinkState::Connected);

    // Perform revocation: delete row from Turso DB and disconnect session
    let deleted = within_ok("revoke device", host_manager.revoke_device(&db, device_id)).await;
    assert!(deleted, "revoke_device must return true");

    assert_eq!(host_manager.state(), RemoteLinkState::Unpaired);

    // Assert device row is permanently gone
    let check = within_ok("query revoked device", get_paired_device(&conn, device_id)).await;
    assert!(
        check.is_none(),
        "Revoked device MUST NOT exist in paired_devices table"
    );

    let all_devices = within_ok("list paired devices", list_paired_devices(&conn)).await;
    assert!(
        all_devices.is_empty(),
        "paired_devices table must be empty after revocation"
    );
}

/// PURPOSE:  A controller revoking an idle paired host must dial the host, deliver LinkLoss(Revoked), and delete the DB row.
/// SCENARIO: Controller is paired with Host; no active link is present; Controller calls revoke_device; background task dials Host hints and delivers LinkLoss(Revoked).
/// ASSERTS:  Host listener receives LinkLoss(Revoked), Controller transitions to Unpaired, and Host row is deleted from Controller DB.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Revert !has_active_link to !is_current in manager.rs::revoke_device.
#[tokio::test]
async fn remote_connection_controller_idle_revocation_syncs_to_host() {
    let dir = tempdir().expect("tempdir");
    let test_paths = std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()),
    ));

    let (controller_db, controller_conn) =
        open_migrated_db(dir.path(), "controller_idle_revoke.db").await;

    // 1. Host setup with loopback listener
    let host_key = DeviceKey::generate().expect("generate host key");
    let host_id = derive_device_id(host_key.public_key());
    let listener = within_ok(
        "bind listener",
        bind("127.0.0.1:0".parse().expect("valid loopback")),
    )
    .await;
    let addr = listener.local_addr().expect("listener address");

    // 2. Controller setup: insert host into controller DB with hints pointing to listener
    let host_device = NewPairedDevice {
        device_id: host_id.as_str().to_string(),
        public_key: host_key.public_key().to_vec(),
        display_name: "Vox Desktop Host".to_string(),
        role: PairedDeviceRole::Host,
        trust_level: "full".to_string(),
        hints: vec![serde_json::json!({ "addr": format!("127.0.0.1:{}", addr.port()) })],
    };
    within_ok(
        "insert host in controller db",
        insert_paired_device(&controller_conn, &host_device),
    )
    .await;

    let controller_manager = RemoteSessionManager::new(SessionRole::Controller);
    controller_manager.set_paths(std::sync::Arc::clone(&test_paths));
    controller_manager.set_peer_identity(Some(SenderIdentity {
        device_id: host_id.as_str().to_string(),
        display_name: "Vox Desktop Host".to_string(),
    }));
    controller_manager.set_state(RemoteLinkState::Paired);
    assert_eq!(controller_manager.state(), RemoteLinkState::Paired);
    assert!(controller_manager.peer_identity().is_some());

    // 3. Controller revokes the idle host
    let deleted = within_ok(
        "revoke host from controller",
        controller_manager.revoke_device(&controller_db, host_id.as_str()),
    )
    .await;
    assert!(deleted, "revoke_device must return true");
    assert_eq!(controller_manager.state(), RemoteLinkState::Unpaired);
    assert_eq!(controller_manager.peer_identity(), None);

    // 4. Host listener accepts the notification connection spawned by controller
    let host_ws_link = within_ok("accept connection", listener.accept()).await;

    let handshake = NoiseHandshake::responder(&host_key, None, &default_noise_prologue())
        .expect("responder handshake");
    let transport = host_ws_link
        .drive_handshake(handshake)
        .await
        .expect("drive handshake");
    host_ws_link.set_cipher(transport).await;

    let msg = within_ok("recv LinkLoss", host_ws_link.recv_control()).await;
    match msg {
        ControlMessage::LinkLoss(loss) => {
            assert_eq!(loss.reason, LinkLossReason::Revoked);
        }
        other => panic!("Expected LinkLoss(Revoked), got {other:?}"),
    }

    // Assert controller DB row is permanently deleted
    let check = within_ok(
        "query revoked host",
        get_paired_device(&controller_conn, host_id.as_str()),
    )
    .await;
    assert!(
        check.is_none(),
        "Revoked host row must be deleted from controller DB"
    );
}

/// PURPOSE:  Toggling accepts_controllers off and on must round-trip from Paired -> Disabled -> Paired.
/// SCENARIO: Host has a paired device in DB; transitions to Disabled; hydrate_from_db restores Paired state.
/// ASSERTS:  State is Disabled after toggle off, and transitions back to Paired with peer_identity restored after toggle on.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Require state == Unpaired in hydrate_from_db, leaving host stuck in Disabled.
#[tokio::test]
async fn remote_connection_settings_toggle_round_trip() {
    let dir = tempdir().expect("tempdir");
    let (db, conn) = open_migrated_db(dir.path(), "toggle_round_trip.db").await;

    let device_id = "test_paired_controller";
    let new_device = NewPairedDevice {
        device_id: device_id.to_string(),
        public_key: vec![3u8; 32],
        display_name: "Pixel 9".to_string(),
        role: PairedDeviceRole::Controller,
        trust_level: "full".to_string(),
        hints: vec![],
    };
    within_ok("insert device", insert_paired_device(&conn, &new_device)).await;

    let host_manager = RemoteSessionManager::new(SessionRole::Host);
    host_manager.hydrate_from_db(&db).await;
    assert_eq!(host_manager.state(), RemoteLinkState::Paired);
    assert_eq!(
        host_manager.peer_identity().map(|p| p.device_id),
        Some(device_id.to_string())
    );

    // Toggle off: host enters Disabled and clears peer_identity
    host_manager.set_state(RemoteLinkState::Disabled);
    assert_eq!(host_manager.state(), RemoteLinkState::Disabled);
    assert_eq!(host_manager.peer_identity(), None);

    // Toggle on: hydrate_from_db restores Paired state and peer_identity
    host_manager.hydrate_from_db(&db).await;
    assert_eq!(host_manager.state(), RemoteLinkState::Paired);
    assert_eq!(
        host_manager.peer_identity().map(|p| p.device_id),
        Some(device_id.to_string())
    );
}

