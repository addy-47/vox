use super::*;

/// PURPOSE:  A Noise_XX handshake between two honest peers must complete and yield working transports.
/// SCENARIO: Drive 3-message Noise_XX handshake with default prologue, then encrypt/decrypt round-trip.
/// ASSERTS:  Handshake completes; static keys match peer identities; payload decrypts cleanly.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Omit session cipher state transition in NoiseHandshake::finish.
#[test]
fn handshake_completes_and_both_peers_obtain_transport() {
    let (initiator_key, responder_key) = peer_pair();
    let prologue = default_noise_prologue();

    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(responder_key.public_key()), &prologue)
            .expect("initiator build");
    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &prologue)
            .expect("responder build");

    assert!(initiator.is_my_turn());
    assert!(!responder.is_my_turn());

    let trace = drive_handshake(&mut initiator, &mut responder);
    assert!(initiator.is_complete());
    assert!(responder.is_complete());
    assert_eq!(trace.messages.len(), EXPECTED_HANDSHAKE_MESSAGES);
    assert_eq!(trace.initiator_messages, EXPECTED_INITIATOR_MESSAGES);

    let seen_by_initiator = initiator.remote_static().expect("remote static");
    let seen_by_responder = responder.remote_static().expect("remote static");
    assert_eq!(seen_by_initiator.as_slice(), responder_key.public_key());
    assert_eq!(seen_by_responder.as_slice(), initiator_key.public_key());
    assert_eq!(seen_by_initiator.len(), X25519_KEY_BYTES);

    let mut initiator_transport = initiator.finish().expect("initiator finish");
    let mut responder_transport = responder.finish().expect("responder finish");

    let payload = b"vox-remote-control".to_vec();
    let encrypted = initiator_transport.encrypt(&payload).expect("encrypt");
    let decrypted = responder_transport.decrypt(&encrypted).expect("decrypt");
    assert_eq!(decrypted, payload);
}

/// PURPOSE:  An initiator pinning an expected responder key must refuse an impostor before sending its static key.
/// SCENARIO: Initiator pins impostor key while talking to real responder; exchange messages.
/// ASSERTS:  Initiator fails on 2nd message, sends only 1 message, and finish() returns error.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Ignore remote static verification against pinned key in NoiseHandshake::read_message.
#[test]
fn handshake_against_impostor_fails_before_revealing_static_key() {
    let (initiator_key, responder_key) = peer_pair();
    let (impostor_key, _) = peer_pair();
    let prologue = default_noise_prologue();

    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(impostor_key.public_key()), &prologue)
            .expect("initiator build");
    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &prologue)
            .expect("responder build");

    assert_eq!(initiator.remote_static(), None);

    let (trace, failed) = try_drive_handshake(&mut initiator, &mut responder);
    assert!(failed);
    assert_eq!(trace.initiator_messages, 1);
    assert!(initiator.finish().is_err());
}

/// PURPOSE:  The prologue must be cryptographically bound into the handshake without appearing on the wire.
/// SCENARIO: Drive handshake with prologue; inspect wire messages; then pair peers with mismatched prologues.
/// ASSERTS:  Wire messages do not contain prologue bytes; mismatched prologue fails handshake.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Pass empty prologue bytes to snow builder.
#[test]
fn prologue_is_authenticated_and_not_transmitted() {
    let (initiator_key, responder_key) = peer_pair();
    let prologue = default_noise_prologue();

    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(responder_key.public_key()), &prologue)
            .expect("initiator build");
    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &prologue)
            .expect("responder build");

    let trace = drive_handshake(&mut initiator, &mut responder);
    assert!(!prologue.is_empty());
    for message in &trace.messages {
        assert!(!contains_bytes(message, &prologue));
    }

    let current = noise_prologue(1);
    let other = noise_prologue(2);
    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(responder_key.public_key()), &current)
            .expect("initiator build");
    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &other)
            .expect("responder build");

    let (_trace, failed) = try_drive_handshake(&mut initiator, &mut responder);
    assert!(failed);
}

/// PURPOSE:  Tampered or truncated encrypted messages must fail authentication tag verification.
/// SCENARIO: Flip bits in ciphertext, truncate ciphertext, and attempt decryption.
/// ASSERTS:  Transport returns decryption error on corrupted, truncated, and undersized buffers.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Bypass authentication tag check and return plaintext slice on error.
#[test]
fn corrupted_or_truncated_message_fails_decryption() {
    let (initiator_key, responder_key) = peer_pair();
    let (mut initiator_transport, mut responder_transport) =
        completed_transport(&initiator_key, &responder_key);

    let payload = b"the quick brown fox".to_vec();
    let encrypted = initiator_transport.encrypt(&payload).expect("encrypt");

    let mut corrupted = encrypted.clone();
    let middle = corrupted.len() / 2;
    corrupted[middle] ^= 0xFF;
    assert!(responder_transport.decrypt(&corrupted).is_err());

    let truncated = &encrypted[..encrypted.len() - 1];
    assert!(responder_transport.decrypt(truncated).is_err());

    assert!(responder_transport.decrypt(&[0u8; 4]).is_err());

    let decrypted = responder_transport
        .decrypt(&encrypted)
        .expect("decrypt valid");
    assert_eq!(decrypted, payload);
}

/// PURPOSE:  Transport encryption must handle diverse payload sizes up to the limit and reject over-cap buffers.
/// SCENARIO: Encrypt/decrypt buffers from 0 to 65519 bytes; attempt encrypt on 65535-byte payload.
/// ASSERTS:  Payloads up to max capacity succeed; payload leaving no room for 16-byte tag fails.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Disable size check allowing payload to overflow 16-bit wire length.
#[test]
fn payload_near_maximum_size_roundtrips_and_over_cap_fails() {
    let (initiator_key, responder_key) = peer_pair();
    let (mut initiator_transport, mut responder_transport) =
        completed_transport(&initiator_key, &responder_key);

    for size in [0usize, 1, AUDIO_FRAME_BYTES, LARGE_PAYLOAD_BYTES] {
        let payload: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
        let encrypted = initiator_transport.encrypt(&payload).expect("encrypt");
        assert_eq!(encrypted.len(), payload.len() + NOISE_TAG_BYTES);
        let decrypted = responder_transport.decrypt(&encrypted).expect("decrypt");
        assert_eq!(decrypted, payload);
    }

    let largest = vec![0u8; NOISE_MAX_MESSAGE_BYTES - NOISE_TAG_BYTES];
    assert!(initiator_transport.encrypt(&largest).is_ok());

    let too_large = vec![0u8; NOISE_MAX_MESSAGE_BYTES];
    assert!(initiator_transport.encrypt(&too_large).is_err());
}

/// PURPOSE:  Handshake frames exceeding NOISE_MAX_HANDSHAKE_MESSAGE_BYTES must be rejected early.
/// SCENARIO: Pass handshake buffer of NOISE_MAX_HANDSHAKE_MESSAGE_BYTES + 1 to read_message.
/// ASSERTS:  Refused with byte limit error without executing cipher decode.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Remove pre-allocation size check in NoiseHandshake::read_message.
#[test]
fn oversized_handshake_message_is_refused() {
    let key = DeviceKey::generate().expect("key generate");
    let prologue = default_noise_prologue();
    let mut handshake = NoiseHandshake::initiator(&key, None, &prologue).expect("handshake build");

    let oversized = vec![0u8; NOISE_MAX_HANDSHAKE_MESSAGE_BYTES + 1];
    assert!(handshake.read_message(&oversized).is_err());

    let mut handshake = NoiseHandshake::initiator(&key, None, &prologue).expect("handshake build");
    let refused = handshake.write_message(&[0u8; NOISE_MAX_HANDSHAKE_PAYLOAD_BYTES + 1]);
    assert!(refused.is_err());
}

/// PURPOSE:  A valid pattern message padded past the cap must be rejected by the cap without poisoning state.
/// SCENARIO: Pad a valid handshake message past the cap; send to responder; then complete handshake.
/// ASSERTS:  Responder rejects over-cap message with byte limit error; subsequent valid handshake succeeds.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Mutate handshake state machine on rejected message before checking length.
#[test]
fn valid_handshake_message_over_cap_refused_without_poisoning_state() {
    let (initiator_key, responder_key) = peer_pair();
    let prologue = default_noise_prologue();
    let mut oversized_writer =
        NoiseHandshake::initiator(&initiator_key, Some(responder_key.public_key()), &prologue)
            .expect("initiator build");

    let mut oversized = oversized_writer.write_message(&[]).expect("write message");
    oversized.resize(NOISE_MAX_HANDSHAKE_MESSAGE_BYTES + 1, 0);

    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &prologue)
            .expect("responder build");
    let refused = responder.read_message(&oversized);
    assert!(matches!(
        refused,
        Err(SecurityError::Noise(ref message)) if message.contains("byte limit")
    ));

    // Responder state remains clean
    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(responder_key.public_key()), &prologue)
            .expect("initiator build");
    let first = initiator.write_message(&[]).expect("write 1");
    responder.read_message(&first).expect("read 1");
    let second = responder.write_message(&[]).expect("write 2");
    initiator.read_message(&second).expect("read 2");
    let third = initiator.write_message(&[]).expect("write 3");
    responder.read_message(&third).expect("read 3");
    assert!(responder.finish().is_ok());
}

/// PURPOSE:  A peer with a mismatched protocol version must not establish a session transport.
/// SCENARIO: Run handshake with version 1 prologue against version 2 prologue.
/// ASSERTS:  Handshake fails and neither initiator nor responder can finish into transport mode.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Allow finish() to return default cipher state when handshake failed.
#[test]
fn version_mismatch_fails_handshake_without_transport() {
    let (initiator_key, responder_key) = peer_pair();
    let current = noise_prologue(1);
    let other = noise_prologue(2);

    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(responder_key.public_key()), &current)
            .expect("initiator build");
    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &other)
            .expect("responder build");

    let (_trace, failed) = try_drive_handshake(&mut initiator, &mut responder);
    assert!(failed);
    assert!(initiator.finish().is_err());
    assert!(responder.finish().is_err());
}

/// PURPOSE:  The remote static key reported by the handshake must be the key revealed by the peer, never the pin.
/// SCENARIO: Drive handshake where initiator pins impostor key; observe remote_static after message 2.
/// ASSERTS:  Revealed key matches responder's public key, not the pinned impostor key.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Return pinned key from remote_static() instead of extracting state from dh.
#[test]
fn pin_is_never_reported_as_remote_static_key() {
    let (initiator_key, responder_key) = peer_pair();
    let (impostor_key, _) = peer_pair();
    let prologue = default_noise_prologue();

    let mut initiator =
        NoiseHandshake::initiator(&initiator_key, Some(impostor_key.public_key()), &prologue)
            .expect("initiator build");
    let mut responder =
        NoiseHandshake::responder(&responder_key, Some(initiator_key.public_key()), &prologue)
            .expect("responder build");

    let first = initiator.write_message(&[]).expect("write 1");
    responder.read_message(&first).expect("read 1");
    let second = responder.write_message(&[]).expect("write 2");
    let _ = initiator.read_message(&second);

    let revealed = initiator.remote_static().expect("revealed static key");
    assert_eq!(revealed.as_slice(), responder_key.public_key());
    assert_ne!(revealed.as_slice(), impostor_key.public_key());
    assert!(initiator.finish().is_err());
}

/// PURPOSE:  The maximum post-auth control message must fit through the Noise transport without exceeding caps.
/// SCENARIO: Encrypt a payload of exactly MAX_CONTROL_MESSAGE_BYTES through completed transport.
/// ASSERTS:  Payload encrypts with 16-byte tag, decrypts completely, and does not drift from control cap.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Set MAX_CONTROL_MESSAGE_BYTES to 65536 while Noise payload cap is 65519.
#[test]
fn largest_control_message_fits_encrypted_transport() {
    let (initiator_key, responder_key) = peer_pair();
    let (mut initiator_transport, mut responder_transport) =
        completed_transport(&initiator_key, &responder_key);

    let payload = vec![0u8; MAX_CONTROL_MESSAGE_BYTES];
    let encrypted = initiator_transport
        .encrypt(&payload)
        .expect("encrypt max payload");
    assert_eq!(encrypted.len(), MAX_CONTROL_MESSAGE_BYTES + NOISE_TAG_BYTES);
    let decrypted = responder_transport
        .decrypt(&encrypted)
        .expect("decrypt max payload");
    assert_eq!(decrypted.len(), MAX_CONTROL_MESSAGE_BYTES);
}

// ============================================================================
// Pairing Coordinator, Tokens & Trust Store Subtests
// ============================================================================

