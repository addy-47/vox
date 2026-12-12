pub mod remote_gateway;
pub mod tauri_alert_sink;
pub mod tauri_event_sink;
pub mod tauri_hotkey_driver;

pub use tauri_alert_sink::TauriAlertSink;
pub use tauri_event_sink::TauriEventSink;
#[cfg(desktop)]
pub use tauri_hotkey_driver::TauriHotkeyDriver;
#[cfg(not(desktop))]
pub use tauri_hotkey_driver::NoopHotkeyDriver;
