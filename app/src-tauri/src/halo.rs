#[cfg(desktop)]
mod desktop {
    use std::sync::{atomic::Ordering, Arc};

    use tauri::{
        menu::{
            CheckMenuItem, CheckMenuItemBuilder, Menu, MenuItem, MenuItemBuilder,
            PredefinedMenuItem,
        },
        AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    };
    use vox_core::core::state::{AppState, AppWindow};

    const HALO_PILL_WIDTH_LOGICAL: f64 = 420.0;
    const HALO_PILL_HEIGHT_LOGICAL: f64 = 52.0;

    /// Ensures the "halo" WebviewWindow exists, lazily constructing it if it was closed to save RAM.
    pub fn ensure_halo_window<R: tauri::Runtime>(
        app: &AppHandle<R>,
    ) -> Result<WebviewWindow<R>, String> {
        if let Some(existing) = app.get_webview_window(AppWindow::Halo.as_str()) {
            return Ok(existing);
        }

        log::info!("[Halo] Lazily constructing 'halo' pill webview window...");

        let window = WebviewWindowBuilder::new(
            app,
            AppWindow::Halo.as_str(),
            WebviewUrl::App("/halo".into()),
        )
        .title("vox-live")
        .inner_size(HALO_PILL_WIDTH_LOGICAL, HALO_PILL_HEIGHT_LOGICAL)
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .resizable(false)
        .visible(false)
        .skip_taskbar(true)
        .build()
        .map_err(|e| format!("Failed to build halo window: {}", e))?;

        crate::halo_surface::apply(&window, crate::halo_surface::resolve());

        Ok(window)
    }

    /// Safely closes and destroys the halo window to reclaim memory when Halo mode is inactive.
    pub fn destroy_halo_window<R: tauri::Runtime>(app: &AppHandle<R>) {
        if let Some(window) = app.get_webview_window(AppWindow::Halo.as_str()) {
            log::info!("[Halo] Destroying 'halo' HUD webview window to save RAM.");
            if let Err(e) = window.close() {
                log::warn!("[Halo] Failed to close halo window: {}", e);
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

        let (hud_visible, dictation_enabled) = {
            let s = state.settings.read().unwrap_or_else(|p| {
                log::warn!("[Halo] Settings RwLock poisoned; recovering inner state.");
                p.into_inner()
            });
            let v = state.hud_visible.load(Ordering::Relaxed);
            (v, s.dictation.enabled)
        };
        let is_clickable = dictation_enabled;
        if let Err(e) = live_i.set_enabled(is_clickable) {
            log::debug!("[Halo] Failed to set menu item enabled: {}", e);
        }
        if let Err(e) = live_i.set_checked(hud_visible && is_clickable) {
            log::debug!("[Halo] Failed to set menu item checked: {}", e);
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
            log::debug!("[Halo] Failed to set restart menu item enabled: {}", e);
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

    /// Positions the pill window at the top-center edge for the resolved
    /// surface (layer-shell and GNOME surfaces are compositor-placed).
    pub async fn position_halo_window<R: tauri::Runtime>(window: &WebviewWindow<R>) {
        crate::halo_surface::position(window);
    }

    /// Syncs the live tray check item and the "Restart Vox" item state.
    ///
    /// Handles are cloned out from under their locks before any menu item
    /// method is called. Holding `hud_menu_item` across `set_enabled` /
    /// `set_checked` deadlocks (AB-BA) against the GTK main thread, which
    /// dispatches those calls while its `WindowEvent::Destroyed` path takes
    /// the same lock via this function.
    pub fn update_tray_menu_state(shell_state: &crate::ShellState, state: &AppState) {
        let enabled = state
            .settings
            .read()
            .map(|s| s.dictation.enabled)
            .unwrap_or(false);
        let is_clickable = enabled;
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

    pub fn ensure_halo_window<R: tauri::Runtime>(
        _app: &AppHandle<R>,
    ) -> Result<WebviewWindow<R>, String> {
        Err("Halo HUD is not supported on this platform".into())
    }

    pub fn destroy_halo_window<R: tauri::Runtime>(_app: &AppHandle<R>) {}

    pub fn refresh_tray_menu<R: tauri::Runtime>(_app: &AppHandle<R>) {}

    pub async fn position_halo_window<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

    pub fn update_tray_menu_state(_shell_state: &crate::ShellState, _state: &AppState) {}
}

#[cfg(not(desktop))]
pub use stub::*;
