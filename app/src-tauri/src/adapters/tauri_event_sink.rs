use std::{
    sync::{atomic::Ordering, Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use tauri::{AppHandle, Emitter, Manager, Runtime};
use vox_core::core::{
    events::{EventSink, HaloWindowAction, IpcEvent, Severity, TransientAlert},
    state::{AppState, AppWindow},
};

use vox_core::core::events::{DictationFeedbackPayload, DictationFeedbackPhase};

/// Identical fallback alerts inside this window collapse to one toast.
const FALLBACK_DEDUPE_WINDOW: Duration = Duration::from_secs(3);

/// Tauri shell implementation of the core `EventSink` host port.
///
/// Owns the IPC dispatch table that previously lived in `core/events.rs`
/// (`emit_ipc` / `emit_ipc_to`) as a dumb broadcast/targeted dispatch.
/// The §9.2 remote suppress/forward policy lives in core
/// (`CoreEventBus`, RULE-ARCH-06); this adapter only delivers.
///
/// RULE-ARCH-07 audit: no arm constructs, resizes, or queries windows on
/// the caller thread; broadcast/targeted arms are fire-and-forget
/// `emit`/`emit_to`. `halo_window_action` runs on the tokio runtime
/// handle; its `ShowHalo` notification emits synchronously inside that
/// task via `dispatch_targeted` (no per-event spawn).
pub struct TauriEventSink<R: Runtime> {
    app: AppHandle<R>,
    runtime_handle: tokio::runtime::Handle,
    // Interior slot: the bridge binds AFTER `VoxRuntime::boot` (which runs
    // the stale-socket sweep), so the sink is built first and the bridge
    // is attached by setter once boot completes.
    pill_bridge: Arc<RwLock<Option<Arc<crate::gnome_pill::PillBridge>>>>,
    last_fallback: Arc<Mutex<Option<(String, Instant)>>>,
}

impl<R: Runtime> TauriEventSink<R> {
    pub fn new(app: AppHandle<R>, runtime_handle: tokio::runtime::Handle) -> Self {
        Self {
            app,
            runtime_handle,
            pill_bridge: Arc::new(RwLock::new(None)),
            last_fallback: Arc::new(Mutex::new(None)),
        }
    }

    /// Attaches (or replaces) the GNOME pill UDS bridge after boot
    /// (GNOME Wayland GUI only).
    pub fn set_pill_bridge(&self, bridge: Option<Arc<crate::gnome_pill::PillBridge>>) {
        if let Ok(mut slot) = self.pill_bridge.write() {
            *slot = bridge;
        }
    }

    fn pill_bridge(&self) -> Option<Arc<crate::gnome_pill::PillBridge>> {
        self.pill_bridge
            .read()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// True when the GNOME surface is selected and an extension client is
    /// connected to the bridge.
    fn gnome_pill_live(&self) -> bool {
        crate::halo_surface::resolve() == crate::halo_surface::HaloSurface::GnomePill
            && self.pill_bridge().is_some_and(|b| b.is_connected())
    }

    /// Routes one no-live-pill feedback message to the wired alert/toast
    /// sink so a dictation toggle is never silent on GNOME Wayland.
    fn deliver_fallback(&self, message: String) {
        let app = self.app.clone();
        let dedupe = Arc::clone(&self.last_fallback);
        self.runtime_handle.spawn(async move {
            deliver_fallback_alert(&app, &dedupe, &message);
        });
    }
}

/// Delivers one fallback alert via the managed state's `AlertSink`
/// (desktop: native OS toast). Identical repeats inside
/// [`FALLBACK_DEDUPE_WINDOW`] collapse to a single toast.
fn deliver_fallback_alert<R: Runtime>(
    app: &AppHandle<R>,
    dedupe: &Arc<Mutex<Option<(String, Instant)>>>,
    message: &str,
) {
    if let Ok(mut last) = dedupe.lock() {
        let duplicate = last
            .as_ref()
            .is_some_and(|(prev, at)| prev == message && at.elapsed() < FALLBACK_DEDUPE_WINDOW);
        if duplicate {
            return;
        }
        *last = Some((message.to_string(), Instant::now()));
    }
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        state.alert_sink.deliver_transient(&TransientAlert {
            title: "Dictation",
            message,
            severity: Severity::Info,
            duration_ms: Some(3000),
        });
    } else {
        log::warn!(
            "[EventSink::Halo] No live GNOME pill and no alert sink available; feedback dropped: {message}"
        );
    }
}

/// The fallback message for one dictation-feedback payload, if any.
/// Only toggle-relevant beats alert: listening start and terminal
/// receipt. Partial/speaking beats never toast (they would flood).
fn fallback_message(payload: &DictationFeedbackPayload) -> Option<String> {
    match payload.phase {
        DictationFeedbackPhase::Listening => Some("Listening...".to_string()),
        DictationFeedbackPhase::Idle => payload.terminal.clone(),
        DictationFeedbackPhase::Speaking | DictationFeedbackPhase::Finalizing => None,
    }
}

impl<R: Runtime> EventSink for TauriEventSink<R> {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        if let IpcEvent::DictationFeedback(payload) = &event {
            if !self.gnome_pill_live()
                && crate::halo_surface::resolve() == crate::halo_surface::HaloSurface::GnomePill
            {
                if let Some(message) = fallback_message(payload) {
                    self.deliver_fallback(message);
                }
            }
        }
        if let Some(bridge) = self.pill_bridge() {
            match &event {
                IpcEvent::DictationFeedback(payload) => bridge.feedback(payload),
                IpcEvent::Telemetry(payload) => bridge.level(payload.energy),
                IpcEvent::SettingsUpdated => {
                    use tauri::Manager;
                    if let Some(state) = self.app.try_state::<Arc<AppState>>() {
                        if let Ok(settings) = state.settings.read() {
                            let (background, accent) = crate::gnome_pill::resolve_theme_colors(
                                &settings.appearance.theme,
                                &settings.appearance.dark_bg,
                                &settings.appearance.light_bg,
                                &settings.appearance.dark_accent,
                                &settings.appearance.light_accent,
                            );
                            bridge.set_theme(background, accent);
                        }
                    }
                }
                _ => {}
            }
        }
        dispatch_broadcast(&self.app, event).map_err(|e| e.to_string())
    }

    fn emit_to(&self, target: AppWindow, event: IpcEvent) -> Result<(), String> {
        dispatch_targeted(&self.app, target, event).map_err(|e| e.to_string())
    }

    fn halo_window_action(&self, action: HaloWindowAction) {
        let app = self.app.clone();
        let bridge = self.pill_bridge();
        let last_fallback = Arc::clone(&self.last_fallback);
        self.runtime_handle.spawn(async move {
            match action {
                HaloWindowAction::Ensure => {
                    if let Err(e) = crate::halo::ensure_halo_window(&app) {
                        log::warn!("[EventSink::Halo] Failed to ensure halo window: {}", e);
                    }
                }
                HaloWindowAction::Show => {
                    if crate::halo_surface::resolve() == crate::halo_surface::HaloSurface::GnomePill
                    {
                        use tauri::Manager;
                        if let Some(state) = app.try_state::<Arc<AppState>>() {
                            state.hud_visible.store(true, Ordering::Relaxed);
                        }
                        if let Some(bridge) = &bridge {
                            if bridge.is_connected() {
                                bridge.show();
                            } else {
                                deliver_fallback_alert(&app, &last_fallback, "Listening...");
                            }
                        } else {
                            deliver_fallback_alert(&app, &last_fallback, "Listening...");
                        }
                        if let Err(e) = dispatch_targeted(&app, AppWindow::Halo, IpcEvent::ShowHalo)
                        {
                            log::warn!("[EventSink::Halo] Failed to emit show_halo: {}", e);
                        }
                    } else {
                        match crate::halo::ensure_halo_window(&app) {
                            Ok(window) => {
                                crate::halo::position_halo_window(&window).await;
                                if window.show().is_ok() {
                                    use tauri::Manager;

                                    if let Some(state) = app.try_state::<Arc<AppState>>() {
                                        state.hud_visible.store(true, Ordering::Relaxed);
                                    }
                                }
                                if let Err(e) =
                                    dispatch_targeted(&app, AppWindow::Halo, IpcEvent::ShowHalo)
                                {
                                    log::warn!("[EventSink::Halo] Failed to emit show_halo: {}", e);
                                }
                            }
                            Err(e) => {
                                log::warn!("[EventSink::Halo] Failed to ensure halo window: {}", e);
                            }
                        }
                    }
                }
                HaloWindowAction::Destroy => {
                    if let Some(bridge) = &bridge {
                        bridge.hide();
                    }
                    crate::halo::destroy_halo_window(&app);
                    use tauri::Manager;

                    if let Some(state) = app.try_state::<Arc<AppState>>() {
                        state.hud_visible.store(false, Ordering::Relaxed);
                    }
                }
                HaloWindowAction::UpdateMenu => {
                    use tauri::Manager;

                    let shell_state = app.try_state::<crate::ShellState>();
                    let app_state = app.try_state::<Arc<AppState>>();
                    if let (Some(shell_state), Some(app_state)) = (shell_state, app_state) {
                        crate::halo::update_tray_menu_state(&shell_state, &app_state);
                    }
                }
            }
        });
    }
}

/// Emits a canonical IPC event broadcast to all webview windows.
fn dispatch_broadcast<R: Runtime>(app: &AppHandle<R>, event: IpcEvent) -> Result<(), tauri::Error> {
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
        IpcEvent::ShowHalo => app.emit(name, ()),
        IpcEvent::HideHalo => app.emit(name, ()),
        IpcEvent::DictationFeedback(payload) => app.emit(name, payload),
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
        IpcEvent::ShowHalo => app.emit_to(target_str, name, ()),
        IpcEvent::HideHalo => app.emit_to(target_str, name, ()),
        IpcEvent::DictationFeedback(payload) => app.emit_to(target_str, name, payload),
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
