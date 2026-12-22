//! halo_provisioning.rs — halo.sock bridge + GNOME provisioning seams,
//! folded as a submodule of the ipc_command_registration_test binary.
//! Binary    : ipc_command_registration_test
//! Prereqs   : Linux desktop cfg; GNOME Shell 46-49 on PATH for the status
//!             and staging subtests (explicit precondition assert).
//!             ensure_installed enables the extension via the real
//!             gsettings backend; the prior enabled-extensions value is
//!             saved under ENV_LOCK and restored on drop (incl. panic).

#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use vox_lib::gnome_extension::{ensure_installed, status, GNOME_EXTENSION_UUID};
#[cfg(target_os = "linux")]
use vox_lib::gnome_pill::{socket_path, PillBridge};

/// Serializes env-mutating subtests inside this binary even if the runner
/// is invoked with more than one test thread.
static ENV_LOCK: Mutex<()> = Mutex::new(());

const BUNDLE_FILES: [&str; 3] = ["metadata.json", "extension.js", "stylesheet.css"];

/// Restores the process env vars a subtest overwrites.
struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn new(vars: &[&'static str]) -> Self {
        Self {
            saved: vars.iter().map(|v| (*v, std::env::var(v).ok())).collect(),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (var, value) in &self.saved {
            match value {
                Some(value) => std::env::set_var(var, value),
                None => std::env::remove_var(var),
            }
        }
    }
}

/// Points the GNOME provisioning probes at a temp data home on a GNOME
/// Wayland session. Stands in for the desktop session env production reads.
fn gnome_env(data_home: &Path) -> EnvGuard {
    let guard = EnvGuard::new(&["XDG_DATA_HOME", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP"]);
    std::env::set_var("XDG_DATA_HOME", data_home);
    std::env::set_var("XDG_SESSION_TYPE", "wayland");
    std::env::set_var("XDG_CURRENT_DESKTOP", "GNOME");
    guard
}

/// Seeds a bundled-extension resource dir with the 3 bundle files.
/// Stands in for the packaged `resources/vox-halo/` tree.
fn seed_resource_dir(parent: &Path) -> PathBuf {
    let bundle = parent.join("vox-halo");
    fs::create_dir_all(&bundle).expect("bundle dir");
    for file in BUNDLE_FILES {
        fs::write(bundle.join(file), format!("bundle:{file}")).expect("bundle file");
    }
    parent.to_path_buf()
}

fn extensions_dir(data_home: &Path) -> PathBuf {
    data_home
        .join("gnome-shell/extensions")
        .join(GNOME_EXTENSION_UUID)
}

/// Saves the developer dconf `enabled-extensions` value and restores it on
/// drop (including panic unwind), so `ensure_installed`'s real
/// `gsettings set` does not permanently add the Vox UUID to the developer
/// host. Construct only while holding `ENV_LOCK` so the prior-value read
/// is serialized with the other gsettings-touching subtests.
/// `GSETTINGS_BACKEND=memory` is deliberately NOT used: verified that each
/// `gsettings` child process gets a fresh in-memory store (a `set` in one
/// child reads back as `@as []` in the next), so it cannot persist the
/// production write this seam must exercise.
struct EnabledExtensionsGuard {
    prior_value: String,
}

impl EnabledExtensionsGuard {
    fn new() -> Self {
        let output = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.shell", "enabled-extensions"])
            .output()
            .expect("gsettings get enabled-extensions must succeed to save prior value");
        assert!(
            output.status.success(),
            "gsettings get enabled-extensions failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Self {
            prior_value: String::from_utf8_lossy(&output.stdout).trim().to_string(),
        }
    }
}

impl Drop for EnabledExtensionsGuard {
    fn drop(&mut self) {
        let restored = std::process::Command::new("gsettings")
            .args([
                "set",
                "org.gnome.shell",
                "enabled-extensions",
                &self.prior_value,
            ])
            .status();
        if !matches!(restored, Ok(status) if status.success()) {
            eprintln!(
                "[halo-provisioning] FAILED to restore enabled-extensions to {:?}: {:?}",
                self.prior_value, restored
            );
        }
    }
}

/// PURPOSE:  When PillBridge::start cannot bind halo.sock, the GNOME pill has
///           no listener at all and dictation feedback silently vanishes; the
///           boot order also depends on the bind landing at the env-resolved
///           pathname the extension dials.
/// SCENARIO: Point VOX_HALO_SOCK at a temp runtime path, start the bridge,
///           then dial the socket as the extension would.
/// ASSERTS:  start() returns a bridge, socket_path() resolves to the temp
///           path, a UnixStream connects, and is_connected() turns true.
/// CLASS:    regression
/// REQUIRES: none beyond a temp dir
/// MUTANT:   In PillBridge::start, skip the UnixListener::bind (return the
///           bridge over an unbound listener path) so connect() is refused.
// SCENE:    The extension must reach a connectable halo.sock after boot bind
// SEAM:     PillBridge::start -> UnixStream::connect(socket_path())
// ASSERTS:  connect succeeds and is_connected() becomes true
// MUTANT:   Drop the UnixListener::bind call in PillBridge::start
#[cfg(target_os = "linux")]
#[test]
fn pill_bridge_start_binds_connectable_halo_socket() {
    let _serial = ENV_LOCK.lock().expect("env lock");
    let dir = tempfile::tempdir().expect("tempdir");
    let sock = dir.path().join("vox").join("halo.sock");
    let _guard = EnvGuard::new(&["VOX_HALO_SOCK"]);
    std::env::set_var("VOX_HALO_SOCK", &sock);

    let bridge = PillBridge::start().expect("PillBridge::start must bind halo.sock");
    assert_eq!(
        socket_path(),
        sock,
        "socket_path must resolve the VOX_HALO_SOCK override the extension dials"
    );

    let _stream = UnixStream::connect(&sock).expect("halo.sock must accept a connection");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !bridge.is_connected() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        bridge.is_connected(),
        "bridge must report connected once the extension client attaches"
    );
}

/// PURPOSE:  ensure_installed staging inside extensions/ makes GNOME Shell
///           load a phantom broken extension at startup (the pre-b96d9d0aa
///           layout), and a failed copy must never leave a half bundle.
/// SCENARIO: Seed a temp resource bundle, run ensure_installed against a
///           temp XDG_DATA_HOME on a GNOME Wayland session.
/// ASSERTS:  No staging or legacy tmp child exists under extensions/ (only
///           the UUID dir), the sibling staging dir is gone after the atomic
///           rename, all 3 bundle files landed with the seeded contents, and
///           the returned status is not an error.
/// CLASS:    regression
/// REQUIRES: GNOME Shell 46-49 on PATH; real gsettings backend
/// MUTANT:   Point the staging dir back inside extensions/ in install_bundle
// SCENE:    First-boot GNOME provisioning must leave no phantom extension
// SEAM:     ensure_installed -> extensions dir contents on disk
// ASSERTS:  extensions/ holds only the UUID dir; bundle files present and exact
// MUTANT:   Restore `dest.with_extension("vox-halo-tmp")` as the staging path
#[test]
fn ensure_installed_stages_outside_extensions_dir_and_lands_bundle() {
    let _serial = ENV_LOCK.lock().expect("env lock");
    if crate::env_guard::skip_if_unavailable(crate::env_guard::gnome_session_available()) {
        return;
    }
    // Precondition (single explicit assert, first in this subtest):
    // production refuses GNOME Shell outside 46-49, so fail legibly here
    // instead of misreading unsupported_shell mid-binary as a defect.
    let shell_version_output = std::process::Command::new("gnome-shell")
        .arg("--version")
        .output()
        .expect("precondition: gnome-shell must be on PATH (GNOME Shell 46-49 required)");
    let shell_version_text = String::from_utf8_lossy(&shell_version_output.stdout);
    let host_shell_major = shell_version_text
        .split_whitespace()
        .filter_map(|token| token.split('.').next())
        .find_map(|head| head.parse::<u32>().ok())
        .unwrap_or_else(|| {
            panic!("precondition: cannot parse GNOME Shell version (46-49 required) from {shell_version_text:?}")
        });
    assert!(
        (46..=49).contains(&host_shell_major),
        "precondition failed: host GNOME Shell {host_shell_major} is outside the required GNOME Shell 46-49 window"
    );
    // M4: capture prior dconf value under ENV_LOCK, restore on drop/panic.
    let _enabled_extensions_guard = EnabledExtensionsGuard::new();

    let dir = tempfile::tempdir().expect("tempdir");
    let data_home = dir.path().join("data-home");
    let resources = seed_resource_dir(&dir.path().join("resources"));
    let _guard = gnome_env(&data_home);

    let dto = ensure_installed("gnome_pill", &resources, false);
    assert_ne!(
        dto.gnome_status, "error",
        "ensure_installed must succeed against the seeded bundle: {dto:?}"
    );

    let dest = extensions_dir(&data_home);
    for file in BUNDLE_FILES {
        let installed = fs::read_to_string(dest.join(file))
            .unwrap_or_else(|e| panic!("{file} must install: {e}"));
        assert_eq!(
            installed,
            format!("bundle:{file}"),
            "{file} contents must match the bundle"
        );
    }

    let extensions_root = dest.parent().expect("extensions root");
    let children: Vec<String> = fs::read_dir(extensions_root)
        .expect("extensions root must exist")
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    assert_eq!(
        children,
        vec![GNOME_EXTENSION_UUID.to_string()],
        "extensions/ must hold only the installed UUID dir: no staging, no legacy tmp"
    );
    let shell_dir = extensions_root.parent().expect("gnome-shell dir");
    assert!(
        !shell_dir.join(".vox-halo-staging").exists(),
        "staging dir must be consumed by the atomic rename, not left behind"
    );
}

/// PURPOSE:  Reporting Active from the marker alone lies to the user after a
///           stale-session load: the extension looks alive while this
///           process serves no halo.sock connection (the b96d9d0aa defect).
/// SCENARIO: Install into a temp data home, write the extension's active
///           marker, then probe status with and without a live connection.
/// ASSERTS:  status(marker, pill_connected=false) is pending_restart and
///           status(marker, pill_connected=true) is active.
/// CLASS:    regression
/// REQUIRES: GNOME Shell 46-49 on PATH; real gsettings backend
/// MUTANT:   Drop the `&& pill_connected` conjunct from the marker check
// SCENE:    Active must mean marker AND live halo.sock connection
// SEAM:     gnome_extension::status(surface, pill_connected) -> gnome_status
// ASSERTS:  disconnected -> pending_restart; connected -> active
// MUTANT:   `if marker_path().exists()` without the pill_connected conjunct
#[test]
fn status_marker_without_connection_reports_pending_restart_not_active() {
    let _serial = ENV_LOCK.lock().expect("env lock");
    if crate::env_guard::skip_if_unavailable(crate::env_guard::gnome_session_available()) {
        return;
    }
    // Precondition (single explicit assert, first in this subtest):
    // production refuses GNOME Shell outside 46-49, so fail legibly here
    // instead of misreading unsupported_shell mid-binary as a defect.
    let shell_version_output = std::process::Command::new("gnome-shell")
        .arg("--version")
        .output()
        .expect("precondition: gnome-shell must be on PATH (GNOME Shell 46-49 required)");
    let shell_version_text = String::from_utf8_lossy(&shell_version_output.stdout);
    let host_shell_major = shell_version_text
        .split_whitespace()
        .filter_map(|token| token.split('.').next())
        .find_map(|head| head.parse::<u32>().ok())
        .unwrap_or_else(|| {
            panic!("precondition: cannot parse GNOME Shell version (46-49 required) from {shell_version_text:?}")
        });
    assert!(
        (46..=49).contains(&host_shell_major),
        "precondition failed: host GNOME Shell {host_shell_major} is outside the required GNOME Shell 46-49 window"
    );
    // M4: capture prior dconf value under ENV_LOCK, restore on drop/panic.
    let _enabled_extensions_guard = EnabledExtensionsGuard::new();

    let dir = tempfile::tempdir().expect("tempdir");
    let data_home = dir.path().join("data-home");
    let resources = seed_resource_dir(&dir.path().join("resources"));
    let _guard = gnome_env(&data_home);

    let installed = ensure_installed("gnome_pill", &resources, false);
    assert_ne!(
        installed.gnome_status, "error",
        "precondition install must succeed: {installed:?}"
    );

    let marker = data_home.join("vox-halo/active");
    fs::create_dir_all(marker.parent().expect("marker parent")).expect("marker dir");
    fs::write(&marker, b"loaded").expect("write active marker");

    let disconnected = status("gnome_pill", false);
    assert_eq!(
        disconnected.gnome_status, "pending_restart",
        "marker without a live halo.sock connection must not report active"
    );

    let connected = status("gnome_pill", true);
    assert_eq!(
        connected.gnome_status, "active",
        "marker plus a live halo.sock connection must report active"
    );
}
