//! Thin shell wrappers over core's shared desktop-toast dispatch
//! (`vox_core::services::notifications::desktop_toast`, moved here in
//! G2 so every shell delivers OS-native toasts identically).

use tauri::AppHandle;
use vox_core::{
    core::events::{DeliveryOutcome, Severity},
    services::notifications::desktop_toast,
    utils::paths::VoxPaths,
};

/// Delivery outcome of attempting to dispatch a toast notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastDeliveryOutcome {
    /// Native desktop notification successfully scheduled and displayed.
    Shown,
    /// Desktop notification dispatch failed.
    Failed,
}

fn map_outcome(outcome: DeliveryOutcome) -> ToastDeliveryOutcome {
    match outcome {
        DeliveryOutcome::Shown => ToastDeliveryOutcome::Shown,
        DeliveryOutcome::Failed => ToastDeliveryOutcome::Failed,
    }
}

/// Dispatches an ephemeral desktop alert directly to the native host OS notification daemon.
pub fn show_toast<R: tauri::Runtime>(
    _app: &AppHandle<R>,
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: Option<u64>,
    paths: &VoxPaths,
) -> ToastDeliveryOutcome {
    dispatch_native_notification(title, message, severity, duration_ms, paths)
}

/// Dispatches a native OS desktop notification across supported target operating systems.
pub fn dispatch_native_notification(
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: Option<u64>,
    paths: &VoxPaths,
) -> ToastDeliveryOutcome {
    map_outcome(desktop_toast::dispatch_desktop_toast(
        title,
        message,
        severity,
        duration_ms,
        paths,
    ))
}

/// Shows a lifecycle card and returns the server-assigned ID for later in-place replacement.
/// Returns 0 where the platform dispatcher cannot report an ID (updates then degrade to no-ops).
pub fn show_replaceable_toast(
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: u64,
    paths: &VoxPaths,
) -> u32 {
    desktop_toast::show_desktop_replaceable(title, message, severity, duration_ms, paths)
}

/// Replaces the lifecycle card carrying `server_id` in place.
/// Does nothing when `server_id` is 0 or the platform lacks replace semantics.
pub fn update_replaceable_toast(
    server_id: u32,
    title: &str,
    message: &str,
    severity: Severity,
    duration_ms: u64,
    paths: &VoxPaths,
) {
    desktop_toast::update_desktop_replaceable(
        server_id,
        title,
        message,
        severity,
        duration_ms,
        paths,
    );
}
