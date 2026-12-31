use tauri::AppHandle;
use vox_core::core::error::VoxIpcError;

use crate::window_main::ensure_main_window;

#[cfg(desktop)]
mod desktop {
    use std::sync::{atomic::Ordering, Arc};

    use tauri::{AppHandle, Manager, State};
    use vox_core::core::{
        error::VoxIpcError,
        events::{IpcEvent, VoxEvent},
        state::{AppState, AppWindow, InteractionOwner, InteractionState},
    };

    use crate::{
        gnome_extension::DictationPillStatusDto,
        halo::{ensure_halo_window, position_halo_window},
    };

    /// Toggles the halo window visibility and updates the menu checkmark state (internal native menu callback).
    pub async fn toggle_halo_visibility_internal<R: tauri::Runtime>(app: AppHandle<R>) {
        let state: State<'_, Arc<AppState>> = app.state();
        let shell_state = app.state::<crate::ShellState>();

        let (setup_completed, dictation_enabled) = match state.settings.read() {
            Ok(s) => (s.system.setup_completed, s.dictation.enabled),
            Err(e) => {
                log::warn!("[Halo] Failed to acquire settings read lock: {}", e);
                return;
            }
        };
        if !setup_completed {
            log::warn!("[Halo] Blocked toggle_halo_visibility: Setup not completed.");
            return;
        }
        if !dictation_enabled {
            log::warn!("[Halo] Blocked toggle_halo_visibility: Dictation is disabled.");
            return;
        }

        let new_state = !state.hud_visible.load(Ordering::Relaxed);
        state.hud_visible.store(new_state, Ordering::Relaxed);

        if new_state {
            if crate::halo_surface::resolve() == crate::halo_surface::HaloSurface::GnomePill {
                if let Some(bridge) = &shell_state.pill_bridge {
                    bridge.show();
                }
            } else if let Ok(window) = ensure_halo_window(&app) {
                if let Err(e) = window.show() {
                    log::warn!("[Halo] Failed to show halo window: {}", e);
                }
                position_halo_window(&window).await;
                if let Err(e) = state.event_sink.emit(IpcEvent::ShowHalo) {
                    log::warn!("[Halo] Failed to emit show_halo: {}", e);
                }
            }
        } else if crate::halo_surface::resolve() == crate::halo_surface::HaloSurface::GnomePill {
            if let Some(bridge) = &shell_state.pill_bridge {
                bridge.hide();
            }
        } else if let Some(window) = app.get_webview_window("halo") {
            if let Err(e) = window.hide() {
                log::warn!("[Halo] Failed to hide halo window: {}", e);
            }
            if let Err(e) = state.event_sink.emit(IpcEvent::HideHalo) {
                log::warn!("[Halo] Failed to emit hide_halo: {}", e);
            }
        }

        // Clone the handle out and drop the lock before `set_checked`: that
        // call may dispatch synchronously to the GTK main thread, and holding
        // `hud_menu_item` across it deadlocks (AB-BA) against the
        // `WindowEvent::Destroyed` path on the GTK thread.
        let item = {
            let item_lock = shell_state.hud_menu_item.lock();
            item_lock.clone()
        };
        if let Some(item) = item {
            if let Err(e) = item.set_checked(new_state) {
                log::warn!("[Halo] Failed to set menu item checked state: {}", e);
            }
        }
    }

    async fn cancel_active_dictation_turn(state: &AppState) {
        let dict_state = state.pipeline.dictation_state();
        if matches!(
            dict_state,
            InteractionState::Listening | InteractionState::Thinking
        ) {
            let event_tx_opt = state.event_tx.lock().clone();
            if let Some(tx) = event_tx_opt {
                if let Err(e) = tx.send(VoxEvent::PttCancel {
                    owner: InteractionOwner::Dictation,
                }) {
                    log::warn!("[Halo] Failed to send VoxEvent::PttCancel: {}", e);
                }
            }
        }
    }

    /// Hide the halo overlay window and cancel active dictation turns.
    #[tauri::command]
    pub async fn hide_halo_window<R: tauri::Runtime>(app: AppHandle<R>) {
        let state: State<'_, Arc<AppState>> = app.state();
        let shell_state = app.state::<crate::ShellState>();
        let was_visible = state.hud_visible.swap(false, Ordering::Relaxed);
        if was_visible {
            log::info!("[Halo] Ending Halo user session (Halo window hidden).");
        }

        cancel_active_dictation_turn(&state).await;

        if let Some(window) = app.get_webview_window("halo") {
            if let Err(e) = window.hide() {
                log::warn!("[Halo] Failed to hide halo window: {}", e);
            }
        }
        if let Err(e) = state
            .event_sink
            .emit_to(AppWindow::Halo, IpcEvent::HideHalo)
        {
            log::warn!("[Halo] Failed to emit hide_halo: {}", e);
        }

        // Clone the handle out and drop the lock before `set_checked` (see
        // `toggle_halo_visibility_internal` for the AB-BA deadlock rationale).
        let item = {
            let item_lock = shell_state.hud_menu_item.lock();
            item_lock.clone()
        };
        if let Some(item) = item {
            if let Err(e) = item.set_checked(false) {
                log::warn!("[Halo] Failed to uncheck menu item: {}", e);
            }
        }
    }

    /// Live `halo.sock` connection state from the shell-owned bridge
    /// (false when no bridge exists, e.g. pre-boot or bind failure).
    fn pill_connected<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
        app.try_state::<crate::ShellState>()
            .and_then(|shell_state| shell_state.pill_bridge.clone())
            .is_some_and(|bridge| bridge.is_connected())
    }

    /// Returns the dictation pill surface and GNOME extension status.
    #[tauri::command]
    pub async fn get_dictation_pill_status<R: tauri::Runtime>(
        app: AppHandle<R>,
    ) -> Result<DictationPillStatusDto, VoxIpcError> {
        let connected = pill_connected(&app);
        Ok(crate::gnome_extension::status(
            crate::halo_surface::resolve().as_str(),
            connected,
        ))
    }

    /// Installs (or refreshes) and enables the bundled GNOME pill extension.
    #[tauri::command]
    pub async fn install_gnome_pill<R: tauri::Runtime>(
        app: AppHandle<R>,
    ) -> Result<DictationPillStatusDto, VoxIpcError> {
        let resource_dir = app
            .path()
            .resource_dir()
            .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
        let surface = crate::halo_surface::resolve().as_str().to_string();
        let connected = pill_connected(&app);
        let dto = tokio::task::spawn_blocking(move || {
            crate::gnome_extension::ensure_installed(&surface, &resource_dir, connected)
        })
        .await
        .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
        Ok(dto)
    }

    /// Expands or collapses the pill panel: bridge frame on GNOME Wayland,
    /// window resize elsewhere. Outside the capsule footprint every click
    /// still passes through at the OS level.
    #[tauri::command]
    pub async fn set_pill_expanded<R: tauri::Runtime>(
        app: AppHandle<R>,
        expanded: bool,
    ) -> Result<(), VoxIpcError> {
        if crate::halo_surface::resolve() == crate::halo_surface::HaloSurface::GnomePill {
            if let Some(shell_state) = app.try_state::<crate::ShellState>() {
                if let Some(bridge) = &shell_state.pill_bridge {
                    bridge.set_expanded(expanded);
                }
            }
            return Ok(());
        }
        if let Some(window) = app.get_webview_window(AppWindow::Halo.as_str()) {
            let (width, height) = if expanded {
                (420.0, 140.0)
            } else {
                (420.0, 52.0)
            };
            window
                .set_size(tauri::Size::Logical(tauri::LogicalSize { width, height }))
                .map_err(|e| VoxIpcError::Internal(e.to_string()))?;
            crate::halo_surface::set_expanded_region(&window, expanded);
            crate::halo_surface::position(&window);
        }
        Ok(())
    }
}

#[cfg(desktop)]
pub use desktop::*;

#[cfg(not(desktop))]
mod stub {
    use tauri::AppHandle;
    use vox_core::core::error::VoxIpcError;

    pub async fn toggle_halo_visibility_internal<R: tauri::Runtime>(_app: AppHandle<R>) {}

    #[tauri::command]
    pub async fn hide_halo_window<R: tauri::Runtime>(_app: AppHandle<R>) {}

    #[tauri::command]
    pub async fn get_dictation_pill_status<R: tauri::Runtime>(
        _app: AppHandle<R>,
    ) -> Result<crate::gnome_extension::DictationPillStatusDto, VoxIpcError> {
        Ok(crate::gnome_extension::status(
            crate::halo_surface::resolve().as_str(),
            false,
        ))
    }

    #[tauri::command]
    pub async fn install_gnome_pill<R: tauri::Runtime>(
        _app: AppHandle<R>,
    ) -> Result<crate::gnome_extension::DictationPillStatusDto, VoxIpcError> {
        Ok(crate::gnome_extension::status(
            crate::halo_surface::resolve().as_str(),
            false,
        ))
    }

    #[tauri::command]
    pub async fn set_pill_expanded<R: tauri::Runtime>(
        _app: AppHandle<R>,
        _expanded: bool,
    ) -> Result<(), VoxIpcError> {
        Ok(())
    }
}

#[cfg(not(desktop))]
pub use stub::*;

#[tauri::command]
pub async fn show_main_window(app: AppHandle) -> Result<(), VoxIpcError> {
    ensure_main_window(&app).map_err(VoxIpcError::Internal)?;
    Ok(())
}
