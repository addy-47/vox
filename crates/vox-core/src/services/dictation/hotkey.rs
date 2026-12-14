use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;

use crate::{
    core::{
        engine::start_audio_engine,
        error::DictationError,
        events::{HotkeyDriver, TrayWindowAction, VoxEvent},
        state::{AppState, InteractionOwner, InteractionState},
    },
    pipeline::dictation::DictationInteractionMode,
    services::notifications::lifecycle,
};

pub use crate::core::events::HotkeyAction;

/// Spawns the async dictation hotkey listener loop and registers global
/// shortcut with OS. Returns the action sender handed to the driver so
/// the control server can feed the same channel (RULE-CLI-05).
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
        let mut last_trigger_instant: Option<std::time::Instant> = None;
        let mut listening_start_instant: Option<std::time::Instant> = None;
        while let Some(action) = rx.recv().await {
            let (dictation_enabled, is_ptt) = state
                .settings
                .read()
                .map(|s| {
                    (
                        s.dictation.enabled,
                        s.dictation.interaction_mode == DictationInteractionMode::Ptt,
                    )
                })
                .unwrap_or((false, true));

            if !dictation_enabled || !is_ptt {
                log::debug!(
                    "[Dictation] Hotkey action ignored: dictation enabled={}, is_ptt={}",
                    dictation_enabled,
                    is_ptt
                );
                continue;
            }

            if state.remote_manager.state()
                == crate::services::remote::session::RemoteLinkState::Connected
            {
                log::info!("[Dictation] Ignored global hotkey while remote controller is Connected (Spec §11)");
                continue;
            }

            let effective_action = match action {
                HotkeyAction::Toggle => {
                    let now = std::time::Instant::now();
                    if let Some(prev) = last_trigger_instant {
                        if now.duration_since(prev) < std::time::Duration::from_millis(300) {
                            log::debug!(
                                "[Dictation] Throttling rapid hotkey trigger (elapsed: {:?})",
                                prev.elapsed()
                            );
                            continue;
                        }
                    }
                    last_trigger_instant = Some(now);

                    let cur_state = state.pipeline.dictation_state();
                    if cur_state == InteractionState::Listening {
                        if let Some(start) = listening_start_instant {
                            if now.duration_since(start) < std::time::Duration::from_millis(600) {
                                log::debug!("[Dictation] Ignoring toggle within 600ms of start (compositor auto-repeat guard)");
                                continue;
                            }
                        }
                        log::info!(
                            "[Dictation] Toggle hotkey -> Stopping dictation (turn finalized)"
                        );
                        listening_start_instant = None;
                        state
                            .pipeline
                            .dictation_session_end_pending
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        HotkeyAction::Release
                    } else if cur_state == InteractionState::Thinking {
                        // Utterance is transcribing: end the session when
                        // it completes instead of opening a new one.
                        log::info!(
                            "[Dictation] Toggle hotkey while transcribing -> session ends at utterance completion"
                        );
                        state
                            .pipeline
                            .dictation_session_end_pending
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        continue;
                    } else {
                        log::info!("[Dictation] Toggle hotkey -> Starting dictation");
                        listening_start_instant = Some(now);
                        let notify_settings = Arc::clone(&state.settings);
                        let notify_event_sink = Arc::clone(&state.event_sink);
                        let notify_alert_sink = Arc::clone(&state.alert_sink);
                        let notify_db = state.db.clone();
                        runtime_handle.spawn(async move {
                            lifecycle::dictation_listening(
                                &notify_settings,
                                &notify_event_sink,
                                &notify_alert_sink,
                                &notify_db,
                            )
                            .await;
                        });
                        HotkeyAction::Press
                    }
                }
                other => other,
            };

            // On-demand engine launch if inactive (zero-idle-RAM recovery)
            let mut event_tx_opt = state.event_tx.lock().clone();
            if event_tx_opt.is_none() && effective_action == HotkeyAction::Press {
                log::info!(
                    "[Dictation] Audio engine inactive on hotkey press. Booting on-demand..."
                );
                if let Err(e) = start_audio_engine(&state).await {
                    log::error!("[Dictation] On-demand engine launch failed: {}", e);
                    continue;
                }
                event_tx_opt = state.event_tx.lock().clone();
            }

            if let Some(event_tx) = event_tx_opt {
                match effective_action {
                    HotkeyAction::Press => {
                        // Session feedback is always-on in every output
                        // mode (RULE-DICT-05 separation).
                        state
                            .event_sink
                            .tray_window_action(TrayWindowAction::ShowAndNotify);

                        log::debug!("[Dictation::Trace] Dispatched VoxEvent::PttStart to central pipeline router");
                        if let Err(e) = event_tx.send(VoxEvent::PttStart {
                            owner: InteractionOwner::Dictation,
                        }) {
                            log::error!(
                                "[Dictation::Trace] Failed to send VoxEvent::PttStart: {}",
                                e
                            );
                        }
                    }
                    HotkeyAction::Release => {
                        state
                            .pipeline
                            .dictation_session_end_pending
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        log::debug!("[Dictation::Trace] Dispatched VoxEvent::PttStop to central pipeline router");
                        if let Err(e) = event_tx.send(VoxEvent::PttStop {
                            owner: InteractionOwner::Dictation,
                        }) {
                            log::error!(
                                "[Dictation::Trace] Failed to send VoxEvent::PttStop: {}",
                                e
                            );
                        }
                    }
                    HotkeyAction::Toggle => unreachable!(),
                }
            } else {
                log::warn!(
                    "[Dictation] Event router is not active; dropped hotkey event {:?}",
                    action
                );
            }
        }
    });

    hotkey_driver.register(shortcut_str, tx.clone())?;
    Ok(tx)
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
