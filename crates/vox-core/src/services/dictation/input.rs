use std::env::var;

use enigo::{Direction, Enigo, Key, Keyboard, Settings};

use crate::core::error::DictationError;

pub trait SystemInputAdapter: Send + Sync {
    fn simulate_paste(&self) -> Result<(), DictationError>;

    /// Types `text` directly into the focused window (no clipboard).
    /// Default: unsupported — only adapters with a proven direct-typing
    /// channel (Linux AT-SPI) override this.
    fn type_text(&self, _text: &str) -> Result<(), DictationError> {
        Err(DictationError::InputSimulationFailed {
            message: "Direct text typing unsupported on this platform".to_string(),
        })
    }

    /// Returns `Some(false)` when the platform confirms no text-capable
    /// window/control has keyboard focus, `Some(true)` when focus is confirmed,
    /// or `None` when focus cannot be queried reliably (e.g. Wayland).
    fn has_focused_text_input(&self) -> Option<bool> {
        None
    }
}

#[derive(Default)]
pub struct X11InputAdapter;

impl SystemInputAdapter for X11InputAdapter {
    /// Simulates Ctrl+V keystroke injection on X11 display servers.
    fn simulate_paste(&self) -> Result<(), DictationError> {
        let mut enigo = Enigo::new(&Settings::default()).map_err(|e| {
            log::error!(
                "[Dictation::Input] Failed to initialize Enigo on X11: {:?}",
                e
            );
            DictationError::InputSimulationFailed {
                message: format!("Enigo initialization failed: {:?}", e),
            }
        })?;

        enigo.key(Key::Control, Direction::Press).map_err(|e| {
            log::error!("[Dictation::Input] Failed to press Control key: {:?}", e);
            DictationError::InputSimulationFailed {
                message: format!("Failed to press Control: {:?}", e),
            }
        })?;

        enigo
            .key(Key::Unicode('v'), Direction::Click)
            .map_err(|e| {
                log::error!("[Dictation::Input] Failed to click 'v' key: {:?}", e);
                DictationError::InputSimulationFailed {
                    message: format!("Failed to click 'v': {:?}", e),
                }
            })?;

        enigo.key(Key::Control, Direction::Release).map_err(|e| {
            log::error!("[Dictation::Input] Failed to release Control key: {:?}", e);
            DictationError::InputSimulationFailed {
                message: format!("Failed to release Control: {:?}", e),
            }
        })?;

        log::debug!("[Dictation::Input] X11 simulated paste (Ctrl+V) executed successfully.");
        Ok(())
    }
}

#[cfg(target_os = "linux")]
use once_cell::sync::Lazy;

#[cfg(target_os = "linux")]
const ATSPI_KEY_PRESS: libc::c_int = 0;
#[cfg(target_os = "linux")]
const ATSPI_KEY_RELEASE: libc::c_int = 1;
#[cfg(target_os = "linux")]
const ATSPI_KEY_PRESSRELEASE: libc::c_int = 2;
#[cfg(target_os = "linux")]
const KEYSYM_CONTROL_L: libc::c_long = 65507;
#[cfg(target_os = "linux")]
const KEYSYM_V_LOWER: libc::c_long = 118;

#[cfg(target_os = "linux")]
type AtspiInitFn = unsafe extern "C" fn() -> libc::c_int;
#[cfg(target_os = "linux")]
type AtspiGenerateKeyboardEventFn = unsafe extern "C" fn(
    libc::c_long,
    *const libc::c_char,
    libc::c_int,
    *mut *mut libc::c_void,
) -> libc::c_int;

#[cfg(target_os = "linux")]
struct AtspiLibrary {
    init: AtspiInitFn,
    generate_keyboard_event: AtspiGenerateKeyboardEventFn,
    init_once: std::sync::Once,
    init_succeeded: std::sync::atomic::AtomicBool,
}

#[cfg(target_os = "linux")]
unsafe impl Send for AtspiLibrary {}
#[cfg(target_os = "linux")]
unsafe impl Sync for AtspiLibrary {}

#[cfg(target_os = "linux")]
impl AtspiLibrary {
    /// Dynamically loads libatspi and resolves the required keyboard synthesis functions.
    fn load() -> Option<&'static Self> {
        static INSTANCE: Lazy<Option<AtspiLibrary>> = Lazy::new(|| {
            let candidate_names = [c"libatspi.so.0".as_ptr(), c"libatspi.so".as_ptr()];

            let mut handle = std::ptr::null_mut();
            for &name in &candidate_names {
                // SAFETY: dlopen is passed a valid null-terminated C-string pointer and standard POSIX flags.
                handle = unsafe { libc::dlopen(name, libc::RTLD_LAZY | libc::RTLD_LOCAL) };
                if !handle.is_null() {
                    break;
                }
            }

            if handle.is_null() {
                log::warn!("[Dictation::Input] [Wayland] libatspi could not be opened dynamically");
                return None;
            }

            // SAFETY: dlsym calls look up known AT-SPI C ABI function names in the successfully loaded libatspi library.
            unsafe {
                let init_ptr = libc::dlsym(handle, c"atspi_init".as_ptr());
                let gen_ptr = libc::dlsym(handle, c"atspi_generate_keyboard_event".as_ptr());

                if init_ptr.is_null() || gen_ptr.is_null() {
                    log::warn!(
                        "[Dictation::Input] [Wayland] Required AT-SPI symbols missing in libatspi"
                    );
                    libc::dlclose(handle);
                    return None;
                }

                Some(AtspiLibrary {
                    init: std::mem::transmute::<*mut libc::c_void, AtspiInitFn>(init_ptr),
                    generate_keyboard_event: std::mem::transmute::<
                        *mut libc::c_void,
                        AtspiGenerateKeyboardEventFn,
                    >(gen_ptr),
                    init_once: std::sync::Once::new(),
                    init_succeeded: std::sync::atomic::AtomicBool::new(false),
                })
            }
        });

        INSTANCE.as_ref()
    }

    /// Runs `atspi_init` exactly once per process and caches the outcome.
    /// A second raw `atspi_init` returns nonzero ("already initialized"),
    /// which must never be misread as bus-unavailable on later pastes.
    fn ensure_init(&self) -> bool {
        self.init_once.call_once(|| {
            // SAFETY: fn pointer validated during load.
            let status = unsafe { (self.init)() };
            log::debug!(
                "[Dictation::Input] [Wayland] atspi_init returned status={}",
                status
            );
            if status != 0 {
                log::warn!(
                    "[Dictation::Input] [Wayland] atspi_init returned non-zero status ({}); AT-SPI bus unavailable",
                    status
                );
            }
            self.init_succeeded
                .store(status == 0, std::sync::atomic::Ordering::SeqCst);
        });
        self.init_succeeded
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Dispatches a simulated Ctrl+V key combination via the AT-SPI accessibility bus.
    fn dispatch_ctrl_v(&self) -> bool {
        if !self.ensure_init() {
            return false;
        }
        // SAFETY: Function pointers were validated during initialization and null-pointers are passed for unused parameters.
        unsafe {
            let press_ctrl = (self.generate_keyboard_event)(
                KEYSYM_CONTROL_L,
                std::ptr::null(),
                ATSPI_KEY_PRESS,
                std::ptr::null_mut(),
            );
            let click_v = (self.generate_keyboard_event)(
                KEYSYM_V_LOWER,
                std::ptr::null(),
                ATSPI_KEY_PRESSRELEASE,
                std::ptr::null_mut(),
            );
            let release_ctrl = (self.generate_keyboard_event)(
                KEYSYM_CONTROL_L,
                std::ptr::null(),
                ATSPI_KEY_RELEASE,
                std::ptr::null_mut(),
            );

            log::info!(
                "[Dictation::Input] [Wayland] AT-SPI events dispatched: ctrl_press={} v_click={} ctrl_release={}",
                press_ctrl, click_v, release_ctrl
            );

            press_ctrl != 0 && click_v != 0 && release_ctrl != 0
        }
    }
}

/// Linux Wayland implementation using the AT-SPI accessibility bus for reliable Ctrl+V keystroke injection.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct WaylandInputAdapter;

#[cfg(target_os = "linux")]
impl SystemInputAdapter for WaylandInputAdapter {
    /// Attempts paste simulation on Wayland compositors via AT-SPI, falling back to Enigo.
    fn simulate_paste(&self) -> Result<(), DictationError> {
        log::info!("[Dictation::Input] [Wayland] Initiating simulated paste (Ctrl+V) via AT-SPI accessibility bus...");

        let atspi_result = AtspiLibrary::load().is_some_and(|lib| lib.dispatch_ctrl_v());

        if atspi_result {
            log::info!(
                "[Dictation::Input] [Wayland] Successfully dispatched simulated Ctrl+V via AT-SPI."
            );
            return Ok(());
        }

        log::warn!("[Dictation::Input] [Wayland] AT-SPI injection failed or unavailable. Falling back to Enigo check...");
        if is_blocking_compositor() {
            log::warn!(
                "[Dictation::Input] [Wayland] Compositor is known to swallow Enigo synthetic keystrokes without error; treating injection as unverified (transcript preserved on clipboard)"
            );
            return Err(unverified_injection_error());
        }

        match Enigo::new(&Settings::default()) {
            Ok(mut enigo) => {
                let press_res = enigo.key(Key::Control, Direction::Press);
                let click_res = enigo.key(Key::Unicode('v'), Direction::Click);
                let release_res = enigo.key(Key::Control, Direction::Release);

                if press_res.is_ok() && click_res.is_ok() && release_res.is_ok() {
                    log::info!(
                        "[Dictation::Input] [Wayland] Simulated paste dispatched via Enigo fallback."
                    );
                    return Ok(());
                }
            }
            Err(e) => {
                log::warn!(
                    "[Dictation::Input] [Wayland] Compositor blocked Enigo synthetic keystroke injection: {:?}",
                    e
                );
            }
        }

        Err(unverified_injection_error())
    }

    /// Types the transcript through the process-persistent uinput
    /// virtual keyboard; clipboard is never touched on this path. The
    /// full text is preflight-mapped before anything is emitted, so an
    /// unmappable char fails with zero partial output.
    fn type_text(&self, text: &str) -> Result<(), DictationError> {
        let plan =
            plan_uinput_typing(text).map_err(|ch| DictationError::InputSimulationFailed {
                message: format!("character {ch:?} has no US-layout uinput mapping"),
            })?;
        type_via_uinput(&plan).map_err(|e| match e {
            UinputError::Open(io_err) if io_err.kind() == std::io::ErrorKind::PermissionDenied => {
                DictationError::InputSimulationFailed {
                    message: format!("{UINPUT_PERMISSION_MARKER}: {io_err}"),
                }
            }
            UinputError::Open(io_err) => DictationError::InputSimulationFailed {
                message: format!("uinput device open failed: {io_err}"),
            },
            UinputError::Emit(io_err) => DictationError::InputSimulationFailed {
                message: format!("uinput typing failed: {io_err}"),
            },
        })?;
        log::info!(
            "[Dictation::Input] [Wayland] Typed {} chars via uinput.",
            text.chars().count()
        );
        Ok(())
    }
}

#[cfg(target_os = "linux")]
use evdev::{AttributeSet, EventType, InputEvent, KeyCode};

/// Prefix marking permission-denied uinput open failures in
/// `DictationError` messages so the router can show the setup hint.
pub(crate) const UINPUT_PERMISSION_MARKER: &str = "uinput permission denied";

/// True when `err` is a uinput open permission failure.
pub(crate) fn is_permission_denied(err: &DictationError) -> bool {
    matches!(
        err,
        DictationError::InputSimulationFailed { message }
            if message.starts_with(UINPUT_PERMISSION_MARKER)
    )
}

#[cfg(target_os = "linux")]
enum UinputError {
    Open(std::io::Error),
    Emit(std::io::Error),
}

/// Settle delay after device creation before the first emit: the
/// compositor/libinput must register the new keyboard (uevent path) or
/// events are discarded. 500ms matches Handy's proven KDE workaround;
/// it is paid once per process on the creation call only.
#[cfg(target_os = "linux")]
const UINPUT_SETTLE_MS: u64 = 500;

/// Process-persistent uinput keyboard plus its ready-at instant.
/// Creation failure is never cached (the cell is only set on success),
/// so a later paste retries — e.g. after a mid-run permission grant.
#[cfg(target_os = "linux")]
static UINPUT_DEVICE: std::sync::OnceLock<(
    std::time::Instant,
    std::sync::Mutex<evdev::uinput::VirtualDevice>,
)> = std::sync::OnceLock::new();

/// The complete US-layout key set registered at device creation,
/// derived from the same map the preflight uses (single source).
#[cfg(target_os = "linux")]
fn full_us_key_set() -> AttributeSet<KeyCode> {
    const ALL_MAPPABLE: &str =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!@#$%^&*()_+-=[]{}|;:'\",.<>/?`~ \t\n";
    let mut keys = AttributeSet::<KeyCode>::new();
    for ch in ALL_MAPPABLE.chars() {
        if let Some((key, shifted)) = us_layout_key(ch) {
            keys.insert(key);
            if shifted {
                keys.insert(KeyCode::KEY_LEFTSHIFT);
            }
        }
    }
    keys
}

#[cfg(target_os = "linux")]
fn create_uinput_keyboard() -> Result<evdev::uinput::VirtualDevice, UinputError> {
    use evdev::uinput::VirtualDevice;

    let keys = full_us_key_set();
    VirtualDevice::builder()
        .map_err(UinputError::Open)?
        .name("vox-dictation-keyboard")
        .with_keys(&keys)
        .map_err(UinputError::Open)?
        .build()
        .map_err(UinputError::Open)
}

/// Returns the persistent device locked for one paste (lock held across
/// the whole emit replay so concurrent pastes cannot interleave).
/// Creation callers wait out the registration settle inside the lock;
/// later callers find the ready instant already past and emit at once.
#[cfg(target_os = "linux")]
fn acquire_uinput_device(
) -> Result<std::sync::MutexGuard<'static, evdev::uinput::VirtualDevice>, UinputError> {
    if UINPUT_DEVICE.get().is_none() {
        let device = create_uinput_keyboard()?;
        let ready_at =
            std::time::Instant::now() + std::time::Duration::from_millis(UINPUT_SETTLE_MS);
        // Lost races drop the just-built duplicate device; the winner's
        // cell (and its ready instant) is the one consulted below.
        let _ = UINPUT_DEVICE.set((ready_at, std::sync::Mutex::new(device)));
    }
    let (ready_at, cell) = UINPUT_DEVICE
        .get()
        .expect("device cell set by this or a racing creator");
    let guard = cell.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = std::time::Instant::now();
    if *ready_at > now {
        std::thread::sleep(*ready_at - now);
    }
    Ok(guard)
}

/// Replays the preflighted plan on the persistent device (Shift held
/// only around shifted chars). Each `emit` batch is auto-terminated by
/// the SYN_REPORT appended by the evdev crate.
#[cfg(target_os = "linux")]
fn type_via_uinput(plan: &[(KeyCode, bool)]) -> Result<(), UinputError> {
    use evdev::uinput::VirtualDevice;

    let mut device = acquire_uinput_device()?;

    let emit_key =
        |device: &mut VirtualDevice, key: KeyCode, value: i32| -> Result<(), UinputError> {
            device
                .emit(&[InputEvent::new(EventType::KEY.0, key.code(), value)])
                .map_err(UinputError::Emit)
        };

    let mut shift_held = false;
    for (key, shifted) in plan {
        if *shifted && !shift_held {
            emit_key(&mut device, KeyCode::KEY_LEFTSHIFT, 1)?;
            shift_held = true;
        }
        if !*shifted && shift_held {
            emit_key(&mut device, KeyCode::KEY_LEFTSHIFT, 0)?;
            shift_held = false;
        }
        emit_key(&mut device, *key, 1)?;
        emit_key(&mut device, *key, 0)?;
    }
    if shift_held {
        emit_key(&mut device, KeyCode::KEY_LEFTSHIFT, 0)?;
    }
    Ok(())
}

/// Preflight-maps `text` to US-layout (key, needs_shift) events. Any
/// unmappable char fails the whole plan before anything is typed.
#[cfg(target_os = "linux")]
fn plan_uinput_typing(text: &str) -> Result<Vec<(KeyCode, bool)>, char> {
    text.chars().map(|ch| us_layout_key(ch).ok_or(ch)).collect()
}

#[cfg(target_os = "linux")]
fn us_layout_key(ch: char) -> Option<(KeyCode, bool)> {
    const LETTER_KEYS: [KeyCode; 26] = [
        KeyCode::KEY_A,
        KeyCode::KEY_B,
        KeyCode::KEY_C,
        KeyCode::KEY_D,
        KeyCode::KEY_E,
        KeyCode::KEY_F,
        KeyCode::KEY_G,
        KeyCode::KEY_H,
        KeyCode::KEY_I,
        KeyCode::KEY_J,
        KeyCode::KEY_K,
        KeyCode::KEY_L,
        KeyCode::KEY_M,
        KeyCode::KEY_N,
        KeyCode::KEY_O,
        KeyCode::KEY_P,
        KeyCode::KEY_Q,
        KeyCode::KEY_R,
        KeyCode::KEY_S,
        KeyCode::KEY_T,
        KeyCode::KEY_U,
        KeyCode::KEY_V,
        KeyCode::KEY_W,
        KeyCode::KEY_X,
        KeyCode::KEY_Y,
        KeyCode::KEY_Z,
    ];
    const DIGIT_KEYS: [KeyCode; 10] = [
        KeyCode::KEY_0,
        KeyCode::KEY_1,
        KeyCode::KEY_2,
        KeyCode::KEY_3,
        KeyCode::KEY_4,
        KeyCode::KEY_5,
        KeyCode::KEY_6,
        KeyCode::KEY_7,
        KeyCode::KEY_8,
        KeyCode::KEY_9,
    ];
    Some(match ch {
        'a'..='z' => (LETTER_KEYS[ch as usize - 'a' as usize], false),
        'A'..='Z' => (LETTER_KEYS[ch as usize - 'A' as usize], true),
        '0'..='9' => (DIGIT_KEYS[ch as usize - '0' as usize], false),
        ' ' => (KeyCode::KEY_SPACE, false),
        '\n' | '\r' => (KeyCode::KEY_ENTER, false),
        '\t' => (KeyCode::KEY_TAB, false),
        '-' => (KeyCode::KEY_MINUS, false),
        '_' => (KeyCode::KEY_MINUS, true),
        '=' => (KeyCode::KEY_EQUAL, false),
        '+' => (KeyCode::KEY_EQUAL, true),
        '[' => (KeyCode::KEY_LEFTBRACE, false),
        '{' => (KeyCode::KEY_LEFTBRACE, true),
        ']' => (KeyCode::KEY_RIGHTBRACE, false),
        '}' => (KeyCode::KEY_RIGHTBRACE, true),
        '\\' => (KeyCode::KEY_BACKSLASH, false),
        '|' => (KeyCode::KEY_BACKSLASH, true),
        ';' => (KeyCode::KEY_SEMICOLON, false),
        ':' => (KeyCode::KEY_SEMICOLON, true),
        '\'' => (KeyCode::KEY_APOSTROPHE, false),
        '"' => (KeyCode::KEY_APOSTROPHE, true),
        '`' => (KeyCode::KEY_GRAVE, false),
        '~' => (KeyCode::KEY_GRAVE, true),
        ',' => (KeyCode::KEY_COMMA, false),
        '<' => (KeyCode::KEY_COMMA, true),
        '.' => (KeyCode::KEY_DOT, false),
        '>' => (KeyCode::KEY_DOT, true),
        '/' => (KeyCode::KEY_SLASH, false),
        '?' => (KeyCode::KEY_SLASH, true),
        '!' => (KeyCode::KEY_1, true),
        '@' => (KeyCode::KEY_2, true),
        '#' => (KeyCode::KEY_3, true),
        '$' => (KeyCode::KEY_4, true),
        '%' => (KeyCode::KEY_5, true),
        '^' => (KeyCode::KEY_6, true),
        '&' => (KeyCode::KEY_7, true),
        '*' => (KeyCode::KEY_8, true),
        '(' => (KeyCode::KEY_9, true),
        ')' => (KeyCode::KEY_0, true),
        _ => return None,
    })
}

/// macOS implementation using Cmd+V (Meta+V).
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct MacOsInputAdapter;

#[cfg(target_os = "macos")]
impl SystemInputAdapter for MacOsInputAdapter {
    /// Simulates Cmd+V keystroke injection on macOS.
    fn simulate_paste(&self) -> Result<(), DictationError> {
        let mut enigo = Enigo::new(&Settings::default()).map_err(|e| {
            log::error!(
                "[Dictation::Input] Failed to initialize Enigo on macOS: {:?}",
                e
            );
            DictationError::InputSimulationFailed {
                message: format!("Enigo initialization failed on macOS: {:?}", e),
            }
        })?;

        enigo.key(Key::Meta, Direction::Press).map_err(|e| {
            log::error!("[Dictation::Input] Failed to press Meta (Cmd) key: {:?}", e);
            DictationError::InputSimulationFailed {
                message: format!("Failed to press Meta: {:?}", e),
            }
        })?;

        enigo
            .key(Key::Unicode('v'), Direction::Click)
            .map_err(|e| {
                log::error!(
                    "[Dictation::Input] Failed to click 'v' key on macOS: {:?}",
                    e
                );
                DictationError::InputSimulationFailed {
                    message: format!("Failed to click 'v': {:?}", e),
                }
            })?;

        enigo.key(Key::Meta, Direction::Release).map_err(|e| {
            log::error!(
                "[Dictation::Input] Failed to release Meta (Cmd) key: {:?}",
                e
            );
            DictationError::InputSimulationFailed {
                message: format!("Failed to release Meta: {:?}", e),
            }
        })?;

        log::debug!("[Dictation::Input] macOS simulated paste (Cmd+V) executed successfully.");
        Ok(())
    }
}

/// Windows implementation using Ctrl+V via enigo's Win32 SendInput backend.
#[cfg(target_os = "windows")]
#[derive(Default)]
pub struct WindowsInputAdapter;

#[cfg(target_os = "windows")]
impl SystemInputAdapter for WindowsInputAdapter {
    fn has_focused_text_input(&self) -> Option<bool> {
        #[repr(C)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[repr(C)]
        struct GuiThreadInfo {
            cb_size: u32,
            flags: u32,
            hwnd_active: isize,
            hwnd_focus: isize,
            hwnd_capture: isize,
            hwnd_menu_owner: isize,
            hwnd_move_size: isize,
            hwnd_caret: isize,
            rc_caret: Rect,
        }
        extern "system" {
            fn GetGUIThreadInfo(id_thread: u32, lpgui: *mut GuiThreadInfo) -> i32;
        }
        let mut info = GuiThreadInfo {
            cb_size: std::mem::size_of::<GuiThreadInfo>() as u32,
            flags: 0,
            hwnd_active: 0,
            hwnd_focus: 0,
            hwnd_capture: 0,
            hwnd_menu_owner: 0,
            hwnd_move_size: 0,
            hwnd_caret: 0,
            rc_caret: Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
        };
        // SAFETY: `cb_size` is set to the exact struct size per Win32 contract.
        let ok = unsafe { GetGUIThreadInfo(0, &mut info) };
        if ok != 0 {
            Some(info.hwnd_focus != 0)
        } else {
            None
        }
    }

    /// Simulates Ctrl+V keystroke injection on Windows.
    fn simulate_paste(&self) -> Result<(), DictationError> {
        let mut enigo = Enigo::new(&Settings::default()).map_err(|e| {
            log::error!(
                "[Dictation::Input] Failed to initialize Enigo on Windows: {:?}",
                e
            );
            DictationError::InputSimulationFailed {
                message: format!("Enigo initialization failed on Windows: {:?}", e),
            }
        })?;

        enigo.key(Key::Control, Direction::Press).map_err(|e| {
            DictationError::InputSimulationFailed {
                message: format!("Failed to press Control on Windows: {:?}", e),
            }
        })?;

        enigo
            .key(Key::Unicode('v'), Direction::Click)
            .map_err(|e| DictationError::InputSimulationFailed {
                message: format!("Failed to click 'v' on Windows: {:?}", e),
            })?;

        enigo.key(Key::Control, Direction::Release).map_err(|e| {
            DictationError::InputSimulationFailed {
                message: format!("Failed to release Control on Windows: {:?}", e),
            }
        })?;

        log::debug!("[Dictation::Input] Windows simulated paste (Ctrl+V) executed successfully.");
        Ok(())
    }
}

/// Builds the shared unverified-injection error for blocked Wayland compositors.
fn unverified_injection_error() -> DictationError {
    DictationError::InputSimulationFailed {
        message: "Direct simulated paste is restricted by the Wayland compositor. Transcript remains available on clipboard.".into(),
    }
}

/// Reports whether the session compositor is known to swallow synthetic keystrokes without error.
fn is_blocking_compositor() -> bool {
    let desktop = var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_lowercase();
    desktop.contains("gnome") || desktop.contains("ubuntu")
}

/// Factory function to return the appropriate SystemInputAdapter for the current platform/session.
pub fn create_input_adapter() -> Box<dyn SystemInputAdapter> {
    #[cfg(target_os = "linux")]
    {
        let is_wayland = var("WAYLAND_DISPLAY").is_ok()
            || var("XDG_SESSION_TYPE")
                .map(|v| v.to_lowercase() == "wayland")
                .unwrap_or(false);

        if is_wayland {
            Box::new(WaylandInputAdapter)
        } else {
            Box::new(X11InputAdapter)
        }
    }

    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsInputAdapter)
    }

    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsInputAdapter)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        log::warn!("[Dictation::Input] Unsupported platform — falling back to X11InputAdapter.");
        Box::new(X11InputAdapter)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use evdev::KeyCode;

    use super::plan_uinput_typing;

    #[test]
    fn ascii_text_plans_with_shift_only_on_shifted_chars() {
        let plan = plan_uinput_typing("Hello, World!\n").expect("ASCII plans");
        assert_eq!(plan.len(), 14);
        assert_eq!(plan[0], (KeyCode::KEY_H, true));
        assert_eq!(plan[1], (KeyCode::KEY_E, false));
        assert_eq!(plan[5], (KeyCode::KEY_COMMA, false));
        assert_eq!(plan[12], (KeyCode::KEY_1, true));
        assert_eq!(plan[13], (KeyCode::KEY_ENTER, false));
    }

    #[test]
    fn unmappable_char_fails_preflight() {
        assert_eq!(plan_uinput_typing("café"), Err('é'));
        assert_eq!(plan_uinput_typing("a€b"), Err('€'));
    }

    #[test]
    fn full_key_set_covers_every_mappable_key() {
        let keys = super::full_us_key_set();
        assert!(keys.contains(KeyCode::KEY_LEFTSHIFT));
        assert!(keys.contains(KeyCode::KEY_A));
        assert!(keys.contains(KeyCode::KEY_ENTER));
        assert!(keys.contains(KeyCode::KEY_SLASH));
        // 26 letters + 10 digits + space/enter/tab + 11 punctuation base
        // keys (shifted variants share them) + leftshift.
        assert_eq!(keys.iter().count(), 51);
    }
}
