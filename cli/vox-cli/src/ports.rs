//! CLI host-port implementations (RULE-ARCH-03): stderr/stdout sinks and
//! the D10 hotkey driver (Wayland = no-op registration; X11/macOS/Windows
//! via `global-hotkey`).

use std::sync::{Arc, Mutex, MutexGuard};

use global_hotkey::{
    hotkey::{HotKey, HotKeyParseError},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use tokio::sync::mpsc::UnboundedSender;
use vox_core::{
    core::{
        error::DictationError,
        events::{
            AlertSink, DeliveryOutcome, EventSink, HaloWindowAction, HotkeyAction, HotkeyDriver,
            IpcEvent, Severity, TransientAlert,
        },
        state::AppWindow,
    },
    services::notifications::desktop_toast,
    utils::paths::VoxPaths,
};

/// Events as JSON lines on stderr; final transcripts additionally as
/// plain text on stdout when `--output stdout` is effective.
pub struct CliEventSink {
    stdout_transcripts: bool,
}

impl CliEventSink {
    pub fn new(stdout_transcripts: bool) -> Self {
        Self { stdout_transcripts }
    }
}

impl EventSink for CliEventSink {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        if self.stdout_transcripts {
            if let IpcEvent::TranscriptFinal(payload) = &event {
                anstream::println!("{}", payload.text);
            }
        }
        let payload = serde_json::to_value(&event).unwrap_or(serde_json::Value::Null);
        let line = serde_json::json!({ "event": event.name(), "payload": payload });
        anstream::eprintln!("{line}");
        Ok(())
    }

    fn emit_to(&self, _target: AppWindow, event: IpcEvent) -> Result<(), String> {
        self.emit(event)
    }

    fn halo_window_action(&self, _action: HaloWindowAction) {}
}

/// Alerts as stderr lines plus OS-native toasts via core's shared
/// desktop dispatch. Replaceable cards carry a real server id on Linux
/// (notify-send `--print-id`), so core's live-partial updates replace
/// in place; the stderr line prints once — on show success here, or via
/// core's `deliver_transient` fallback when show returns 0.
pub struct CliAlertSink {
    paths: Arc<VoxPaths>,
}

impl CliAlertSink {
    pub fn new(paths: Arc<VoxPaths>) -> Self {
        Self { paths }
    }
}

impl AlertSink for CliAlertSink {
    fn deliver_transient(&self, alert: &TransientAlert<'_>) -> DeliveryOutcome {
        anstream::eprintln!(
            "[alert:{:?}] {}: {}",
            alert.severity,
            alert.title,
            alert.message
        );
        desktop_toast::dispatch_desktop_toast(
            alert.title,
            alert.message,
            alert.severity,
            alert.duration_ms,
            &self.paths,
        )
    }

    fn show_replaceable(
        &self,
        title: &str,
        message: &str,
        severity: Severity,
        duration_ms: u64,
    ) -> u32 {
        let server_id = desktop_toast::show_desktop_replaceable(
            title,
            message,
            severity,
            duration_ms,
            &self.paths,
        );
        if server_id != 0 {
            anstream::eprintln!("[alert:{severity:?}] {title}: {message}");
        }
        server_id
    }

    fn update_replaceable(
        &self,
        server_id: u32,
        title: &str,
        message: &str,
        severity: Severity,
        duration_ms: u64,
    ) {
        desktop_toast::update_desktop_replaceable(
            server_id,
            title,
            message,
            severity,
            duration_ms,
            &self.paths,
        );
    }
}

struct DriverState {
    manager: Option<GlobalHotKeyManager>,
    registered: Option<HotKey>,
    tx: Option<UnboundedSender<HotkeyAction>>,
    pump_started: bool,
}

/// D10: on Linux Wayland there is no in-process shortcut registration —
/// the GNOME binding fires `vox-trigger`, which reaches this same
/// channel over `vox.sock`; registration is a no-op. Everywhere else the
/// `global-hotkey` crate binds the shortcut (Linux X11 only upstream;
/// macOS/Windows managers are created on the registering thread, which
/// is best-effort there: macOS wants the main thread's event loop).
pub struct CliHotkeyDriver {
    state: Arc<Mutex<DriverState>>,
}

impl CliHotkeyDriver {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(DriverState {
                manager: None,
                registered: None,
                tx: None,
                pump_started: false,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, DriverState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for CliHotkeyDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyDriver for CliHotkeyDriver {
    fn register(
        &self,
        shortcut_str: &str,
        hotkey_tx: UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        let mut state = self.lock();
        // Trait contract: unregister the previous binding before binding.
        if let Some(previous) = state.registered.take() {
            if let Some(manager) = &state.manager {
                if let Err(e) = manager.unregister(previous) {
                    anstream::eprintln!("[cli-hotkey] unregister previous failed: {e}");
                }
            }
        }
        state.tx = None;

        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            let _ = hotkey_tx;
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        if on_wayland() {
            return Ok(());
        }
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        register_with_global_hotkey(&mut state, &self.state, shortcut_str, hotkey_tx)
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn register_with_global_hotkey(
    state: &mut DriverState,
    shared: &Arc<Mutex<DriverState>>,
    shortcut_str: &str,
    hotkey_tx: UnboundedSender<HotkeyAction>,
) -> Result<(), DictationError> {
    let hotkey: HotKey = shortcut_str.parse().map_err(|e: HotKeyParseError| {
        DictationError::HotkeyRegistrationFailed {
            message: format!("cannot parse hotkey '{shortcut_str}': {e}"),
        }
    })?;
    if state.manager.is_none() {
        state.manager = Some(GlobalHotKeyManager::new().map_err(|e| {
            DictationError::HotkeyRegistrationFailed {
                message: format!("global hotkey manager unavailable: {e}"),
            }
        })?);
    }
    let Some(manager) = state.manager.as_ref() else {
        return Err(DictationError::HotkeyRegistrationFailed {
            message: "global hotkey manager unavailable".to_string(),
        });
    };
    manager
        .register(hotkey)
        .map_err(|e| DictationError::HotkeyRegistrationFailed {
            message: format!("cannot register hotkey '{shortcut_str}': {e}"),
        })?;
    state.registered = Some(hotkey);
    state.tx = Some(hotkey_tx);
    if !state.pump_started {
        state.pump_started = true;
        spawn_pump(Arc::clone(shared));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn spawn_pump(state: Arc<Mutex<DriverState>>) {
    let builder = std::thread::Builder::new().name("vox-cli-hotkey-pump".to_string());
    let spawned = builder.spawn(move || {
        loop {
            match GlobalHotKeyEvent::receiver().try_recv() {
                Ok(event) => {
                    let action = match event.state {
                        HotKeyState::Pressed => HotkeyAction::Press,
                        HotKeyState::Released => HotkeyAction::Release,
                    };
                    let (tx, registered_id) = {
                        let guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        (
                            guard.tx.clone(),
                            guard.registered.as_ref().map(|hotkey| hotkey.id()),
                        )
                    };
                    if registered_id == Some(event.id) {
                        if let Some(tx) = tx {
                            if tx.send(action).is_err() {
                                break;
                            }
                        }
                    }
                }
                Err(_) => {
                    // Empty (normal) or Disconnected (global receiver is a
                    // process-lifetime static, so Empty in practice).
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
    });
    if let Err(e) = spawned {
        anstream::eprintln!("[cli-hotkey] failed to spawn event pump: {e}");
    }
}

#[cfg(target_os = "linux")]
fn on_wayland() -> bool {
    match std::env::var("WAYLAND_DISPLAY") {
        Ok(value) if !value.is_empty() => return true,
        _ => {}
    }
    std::env::var("XDG_SESSION_TYPE")
        .map(|value| value.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
}
