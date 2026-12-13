use tauri::{AppHandle, Emitter, Runtime};

use std::sync::Arc;

use vox_core::core::{
    events::{EventSink, IpcEvent, TrayWindowAction},
    state::{AppState, AppWindow},
};

/// Tauri shell implementation of the core `EventSink` host port.
///
/// Owns the IPC dispatch table that previously lived in `core/events.rs`
/// (`emit_ipc` / `emit_ipc_to`) as a dumb broadcast/targeted dispatch.
/// The §9.2 remote suppress/forward policy lives in core
/// (`CoreEventBus`, RULE-ARCH-06); this adapter only delivers.
///
/// RULE-ARCH-07 audit: no arm constructs, resizes, or queries windows on
/// the caller thread; every arm is a fire-and-forget `emit`/`emit_to`. The
/// window-adjacent `ToggleTray` arm is dispatched through the tokio runtime
/// handle so a caller on the router thread never waits on UI work.
pub struct TauriEventSink<R: Runtime> {
    app: AppHandle<R>,
    runtime_handle: tokio::runtime::Handle,
}

impl<R: Runtime> TauriEventSink<R> {
    pub fn new(app: AppHandle<R>, runtime_handle: tokio::runtime::Handle) -> Self {
        Self {
            app,
            runtime_handle,
        }
    }
}

impl<R: Runtime> EventSink for TauriEventSink<R> {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        dispatch_broadcast(&self.app, event).map_err(|e| e.to_string())
    }

    fn emit_to(&self, target: AppWindow, event: IpcEvent) -> Result<(), String> {
        dispatch_targeted(&self.app, target, event).map_err(|e| e.to_string())
    }

    fn tray_window_action(&self, action: TrayWindowAction) {
        let app = self.app.clone();
        self.runtime_handle.spawn(async move {
            match action {
                TrayWindowAction::Ensure => {
                    if let Err(e) = crate::tray::ensure_tray_window(&app) {
                        log::warn!("[EventSink::Tray] Failed to ensure tray window: {}", e);
                    }
                }
                TrayWindowAction::ShowAndNotify => {
                    match crate::tray::ensure_tray_window(&app) {
                        Ok(window) => {
                            crate::tray::setup_linux_virtual_layer(&app, AppWindow::Tray.as_str());
                            let _ = window.show();
                            if let Err(e) = dispatch_targeted(
                                &app,
                                AppWindow::Tray,
                                IpcEvent::ToggleTray,
                            ) {
                                log::warn!(
                                    "[EventSink::Tray] Failed to emit toggle_tray: {}",
                                    e
                                );
                            }
                        }
                        Err(e) => {
                            log::warn!("[EventSink::Tray] Failed to ensure tray window: {}", e);
                        }
                    }
                }
                TrayWindowAction::Destroy => {
                    crate::tray::destroy_tray_window(&app);
                }
                TrayWindowAction::UpdateMenu => {
                    use tauri::Manager;

                    let shell_state = app.try_state::<crate::ShellState>();
                    let app_state = app.try_state::<Arc<AppState>>();
                    if let (Some(shell_state), Some(app_state)) = (shell_state, app_state) {
                        crate::tray::update_tray_menu_state(&shell_state, &app_state);
                    }
                }
            }
        });
    }
}

/// Emits a canonical IPC event broadcast to all webview windows.
fn dispatch_broadcast<R: Runtime>(
    app: &AppHandle<R>,
    event: IpcEvent,
) -> Result<(), tauri::Error> {
    let name = event.name();
    match event {
        IpcEvent::StateChanged(payload) => app.emit(name, payload),
        IpcEvent::TranscriptPartial(payload) => app.emit(name, payload),
        IpcEvent::TranscriptFinal(payload) => app.emit(name, payload),
        IpcEvent::LlmToken(payload) => app.emit(name, payload),
        IpcEvent::ModelProgress(payload) => app.emit(name, payload),
        IpcEvent::Telemetry(payload) => app.emit(name, payload),
        IpcEvent::SystemStats(payload) => app.emit(name, payload),
        IpcEvent::TurnMetrics(payload) => app.emit(name, payload),
        IpcEvent::SettingsUpdated => app.emit(name, ()),
        IpcEvent::EngineRestartState(payload) => app.emit(name, payload),
        IpcEvent::ToggleTray => app.emit(name, ()),
        IpcEvent::NotificationCreated(payload) => app.emit(name, payload),
        IpcEvent::NotificationUpdated(payload) => app.emit(name, payload),
        IpcEvent::PersonalMemoryUpdated(payload) => app.emit(name, payload),
        IpcEvent::SessionsChanged => app.emit(name, ()),
        IpcEvent::MemoryIngestionUpdated => app.emit(name, ()),
        IpcEvent::RemoteStateChanged(payload) => app.emit(name, payload),
        IpcEvent::RemotePairingStateChanged(payload) => app.emit(name, payload),
        IpcEvent::ToolActivity(payload) => app.emit(name, payload),
    }
}

/// Emits a canonical IPC event targeted to a specific webview window.
fn dispatch_targeted<R: Runtime>(
    app: &AppHandle<R>,
    target: AppWindow,
    event: IpcEvent,
) -> Result<(), tauri::Error> {
    let name = event.name();
    let target_str = target.as_str();
    match event {
        IpcEvent::StateChanged(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::TranscriptPartial(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::TranscriptFinal(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::LlmToken(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::ModelProgress(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::Telemetry(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::SystemStats(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::TurnMetrics(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::SettingsUpdated => app.emit_to(target_str, name, ()),
        IpcEvent::EngineRestartState(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::ToggleTray => app.emit_to(target_str, name, ()),
        IpcEvent::NotificationCreated(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::NotificationUpdated(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::PersonalMemoryUpdated(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::SessionsChanged => app.emit_to(target_str, name, ()),
        IpcEvent::MemoryIngestionUpdated => app.emit_to(target_str, name, ()),
        IpcEvent::RemoteStateChanged(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::RemotePairingStateChanged(payload) => app.emit_to(target_str, name, payload),
        IpcEvent::ToolActivity(payload) => app.emit_to(target_str, name, payload),
    }
}
