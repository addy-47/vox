/// Notification permission state as the UI needs to see it.
///
/// Platform delivery itself lives in the shell `AlertSink` adapter
/// (`adapters/tauri_alert_sink.rs`); this core-owned status type is what
/// the adapter reports back across the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionStatus {
    Granted,
    Denied,
    NotAsked,
    /// The platform has no runtime notification permission to ask for.
    NotApplicable,
    /// The bridge could not answer. Distinct from `Denied` so a bridge fault is
    /// never reported to the user as their own choice.
    Unavailable,
}
