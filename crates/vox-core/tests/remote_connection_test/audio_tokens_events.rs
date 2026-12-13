use super::*;

/// PURPOSE:  Audio session tokens must enforce single-use redemption, key binding, and anti-replay (VERIFY-RC-13 & 21).
/// SCENARIO: Mint token bound to controller static key; attempt redemption with wrong key; redeem with right key; replay.
/// ASSERTS:  Wrong key fails with KeyMismatch; first valid redemption succeeds; replay fails with InvalidToken.
/// CLASS:    security
/// REQUIRES: none
/// MUTANT:   Disable static key comparison in AudioSessionTokenStore::redeem.
#[tokio::test]
async fn audio_socket_token_and_key_binding_enforces_anti_replay_and_key_match() {
    let manager = RemoteSessionManager::new(SessionRole::Host);
    let tokens = manager.audio_tokens();

    let controller_key = DeviceKey::generate().expect("controller key");
    let controller_id = derive_device_id(controller_key.public_key()).to_string();
    let controller_static = *controller_key.public_key();

    let impostor_key = DeviceKey::generate().expect("impostor key");
    let impostor_static = *impostor_key.public_key();

    let token = tokens
        .mint(&controller_id, &controller_static)
        .expect("mint token");

    let impostor_res = tokens.redeem(&token, &impostor_static);
    assert!(
        matches!(impostor_res, Err(AudioTokenError::KeyMismatch)),
        "Redemption with mismatched key must fail"
    );

    let valid_token = tokens
        .mint(&controller_id, &controller_static)
        .expect("mint fresh token");

    let redeemed_id = tokens
        .redeem(&valid_token, &controller_static)
        .expect("valid redeem");
    assert_eq!(redeemed_id, controller_id);

    let replay_res = tokens.redeem(&valid_token, &controller_static);
    assert!(
        matches!(replay_res, Err(AudioTokenError::InvalidOrExpired)),
        "Replay of redeemed token must fail"
    );
}

/// PURPOSE:  Event forwarder must coalesce high-frequency LLM tokens and rate-cap telemetry (VERIFY-RC-09 & 10).
/// SCENARIO: Push 10 rapid telemetry events and 4 consecutive llm_token events for turn 1 followed by state_changed.
/// ASSERTS:  Telemetry is rate-capped (only 1 arrives); llm_token chunks are coalesced and delivered before state_changed.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Remove coalescing logic in run_event_forwarder.
#[tokio::test]
async fn event_forwarder_coalesces_tokens_and_rate_caps_telemetry() {
    let host_manager = Arc::new(RemoteSessionManager::new(SessionRole::Host));
    let (host_link, controller_link) = LoopbackLink::pair();
    host_manager
        .attach_link(
            Arc::new(host_link),
            SenderIdentity {
                device_id: "test-ctrl".into(),
                display_name: "Phone".into(),
            },
            None,
        )
        .await;

    for _ in 0..10 {
        host_manager.forward_event("telemetry", serde_json::json!({ "cpu": 50 }));
    }

    host_manager.forward_event(
        "llm_token",
        serde_json::json!({ "turn_id": 1, "token": "Hel" }),
    );
    host_manager.forward_event(
        "llm_token",
        serde_json::json!({ "turn_id": 1, "token": "lo " }),
    );
    host_manager.forward_event(
        "llm_token",
        serde_json::json!({ "turn_id": 1, "token": "wor" }),
    );
    host_manager.forward_event(
        "llm_token",
        serde_json::json!({ "turn_id": 1, "token": "ld!" }),
    );
    host_manager.forward_event("state_changed", serde_json::json!({ "state": "Thinking" }));

    let msg1 = within("recv telemetry", controller_link.recv_control())
        .await
        .expect("recv 1");
    assert!(matches!(msg1, ControlMessage::Event(ref ev) if ev.event_name == "telemetry"));

    let msg2 = within("recv coalesced token", controller_link.recv_control())
        .await
        .expect("recv 2");
    match msg2 {
        ControlMessage::Event(ev) => {
            assert_eq!(ev.event_name, "llm_token");
            assert_eq!(ev.payload.get("turn_id").and_then(|v| v.as_u64()), Some(1));
            assert_eq!(
                ev.payload.get("token").and_then(|v| v.as_str()),
                Some("Hello world!")
            );
        }
        other => panic!("Expected coalesced llm_token event, got {other:?}"),
    }

    let msg3 = within("recv state_changed", controller_link.recv_control())
        .await
        .expect("recv 3");
    assert!(matches!(msg3, ControlMessage::Event(ref ev) if ev.event_name == "state_changed"));
}

