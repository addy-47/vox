use super::*;

/// PURPOSE:  Pairing tokens must carry at least 128 bits entropy, be single-use, and expire after TTL.
/// SCENARIO: Issue token; validate once; validate twice; then validate another token after TTL.
/// ASSERTS:  Tokens are 32 hex chars; 1st validation ok; 2nd validation fails; expired token reports Expired.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Omit removal of token from active token set upon validation.
#[test]
fn token_is_single_use_and_expires_after_ttl() {
    let coordinator = PairingCoordinator::new();
    let issued = Instant::now();

    let first = coordinator.issue_token(issued).expect("issue token");
    let second = coordinator.issue_token(issued).expect("issue token");
    assert_eq!(first.to_hex().len(), TOKEN_BYTES * 2);
    assert_ne!(first.to_hex(), second.to_hex());

    let tokens = coordinator.tokens().clone();
    let address = source(10);
    tokens
        .validate_token(&first, address, issued)
        .expect("validate 1");
    assert!(tokens.validate_token(&first, address, issued).is_err());

    let third = coordinator.issue_token(issued).expect("issue token");
    let expired = tokens.validate_token(
        &third,
        source(11),
        issued + PAIRING_TOKEN_TTL + Duration::from_secs(1),
    );
    assert!(matches!(
        expired,
        Err(SecurityError::PairingRefused(PairingRefusal::Expired))
    ));
}

/// PURPOSE:  A pairing token at the exact boundary must be accepted, and expired 1 nanosecond later.
/// SCENARIO: Validate token at issued + PAIRING_TOKEN_TTL and at issued + PAIRING_TOKEN_TTL + 1ns.
/// ASSERTS:  Exact boundary succeeds; 1ns past boundary returns Err.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Change `elapsed > PAIRING_TOKEN_TTL` to `elapsed >= PAIRING_TOKEN_TTL`.
#[test]
fn token_at_exact_lifetime_boundary_is_accepted_and_nanosecond_past_expires() {
    let coordinator = PairingCoordinator::new();
    let issued = Instant::now();
    let token = coordinator.issue_token(issued).expect("issue token");
    let tokens = coordinator.tokens().clone();

    assert!(tokens
        .validate_token(&token, source(91), issued + PAIRING_TOKEN_TTL)
        .is_ok());

    let expired_token = coordinator.issue_token(issued).expect("issue token");
    assert!(tokens
        .validate_token(
            &expired_token,
            source(92),
            issued + PAIRING_TOKEN_TTL + Duration::from_nanos(1)
        )
        .is_err());
}

/// PURPOSE:  Rate limiting must reject excessive pairing attempts and invalidate tokens for offending source.
/// SCENARIO: Trigger PAIRING_ATTEMPTS_PER_WINDOW attempts; exceed limit; then fail auth to invalidate token.
/// ASSERTS:  Attempts past limit are refused; attacker source is invalidated; honest source is unaffected.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Reset failed attempt counter on mismatch rather than incrementing.
#[test]
fn per_source_attempt_limit_and_invalidation_enforced() {
    let coordinator = PairingCoordinator::new();
    let tokens = coordinator.tokens().clone();
    let now = Instant::now();
    let address = source(30);

    for attempt in 0..PAIRING_ATTEMPTS_PER_WINDOW {
        assert!(
            tokens.record_attempt(address, now).is_ok(),
            "attempt {attempt}"
        );
    }
    assert!(tokens.record_attempt(address, now).is_err());

    let later = now + PAIRING_RATE_LIMIT_WINDOW + Duration::from_secs(1);
    assert!(tokens.record_attempt(address, later).is_ok());

    let peer = DeviceKey::generate().expect("peer key");
    let impostor = DeviceKey::generate().expect("impostor key");
    let attacker = source(20);
    let honest = source(21);
    let token = coordinator.issue_token(now).expect("token");

    for _ in 0..PAIRING_MAX_FAILED_ATTEMPTS {
        let req = request_for(&token.to_hex(), &impostor, "Impostor");
        assert!(coordinator
            .begin(req, peer.public_key(), attacker, now)
            .is_err());
    }

    let req = request_for(&token.to_hex(), &peer, "Ada's Phone");
    let refused = coordinator.begin(req, peer.public_key(), attacker, now);
    assert!(matches!(
        refused,
        Err(SecurityError::PairingRefused(PairingRefusal::Invalidated))
    ));

    let honest_req = request_for(&token.to_hex(), &peer, "Ada's Phone");
    assert!(coordinator
        .begin(honest_req, peer.public_key(), honest, now)
        .is_ok());
}

/// PURPOSE:  A pairing request where the claimed key or id contradicts the handshake static key must fail.
/// SCENARIO: Submit pairing request claiming impostor key or mismatched device id.
/// ASSERTS:  coordinator.begin returns SecurityError::PairingRefused on key or id contradiction.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Accept pairing request without checking claimed key against handshake static key.
#[tokio::test]
async fn claimed_identity_must_match_handshake_static_key() {
    within("claimed_identity_must_match_handshake_static_key", async {
        let coordinator = PairingCoordinator::new();
        let peer = DeviceKey::generate().expect("peer key");
        let impostor = DeviceKey::generate().expect("impostor key");
        let now = Instant::now();
        let token = coordinator.issue_token(now).expect("token");

        let req = request_for(&token.to_hex(), &impostor, "Impostor");
        assert!(coordinator
            .begin(req, peer.public_key(), source(50), now)
            .is_err());

        let other_token = coordinator.issue_token(now).expect("token");
        let mismatched = PairingRequest::from_wire(
            &other_token.to_hex(),
            derive_device_id(impostor.public_key()).as_str(),
            &hex::encode(peer.public_key()),
            "Mismatched",
        )
        .expect("build");
        assert!(coordinator
            .begin(mismatched, peer.public_key(), source(51), now)
            .is_err());
    })
    .await;
}

