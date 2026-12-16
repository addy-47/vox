//! Per-user provisioning and status for the bundled GNOME Shell pill
//! extension.
//!
//! The extension bundle ships in Tauri resources and is swapped into
//! `$XDG_DATA_HOME/gnome-shell/extensions/<uuid>/` by remove-then-rename
//! (staging outside the scan dir; the swap is not atomic), then enabled via
//! `gsettings`. GNOME Shell scans local extension directories only at
//! session startup, so a first install reports `PendingRestart` until one
//! logout/login; the extension writes an active marker on load, and the
//! status probe reports `Active` only when the marker exists AND the
//! bridge has a live `halo.sock` connection. The extension is a Shell JS
//! module, never a Vox sidecar (RULE-SIDECAR-12).

#[cfg(desktop)]
mod desktop {
    use std::{
        path::{Path, PathBuf},
        process::Command,
    };

    use serde::Serialize;

    /// Bundled extension UUID (also the key in `metadata.json`).
    pub const GNOME_EXTENSION_UUID: &str = "vox-halo@addy-47.github.io";

    /// Serializes concurrent `ensure_installed` calls so two installs
    /// cannot interleave staging removal/copy/rename.
    static INSTALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Canonical pill status returned to the frontend (camelCase wire shape).
    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DictationPillStatusDto {
        pub surface: String,
        pub gnome_status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub gnome_error: Option<String>,
    }

    fn data_home() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg);
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(".local/share")
    }

    fn extensions_dir() -> PathBuf {
        data_home()
            .join("gnome-shell/extensions")
            .join(GNOME_EXTENSION_UUID)
    }

    fn marker_path() -> PathBuf {
        data_home().join("vox-halo/active")
    }

    fn is_gnome_wayland() -> bool {
        let wayland = std::env::var("XDG_SESSION_TYPE")
            .map(|value| value.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false);
        let gnome = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|token| token.trim().eq_ignore_ascii_case("gnome"));
        wayland && gnome
    }

    fn shell_major_version() -> Option<u32> {
        let output = Command::new("gnome-shell").arg("--version").output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        for token in text.split_whitespace() {
            if token.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return token.split('.').next()?.parse::<u32>().ok();
            }
        }
        None
    }

    fn shell_supported() -> Result<(), String> {
        match shell_major_version() {
            Some(major) if (46..=49).contains(&major) => Ok(()),
            Some(major) => Err(format!(
                "GNOME Shell {major} is not supported (46-49 supported)"
            )),
            None => Err("could not determine the GNOME Shell version".to_string()),
        }
    }

    /// Reads the enabled-extension UUID list. Any command failure is an
    /// error: callers must never treat a failed read as an empty list
    /// (that would clobber the user's enabled set on the next write).
    fn enabled_extensions() -> Result<Vec<String>, String> {
        let output = Command::new("gsettings")
            .args(["get", "org.gnome.shell", "enabled-extensions"])
            .output()
            .map_err(|e| format!("failed to run gsettings: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "gsettings get enabled-extensions failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let trimmed = text.trim();
        // A successful exit with unparseable output is an error, never an
        // empty list: writing back an empty set would clobber the user's
        // enabled extensions. `[]` is the one legitimate empty list.
        let inner = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .ok_or_else(|| {
                format!("unparseable enabled-extensions output: {trimmed:?}")
            })?;
        if inner.trim().is_empty() {
            return Ok(Vec::new());
        }
        if inner.matches('\'').count() % 2 != 0 {
            return Err(format!(
                "unparseable enabled-extensions output: {trimmed:?}"
            ));
        }
        Ok(inner
            .split('\'')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect())
    }

    fn set_enabled_extensions(list: &[String]) -> Result<(), String> {
        let joined = list
            .iter()
            .map(|uuid| format!("'{uuid}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let value = format!("[{joined}]");
        let status = Command::new("gsettings")
            .args([
                "set",
                "org.gnome.shell",
                "enabled-extensions",
                value.as_str(),
            ])
            .status()
            .map_err(|e| format!("failed to run gsettings: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err("gsettings rejected the enabled-extensions value".to_string())
        }
    }

    fn dto(surface: &str, status: &str, error: Option<String>) -> DictationPillStatusDto {
        DictationPillStatusDto {
            surface: surface.to_string(),
            gnome_status: status.to_string(),
            gnome_error: error,
        }
    }

    /// Reports the canonical extension status for the resolved surface.
    /// `pill_connected` is the live `halo.sock` bridge connection state:
    /// `Active` requires both the extension's active marker and a live
    /// connection; a marker without a connection reports
    /// `PendingRestart` (the extension may be loaded in a stale session
    /// whose socket this process does not serve, or not loaded at all).
    pub fn status(surface: &str, pill_connected: bool) -> DictationPillStatusDto {
        if !is_gnome_wayland() {
            return dto(surface, "not_gnome_wayland", None);
        }
        if shell_supported().is_err() {
            return dto(surface, "unsupported_shell", None);
        }
        let installed = extensions_dir().join("metadata.json").exists();
        if !installed {
            return dto(surface, "not_installed", None);
        }
        let enabled = match enabled_extensions() {
            Ok(list) => list.iter().any(|uuid| uuid == GNOME_EXTENSION_UUID),
            Err(error) => return dto(surface, "error", Some(error)),
        };
        if !enabled {
            return dto(surface, "installed_disabled", None);
        }
        if marker_path().exists() && pill_connected {
            return dto(surface, "active", None);
        }
        dto(surface, "pending_restart", None)
    }

    /// Installs (or refreshes) the bundle and enables it. The bundle is
    /// staged outside the extensions scan dir and swapped in by
    /// remove-then-rename (not atomic). Idempotent: safe to call on every
    /// GNOME Wayland GUI boot and from the Settings repair action; calls
    /// are serialized. First install lands in `PendingRestart`.
    pub fn ensure_installed(
        surface: &str,
        resource_dir: &Path,
        pill_connected: bool,
    ) -> DictationPillStatusDto {
        let _install_guard = INSTALL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !is_gnome_wayland() {
            return status(surface, pill_connected);
        }
        if let Err(error) = shell_supported() {
            return dto(surface, "unsupported_shell", Some(error));
        }
        match install_bundle(resource_dir).and_then(|()| enable_extension()) {
            Ok(()) => status(surface, pill_connected),
            Err(error) => dto(surface, "error", Some(error)),
        }
    }

    /// True when every bundled file already matches the installed copy.
    /// Boot-time provisioning must not churn the install (or clear the
    /// active marker) when the bundle is unchanged.
    fn bundle_matches(src_dir: &Path, dest: &Path) -> bool {
        ["metadata.json", "extension.js", "stylesheet.css"]
            .iter()
            .all(|file| {
                match (
                    std::fs::read(src_dir.join(file)),
                    std::fs::read(dest.join(file)),
                ) {
                    (Ok(bundled), Ok(installed)) => bundled == installed,
                    _ => false,
                }
            })
    }

    fn resolve_bundle_dir(resource_dir: &Path) -> Option<PathBuf> {
        let candidates = [
            resource_dir.join("vox-halo"),
            resource_dir.join("resources/vox-halo"),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/vox-halo"),
        ];
        candidates
            .into_iter()
            .find(|dir| dir.join("metadata.json").exists())
    }

    fn install_bundle(resource_dir: &Path) -> Result<(), String> {
        let src_dir = resolve_bundle_dir(resource_dir).ok_or_else(|| {
            format!(
                "bundled extension dir missing under {}",
                resource_dir.display()
            )
        })?;
        let dest = extensions_dir();
        // Stage OUTSIDE the extensions directory: GNOME Shell scans every
        // entry under extensions/ at startup, so an in-tree staging dir
        // surfaces as a phantom broken extension. The staging dir is a
        // sibling of extensions/ (same filesystem); activation below is
        // remove-then-rename, not atomic. Stale staging from an
        // interrupted install is cleaned at install start.
        let staging = dest
            .parent()
            .and_then(|extensions| extensions.parent())
            .map(|shell_dir| shell_dir.join(".vox-halo-staging"))
            .ok_or_else(|| "extension dest has no grandparent dir".to_string())?;
        if let Err(e) = std::fs::remove_dir_all(&staging) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!(
                    "[Halo::GNOME] Failed to clear stale extension staging dir {}: {e}",
                    staging.display()
                );
            }
        }
        // Legacy in-tree staging dir from the pre-fix layout; remove so
        // the shell stops reporting a phantom load error.
        let legacy_staging = dest.with_extension("vox-halo-tmp");
        if let Err(e) = std::fs::remove_dir_all(&legacy_staging) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!(
                    "[Halo::GNOME] Failed to remove legacy extension staging dir {}: {e}",
                    legacy_staging.display()
                );
            }
        }
        if bundle_matches(&src_dir, &dest) {
            log::debug!("[Halo::GNOME] Bundled extension already current; keeping install");
            return Ok(());
        }
        std::fs::create_dir_all(&staging)
            .map_err(|e| format!("failed to create extension staging dir: {e}"))?;
        for file in ["metadata.json", "extension.js", "stylesheet.css"] {
            let from = src_dir.join(file);
            if !from.exists() {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(format!(
                    "bundled extension file missing: {}",
                    from.display()
                ));
            }
            std::fs::copy(&from, staging.join(file))
                .map_err(|e| format!("failed to copy {file}: {e}"))?;
        }
        if dest.exists() {
            std::fs::remove_dir_all(&dest)
                .map_err(|e| format!("failed to remove previous extension dir: {e}"))?;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create extensions dir: {e}"))?;
        }
        std::fs::rename(&staging, &dest)
            .map_err(|e| format!("failed to activate extension dir: {e}"))?;
        // A fresh bundle is not loaded into the running shell yet.
        let _ = std::fs::remove_file(marker_path());
        Ok(())
    }

    fn enable_extension() -> Result<(), String> {
        // Propagate read failures: never write on a failed parse, or a
        // transient gsettings error would clobber the enabled set.
        let mut list = enabled_extensions()?;
        if !list.iter().any(|uuid| uuid == GNOME_EXTENSION_UUID) {
            list.push(GNOME_EXTENSION_UUID.to_string());
            set_enabled_extensions(&list)?;
        }
        Ok(())
    }
}

#[cfg(desktop)]
pub use desktop::*;

#[cfg(not(desktop))]
mod stub {
    use std::path::Path;

    use serde::Serialize;

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DictationPillStatusDto {
        pub surface: String,
        pub gnome_status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub gnome_error: Option<String>,
    }

    pub fn status(surface: &str, _pill_connected: bool) -> DictationPillStatusDto {
        DictationPillStatusDto {
            surface: surface.to_string(),
            gnome_status: "not_gnome_wayland".to_string(),
            gnome_error: None,
        }
    }

    pub fn ensure_installed(
        surface: &str,
        _resource_dir: &Path,
        pill_connected: bool,
    ) -> DictationPillStatusDto {
        status(surface, pill_connected)
    }
}

#[cfg(not(desktop))]
pub use stub::*;
