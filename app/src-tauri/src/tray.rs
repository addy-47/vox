#[cfg(desktop)]
mod desktop {
    use std::sync::{atomic::Ordering, Arc};

    #[cfg(target_os = "linux")]
    use gtk::prelude::WidgetExt;
    use tauri::{
        menu::{
            CheckMenuItem, CheckMenuItemBuilder, Menu, MenuItem, MenuItemBuilder,
            PredefinedMenuItem,
        },
        AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    };

    use vox_core::core::state::{AppState, AppWindow};
use vox_core::pipeline::dictation::DictationOutputMode;


    const TRAY_HUD_WIDTH_LOGICAL: f64 = 380.0;
    const TRAY_HUD_HEIGHT_LOGICAL: f64 = 250.0;
    const TRAY_PADDING_X_LOGICAL: f64 = 16.0;
    const TRAY_PADDING_Y_LOGICAL: f64 = 16.0;

    /// Ensures the "tray" WebviewWindow exists, lazily constructing it if it was closed to save RAM.
    pub fn ensure_tray_window<R: tauri::Runtime>(
        app: &AppHandle<R>,
    ) -> Result<WebviewWindow<R>, String> {
        if let Some(existing) = app.get_webview_window(AppWindow::Tray.as_str()) {
            return Ok(existing);
        }

        log::info!("[Tray] Lazily constructing 'tray' HUD webview window...");

        #[cfg(target_os = "linux")]
        let (init_w, init_h) = {
            let mon = app.primary_monitor().ok().flatten();
            if let Some(m) = mon {
                (m.size().width as f64, m.size().height as f64)
            } else {
                (1920.0, 1080.0)
            }
        };
        #[cfg(not(target_os = "linux"))]
        let (init_w, init_h) = (420.0, 250.0);

        let window = WebviewWindowBuilder::new(
            app,
            AppWindow::Tray.as_str(),
            WebviewUrl::App("/tray".into()),
        )
        .title("vox-live")
        .inner_size(init_w, init_h)
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .resizable(false)
        .visible(false)
        .skip_taskbar(true)
        .build()
        .map_err(|e| format!("Failed to build tray window: {}", e))?;

        let win_clone = window.clone();
        tauri::async_runtime::spawn(async move {
            position_tray_window(&win_clone).await;
        });

        Ok(window)
    }

    /// Safely closes and destroys the tray window to reclaim memory when Tray mode is inactive.
    pub fn destroy_tray_window<R: tauri::Runtime>(app: &AppHandle<R>) {
        if let Some(window) = app.get_webview_window(AppWindow::Tray.as_str()) {
            log::info!("[Tray] Destroying 'tray' HUD webview window to save RAM.");
            if let Err(e) = window.close() {
                log::warn!("[Tray] Failed to close tray window: {}", e);
            }
        }
    }

    /// Builds the main tray menu exactly once, at startup.
    ///
    /// The "Restart Vox" item is always pre-built and is enabled only when a
    /// renderer crash has been detected (`main_window_destroyed`). On Linux
    /// (`libappindicator`), replacing a menu already attached to the tray icon
    /// can leave the menu empty, so later updates mutate this item in place
    /// instead of rebuilding the menu.
    pub fn build_main_tray_menu(
        app: &AppHandle<tauri::Wry>,
    ) -> tauri::Result<(
        Menu<tauri::Wry>,
        CheckMenuItem<tauri::Wry>,
        MenuItem<tauri::Wry>,
    )> {
        let state = app.state::<Arc<AppState>>();
        let crash_detected = state.main_window_destroyed.load(Ordering::Relaxed);

        let tray_menu = Menu::new(app)?;
        let launch_i = MenuItemBuilder::new("Launch Vox").id("launch").build(app)?;
        let live_i = CheckMenuItemBuilder::new("Vox Live")
            .id("live")
            .build(app)?;
        tray_menu.append(&launch_i)?;
        tray_menu.append(&live_i)?;

        tray_menu.append(&PredefinedMenuItem::separator(app)?)?;
        let restart_i = MenuItemBuilder::new("Restart Vox")
            .id("restart")
            .enabled(crash_detected)
            .build(app)?;
        tray_menu.append(&restart_i)?;

        tray_menu.append(&PredefinedMenuItem::separator(app)?)?;
        let quit_i = MenuItemBuilder::new("Quit").id("quit").build(app)?;
        tray_menu.append(&quit_i)?;

        Ok((tray_menu, live_i, restart_i))
    }

    /// Syncs the "Vox Live" check item against current dictation settings and stores
    /// its handle in `AppState` for backend-driven updates.
    pub fn sync_live_menu_item(app: &AppHandle<tauri::Wry>, live_i: &CheckMenuItem<tauri::Wry>) {
        let state = app.state::<Arc<AppState>>();
        let shell_state = app.state::<crate::ShellState>();
        {
            let mut menu_item_lock = shell_state.hud_menu_item.lock();
            *menu_item_lock = Some(live_i.clone());
        }

        let (hud_visible, dictation_enabled, is_tray_mode) = {
            let s = state.settings.read().unwrap_or_else(|p| {
                log::warn!("[Tray] Settings RwLock poisoned; recovering inner state.");
                p.into_inner()
            });
            let v = state.hud_visible.load(Ordering::Relaxed);
            (
                v,
                s.dictation.enabled,
                s.dictation.output_mode == DictationOutputMode::Tray,
            )
        };
        let is_clickable = dictation_enabled && is_tray_mode;
        if let Err(e) = live_i.set_enabled(is_clickable) {
            log::debug!("[Tray] Failed to set menu item enabled: {}", e);
        }
        if let Err(e) = live_i.set_checked(hud_visible && is_clickable) {
            log::debug!("[Tray] Failed to set menu item checked: {}", e);
        }
    }

    /// Stores the pre-built "Restart Vox" handle in `AppState` and syncs its
    /// enabled state against the crash flag. The lock is dropped before the
    /// menu item method runs, because that call may dispatch to the GTK main
    /// thread (see `update_tray_menu_state`).
    pub fn sync_restart_menu_item(app: &AppHandle<tauri::Wry>, restart_i: &MenuItem<tauri::Wry>) {
        let state = app.state::<Arc<AppState>>();
        let shell_state = app.state::<crate::ShellState>();
        {
            let mut menu_item_lock = shell_state.restart_menu_item.lock();
            *menu_item_lock = Some(restart_i.clone());
        }

        let crash_detected = state.main_window_destroyed.load(Ordering::Relaxed);
        if let Err(e) = restart_i.set_enabled(crash_detected) {
            log::debug!("[Tray] Failed to set restart menu item enabled: {}", e);
        }
    }

    /// Updates the live tray menu items in place from `AppState`.
    ///
    /// Never replaces the attached menu: on Linux (`libappindicator`) the menu
    /// attached at startup must stay attached for the process lifetime. Also
    /// never holds a `hud_menu_item` / `restart_menu_item` lock across
    /// `set_enabled` / `set_checked`: those calls may dispatch synchronously
    /// to the GTK main thread, which can deadlock (AB-BA) against the
    /// `WindowEvent::Destroyed` handler that calls this function. Handles are
    /// therefore cloned out of the lock and the guard is dropped first.
    pub fn refresh_tray_menu(app: &AppHandle<tauri::Wry>) {
        let state = app.state::<Arc<AppState>>();
        update_tray_menu_state(&app.state::<crate::ShellState>(), state.inner());
    }

    /// Positions the tray window at the top-right of the screen.
    ///
    /// On Linux, this triggers the "virtual layer" setup for click-through support.
    pub async fn position_tray_window<R: tauri::Runtime>(window: &WebviewWindow<R>) {
        #[cfg(target_os = "linux")]
        {
            setup_linux_virtual_layer(window.app_handle(), AppWindow::Tray.as_str());
        }

        #[cfg(not(target_os = "linux"))]
        {
            use tauri_plugin_positioner::{Position, WindowExt};
            if let Err(e) = window.move_window(Position::TopRight) {
                log::debug!("[Tray] Failed to position window: {}", e);
            }
        }
    }

    /// Configures a fullscreen transparent "Virtual Layer" on Linux Wayland/X11.
    ///
    /// This creates a click-through region for the HUD while allowing it to appear
    /// correctly above other windows despite compositor restrictions.
    #[cfg(target_os = "linux")]
    pub fn setup_linux_virtual_layer<R: tauri::Runtime>(app: &AppHandle<R>, label: &str) {
        let window = match app.get_webview_window(label) {
            Some(w) => w,
            None => return,
        };

        let mon = window
            .primary_monitor()
            .ok()
            .flatten()
            .or_else(|| window.current_monitor().ok().flatten())
            .or_else(|| window.app_handle().primary_monitor().ok().flatten());

        if let Some(mon) = mon {
            let size = mon.size();
            let cur_size = window.outer_size().unwrap_or_default();

            // RCA: Making the window fullscreen is what prevents dragging on Linux/Wayland.
            if cur_size.width != size.width || cur_size.height != size.height {
                if let Err(e) = window.set_size(tauri::Size::Physical(*size)) {
                    log::debug!("[Tray] Failed to set window size: {}", e);
                }
                if let Err(e) = window.set_position(tauri::Position::Physical(*mon.position())) {
                    log::debug!("[Tray] Failed to set window position: {}", e);
                }
                if let Err(e) = window.set_always_on_top(true) {
                    log::debug!("[Tray] Failed to set window always on top: {}", e);
                }
            }

            if let Ok(gtk_window) = window.gtk_window() {
                let scale_factor = window.scale_factor().unwrap_or(1.0);

                // Logical units from CSS/React (Sync with TrayApp.tsx and index.css)
                let hud_w_logical = TRAY_HUD_WIDTH_LOGICAL;
                let hud_h_logical = TRAY_HUD_HEIGHT_LOGICAL;
                let padding_x_logical = TRAY_PADDING_X_LOGICAL;
                let padding_y_logical = TRAY_PADDING_Y_LOGICAL;

                // Convert to physical pixels for region math
                let hud_w = (hud_w_logical * scale_factor) as i32;
                let hud_h = (hud_h_logical * scale_factor) as i32;
                let padding_x = (padding_x_logical * scale_factor) as i32;
                let padding_y = (padding_y_logical * scale_factor) as i32;

                let screen_w = size.width as i32;

                let x = screen_w - hud_w - padding_x;
                let y = padding_y;

                let rect = cairo::RectangleInt::new(x, y, hud_w, hud_h);
                let region = cairo::Region::create_rectangle(&rect);
                gtk_window.input_shape_combine_region(Some(&region));
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[inline]
    pub fn setup_linux_virtual_layer<R: tauri::Runtime>(_app: &AppHandle<R>, _label: &str) {}

    /// Syncs the live tray check item and the "Restart Vox" item state.
    ///
    /// Handles are cloned out from under their locks before any menu item
    /// method is called. Holding `hud_menu_item` across `set_enabled` /
    /// `set_checked` deadlocks (AB-BA) against the GTK main thread, which
    /// dispatches those calls while its `WindowEvent::Destroyed` path takes
    /// the same lock via this function.
    pub fn update_tray_menu_state(shell_state: &crate::ShellState, state: &AppState) {
        let (enabled, is_tray_mode) = state
            .settings
            .read()
            .map(|s| {
                (
                    s.dictation.enabled,
                    s.dictation.output_mode == DictationOutputMode::Tray,
                )
            })
            .unwrap_or((false, false));
        let is_clickable = enabled && is_tray_mode;
        let hud_visible = state.hud_visible.load(Ordering::Relaxed);
        let crash_detected = state.main_window_destroyed.load(Ordering::Relaxed);

        let live_item = {
            let menu_item_lock = shell_state.hud_menu_item.lock();
            menu_item_lock.clone()
        };
        let restart_item = {
            let menu_item_lock = shell_state.restart_menu_item.lock();
            menu_item_lock.clone()
        };

        if let Some(live_i) = live_item {
            if let Err(e) = live_i.set_enabled(is_clickable) {
                log::warn!(
                    "[Settings::Mutation] Failed to set menu item enabled: {}",
                    e
                );
            }
            if let Err(e) = live_i.set_checked(hud_visible && is_clickable) {
                log::warn!(
                    "[Settings::Mutation] Failed to set menu item checked: {}",
                    e
                );
            }
        }
        if let Some(restart_i) = restart_item {
            if let Err(e) = restart_i.set_enabled(crash_detected) {
                log::warn!(
                    "[Settings::Mutation] Failed to set restart menu item enabled: {}",
                    e
                );
            }
        }
    }
}

#[cfg(desktop)]
pub use desktop::*;

#[cfg(not(desktop))]
mod stub {
    use tauri::{AppHandle, WebviewWindow};

    use vox_core::core::state::AppState;

    pub fn ensure_tray_window<R: tauri::Runtime>(
        _app: &AppHandle<R>,
    ) -> Result<WebviewWindow<R>, String> {
        Err("Tray HUD is not supported on this platform".into())
    }

    pub fn destroy_tray_window<R: tauri::Runtime>(_app: &AppHandle<R>) {}

    pub fn refresh_tray_menu<R: tauri::Runtime>(_app: &AppHandle<R>) {}

    pub async fn position_tray_window<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

    pub fn update_tray_menu_state(_shell_state: &crate::ShellState, _state: &AppState) {}

    pub fn setup_linux_virtual_layer<R: tauri::Runtime>(_app: &AppHandle<R>, _label: &str) {}
}

#[cfg(not(desktop))]
pub use stub::*;
