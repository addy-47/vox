//! ============================================================================
//! host_lifecycle_test.rs — VoxRuntime host admission lifecycle seam
//! ============================================================================
//! Category  : Integration (Seam — VoxRuntime::boot admission, RULE-ARCH-10)
//! Component : core/runtime.rs (InstanceLock, profile/mode gates), utils/paths.rs
//! Binary    : host_lifecycle_test
//! Prereqs   : none (temp roots, mock ports, no models, no network listeners
//!             bind on the headless profile)
//! Run       : cargo nextest run -p vox-core --test host_lifecycle_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "host_lifecycle_test/halo_socket_sweep.rs"]
mod halo_socket_sweep;

use std::{path::PathBuf, sync::Arc};

use vox_core::{
    core::runtime::{BootError, HostMode, RuntimeProfile},
    utils::paths::{HostPathsConfig, VoxPaths},
};

use common::harness::{boot_runtime_test, TestPorts};

/// Fresh temp root with paths pinned via `from_app_data_dir` (own
/// `<root>/run` runtime dir; no env/XDG races between boots in one process).
fn temp_paths() -> (tempfile::TempDir, Arc<VoxPaths>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    (dir, Arc::new(paths))
}

/// PURPOSE:  A second Exclusive host on the same root must fail closed, or two
///           hosts fight over the pid lock, sockets, and DB on one machine.
/// SCENARIO: Boot Exclusive, then boot Exclusive again on the identical root
///           while the first runtime is still alive in this process.
/// ASSERTS:  The second boot returns `Err(BootError::ExclusiveLockHeld(pid))`
///           naming the shared pid path — the exact variant, not merely an error.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove the `InstanceLock::try_acquire` call from the
///           `HostMode::Exclusive` arm of `VoxRuntime::boot`.
#[tokio::test]
async fn second_exclusive_boot_same_root_fails_with_lock_held() {
    let (_dir, paths) = temp_paths();
    let ports = TestPorts::new();
    let first = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("first Exclusive boot must succeed");

    let ports2 = TestPorts::new();
    let second = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Exclusive,
        &ports2,
        Arc::clone(&paths),
    )
    .await;

    match second {
        Err(BootError::ExclusiveLockHeld(pid)) => {
            assert_eq!(pid, paths.pid, "lock-held error must name the pid file");
        }
        Err(other) => panic!("expected ExclusiveLockHeld, got Err({other})"),
        Ok(_) => panic!("second Exclusive boot must fail while the first is alive"),
    }

    drop(first);
}

/// PURPOSE:  A Client attaching beside a live Exclusive host must not disturb
///           the host's runtime-dir sockets or steal its lock, or coexistence
///           corrupts the running host.
/// SCENARIO: Boot Exclusive; plant a sentinel `.sock` file in the run dir;
///           boot Client on the same root; boot Exclusive a third time.
/// ASSERTS:  Client boot succeeds; the sentinel survives byte-identical; the
///           third boot still fails with `ExclusiveLockHeld`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Call `paths.sweep_stale_sockets()` in the `HostMode::Client` arm
///           of `VoxRuntime::boot` — the sentinel would be deleted.
#[tokio::test]
async fn client_boot_beside_live_exclusive_preserves_sentinel_and_lock() {
    let (_dir, paths) = temp_paths();
    let ports = TestPorts::new();
    let exclusive = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("Exclusive boot must succeed");

    let sentinel: PathBuf = paths.run.join("sentinel.sock");
    std::fs::write(&sentinel, b"sentinel-bytes").expect("plant sentinel socket file");

    let client_ports = TestPorts::new();
    let client = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Client,
        &client_ports,
        Arc::clone(&paths),
    )
    .await
    .expect("Client boot beside live Exclusive must succeed");

    assert_eq!(
        std::fs::read(&sentinel).expect("sentinel must survive Client boot"),
        b"sentinel-bytes",
        "Client boot must not sweep the Exclusive host's sockets"
    );

    let ports3 = TestPorts::new();
    let third = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Exclusive,
        &ports3,
        Arc::clone(&paths),
    )
    .await;
    match third {
        Err(BootError::ExclusiveLockHeld(pid)) => {
            assert_eq!(pid, paths.pid, "lock must still be held by the first boot");
        }
        Err(other) => panic!("expected ExclusiveLockHeld, got Err({other})"),
        Ok(_) => panic!("Exclusive lock must not be stealable by a Client boot"),
    }

    // Reverse declaration order: Client drops before Exclusive, both before
    // the temp root is deleted at scope end.
    drop(client);
    drop(exclusive);
}

/// PURPOSE:  The exclusive lock must be released when its runtime drops, or a
///           restarted host can never re-acquire its own machine.
/// SCENARIO: Boot Exclusive, drop the runtime inside a block, then boot
///           Exclusive again on the same root.
/// ASSERTS:  The fresh boot succeeds and its state resolves to the same root.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Leak the pid `File` in `InstanceLock::try_acquire`
///           (`std::mem::forget`) — the re-boot would fail with lock held.
#[tokio::test]
async fn exclusive_boot_succeeds_after_prior_runtime_dropped() {
    let (_dir, paths) = temp_paths();
    {
        let ports = TestPorts::new();
        let first = boot_runtime_test(
            RuntimeProfile::HeadlessTextAgent,
            HostMode::Exclusive,
            &ports,
            Arc::clone(&paths),
        )
        .await
        .expect("first Exclusive boot must succeed");
        assert!(
            paths.pid.exists(),
            "Exclusive boot must create the pid file"
        );
        drop(first);
    }

    let ports2 = TestPorts::new();
    let second = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Exclusive,
        &ports2,
        Arc::clone(&paths),
    )
    .await
    .expect("Exclusive re-boot after drop must succeed");
    assert_eq!(second.state().paths.root, paths.root);
}

/// PURPOSE:  The headless text profile must stay inert — an engine, hotkey
///           registration, or eager harness in a text-only host silently
///           loads voice surfaces the profile contract forbids.
/// SCENARIO: Boot HeadlessTextAgent + Client with mock ports on a temp root.
/// ASSERTS:  `state.engine` is `None`, the mock driver recorded zero
///           registrations, `state.harness` is `None` (lazy), and the Turso
///           DB file exists under the root (boot really opened it).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Register the dictation hotkey unconditionally in
///           `VoxRuntime::boot` regardless of profile/mode.
#[tokio::test]
async fn headless_client_boot_has_no_engine_hotkey_or_harness() {
    let (_dir, paths) = temp_paths();
    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::HeadlessTextAgent,
        HostMode::Client,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("HeadlessTextAgent + Client boot must succeed");

    let state = runtime.state();
    assert!(
        state.engine.lock().await.is_none(),
        "headless profile must not spawn an audio engine"
    );
    assert!(
        ports.hotkey_driver.registered.lock().is_empty(),
        "headless/client boot must record zero hotkey registrations"
    );
    assert!(
        state.harness.lock().is_none(),
        "harness must stay lazy (None) until first turn"
    );
    assert!(
        paths.db.is_file(),
        "boot must really open the Turso DB at {:?}",
        paths.db
    );
}
