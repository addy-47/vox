use super::*;

/// PURPOSE:  Cancelling a transfer must keep the bytes already received so
///           the next attempt can resume; deleting the partial file throws
///           away a multi-gigabyte download on every phone.
/// SCENARIO: Start a download from an origin that drips the body, cancel it
///           once the origin has written at least 1536 bytes and inspect the
///           `.tmp`.
/// ASSERTS:  The setup call reports an error, the `.tmp` still exists, holds
///           a non-zero but partial number of bytes and those bytes are the
///           true prefix of the payload.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Remove the `.tmp` on the cancel arm of `setup_model` — the
///           existence assertion would fail.
#[tokio::test]
async fn cancel_mid_transfer_retains_the_partial_tmp() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let payload = resumable_payload();
    let sha256 = compute_sha256(&payload);
    let entry = create_synthetic_model_entry(
        MODEL_ID,
        MODEL_REL_PATH,
        payload.len() as u64,
        &sha256,
        None,
    );

    let config = ServeConfig::honour_range().with_drip(256, Duration::from_millis(30));
    let server = TestHttpServer::start(payload.clone(), config).await;
    let manager = ModelManager::new(
        Arc::new(common::harness::MockEventSink::new()),
        common::harness::test_runtime_handle(),
    );

    let base_url = server.base_url();
    let setup = manager.setup_model(&entry, &base_url, models_dir);
    tokio::pin!(setup);

    // `setup` is a lazy future: it must be polled concurrently with the progress
    // watch, otherwise no request is ever issued and the server never writes.
    // `biased` guarantees the progress branch wins while the drip is still running.
    let reached_mid_flight = tokio::select! {
        biased;
        _ = tokio::time::timeout(NET_TIMEOUT, async {
            loop {
                match server.wait_for_progress().await {
                    Some(written) if written >= 1536 => break,
                    Some(_) => continue,
                    None => panic!("server stopped sending before the transfer reached mid-flight"),
                }
            }
        }) => true,
        result = &mut setup => {
            panic!("download finished before cancellation could be issued: {result:?}")
        }
    };
    assert!(
        reached_mid_flight,
        "server never reached mid-flight before the deadline"
    );

    manager.cancel_flag.store(true, Ordering::SeqCst);

    let result = tokio::time::timeout(NET_TIMEOUT, &mut setup)
        .await
        .expect("a cancelled setup_model must return promptly, not hang");
    let observed = server.observe().await;
    server.shutdown().await;

    assert!(
        result.is_err(),
        "a cancelled transfer MUST report an error, got Ok"
    );

    let tmp = tmp_path_for(models_dir);
    assert!(
        tmp.exists(),
        "cancelling MUST retain the partial .tmp — model_manager.rs:155 deletes it, \
         which discards every byte already transferred. Requests: {:?}",
        observed.requests
    );
    let retained = std::fs::metadata(&tmp).unwrap().len();
    assert!(
        retained > 0,
        "the retained .tmp must hold the bytes already received, not be empty"
    );
    assert!(
        retained < PAYLOAD_LEN as u64,
        "the retained .tmp must be partial ({retained} bytes), not a complete file"
    );
    assert_eq!(
        &std::fs::read(&tmp).unwrap()[..],
        &payload[..retained as usize],
        "the retained prefix must be the true prefix of the payload"
    );
}

/// PURPOSE:  A connection dropped mid-body must leave the partial `.tmp`
///           intact so the next run can resume instead of restarting from
///           zero.
/// SCENARIO: Seed a 1024-byte `.tmp` and download from an origin that hangs
///           up after 512 bytes.
/// ASSERTS:  The origin really truncated the body, the setup call reports an
///           error, the `.tmp` exists and holds exactly the prefix plus the
///           512 bytes that did arrive, and those bytes are the true prefix
///           of the payload.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Delete the `.tmp` when the body transfer fails — the existence
///           assertion would fail.
#[tokio::test]
async fn dropped_connection_retains_the_partial_tmp() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let payload = resumable_payload();
    let sha256 = compute_sha256(&payload);
    let entry = create_synthetic_model_entry(
        MODEL_ID,
        MODEL_REL_PATH,
        payload.len() as u64,
        &sha256,
        None,
    );
    seed_partial_tmp(models_dir, &payload, PREFIX_LEN);

    let dropped = 512usize;
    let config = ServeConfig::honour_range().with_truncate_after(dropped);
    let server = TestHttpServer::start(payload.clone(), config).await;
    let manager = ModelManager::new(
        Arc::new(common::harness::MockEventSink::new()),
        common::harness::test_runtime_handle(),
    );

    let result = tokio::time::timeout(
        NET_TIMEOUT,
        manager.setup_model(&entry, &server.base_url(), models_dir),
    )
    .await
    .expect("setup_model must not hang");
    let observed = server.observe().await;
    server.shutdown().await;

    assert!(
        observed.body_truncated,
        "the origin must really have hung up mid-body"
    );
    assert!(
        result.is_err(),
        "a connection dropped mid-body MUST report an error, got Ok"
    );

    let tmp = tmp_path_for(models_dir);
    assert!(
        tmp.exists(),
        "a dropped connection MUST retain the partial .tmp so the next run resumes"
    );
    let retained = std::fs::metadata(&tmp).unwrap().len();
    assert_eq!(
        retained,
        (PREFIX_LEN + dropped) as u64,
        "the retained .tmp must hold exactly the {PREFIX_LEN}-byte prefix plus the \
         {dropped} bytes that did arrive"
    );
    assert_eq!(
        &std::fs::read(&tmp).unwrap()[..],
        &payload[..(PREFIX_LEN + dropped)],
        "the retained bytes must be the true prefix of the payload"
    );
}

/// PURPOSE:  A download whose hash does not match the manifest must not be
///           installed and must delete the partial file; resuming from a
///           corrupt prefix would fail forever.
/// SCENARIO: Download content that has the right length but different bytes
///           and inspect the outcome.
/// ASSERTS:  The call fails with a "Hash mismatch" error, the `.tmp` is gone,
///           no model file is installed and no `.verified` marker is written.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Install the file before verifying the hash — the model-file
///           existence assertion would fail.
#[tokio::test]
async fn hash_mismatch_deletes_the_partial_tmp() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");
    let models_dir = dir.path();

    let expected = resumable_payload();
    let expected_sha256 = compute_sha256(&expected);
    // Same length, different content — isolates the hash check from the size check.
    let served: Vec<u8> = expected.iter().map(|b| b.wrapping_add(1)).collect();
    assert_ne!(
        compute_sha256(&served),
        expected_sha256,
        "the served payload must genuinely differ from the manifest payload"
    );

    let entry = create_synthetic_model_entry(
        MODEL_ID,
        MODEL_REL_PATH,
        expected.len() as u64,
        &expected_sha256,
        None,
    );
    seed_partial_tmp(models_dir, &expected, PREFIX_LEN);

    let server = TestHttpServer::start(served, ServeConfig::honour_range()).await;
    let manager = ModelManager::new(
        Arc::new(common::harness::MockEventSink::new()),
        common::harness::test_runtime_handle(),
    );

    let result = tokio::time::timeout(
        NET_TIMEOUT,
        manager.setup_model(&entry, &server.base_url(), models_dir),
    )
    .await
    .expect("setup_model must not hang");
    server.shutdown().await;

    let err = result.expect_err("a hash mismatch MUST fail the setup");
    assert!(
        err.to_string().contains("Hash mismatch"),
        "the error must name the hash mismatch, got: {err}"
    );
    assert!(
        !tmp_path_for(models_dir).exists(),
        "a .tmp that failed verification MUST be deleted — resuming from a corrupt \
         prefix would fail forever"
    );
    assert!(
        !models_dir.join(MODEL_REL_PATH).exists(),
        "a hash-mismatched download MUST NOT be installed"
    );
    assert!(
        !verified_path_for(models_dir).exists(),
        "a hash-mismatched download MUST NOT write a .verified marker"
    );
}
