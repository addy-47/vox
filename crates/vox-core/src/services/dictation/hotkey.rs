use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;

use crate::core::{
    engine::start_audio_engine,
    error::DictationError,
    events::{HotkeyDriver, VoxEvent},
    state::{AppState, InteractionOwner, InteractionState},
};

pub use crate::core::events::HotkeyAction;

/// Minimum spacing between toggle triggers (compositor double-fire guard).
const TOGGLE_THROTTLE_MS: u64 = 300;

/// Spawns the async dictation hotkey listener loop and registers global
/// shortcut with OS. Returns the action sender handed to the driver so
/// the control server can feed the same channel (RULE-CLI-05).
///
/// The listener only forwards discrete `PttStart`/`PttStop`/`PttToggle`
/// events; all state resolution (toggle, gating, feedback) lives in
/// `vox-router`.
pub fn init_dictation_hotkey_listener(
    state: Arc<AppState>,
    shortcut_str: &str,
    runtime_handle: tokio::runtime::Handle,
    hotkey_driver: Arc<dyn HotkeyDriver>,
) -> Result<UnboundedSender<HotkeyAction>, DictationError> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<HotkeyAction>();

    #[cfg(target_os = "linux")]
    {
        init_linux_wayland_hotkey_daemon(shortcut_str, &state.paths);
    }

    runtime_handle.clone().spawn(async move {
        let mut last_toggle_instant: Option<std::time::Instant> = None;
        while let Some(action) = rx.recv().await {
            if action == HotkeyAction::Toggle {
                let now = std::time::Instant::now();
                if let Some(prev) = last_toggle_instant {
                    if now.duration_since(prev)
                        < std::time::Duration::from_millis(TOGGLE_THROTTLE_MS)
                    {
                        log::debug!("[Dictation] Throttling rapid toggle trigger");
                        continue;
                    }
                }
                last_toggle_instant = Some(now);
            }

            // On-demand engine launch if inactive (zero-idle-RAM recovery):
            // only a press/toggle can open a session, and only from Ready.
            let mut event_tx_opt = state.event_tx.lock().clone();
            if event_tx_opt.is_none()
                && matches!(action, HotkeyAction::Press | HotkeyAction::Toggle)
                && state.pipeline.dictation_state() == InteractionState::Ready
            {
                log::info!(
                    "[Dictation] Audio engine inactive on hotkey trigger. Booting on-demand..."
                );
                if let Err(e) = start_audio_engine(&state).await {
                    log::error!("[Dictation] On-demand engine launch failed: {}", e);
                    continue;
                }
                event_tx_opt = state.event_tx.lock().clone();
            }

            let event = match action {
                HotkeyAction::Press => VoxEvent::PttStart {
                    owner: InteractionOwner::Dictation,
                },
                HotkeyAction::Release => VoxEvent::PttStop {
                    owner: InteractionOwner::Dictation,
                },
                HotkeyAction::Toggle => VoxEvent::PttToggle {
                    owner: InteractionOwner::Dictation,
                },
            };
            match event_tx_opt {
                Some(event_tx) => {
                    if let Err(e) = event_tx.send(event) {
                        log::error!("[Dictation::Trace] Failed to send hotkey event: {}", e);
                    }
                }
                None => {
                    log::warn!(
                        "[Dictation] Event router is not active; dropped hotkey event {:?}",
                        action
                    );
                }
            }
        }
    });

    // On GNOME Wayland the in-process global-shortcut registration is
    // dead: the media-keys binding registered above routes through
    // `vox-trigger` to the control server, which feeds this same
    // channel. Registering in-process there only adds a failing/no-op
    // grab. Every other platform keeps the existing registration.
    #[cfg(target_os = "linux")]
    let gnome_wayland_media_keys = is_gnome_wayland_session();
    #[cfg(not(target_os = "linux"))]
    let gnome_wayland_media_keys = false;
    if gnome_wayland_media_keys {
        log::info!(
            "[Dictation::Wayland] Skipping in-process global-shortcut registration; \
             GNOME media-keys binding via vox-trigger owns the shortcut"
        );
    } else {
        hotkey_driver.register(shortcut_str, tx.clone())?;
    }
    Ok(tx)
}

/// True on a GNOME-family Wayland session, where the media-keys binding
/// (see [`init_linux_wayland_hotkey_daemon`]) owns the dictation shortcut.
#[cfg(target_os = "linux")]
fn is_gnome_wayland_session() -> bool {
    let wayland = std::env::var("XDG_SESSION_TYPE")
        .map(|value| value.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    wayland && is_gnome_session()
}

/// Wayland has no in-process global-shortcut registration: the GNOME
/// binding points at the resolved `vox-trigger` binary, which speaks
/// JSON lines to the control server (RULE-CLI-06). No socket listener
/// or generated script lives here anymore (ZBC plaintext deletion).
#[cfg(target_os = "linux")]
fn init_linux_wayland_hotkey_daemon(shortcut_str: &str, paths: &crate::utils::paths::VoxPaths) {
    if is_gnome_session() {
        let trigger_path = crate::utils::paths::resolve_trigger_bin(paths);
        sync_gnome_media_key(shortcut_str, &trigger_path);
    }
}

#[cfg(target_os = "linux")]
fn is_gnome_session() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_lowercase();
    desktop.contains("gnome") || desktop.contains("ubuntu")
}

#[cfg(target_os = "linux")]
fn vox_shortcut_to_gnome(shortcut: &str) -> String {
    let mut mods = Vec::new();
    let mut key = String::new();

    for part in shortcut.split('+') {
        let trimmed = part.trim();
        match trimmed.to_lowercase().as_str() {
            "alt" | "option" => mods.push("<Alt>"),
            "ctrl" | "control" => mods.push("<Ctrl>"),
            "shift" => mods.push("<Shift>"),
            "super" | "command" | "cmd" | "win" | "meta" => mods.push("<Super>"),
            "space" => key = "space".to_string(),
            other => key = other.to_lowercase(),
        }
    }

    format!("{}{}", mods.join(""), key)
}

/// Shell-parseable GNOME binding command: the trigger binary plus its
/// `toggle` action. The path is single-quoted when it contains a space
/// or quote so the compositor shell parse cannot split it.
#[cfg(target_os = "linux")]
fn gnome_trigger_command(trigger_path: &std::path::Path) -> String {
    let raw = trigger_path.to_string_lossy();
    if raw.contains([' ', '\'', '"']) {
        format!("'{}' toggle", raw.replace('\'', "'\\''"))
    } else {
        format!("{raw} toggle")
    }
}

#[cfg(target_os = "linux")]
fn sync_gnome_media_key(shortcut_str: &str, trigger_path: &std::path::Path) {
    let gnome_binding = vox_shortcut_to_gnome(shortcut_str);
    let path = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/vox-dictation/";
    let schema = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
    let parent_schema = "org.gnome.settings-daemon.plugins.media-keys";

    log::info!(
        "[Dictation::Wayland] Registering GNOME media-key shortcut '{}' ({}) -> {:?}",
        shortcut_str,
        gnome_binding,
        trigger_path
    );

    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            &format!("{}:{}", schema, path),
            "name",
            "Vox Dictation",
        ])
        .output();

    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            &format!("{}:{}", schema, path),
            "command",
            &gnome_trigger_command(trigger_path),
        ])
        .output();

    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            &format!("{}:{}", schema, path),
            "binding",
            &gnome_binding,
        ])
        .output();

    if let Ok(output) = std::process::Command::new("gsettings")
        .args(["get", parent_schema, "custom-keybindings"])
        .output()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let trimmed = stdout.trim();
        if !trimmed.contains("vox-dictation") {
            let mut items: Vec<String> = Vec::new();
            for part in trimmed.split(',') {
                let cleaned = part.replace(['[', ']', '\'', ' '], "");
                if !cleaned.is_empty() && cleaned.starts_with('/') {
                    items.push(cleaned);
                }
            }
            items.push(path.to_string());
            let array_str = format!(
                "[{}]",
                items
                    .iter()
                    .map(|s| format!("'{}'", s))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let _ = std::process::Command::new("gsettings")
                .args(["set", parent_schema, "custom-keybindings", &array_str])
                .output();
            log::info!(
                "[Dictation::Wayland] Added vox-dictation to GNOME custom-keybindings array: {}",
                array_str
            );
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::Path;

    use super::gnome_trigger_command;

    #[test]
    fn plain_path_appends_toggle_action() {
        assert_eq!(
            gnome_trigger_command(Path::new("/run/bin/vox-trigger")),
            "/run/bin/vox-trigger toggle"
        );
    }

    #[test]
    fn spaced_path_is_single_quoted_with_toggle() {
        assert_eq!(
            gnome_trigger_command(Path::new("/my dir/vox-trigger")),
            "'/my dir/vox-trigger' toggle"
        );
    }
}
