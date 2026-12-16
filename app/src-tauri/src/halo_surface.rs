//! Cross-OS dictation pill surface resolution and window configuration.
//!
//! One focusless, permanently click-through, top-center surface geometry is
//! shared by every desktop OS; only the native mechanism differs:
//! GNOME Wayland (bundled Shell extension), wlroots/KDE layer-shell
//! (runtime-`dlopen`ed `libgtk-layer-shell.so.0`), X11 (GTK hints), macOS
//! panel window, and Windows focusless always-on-top window.

#[cfg(desktop)]
mod desktop {
    use std::sync::OnceLock;

    use tauri::{Runtime, WebviewWindow};

    /// Native surface mechanism for the dictation pill on this session.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HaloSurface {
        GnomePill,
        LayerShell,
        X11Window,
        NsPanel,
        Win32,
        Unsupported,
    }

    impl HaloSurface {
        pub fn as_str(&self) -> &'static str {
            match self {
                HaloSurface::GnomePill => "gnome_pill",
                HaloSurface::LayerShell => "layer_shell",
                HaloSurface::X11Window => "x11_window",
                HaloSurface::NsPanel => "ns_panel",
                HaloSurface::Win32 => "win32",
                HaloSurface::Unsupported => "unsupported",
            }
        }
    }

    /// Resolves the pill surface for the current session exactly once.
    pub fn resolve() -> HaloSurface {
        static SURFACE: OnceLock<HaloSurface> = OnceLock::new();
        *SURFACE.get_or_init(detect_surface)
    }

    fn detect_surface() -> HaloSurface {
        #[cfg(target_os = "linux")]
        {
            let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            let is_wayland = session_type.eq_ignore_ascii_case("wayland")
                || std::env::var_os("WAYLAND_DISPLAY").is_some();
            let is_gnome = std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .split(':')
                .any(|token| token.trim().eq_ignore_ascii_case("gnome"));
            if is_wayland && is_gnome {
                return HaloSurface::GnomePill;
            }
            if is_wayland {
                return HaloSurface::LayerShell;
            }
            return HaloSurface::X11Window;
        }
        #[cfg(target_os = "macos")]
        {
            return HaloSurface::NsPanel;
        }
        #[cfg(target_os = "windows")]
        {
            return HaloSurface::Win32;
        }
        #[allow(unreachable_code)]
        HaloSurface::Unsupported
    }

    /// Applies the permanent focusless/click-through/top-center contract to a
    /// freshly built pill window. GNOME Wayland draws natively in the shell;
    /// the webview window stays hidden there.
    pub fn apply<R: Runtime>(window: &WebviewWindow<R>, surface: HaloSurface) {
        match surface {
            HaloSurface::GnomePill => {}
            HaloSurface::LayerShell => {
                #[cfg(target_os = "linux")]
                {
                    if !layer_shell::apply(window) {
                        log::warn!(
                            "[Halo::Surface] libgtk-layer-shell unavailable; falling back to a positioned X11-style window"
                        );
                        position_top_center(window);
                    }
                    make_click_through_linux(window);
                }
            }
            HaloSurface::X11Window => {
                #[cfg(target_os = "linux")]
                {
                    make_click_through_linux(window);
                }
                position_top_center(window);
            }
            HaloSurface::NsPanel | HaloSurface::Win32 | HaloSurface::Unsupported => {
                // The window is only the 420x52 pill strip at the top edge;
                // capturing its clicks never blocks desktop apps beneath it.
                let _ = window.set_ignore_cursor_events(false);
                position_top_center(window);
            }
        }
    }

    /// Re-asserts top-center placement (e.g. after a monitor change).
    pub fn position<R: Runtime>(window: &WebviewWindow<R>) {
        if resolve() != HaloSurface::LayerShell && resolve() != HaloSurface::GnomePill {
            position_top_center(window);
        }
    }

    fn position_top_center<R: Runtime>(window: &WebviewWindow<R>) {
        let monitor = window
            .primary_monitor()
            .ok()
            .flatten()
            .or_else(|| window.current_monitor().ok().flatten());
        let Some(monitor) = monitor else {
            log::debug!("[Halo::Surface] No monitor available for pill placement");
            return;
        };
        let scale = window.scale_factor().unwrap_or(1.0);
        let win_size = window.outer_size().unwrap_or_default();
        let mon_size = monitor.size();
        let mon_pos = monitor.position();
        let x = mon_pos.x + ((mon_size.width as i32 - win_size.width as i32) / 2).max(0);
        let y = mon_pos.y + (6.0 * scale) as i32;
        if let Err(e) =
            window.set_position(tauri::Position::Physical(tauri::PhysicalPosition { x, y }))
        {
            log::debug!("[Halo::Surface] Failed to position pill window: {}", e);
        }
    }

    /// Linux pill input: focus is disabled and the GTK input region is
    /// restricted to the pill capsule footprint, so clicks on the pill land
    /// in the webview while everything outside passes through untouched.
    #[cfg(target_os = "linux")]
    fn make_click_through_linux<R: Runtime>(window: &WebviewWindow<R>) {
        use gtk::prelude::GtkWindowExt;
        if let Ok(gtk_window) = window.gtk_window() {
            gtk_window.set_accept_focus(false);
            gtk_window.set_focus_on_map(false);
        }
        apply_input_region(window, false);
    }

    /// Restricts pointer input to the collapsed capsule rect or the expanded
    /// panel footprint (420x140 window). No-op off Linux.
    pub fn set_expanded_region<R: Runtime>(window: &WebviewWindow<R>, expanded: bool) {
        #[cfg(target_os = "linux")]
        apply_input_region(window, expanded);
        #[cfg(not(target_os = "linux"))]
        let _ = (window, expanded);
    }

    #[cfg(target_os = "linux")]
    fn apply_input_region<R: Runtime>(window: &WebviewWindow<R>, expanded: bool) {
        use gtk::prelude::WidgetExt;
        let Ok(gtk_window) = window.gtk_window() else {
            return;
        };
        let scale = window.scale_factor().unwrap_or(1.0);
        let (x, y, w, h) = if expanded {
            (10, 6, 400, 128)
        } else {
            (10, 6, 400, 38)
        };
        let rect = cairo::RectangleInt::new(
            (x as f64 * scale) as i32,
            (y as f64 * scale) as i32,
            (w as f64 * scale) as i32,
            (h as f64 * scale) as i32,
        );
        let region = cairo::Region::create_rectangle(&rect);
        gtk_window.input_shape_combine_region(Some(&region));
    }

    /// Runtime-`dlopen`ed gtk-layer-shell bindings. No `-dev` package and no
    /// link-time dependency: a missing `.so.0` degrades to the X11 fallback
    /// instead of failing to launch.
    #[cfg(target_os = "linux")]
    mod layer_shell {
        use std::{
            ffi::{c_void, CString},
            sync::OnceLock,
        };

        use tauri::{Runtime, WebviewWindow};

        const LAYER_OVERLAY: i32 = 3;
        const EDGE_TOP: i32 = 2;
        const KEYBOARD_NONE: i32 = 0;
        const MARGIN_TOP_PX: i32 = 6;

        type IsSupportedFn = unsafe extern "C" fn() -> i32;
        type InitForWindowFn = unsafe extern "C" fn(*mut c_void);
        type SetLayerFn = unsafe extern "C" fn(*mut c_void, i32);
        type SetAnchorFn = unsafe extern "C" fn(*mut c_void, i32, i32);
        type SetMarginFn = unsafe extern "C" fn(*mut c_void, i32, i32);
        type SetKeyboardModeFn = unsafe extern "C" fn(*mut c_void, i32);
        type SetNamespaceFn = unsafe extern "C" fn(*mut c_void, *const i8);

        struct Api {
            is_supported: IsSupportedFn,
            init_for_window: InitForWindowFn,
            set_layer: SetLayerFn,
            set_anchor: SetAnchorFn,
            set_margin: SetMarginFn,
            set_keyboard_mode: SetKeyboardModeFn,
            set_namespace: SetNamespaceFn,
        }

        fn load() -> Option<&'static Api> {
            static API: OnceLock<Option<Api>> = OnceLock::new();
            API.get_or_init(|| unsafe {
                let lib_name = CString::new("libgtk-layer-shell.so.0").ok()?;
                let handle = libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW);
                if handle.is_null() {
                    return None;
                }
                let symbol = |name: &str| -> Option<*mut c_void> {
                    let c_name = CString::new(name).ok()?;
                    let ptr = libc::dlsym(handle, c_name.as_ptr());
                    if ptr.is_null() {
                        None
                    } else {
                        Some(ptr)
                    }
                };
                Some(Api {
                    is_supported: std::mem::transmute::<*mut c_void, IsSupportedFn>(symbol(
                        "gtk_layer_is_supported",
                    )?),
                    init_for_window: std::mem::transmute::<*mut c_void, InitForWindowFn>(symbol(
                        "gtk_layer_init_for_window",
                    )?),
                    set_layer: std::mem::transmute::<*mut c_void, SetLayerFn>(symbol(
                        "gtk_layer_set_layer",
                    )?),
                    set_anchor: std::mem::transmute::<*mut c_void, SetAnchorFn>(symbol(
                        "gtk_layer_set_anchor",
                    )?),
                    set_margin: std::mem::transmute::<*mut c_void, SetMarginFn>(symbol(
                        "gtk_layer_set_margin",
                    )?),
                    set_keyboard_mode: std::mem::transmute::<*mut c_void, SetKeyboardModeFn>(
                        symbol("gtk_layer_set_keyboard_mode")?,
                    ),
                    set_namespace: std::mem::transmute::<*mut c_void, SetNamespaceFn>(symbol(
                        "gtk_layer_set_namespace",
                    )?),
                })
            })
            .as_ref()
        }

        /// Turns the pill window into an overlay layer surface anchored to the
        /// top-center edge. Returns false when the library or compositor
        /// protocol is unavailable.
        pub fn apply<R: Runtime>(window: &WebviewWindow<R>) -> bool {
            let Some(api) = load() else {
                return false;
            };
            if unsafe { (api.is_supported)() } == 0 {
                return false;
            }
            let Ok(gtk_window) = window.gtk_window() else {
                return false;
            };
            use gtk::glib::translate::ToGlibPtr;
            let ffi_ptr = <gtk::ApplicationWindow as ToGlibPtr<
                '_,
                *mut gtk::ffi::GtkApplicationWindow,
            >>::to_glib_none(&gtk_window)
            .0;
            let ptr = ffi_ptr as *mut c_void;
            unsafe {
                (api.set_namespace)(ptr, c"vox-halo".as_ptr());
                (api.init_for_window)(ptr);
                (api.set_layer)(ptr, LAYER_OVERLAY);
                (api.set_anchor)(ptr, EDGE_TOP, 1);
                (api.set_margin)(ptr, EDGE_TOP, MARGIN_TOP_PX);
                (api.set_keyboard_mode)(ptr, KEYBOARD_NONE);
            }
            true
        }
    }
}

#[cfg(desktop)]
pub use desktop::*;

#[cfg(not(desktop))]
mod stub {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HaloSurface {
        GnomePill,
        LayerShell,
        X11Window,
        NsPanel,
        Win32,
        Unsupported,
    }

    impl HaloSurface {
        pub fn as_str(&self) -> &'static str {
            "unsupported"
        }
    }

    pub fn resolve() -> HaloSurface {
        HaloSurface::Unsupported
    }

    pub fn apply<R: tauri::Runtime>(_window: &tauri::WebviewWindow<R>, _surface: HaloSurface) {}

    pub fn position<R: tauri::Runtime>(_window: &tauri::WebviewWindow<R>) {}
}

#[cfg(not(desktop))]
pub use stub::*;
