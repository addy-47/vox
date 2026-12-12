use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::core::{
    events::{is_pipeline_event, EventSink, IpcEvent, TrayWindowAction},
    state::{AppState, AppWindow},
};
use crate::services::remote::session::RemoteLinkState;

/// Tauri shell implementation of the core `EventSink` host port.
///
/// Owns the IPC dispatch table that previously lived in `core/events.rs`
/// (`emit_ipc` / `emit_ipc_to`), including the remote suppress/forward
/// policy (RULE-ARCH-06, remote-control-spec §9.2): while a remote
/// controller is connected, pipeline events are forwarded to the peer and
/// suppressed locally; all other events go to both surfaces.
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
        if matches!(event, IpcEvent::ToggleTray) {
            let app = self.app.clone();
            self.runtime_handle.spawn(async move {
                let _ = dispatch_broadcast(&app, IpcEvent::ToggleTray);
            });
            return Ok(());
        }
        dispatch_broadcast(&self.app, event).map_err(|e| e.to_string())
    }

    fn emit_to(&self, target: AppWindow, event: IpcEvent) -> Result<(), String> {
        if matches!(event, IpcEvent::ToggleTray) {
            let app = self.app.clone();
            self.runtime_handle.spawn(async move {
                let _ = dispatch_targeted(&app, target, IpcEvent::ToggleTray);
            });
            return Ok(());
        }
        dispatch_targeted(&self.app, target, event).map_err(|e| e.to_string())
    }

    fn tray_window_action(&self, action: TrayWindowAction) -> Result<(), String> {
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
            }
        });
        Ok(())
    }
}

fn event_to_value(event: &IpcEvent) -> Option<serde_json::Value> {
    match event {
        IpcEvent::StateChanged(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::TranscriptPartial(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::TranscriptFinal(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::LlmToken(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::ModelProgress(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::Telemetry(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::SystemStats(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::TurnMetrics(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::SettingsUpdated => Some(serde_json::json!({})),
        IpcEvent::EngineRestartState(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::NotificationCreated(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::NotificationUpdated(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::PersonalMemoryUpdated(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::SessionsChanged => Some(serde_json::json!({})),
        IpcEvent::MemoryIngestionUpdated => Some(serde_json::json!({})),
        IpcEvent::RemoteStateChanged(_) => None,
        IpcEvent::RemotePairingStateChanged(_) => None,
        IpcEvent::ToolActivity(payload) => serde_json::to_value(payload).ok(),
        IpcEvent::ToggleTray => None,
    }
}

fn should_suppress_and_forward<R: Runtime>(app: &AppHandle<R>, event: &IpcEvent) -> bool {
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        if state.remote_manager.state() == RemoteLinkState::Connected {
            if let Some(val) = event_to_value(event) {
                state.remote_manager.forward_event(event.name(), val);
            }
            if is_pipeline_event(event.name()) {
                return true;
            }
        }
    }
    false
}

/// Emits a canonical IPC event broadcast to all webview windows.
fn dispatch_broadcast<R: Runtime>(
    app: &AppHandle<R>,
    event: IpcEvent,
) -> Result<(), tauri::Error> {
    if should_suppress_and_forward(app, &event) {
        return Ok(());
    }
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
    if should_suppress_and_forward(app, &event) {
        return Ok(());
    }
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
