use std::sync::Arc;

use tauri::{AppHandle, Manager, Runtime};

use vox_core::core::state::AppState;

use vox_core::core::events::{AlertSink, DeliveryOutcome, Severity, TransientAlert};
use vox_core::services::notifications::transient::PermissionStatus;

/// Tauri shell implementation of the core `AlertSink` host port.
///
/// Desktop alerts go to the host OS notification daemon via `crate::toast`
/// (notify-send / osascript / WinRT); Android alerts use notification
/// channels from `tauri-plugin-notification`. This file previously lived
/// in `services/notifications/transient.rs` as free functions over
/// `AppHandle`; as shell code it may keep using Tauri APIs freely.
pub struct TauriAlertSink<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> TauriAlertSink<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: Runtime> AlertSink for TauriAlertSink<R> {
    fn deliver_transient(&self, alert: &TransientAlert<'_>) -> DeliveryOutcome {
        #[cfg(desktop)]
        {
            deliver_desktop(&self.app, alert)
        }

        #[cfg(not(desktop))]
        {
            deliver_android(&self.app, alert)
        }
    }

    fn show_replaceable(
        &self,
        title: &str,
        message: &str,
        severity: Severity,
        duration_ms: u64,
    ) -> u32 {
        let Some(state) = self.app.try_state::<Arc<AppState>>() else {
            return 0;
        };
        crate::toast::show_replaceable_toast(title, message, severity, duration_ms, &state.paths)
    }

    fn update_replaceable(
        &self,
        server_id: u32,
        title: &str,
        message: &str,
        severity: Severity,
        duration_ms: u64,
    ) {
        let Some(state) = self.app.try_state::<Arc<AppState>>() else {
            return;
        };
        crate::toast::update_replaceable_toast(server_id, title, message, severity, duration_ms, &state.paths);
    }
}

// ─── Desktop: host OS notification daemon ────────────────────────────────────

#[cfg(desktop)]
fn deliver_desktop<R: Runtime>(
    app: &AppHandle<R>,
    alert: &TransientAlert<'_>,
) -> DeliveryOutcome {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return DeliveryOutcome::Failed;
    };
    match crate::toast::show_toast(
        app,
        alert.title,
        alert.message,
        alert.severity,
        alert.duration_ms,
        &state.paths,
    ) {
        crate::toast::ToastDeliveryOutcome::Shown => DeliveryOutcome::Shown,
        crate::toast::ToastDeliveryOutcome::Failed => DeliveryOutcome::Failed,
    }
}

/// Desktop has no runtime notification permission to query or request.
#[cfg(desktop)]
pub fn permission_status<R: Runtime>(_app: &AppHandle<R>) -> PermissionStatus {
    PermissionStatus::NotApplicable
}

#[cfg(desktop)]
pub fn request_permission<R: Runtime>(_app: &AppHandle<R>) -> PermissionStatus {
    PermissionStatus::NotApplicable
}

// ─── Android: notification channels ──────────────────────────────────────────

#[cfg(target_os = "android")]
const CHANNEL_INFO: &str = "vox_info";

#[cfg(target_os = "android")]
const CHANNEL_URGENT: &str = "vox_urgent";

#[cfg(target_os = "android")]
const SLOT_INFO: i32 = 1001;

#[cfg(target_os = "android")]
const SLOT_URGENT: i32 = 1002;

#[cfg(target_os = "android")]
const DEFAULT_DURATION_MS: u64 = 3000;

#[cfg(target_os = "android")]
const NOTIFICATION_ICON: &str = "ic_vox_notification";

/// `Low` keeps background maintenance out of the user's way; `High` is the
/// only importance that overlays other apps, and the only one the system does
/// not suppress while Vox is in the foreground.
#[cfg(target_os = "android")]
fn channel_for(severity: vox_core::core::events::Severity) -> (&'static str, i32) {
    match severity {
        vox_core::core::events::Severity::Info => (CHANNEL_INFO, SLOT_INFO),
        vox_core::core::events::Severity::Warning | vox_core::core::events::Severity::Critical => (CHANNEL_URGENT, SLOT_URGENT),
    }
}

#[cfg(target_os = "android")]
fn deliver_android<R: Runtime>(
    app: &AppHandle<R>,
    alert: &TransientAlert<'_>,
) -> DeliveryOutcome {
    use tauri_plugin_notification::NotificationExt;

    let (channel_id, id) = channel_for(alert.severity);
    let notification = app.notification();

    let posted = notification
        .builder()
        .id(id)
        .title(alert.title)
        .body(alert.message)
        .channel_id(channel_id)
        .icon(NOTIFICATION_ICON)
        .auto_cancel()
        .show();

    if let Err(e) = posted {
        log::warn!(
            "[Notification::Android] Failed to post transient alert: {}",
            e
        );
        return DeliveryOutcome::Failed;
    }

    schedule_dismissal(app, id, alert.duration_ms);
    DeliveryOutcome::Shown
}

/// Removes the notification after its duration.
///
/// INVARIANT: best-effort. If Android kills the process first the notification
/// stays posted, which beats losing a real alert.
#[cfg(target_os = "android")]
fn schedule_dismissal<R: Runtime>(app: &AppHandle<R>, id: i32, duration_ms: Option<u64>) {
    use tauri_plugin_notification::NotificationExt;

    let wait = std::time::Duration::from_millis(duration_ms.unwrap_or(DEFAULT_DURATION_MS));

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(wait).await;
        if let Err(e) = app_handle.notification().remove_active(vec![id]) {
            log::debug!(
                "[Notification::Android] Dismissal of {} did not apply: {}",
                id,
                e
            );
        }
    });
}

/// Creates the notification channels. Safe to call on every launch.
///
/// INVARIANT: never delete and recreate. Channel importance is write-once by
/// the platform; recreating discards the user's override in Settings.
#[cfg(target_os = "android")]
pub fn ensure_channels<R: Runtime>(app: &AppHandle<R>) {
    use tauri_plugin_notification::{Channel, Importance, NotificationExt};

    let notification = app.notification();

    for channel in [
        Channel::builder(CHANNEL_INFO, "Vox updates")
            .description("Routine background progress.")
            .importance(Importance::Low)
            .build(),
        Channel::builder(CHANNEL_URGENT, "Vox alerts")
            .description("Problems that need your attention.")
            .importance(Importance::High)
            .build(),
    ] {
        if let Err(e) = notification.create_channel(channel) {
            log::warn!("[Notification::Android] Failed to create channel: {}", e);
        }
    }
}

#[cfg(target_os = "android")]
pub fn permission_status<R: Runtime>(app: &AppHandle<R>) -> PermissionStatus {
    use tauri_plugin_notification::{NotificationExt, PermissionState};

    match app.notification().permission_state() {
        Ok(PermissionState::Granted) => PermissionStatus::Granted,
        Ok(PermissionState::Denied) => PermissionStatus::Denied,
        Ok(PermissionState::Prompt | PermissionState::PromptWithRationale) => {
            PermissionStatus::NotAsked
        }
        Err(e) => {
            log::warn!(
                "[Notification::Android] Permission state unavailable: {}",
                e
            );
            PermissionStatus::Unavailable
        }
    }
}

#[cfg(target_os = "android")]
pub fn request_permission<R: Runtime>(app: &AppHandle<R>) -> PermissionStatus {
    use tauri_plugin_notification::{NotificationExt, PermissionState};

    let current = permission_status(app);
    if current == PermissionStatus::Granted {
        return PermissionStatus::Granted;
    }

    match app.notification().request_permission() {
        Ok(PermissionState::Granted) => PermissionStatus::Granted,
        Ok(PermissionState::Denied) => PermissionStatus::Denied,
        Ok(PermissionState::Prompt | PermissionState::PromptWithRationale) => {
            PermissionStatus::NotAsked
        }
        Err(e) => {
            log::warn!(
                "[Notification::Android] Permission request failed: {}",
                e
            );
            PermissionStatus::Unavailable
        }
    }
}
