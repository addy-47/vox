#[cfg(desktop)]
use tauri::{AppHandle, Runtime};
#[cfg(desktop)]
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio::sync::mpsc::UnboundedSender;

use vox_core::core::{
    error::DictationError,
    events::{HotkeyAction, HotkeyDriver},
};

/// Tauri shell implementation of the core `HotkeyDriver` host port
/// (desktop). Wraps `tauri-plugin-global-shortcut` registration; the
/// registration body is today's `register_global_hotkey` verbatim,
/// including unregister-all-before-bind semantics and error mapping.
#[cfg(desktop)]
pub struct TauriHotkeyDriver<R: Runtime> {
    app: AppHandle<R>,
}

#[cfg(desktop)]
impl<R: Runtime> TauriHotkeyDriver<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

#[cfg(desktop)]
impl<R: Runtime> HotkeyDriver for TauriHotkeyDriver<R> {
    fn register(
        &self,
        shortcut_str: &str,
        hotkey_tx: UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        if let Err(e) = self.app.global_shortcut().unregister_all() {
            log::warn!(
                "[Dictation::Trace] Failed to unregister previous shortcuts: {:?}",
                e
            );
        }

        let shortcut: Shortcut = shortcut_str.parse().map_err(|e| {
            log::error!(
                "[Dictation::Trace] Failed to parse hotkey string '{}': {:?}",
                shortcut_str,
                e
            );
            DictationError::HotkeyRegistrationFailed {
                message: format!("Invalid shortcut string: {:?}", e),
            }
        })?;

        let shortcut_clone = shortcut_str.to_string();

        let res = self
            .app
            .global_shortcut()
            .on_shortcut(shortcut, move |_app, _sc, event| match event.state() {
                ShortcutState::Pressed => {
                    log::info!(
                        "[Dictation::Trace] OS Global Shortcut Pressed: '{}'",
                        shortcut_clone
                    );
                    if let Err(e) = hotkey_tx.send(HotkeyAction::Press) {
                        log::warn!("[Dictation::Trace] Failed to queue Press action: {}", e);
                    }
                }
                ShortcutState::Released => {
                    log::info!(
                        "[Dictation::Trace] OS Global Shortcut Released: '{}'",
                        shortcut_clone
                    );
                    if let Err(e) = hotkey_tx.send(HotkeyAction::Release) {
                        log::warn!("[Dictation::Trace] Failed to queue Release action: {}", e);
                    }
                }
            });

        if let Err(e) = res {
            log::error!(
                "[Dictation::Trace] Failed to register global shortcut '{}': {:?}",
                shortcut_str,
                e
            );
            return Err(DictationError::HotkeyRegistrationFailed {
                message: format!("Failed to register shortcut '{}': {:?}", shortcut_str, e),
            });
        }

        log::info!(
            "[Dictation::Trace] Successfully registered global shortcut '{}' with press/release hooks.",
            shortcut_str
        );
        Ok(())
    }
}

/// Non-desktop no-op driver. Registration does not exist on Android
/// today and is not invented here; the `vox.sock` listener path is
/// unaffected (it is desktop-gated in the caller).
#[cfg(not(desktop))]
pub struct NoopHotkeyDriver;

#[cfg(not(desktop))]
impl HotkeyDriver for NoopHotkeyDriver {
    fn register(
        &self,
        _shortcut_str: &str,
        _hotkey_tx: UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        Ok(())
    }
}
