use super::*;

/// PURPOSE:  A fresh download must transfer the whole body and install a
///           byte-identical, hash-verified file; a partial install would
///           corrupt the model silently.
/// SCENARIO: Download the payload from an origin that honours Range but is
///           asked for the whole file.
/// ASSERTS:  The origin sees one `200` response and serves the full body, the
///           installed file is byte-identical and a `.verified` marker is
///           written.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the hash verification in `download_and_hash` — the byte
///           identity assertion would still pass, but the marker assertion
///           would fail.
#[tokio::test]
async fn fresh_download_writes_the_verified_payload() {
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

    let server = TestHttpServer::start(payload.clone(), ServeConfig::honour_range()).await;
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

    result.expect("a fresh, complete download MUST succeed");
    assert_eq!(
        observed.statuses,
        vec![200],
        "no Range header was sent, so 200 is correct"
    );
    assert_eq!(
        observed.bytes_served, PAYLOAD_LEN as u64,
        "the whole body must cross the wire"
    );
    assert_eq!(
        std::fs::read(models_dir.join(MODEL_REL_PATH)).unwrap(),
        payload,
        "the installed model file must be byte-identical to the payload"
    );
    assert!(
        verified_path_for(models_dir).exists(),
        "a verified download MUST write its .verified marker"
    );
}

/// PURPOSE:  An interrupted download must be resumed with a `Range` header
///           and must transfer only the missing tail; re-sending the prefix
///           doubles the file and corrupts it.
/// SCENARIO: Seed a 1024-byte `.tmp`, then download from an origin that
///           honours Range.
/// ASSERTS:  Exactly one request is made, it carries
///           `Range: bytes=1024-`, the origin answers `206` and serves only
///           the tail, and the installed file is byte-identical to the
///           payload.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Ignore the existing `.tmp` and always request the whole file —
///           the range-header assertion would fail.
#[tokio::test]
async fn resume_sends_a_range_header_and_fetches_only_the_tail() {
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

    let server = TestHttpServer::start(payload.clone(), ServeConfig::honour_range()).await;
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

    result.expect("a resumed download MUST succeed");

    assert_eq!(
        observed.requests.len(),
        1,
        "a resume needs exactly one request; got {:?}",
        observed.requests
    );
    assert_eq!(
        observed.requests[0].range_header.as_deref(),
        Some(format!("bytes={PREFIX_LEN}-").as_str()),
        "a pre-existing .tmp of {PREFIX_LEN} bytes MUST produce `Range: bytes={PREFIX_LEN}-`; \
         a missing or wrong header means the .tmp is silently discarded and re-downloaded"
    );
    assert_eq!(
        observed.statuses,
        vec![206],
        "the server answered the range request with 206; the client must accept it"
    );
    assert_eq!(
        observed.bytes_served,
        (PAYLOAD_LEN - PREFIX_LEN) as u64,
        "only the missing tail may be transferred — re-sending the prefix is the \
         defect this test exists to catch"
    );
    assert_eq!(
        std::fs::read(models_dir.join(MODEL_REL_PATH)).unwrap(),
        payload,
        "prefix and tail must concatenate back into the exact payload"
    );
}

/// PURPOSE:  The hash of a resumed download must cover the prefix already on
///           disk, not only this run's bytes; otherwise the resumed file can
///           never match the manifest hash.
/// SCENARIO: Seed a 1024-byte `.tmp`, resume the download and verify the
///           installed file.
/// ASSERTS:  The request carries the Range header, the installed file is
///           exactly the payload length and byte-identical, its SHA-256 equals
///           the manifest hash, the marker records that hash, and no `.tmp` is
///           left behind.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Seed the hasher with the tail only instead of the whole file —
///           the hash assertion would fail.
#[tokio::test]
async fn resumed_download_hash_matches_the_manifest() {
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

    let server = TestHttpServer::start(payload.clone(), ServeConfig::honour_range()).await;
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

    result.expect("a resumed download whose hash is computed over prefix+tail MUST succeed");

    assert_eq!(
        observed.requests[0].range_header.as_deref(),
        Some(format!("bytes={PREFIX_LEN}-").as_str()),
        "without a Range header the server sends 200 and nothing is actually resumed"
    );
    let installed = std::fs::read(models_dir.join(MODEL_REL_PATH)).unwrap();
    assert_eq!(
        installed.len(),
        PAYLOAD_LEN,
        "resuming must not lengthen the file (appending a full body to a partial \
         .tmp yields {} bytes of corruption)",
        PAYLOAD_LEN + PREFIX_LEN
    );
    assert_eq!(
        installed, payload,
        "the resumed file must be byte-identical to the payload"
    );
    assert_eq!(
        compute_sha256(&installed),
        sha256,
        "SHA-256 over the resumed file must equal the manifest hash — this only \
         holds if the existing prefix was streamed through the hasher"
    );

    let marker = VerifiedMarker::load(&verified_path_for(models_dir))
        .expect("a hash-correct download MUST write its .verified marker");
    assert_eq!(marker.sha256, sha256);
    assert_eq!(marker.expected_size, PAYLOAD_LEN as u64);
    assert!(
        !tmp_path_for(models_dir).exists(),
        "on success the .tmp is renamed into place, not left behind"
    );
}

/// PURPOSE:  An origin that ignores `Range` and replies `200` with the whole
///           body must force a restart; appending that body to the existing
///           `.tmp` silently doubles the file.
/// SCENARIO: Seed a 1024-byte `.tmp` and download from an origin that always
///           answers `200`.
/// ASSERTS:  The ranged request is still made, the origin answers `200` with
///           the full body, and the installed file is exactly the payload
///           length, byte-identical and hashes to the manifest hash.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Append the `200` body to the existing `.tmp` — the length
///           assertion would fail.
#[tokio::test]
async fn server_ignoring_range_restarts_without_duplicating_bytes() {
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

    let server =
        TestHttpServer::start(payload.clone(), ServeConfig::ignore_range_return200()).await;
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

    assert_eq!(
        observed.requests.len(),
        1,
        "the ranged request must actually be made; got {:?}",
        observed.requests
    );
    assert_eq!(
        observed.requests[0].range_header.as_deref(),
        Some(format!("bytes={PREFIX_LEN}-").as_str()),
        "resume must be attempted with a Range header before the 200-instead-of-206 \
         case can even be detected"
    );
    assert_eq!(
        observed.statuses,
        vec![200],
        "this origin deliberately ignores Range and replies 200 with the full body"
    );
    assert_eq!(
        observed.bytes_served, PAYLOAD_LEN as u64,
        "the server sent the complete body; the client must discard its partial .tmp"
    );

    result.expect("restarting on a 200-instead-of-206 MUST succeed");
    let installed = std::fs::read(models_dir.join(MODEL_REL_PATH)).unwrap();
    assert_eq!(
        installed.len(),
        PAYLOAD_LEN,
        "appending a full body to the existing {PREFIX_LEN}-byte .tmp would silently \
         produce {} bytes; the client must truncate and restart instead",
        PAYLOAD_LEN + PREFIX_LEN
    );
    assert_eq!(
        installed, payload,
        "the restarted file must be byte-identical to the payload"
    );
    assert_eq!(
        compute_sha256(&installed),
        sha256,
        "the restarted download must hash to the manifest hash"
    );
}

/// PURPOSE:  A `416 Range Not Satisfiable` means the `.tmp` is stale; the
///           client must delete it and restart the transfer once from zero
///           instead of failing the download outright.
/// SCENARIO: Seed a 1024-byte `.tmp` and download from an origin that always
///           answers `416` to a ranged request.
/// ASSERTS:  At least two requests are made, the first is ranged and answered
///           `416`, the second carries no Range header and is answered `200`,
///           the download succeeds, the file is byte-identical and the marker
///           is written.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Treat the `416` as a terminal error — the second-request
///           assertion would fail.
#[tokio::test]
async fn range_not_satisfiable_discards_the_stale_tmp_and_restarts() {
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

    let server = TestHttpServer::start(payload.clone(), ServeConfig::range_not_satisfiable()).await;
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
        observed.requests.len() >= 2,
        "a 416 must trigger a retry; the client made {} request(s): {:?}",
        observed.requests.len(),
        observed.requests
    );
    assert_eq!(
        observed.requests[0].range_header.as_deref(),
        Some(format!("bytes={PREFIX_LEN}-").as_str()),
        "the stale .tmp must first be probed with a Range request"
    );
    assert_eq!(
        observed.statuses.first().copied(),
        Some(416),
        "the origin answers every ranged request with 416"
    );
    assert_eq!(
        observed.requests[1].range_header, None,
        "the retry MUST go out without a Range header — the stale .tmp was deleted, \
         so requesting a range from offset 0 would be a protocol error"
    );
    assert_eq!(
        observed.statuses.get(1).copied(),
        Some(200),
        "the unranged retry must be answered with the full body"
    );

    result.expect("recovering from a 416 by restarting MUST succeed");
    assert_eq!(
        std::fs::read(models_dir.join(MODEL_REL_PATH)).unwrap(),
        payload,
        "the restarted download must be byte-identical to the payload"
    );
    assert!(
        verified_path_for(models_dir).exists(),
        "a recovered download MUST write its .verified marker"
    );
}

/// PURPOSE:  The progress reported during a resumed download must be
///           absolute; a counter that starts at zero shows the UI 25% when
///           three quarters of the file is already on disk.
/// SCENARIO: Resume a 1024-byte-prefixed download from an origin that drips
///           the body and collect the emitted statuses.
/// ASSERTS:  Every status reports the manifest size as its denominator, the
///           in-transfer progress is absolute and strictly increasing, the
///           transfer ends as `Completed` with the full byte count, and the
///           installed file hashes to the manifest hash.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Seed the progress counter at zero instead of the resume offset —
///           the absolute-progress assertion would fail.
#[tokio::test]
async fn resume_reports_absolute_progress() {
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

    let collected: Arc<Mutex<Vec<ModelSetupStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&collected);
    let emitter: ModelStatusEmitter = Arc::new(move |status: ModelSetupStatus| {
        sink.lock().expect("progress sink poisoned").push(status);
    });
    let manager =
        ModelManager::with_emitter(None, Some(emitter), common::harness::test_runtime_handle());

    // The drip interval is deliberately set EQUAL to PROGRESS_EMIT_INTERVAL_MS
    // (150 ms). That forces the first in-transfer progress event to fire within
    // the first one or two 256-byte slices, i.e. while fewer than PREFIX_LEN
    // bytes of the tail have arrived. With a faster drip the first sample already
    // lands past PREFIX_LEN and an ABSOLUTE counter becomes indistinguishable
    // from a zero-seeded one — verified: a `downloaded = 0` mutation then passed.
    let config = ServeConfig::honour_range().with_drip(256, Duration::from_millis(150));
    let server = TestHttpServer::start(payload.clone(), config).await;

    let result = tokio::time::timeout(
        NET_TIMEOUT,
        manager.setup_model(&entry, &server.base_url(), models_dir),
    )
    .await
    .expect("setup_model must not hang");
    server.shutdown().await;

    result.expect("a resumed download reporting absolute progress MUST succeed");

    let statuses = collected.lock().expect("progress sink poisoned").clone();
    assert!(
        !statuses.is_empty(),
        "the emitter must have received at least one status"
    );

    // The denominator is always the manifest size. On a 206 the response
    // Content-Length is the *remaining* length (3072 here); using it as the
    // total would make the UI read 100% at 75% of the real file.
    for status in &statuses {
        assert_eq!(
            status.total_bytes, PAYLOAD_LEN as u64,
            "every status must report the manifest size as the denominator, got {status:?}"
        );
    }

    let downloading: Vec<&ModelSetupStatus> = statuses
        .iter()
        .filter(|s| s.step == SetupStep::Downloading)
        .collect();
    assert!(
        downloading.len() >= 2,
        "the drip MUST yield at least one in-transfer progress event beyond the \
         pre-transfer baseline; got {downloading:?}"
    );

    // `downloading[0]` is `setup_model`'s pre-transfer baseline (model_manager.rs:146),
    // emitted before `download_and_hash` has read the resume offset — it is
    // legitimately 0 and is excluded deliberately. Every event emitted once the
    // transfer is under way must count the prefix that is already on disk.
    for status in downloading.iter().skip(1) {
        assert!(
            status.bytes_downloaded >= PREFIX_LEN as u64,
            "in-transfer progress must be ABSOLUTE — a resume that already holds \
             {PREFIX_LEN} bytes must never report fewer. Got {} in {status:?}",
            status.bytes_downloaded
        );
    }

    // Strictly increasing: the counter may never regress once the transfer is
    // running. A resumed download that reset to 0 would restart this sequence.
    for pair in downloading.iter().skip(1).zip(downloading.iter().skip(2)) {
        assert!(
            pair.1.bytes_downloaded > pair.0.bytes_downloaded,
            "in-transfer progress must increase monotonically, saw {} then {}",
            pair.0.bytes_downloaded,
            pair.1.bytes_downloaded
        );
    }

    // NOTE: the last *throttled* sample is deliberately NOT asserted to equal the
    // full size. `download_and_hash:371` emits at most once per
    // PROGRESS_EMIT_INTERVAL_MS, so the final sample lags by up to one interval's
    // worth of chunks — with a 40 ms drip and a 150 ms interval it lands short of
    // the end by design. The authoritative terminal value is the `Completed`
    // status asserted below.
    let last = downloading.last().expect("checked non-empty above");
    assert!(
        last.bytes_downloaded > PREFIX_LEN as u64,
        "in-transfer progress must climb past the seeded prefix, saw {}",
        last.bytes_downloaded
    );

    // Timing-independent structural check, independent of the drip above. A
    // counter seeded at zero only ever measures the TAIL, so it can never report
    // more than the tail length. An absolute counter that has counted the prefix
    // must report strictly more. This alone distinguishes the two without
    // depending on where the throttled samples happen to land.
    assert!(
        last.bytes_downloaded > (PAYLOAD_LEN - PREFIX_LEN) as u64,
        "in-transfer progress must be absolute: it reached only {}, but a counter \
         seeded at zero could never exceed the {}-byte tail",
        last.bytes_downloaded,
        PAYLOAD_LEN - PREFIX_LEN
    );

    let terminal = statuses.last().expect("checked non-empty above");
    assert_eq!(
        terminal.step,
        SetupStep::Completed,
        "the transfer must terminate as Completed, got {terminal:?}"
    );
    assert_eq!(
        terminal.bytes_downloaded,
        PAYLOAD_LEN as u64,
        "the terminal status must report the whole file, not just the {}-byte tail",
        PAYLOAD_LEN - PREFIX_LEN
    );
    assert_eq!(
        terminal.total_bytes, PAYLOAD_LEN as u64,
        "the terminal status must report the manifest size"
    );

    assert_eq!(
        compute_sha256(&std::fs::read(models_dir.join(MODEL_REL_PATH)).unwrap()),
        sha256,
        "the file the progress described must be the real, hash-correct file"
    );
}
