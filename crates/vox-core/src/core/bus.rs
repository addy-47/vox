use std::sync::Arc;

use crate::{
    core::{
        events::{is_pipeline_event, EventSink, HaloWindowAction, IpcEvent},
        state::AppWindow,
    },
    services::remote::session::{RemoteLinkState, RemoteSessionManager},
};

/// Core-owned event fanout (RULE-ARCH-06): applies the remote-control
/// §9.2 suppress/forward policy between core emitters and the host sink.
/// Constructed once at boot around the shell sink and the pre-built
/// remote manager, then installed as `AppState::event_sink`.
pub struct CoreEventBus {
    sink: Arc<dyn EventSink>,
    remote_manager: Arc<RemoteSessionManager>,
}

impl EventSink for CoreEventBus {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        if self.should_suppress_and_forward(&event) {
            return Ok(());
        }
        self.sink.emit(event)
    }

    fn emit_to(&self, target: AppWindow, event: IpcEvent) -> Result<(), String> {
        if self.should_suppress_and_forward(&event) {
            return Ok(());
        }
        self.sink.emit_to(target, event)
    }

    fn halo_window_action(&self, action: HaloWindowAction) {
        self.sink.halo_window_action(action);
    }
}

impl CoreEventBus {
    pub fn new(sink: Arc<dyn EventSink>, remote_manager: Arc<RemoteSessionManager>) -> Self {
        Self {
            sink,
            remote_manager,
        }
    }

    fn should_suppress_and_forward(&self, event: &IpcEvent) -> bool {
        if self.remote_manager.state() == RemoteLinkState::Connected {
            if let Some(val) = event_to_value(event) {
                self.remote_manager.forward_event(event.name(), val);
            }
            if is_pipeline_event(event.name()) {
                return true;
            }
        }
        false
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
        IpcEvent::ShowHalo => None,
        IpcEvent::HideHalo => None,
        IpcEvent::DictationFeedback(payload) => serde_json::to_value(payload).ok(),
    }
}
