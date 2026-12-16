//! Native desktop toast dispatch shared by every shell (moved from the
//! Tauri shell's `toast.rs` in G2; the shell module is now thin
//! wrappers over these helpers).
//!
//! - Linux: FreeDesktop notifications via `notify-send` with the Vox
//!   icon and `string:category:vox` hint; replaceable cards use
//!   `--print-id` on show and `--replace-id` on update.
//! - macOS: `osascript` banners (no replaceable ids).
//! - Windows: PowerShell WinRT `ToastNotificationManager` (no ids).
//! - Other targets (Android): log-only success stub.

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::process::Command;

use crate::{
    core::events::{DeliveryOutcome, Severity},
    utils::paths::VoxPaths,
};

/// Dispatches an ephemeral desktop toast. Severity is accepted for
/// signature parity with the former shell dispatcher; no urgency
/// mapping existed there and none is invented here.
pub fn dispatch_desktop_toast(
    title: &str,
    message: &str,
    _severity: Severity,
    duration_ms: Option<u64>,
    paths: &VoxPaths,
) -> DeliveryOutcome {
    let formatted_title = title.to_string();
    let formatted_message = format_notification_body(message);
    #[cfg(not(target_os = "linux"))]
    let _ = paths;

    #[cfg(target_os = "linux")]
    {
        dispatch_linux_notification(&formatted_title, &formatted_message, duration_ms, paths)
    }

    #[cfg(target_os = "macos")]
    {
        dispatch_macos_notification(&formatted_title, &formatted_message)
    }

    #[cfg(target_os = "windows")]
    {
        dispatch_windows_notification(&formatted_title, &formatted_message)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = duration_ms;
        log::info!(
            "[Notification] Native desktop alert: {} - {}",
            formatted_title,
            formatted_message
        );
        DeliveryOutcome::Shown
    }
}

/// Shows a replaceable card and returns the server-assigned id for
/// later in-place replacement. Returns 0 where the platform cannot
/// report an id (updates then degrade to no-ops and core callers fall
/// back to transient delivery).
pub fn show_desktop_replaceable(
    title: &str,
    message: &str,
    _severity: Severity,
    duration_ms: u64,
    paths: &VoxPaths,
) -> u32 {
    let formatted_title = title.to_string();
    let formatted_message = format_notification_body(message);
    #[cfg(not(target_os = "linux"))]
    let _ = paths;

    #[cfg(target_os = "linux")]
    {
        first_show_linux(&formatted_title, &formatted_message, duration_ms, paths)
    }

    #[cfg(target_os = "macos")]
    {
        dispatch_macos_notification(&formatted_title, &formatted_message);
        0
    }

    #[cfg(target_os = "windows")]
    {
        dispatch_windows_notification(&formatted_title, &formatted_message);
        0
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = duration_ms;
        log::info!(
            "[Notification] Native desktop alert: {} - {}",
            formatted_title,
            formatted_message
        );
        0
    }
}

/// Replaces the card carrying `server_id` in place. Does nothing when
/// `server_id` is 0 or the platform lacks replace semantics.
pub fn update_desktop_replaceable(
    server_id: u32,
    title: &str,
    message: &str,
    _severity: Severity,
    duration_ms: u64,
    paths: &VoxPaths,
) {
    if server_id == 0 {
        return;
    }
    let formatted_title = title.to_string();
    let formatted_message = format_notification_body(message);
    #[cfg(not(target_os = "linux"))]
    let _ = paths;

    #[cfg(target_os = "linux")]
    {
        replace_linux(
            server_id,
            &formatted_title,
            &formatted_message,
            duration_ms,
            paths,
        );
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = duration_ms;
        log::debug!(
            "[Notification] Replace unsupported on this platform (id {}): {} - {}",
            server_id,
            formatted_title,
            formatted_message
        );
    }
}

#[cfg(target_os = "linux")]
fn dispatch_linux_notification(
    title: &str,
    message: &str,
    duration_ms: Option<u64>,
    paths: &VoxPaths,
) -> DeliveryOutcome {
    let icon_path = paths.notification_icon();
    let duration_str = duration_ms.unwrap_or(3500).to_string();

    let mut cmd = Command::new("notify-send");
    cmd.args([
        "-a",
        "Vox",
        "-i",
        &icon_path,
        "-t",
        &duration_str,
        "-h",
        "string:category:vox",
        title,
        message,
    ]);

    match cmd.output() {
        Ok(output) if output.status.success() => DeliveryOutcome::Shown,
        Ok(output) => {
            log::warn!("[Toast] notify-send exited with status {}", output.status);
            DeliveryOutcome::Failed
        }
        Err(e) => {
            log::warn!("[Toast] Failed to dispatch notify-send: {}", e);
            DeliveryOutcome::Failed
        }
    }
}

#[cfg(target_os = "macos")]
fn dispatch_macos_notification(title: &str, message: &str) -> DeliveryOutcome {
    // Strip XML/HTML bold tags for macOS notification strings and escape quotes
    let clean_msg = message
        .replace("<b>", "")
        .replace("</b>", "")
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let clean_title = title.replace('\\', "\\\\").replace('"', "\\\"");

    let script = format!(
        r#"display notification "{}" with title "{}" subtitle "Vox""#,
        clean_msg, clean_title
    );

    let mut cmd = Command::new("osascript");
    cmd.args(["-e", &script]);

    match cmd.output() {
        Ok(output) if output.status.success() => DeliveryOutcome::Shown,
        Ok(output) => {
            log::warn!("[Toast] osascript exited with status {}", output.status);
            DeliveryOutcome::Failed
        }
        Err(e) => {
            log::warn!("[Toast] Failed to dispatch osascript notification: {}", e);
            DeliveryOutcome::Failed
        }
    }
}

#[cfg(target_os = "windows")]
fn dispatch_windows_notification(title: &str, message: &str) -> DeliveryOutcome {
    let clean_msg = message
        .replace("<b>", "")
        .replace("</b>", "")
        .replace('\'', "''");
    let clean_title = title.replace('\'', "''");

    let script = format!(
        r#"[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; $template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); $xml = [xml]$template.GetXml(); $nodes = $xml.GetElementsByTagName('text'); $nodes.Item(0).AppendChild($xml.CreateTextNode('{}')) > $null; $nodes.Item(1).AppendChild($xml.CreateTextNode('{}')) > $null; $toast = [Windows.UI.Notifications.ToastNotification]::new($xml); [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Vox').Show($toast);"#,
        clean_title, clean_msg
    );

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &script,
    ]);

    match cmd.output() {
        Ok(output) if output.status.success() => DeliveryOutcome::Shown,
        Ok(output) => {
            log::warn!("[Toast] PowerShell exited with status {}", output.status);
            DeliveryOutcome::Failed
        }
        Err(e) => {
            log::warn!(
                "[Toast] Failed to dispatch Windows PowerShell notification: {}",
                e
            );
            DeliveryOutcome::Failed
        }
    }
}

fn format_notification_body(message: &str) -> String {
    message
        .replace("<b>", "")
        .replace("</b>", "")
        .replace("<i>", "")
        .replace("</i>", "")
        .trim()
        .to_string()
}

/// Dispatches a first-show Linux card and captures the server ID via `notify-send --print-id`.
#[cfg(target_os = "linux")]
fn first_show_linux(title: &str, message: &str, duration_ms: u64, paths: &VoxPaths) -> u32 {
    let icon_path = paths.notification_icon();
    let duration_str = duration_ms.to_string();

    let mut cmd = Command::new("notify-send");
    cmd.args([
        "-a",
        "Vox",
        "-i",
        &icon_path,
        "-t",
        &duration_str,
        "-h",
        "string:category:vox",
        "-p",
        title,
        message,
    ]);
    match cmd.output() {
        Ok(output) => parse_notify_server_id(&output.stdout),
        Err(e) => {
            log::warn!("[Toast] Failed to dispatch replaceable notify-send: {}", e);
            0
        }
    }
}

/// Replaces a live Linux card in place via `notify-send --replace-id`.
#[cfg(target_os = "linux")]
fn replace_linux(server_id: u32, title: &str, message: &str, duration_ms: u64, paths: &VoxPaths) {
    let icon_path = paths.notification_icon();
    let duration_str = duration_ms.to_string();

    let mut cmd = Command::new("notify-send");
    cmd.args([
        "-a",
        "Vox",
        "-i",
        &icon_path,
        "-t",
        &duration_str,
        "-h",
        "string:category:vox",
        "-r",
        &server_id.to_string(),
        title,
        message,
    ]);
    if let Err(e) = cmd.output() {
        log::warn!(
            "[Toast] Failed to replace notification {}: {}",
            server_id,
            e
        );
    }
}

/// Parses the server-assigned notification ID printed by `notify-send --print-id`.
#[cfg(target_os = "linux")]
fn parse_notify_server_id(stdout: &[u8]) -> u32 {
    String::from_utf8_lossy(stdout).trim().parse().unwrap_or(0)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::parse_notify_server_id;

    #[test]
    fn parses_print_id_output() {
        assert_eq!(parse_notify_server_id(b"42\n"), 42);
        assert_eq!(parse_notify_server_id(b" 7 "), 7);
        assert_eq!(parse_notify_server_id(b""), 0);
        assert_eq!(parse_notify_server_id(b"bogus"), 0);
    }
}
