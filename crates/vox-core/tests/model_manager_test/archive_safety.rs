use super::*;

/// PURPOSE:  A zip archive whose entry escapes the destination directory must
///           be rejected and must write nothing; a Zip-Slip write overwrites
///           arbitrary files on the user's disk.
/// SCENARIO: Extract a zip containing `../../evil.txt` through the production
///           `do_extract` guard and, as a positive control, extract a benign
///           zip.
/// ASSERTS:  The malicious archive errors with the `Zip-Slip` guard and
///           writes nothing; the benign archive extracts its entries verbatim.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Remove the traversal check in `ModelManager::do_extract` — the
///           rejection assertion would fail.
#[test]
fn zip_archive_with_a_traversal_path_is_rejected() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");

    // Malicious: entry name escapes via parent-directory traversal.
    let evil_zip = dir.path().join("evil.zip");
    let malicious_payload: &[u8] = b"malicious content";
    let evil_entries: &[(&str, &[u8])] = &[("../../evil.txt", malicious_payload)];
    create_test_zip_archive(&evil_zip, evil_entries)
        .expect("Failed to create malicious zip archive");
    assert_traversal_rejected(&evil_zip, "zip", "Zip-Slip");

    // POSITIVE CONTROL: a benign archive must still extract successfully.
    let benign_zip = dir.path().join("benign.zip");
    create_test_zip_archive(
        &benign_zip,
        &[
            ("model.onnx", b"benign model weights" as &[u8]),
            ("nested/config.json", b"{}" as &[u8]),
        ],
    )
    .expect("Failed to create benign zip archive");
    let extract_dir = dir.path().join("benign_extract");
    std::fs::create_dir_all(&extract_dir).unwrap();
    ModelManager::do_extract(&benign_zip, "zip", &extract_dir)
        .expect("a benign zip archive MUST extract successfully");
    assert_eq!(
        std::fs::read(extract_dir.join("model.onnx")).unwrap(),
        b"benign model weights",
        "benign archive content must be written verbatim"
    );
    assert_eq!(
        std::fs::read(extract_dir.join("nested/config.json")).unwrap(),
        b"{}",
        "benign nested entries must be extracted"
    );
}

/// PURPOSE:  A tar.gz archive whose entry escapes the destination directory
///           must be rejected and must write nothing; a Tar-Slip write
///           overwrites arbitrary files on the user's disk.
/// SCENARIO: Extract a tar.gz containing `../../evil.txt` through the
///           production `do_extract` guard and, as a positive control, extract
///           a benign tar.gz.
/// ASSERTS:  The malicious archive errors with the `Tar-Slip` guard and
///           writes nothing; the benign archive extracts its entries verbatim.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Remove the traversal check in `ModelManager::do_extract` — the
///           rejection assertion would fail.
#[test]
fn tar_archive_with_a_traversal_path_is_rejected() {
    let _guard = TempPathsGuard::new();
    let dir = tempdir().expect("Failed to create tempdir");

    // Malicious: entry path escapes via parent-directory traversal.
    let evil_tar = dir.path().join("evil.tar.gz");
    let malicious_payload: &[u8] = b"malicious content";
    let evil_entries: &[(&str, &[u8])] = &[("../../evil.txt", malicious_payload)];
    create_test_tar_gz_archive(&evil_tar, evil_entries)
        .expect("Failed to create malicious tar.gz archive");
    assert_traversal_rejected(&evil_tar, "tar.gz", "Tar-Slip");

    // POSITIVE CONTROL: a benign archive must still extract successfully.
    let benign_tar = dir.path().join("benign.tar.gz");
    create_test_tar_gz_archive(
        &benign_tar,
        &[
            ("model.onnx", b"benign model weights" as &[u8]),
            ("nested/config.json", b"{}" as &[u8]),
        ],
    )
    .expect("Failed to create benign tar.gz archive");
    let extract_dir = dir.path().join("benign_extract");
    std::fs::create_dir_all(&extract_dir).unwrap();
    ModelManager::do_extract(&benign_tar, "tar.gz", &extract_dir)
        .expect("a benign tar.gz archive MUST extract successfully");
    assert_eq!(
        std::fs::read(extract_dir.join("model.onnx")).unwrap(),
        b"benign model weights",
        "benign archive content must be written verbatim"
    );
    assert_eq!(
        std::fs::read(extract_dir.join("nested/config.json")).unwrap(),
        b"{}",
        "benign nested entries must be extracted"
    );
}

