//! ============================================================================
//! model_manager_test.rs — model downloads are verified, resumed safely, archive-extracted without path traversal, and cleaned up on removal
//! ============================================================================
//! Category  : Integration (Seam 17 — model setup)
//! Component : src/setup/model_manager.rs, src/setup/manager_ops.rs, src/setup/manifest.rs
//! Binary    : model_manager_test
//! Prereqs   : none (temporary model directory and in-process HTTP origin per test)
//! Run       : cargo nextest run --test model_manager_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "model_manager_test/archive_safety.rs"]
mod archive_safety;
#[path = "model_manager_test/download_resume.rs"]
mod download_resume;
#[path = "model_manager_test/transfer_failures.rs"]
mod transfer_failures;
#[path = "model_manager_test/verification_removal.rs"]
mod verification_removal;

use std::{
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};

use common::{
    archive::{
        compute_sha256, create_synthetic_model_entry, create_test_tar_gz_archive,
        create_test_zip_archive,
    },
    http_server::{ServeConfig, TestHttpServer},
    paths::TempPathsGuard,
};
use tempfile::tempdir;
use vox_core::setup::{
    manager_ops::{delete_model_file, is_model_file_present},
    manifest::VerifiedMarker,
    model_manager::{ModelManager, ModelSetupStatus, ModelStatusEmitter, SetupStep},
};

// ============================================================================
// Archive extraction guards
// ============================================================================

/// Extracts `archive_path` via the production guard and asserts a traversal rejection.
fn assert_traversal_rejected(archive_path: &std::path::Path, archive_type: &str, guard: &str) {
    let dir = tempdir().expect("Failed to create tempdir");
    let base_dir = dir.path();
    let extract_dir = base_dir.join("extract");
    std::fs::create_dir_all(&extract_dir).unwrap();

    let res = ModelManager::do_extract(archive_path, archive_type, &extract_dir);
    let err = res.expect_err("do_extract MUST reject an archive containing a traversal path");

    assert!(
        err.to_string().contains(guard),
        "do_extract must report the {} guard, got: {}",
        guard,
        err
    );
    assert!(
        !base_dir.join("evil.txt").exists(),
        "{}: no file may be written OUTSIDE extract_dir",
        guard
    );
    assert!(
        !extract_dir.join("evil.txt").exists(),
        "{}: the traversal entry must not be extracted at all",
        guard
    );
    assert!(
        !base_dir.join("../../evil.txt").exists(),
        "{}: no file may escape the tempdir root",
        guard
    );
}

// ============================================================================
// Resumable transfer fixtures
// ============================================================================

/// Every network-bearing test is wrapped in this (testing-style-guide.md §5.4).
const NET_TIMEOUT: Duration = Duration::from_secs(30);

const MODEL_ID: &str = "resumable_model";
const MODEL_REL_PATH: &str = "resumable/model.bin";
const PAYLOAD_LEN: usize = 4096;
const PREFIX_LEN: usize = 1024;

/// Non-uniform, non-periodic-in-a-short-cycle payload so that a prefix, a
/// duplicated body, or an off-by-one splice is always visible in the bytes.
fn resumable_payload() -> Vec<u8> {
    (0..PAYLOAD_LEN)
        .map(|i| ((i * 7 + i / 13) % 251) as u8)
        .collect()
}

fn tmp_path_for(models_dir: &std::path::Path) -> std::path::PathBuf {
    models_dir.join(MODEL_REL_PATH).with_extension("tmp")
}

fn verified_path_for(models_dir: &std::path::Path) -> std::path::PathBuf {
    models_dir.join(MODEL_REL_PATH).with_extension("verified")
}

/// Pre-seeds the `.tmp` that a previous interrupted run would have left behind.
fn seed_partial_tmp(models_dir: &std::path::Path, payload: &[u8], len: usize) {
    let tmp = tmp_path_for(models_dir);
    std::fs::create_dir_all(tmp.parent().unwrap()).unwrap();
    std::fs::write(&tmp, &payload[..len]).unwrap();
}

