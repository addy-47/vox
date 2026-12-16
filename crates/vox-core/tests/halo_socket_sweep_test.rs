//! ============================================================================
//! halo_socket_sweep_test.rs — stale-socket sweep exemptions (b96d9d0aa)
//! ============================================================================
//! Category  : Component (VoxPaths public API)
//! Component : utils/paths.rs (sweep_stale_sockets, HALO_SOCKET_FILENAME)
//! Binary    : halo_socket_sweep_test
//! Prereqs   : none (unix socket bind in a temp runtime dir)
//! Run       : cargo nextest run --test halo_socket_sweep_test --release --test-threads=1
//! ============================================================================

#![cfg(unix)]

use std::{
    fs,
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
};

use vox_core::utils::paths::{HostPathsConfig, VoxPaths, HALO_SOCKET_FILENAME};

/// PURPOSE:  A sweep that unlinks halo.sock kills the live GNOME pill
///           listener the shell binds after boot (the b96d9d0aa boot-order
///           defect), leaving dictation feedback with no surface.
/// SCENARIO: Bind a real listener at <runtime>/halo.sock, drop stale vox.sock
///           and other.sock files plus a legacy root vox.sock and a non-socket
///           file into the same dirs, then run sweep_stale_sockets().
/// ASSERTS:  halo.sock still exists and still accepts connections after the
///           sweep; the stale .sock files and the legacy root vox.sock are
///           gone; the non-socket file survives.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Delete the HALO_SOCKET_FILENAME exemption in sweep_stale_sockets.
// SCENE:    Boot-time stale-socket sweep must not unlink the live halo.sock
// SEAM:     VoxPaths::sweep_stale_sockets -> filesystem state in runtime dir
// ASSERTS:  halo.sock connectable after sweep; other *.sock removed; keep.txt kept
// MUTANT:   Remove the `path.file_name() == HALO_SOCKET_FILENAME` continue in paths.rs
#[test]
fn sweep_stale_sockets_exempts_live_halo_listener_and_removes_stale_sockets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let runtime_dir = root.join("run");
    fs::create_dir_all(&runtime_dir).expect("runtime dir");

    let paths = VoxPaths::resolve(HostPathsConfig {
        root: root.clone(),
        runtime_dir: Some(runtime_dir.clone()),
    });

    let halo_path = runtime_dir.join(HALO_SOCKET_FILENAME);
    let _listener = UnixListener::bind(&halo_path).expect("bind halo.sock");

    let stale_runtime = runtime_dir.join("vox.sock");
    let other_stale = runtime_dir.join("other.sock");
    let keep_file = runtime_dir.join("keep.txt");
    let legacy_root_sock = root.join("vox.sock");
    for file in [&stale_runtime, &other_stale, &keep_file, &legacy_root_sock] {
        fs::write(file, b"stale").expect("seed file");
    }

    paths.sweep_stale_sockets();

    assert!(
        halo_path.exists(),
        "sweep must not unlink halo.sock ({HALO_SOCKET_FILENAME})"
    );
    assert!(
        UnixStream::connect(&halo_path).is_ok(),
        "halo.sock listener must still accept connections after the sweep"
    );
    assert!(
        !stale_runtime.exists(),
        "sweep must remove stale runtime vox.sock"
    );
    assert!(!other_stale.exists(), "sweep must remove stale other.sock");
    assert!(
        !legacy_root_sock.exists(),
        "sweep must remove legacy root vox.sock"
    );
    assert!(keep_file.exists(), "sweep must not remove non-socket files");
    let _: PathBuf = halo_path;
}
