use super::*;

/// PURPOSE:  A model file whose bytes match the manifest hash must be marked
///           present and get a `.verified` marker; without the marker the app
///           re-downloads a model it already has on every boot.
/// SCENARIO: Write the payload, ask `is_model_file_present` and inspect the
///           marker it writes.
/// ASSERTS:  The file is reported present, the marker exists and records the
///           model id, hash and expected size.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the marker write in `is_model_file_present` — the marker
///           existence assertion would fail.
#[test]
fn model_file_with_matching_hash_is_marked_present_and_verified() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let payload = b"Simulated neural network weight tensor content bytes 0123456789";
    let sha256 = compute_sha256(payload);

    let model_rel_path = "vad/model.onnx";
    let model_full_path = models_dir.join(model_rel_path);
    std::fs::create_dir_all(model_full_path.parent().unwrap()).unwrap();
    std::fs::write(&model_full_path, payload).unwrap();

    let entry = create_synthetic_model_entry(
        "ten_vad",
        model_rel_path,
        payload.len() as u64,
        &sha256,
        None,
    );

    let present = is_model_file_present(&entry, models_dir);
    assert!(
        present,
        "Model file with matching size must be marked present"
    );

    let verified_path = models_dir.join(model_rel_path).with_extension("verified");
    assert!(
        verified_path.exists(),
        ".verified marker must exist on disk"
    );

    let marker =
        VerifiedMarker::load(&verified_path).expect("Marker should load and parse as JSON");
    assert_eq!(marker.model_id.as_deref(), Some("ten_vad"));
    assert_eq!(marker.sha256, sha256);
    assert_eq!(marker.expected_size, payload.len() as u64);

    // Calling is_model_file_present a second time uses marker fast-path
    assert!(is_model_file_present(&entry, models_dir));
}

/// PURPOSE:  A model file whose size does not match the manifest must not be
///           accepted; a truncated download would be treated as a complete
///           model and fail at inference time.
/// SCENARIO: Write a tampered payload that is shorter than the manifest
///           entry and ask `is_model_file_present`.
/// ASSERTS:  The file is not reported present and no `.verified` marker is
///           written.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Compare only the file name and not the size in
///           `is_model_file_present` — the presence assertion would fail.
#[test]
fn model_file_with_mismatching_size_is_not_marked_present() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let mut payload = vec![0u8; 64];
    payload[0..10].copy_from_slice(b"WHISPER_01");
    let sha256 = compute_sha256(&payload);

    let model_rel_path = "stt/encoder.bin";
    let model_full_path = models_dir.join(model_rel_path);
    std::fs::create_dir_all(model_full_path.parent().unwrap()).unwrap();

    // Tamper with content: different bytes and smaller size
    let tampered_payload = vec![1u8; 32];
    std::fs::write(&model_full_path, &tampered_payload).unwrap();

    // Entry expects original sha256 and original size
    let entry = create_synthetic_model_entry(
        "whisper_stt",
        model_rel_path,
        payload.len() as u64,
        &sha256,
        None,
    );

    let present = is_model_file_present(&entry, models_dir);
    assert!(
        !present,
        "Corrupted model file with mismatching size must fail verification"
    );

    let verified_path = models_dir.join(model_rel_path).with_extension("verified");
    assert!(
        !verified_path.exists(),
        ".verified marker must NOT be created for invalid payload"
    );
}

/// PURPOSE:  An outdated marker that records a different hash must not
///           validate the file; a stale marker would let a corrupted model
///           pass verification.
/// SCENARIO: Write a wrong `.verified` marker next to a size-matching file
///           and ask `is_model_file_present`.
/// ASSERTS:  The file is not reported present.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Trust the marker without comparing its hash to the manifest — the
///           presence assertion would fail.
#[test]
fn stale_marker_with_wrong_hash_does_not_validate_the_model() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let mut payload = vec![0u8; 64];
    payload[0..10].copy_from_slice(b"WHISPER_01");
    let sha256 = compute_sha256(&payload);

    let model_rel_path = "stt/encoder.bin";
    let model_full_path = models_dir.join(model_rel_path);
    std::fs::create_dir_all(model_full_path.parent().unwrap()).unwrap();
    let tampered_payload = vec![1u8; 32];
    std::fs::write(&model_full_path, &tampered_payload).unwrap();

    let entry = create_synthetic_model_entry(
        "whisper_stt",
        model_rel_path,
        payload.len() as u64,
        &sha256,
        None,
    );

    let verified_path = models_dir.join(model_rel_path).with_extension("verified");
    let bad_marker = VerifiedMarker {
        model_id: Some("whisper_stt".to_string()),
        sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
        verified_at: 1000,
        expected_size: 32, // matches the 32-byte tampered_payload
    };
    bad_marker.save(&verified_path).unwrap();

    assert!(
        !is_model_file_present(&entry, models_dir),
        "Outdated marker with mismatched sha256 must not pass validation"
    );
}

/// PURPOSE:  Removing a model must delete its `.verified` marker too; a
///           leftover marker makes the app believe a deleted model is
///           installed.
/// SCENARIO: Install a model, then delete it through `delete_model_file`.
/// ASSERTS:  Both the model file and the marker are gone from disk.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Delete only the model file in `delete_model_file` — the marker
///           assertion would fail.
#[test]
fn model_removal_clears_the_file_and_the_verified_marker() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let payload = b"Temporary model payload to be deleted";
    let sha256 = compute_sha256(payload);

    let model_rel_path = "test_group/test_model.bin";
    let model_full_path = models_dir.join(model_rel_path);
    std::fs::create_dir_all(model_full_path.parent().unwrap()).unwrap();
    std::fs::write(&model_full_path, payload).unwrap();

    let entry = create_synthetic_model_entry(
        "test_cleanup_model",
        model_rel_path,
        payload.len() as u64,
        &sha256,
        None,
    );

    // Mark as present and create marker
    assert!(is_model_file_present(&entry, models_dir));
    let verified_path = models_dir.join(model_rel_path).with_extension("verified");
    assert!(model_full_path.exists());
    assert!(verified_path.exists());

    delete_model_file(&entry, models_dir);

    assert!(!model_full_path.exists(), "Model file must be deleted");
    assert!(!verified_path.exists(), ".verified marker must be deleted");
}

