//! ============================================================================
//! tests/common/env_guard.rs — Host-facility guards for environment-bound tests
//! ============================================================================
//!
//! A test that needs a microphone, a speaker, or a live GNOME session must ask
//! first. Each guard returns `Result<(), String>`: `Ok` means the facility is
//! present and the test body runs unchanged (and can still fail); `Err` carries
//! the reason it is absent. [`skip_if_unavailable`] prints that reason and tells
//! the caller to stop.
//!
//! `#[ignore]` is not used for these: the testing standard reserves it for
//! cloud credentials and remote GPU hardware. A runtime guard keeps the test in
//! the default tier on a machine that has the facility.

use cpal::traits::{DeviceTrait, HostTrait};

/// Which display server the current shell can talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    X11,
    Wayland,
    None,
}

/// Detects the display server from the session environment.
pub fn display_server() -> DisplayServer {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        DisplayServer::Wayland
    } else if std::env::var_os("DISPLAY").is_some() {
        DisplayServer::X11
    } else {
        DisplayServer::None
    }
}

/// The default audio input (microphone) exists and exposes a config.
pub fn audio_input_available() -> Result<(), String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "no default audio input device".to_string())?;
    device
        .default_input_config()
        .map(|_| ())
        .map_err(|error| format!("default audio input device unusable: {error}"))
}

/// The default audio output (speaker) exists and exposes a config.
pub fn audio_output_available() -> Result<(), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
    device
        .default_output_config()
        .map(|_| ())
        .map_err(|error| format!("default audio output device unusable: {error}"))
}

/// A GNOME session that the extension provisioning code can actually reach:
/// a D-Bus session bus, a display server, and a runnable `gnome-shell`.
pub fn gnome_session_available() -> Result<(), String> {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return Err("no D-Bus session bus (DBUS_SESSION_BUS_ADDRESS unset)".to_string());
    }
    if display_server() == DisplayServer::None {
        return Err("no display server (WAYLAND_DISPLAY and DISPLAY unset)".to_string());
    }
    let output = std::process::Command::new("gnome-shell")
        .arg("--version")
        .output()
        .map_err(|error| format!("gnome-shell not runnable: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "gnome-shell --version exited with {}",
            output.status
        ));
    }
    Ok(())
}

/// Returns `true` when the caller must stop. The missing-facility reason is
/// printed so a skipped test is visible in the captured output.
pub fn skip_if_unavailable(check: Result<(), String>) -> bool {
    match check {
        Ok(()) => false,
        Err(reason) => {
            eprintln!("[SKIP] {reason}");
            true
        }
    }
}
