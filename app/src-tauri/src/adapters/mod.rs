pub mod tauri_alert_sink;
pub mod tauri_event_sink;
pub mod tauri_hotkey_driver;

pub use tauri_alert_sink::TauriAlertSink;
pub use tauri_event_sink::TauriEventSink;
#[cfg(not(desktop))]
pub use tauri_hotkey_driver::NoopHotkeyDriver;
#[cfg(desktop)]
pub use tauri_hotkey_driver::TauriHotkeyDriver;
