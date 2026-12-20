//! Central command-gateway observability: timing, redacted argument
//! logging, and high-frequency command classification.
//!
//! Spec: `docs/specs/storage-spec.md` RULE-STORAGE-17 and
//! `docs/specs/ipc-spec.md` RULE-IPC-04.

use std::time::Duration;

use serde_json::{Map, Value};

use crate::core::error::VoxIpcError;

// ─── Constants ───────────────────────────────────────────────────────────────

/// Fixed replacement marker. It never contains any part of a secret.
const REDACTED_MARKER: &str = "[REDACTED]";

/// Field holding provider API keys. Every value below it is secret.
const CLOUD_KEYS_FIELD: &str = "cloud_keys";

/// A key is secret when its lowercase form contains one of these markers.
const SENSITIVE_KEY_MARKERS: &[&str] = &[
    "api_key",
    "apikey",
    "token",
    "secret",
    "password",
    "authorization",
    "credential",
];

/// Read-only polling commands. Logging these at `info` floods the log.
const HIGH_FREQUENCY_COMMANDS: &[&str] = &[
    "get_runtime_snapshot",
    "get_settings",
    "get_active_tasks_count",
    "list_tasks",
    "get_sessions",
    "get_turns",
    "get_session_timeline",
];

// ─── Helper Functions ────────────────────────────────────────────────────────

/// Returns true when `command` is a high-frequency read-only polling command.
pub(crate) fn is_high_frequency(command: &str) -> bool {
    HIGH_FREQUENCY_COMMANDS.contains(&command)
}

/// Returns a deep copy of `value` with every secret replaced by a fixed marker.
pub(crate) fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(redact_object(map)),
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        scalar => scalar.clone(),
    }
}

/// Logs one dispatch outcome. Errors stay visible; successful high-frequency
/// polling commands drop to `debug`.
pub(crate) fn log_dispatch(
    command: &str,
    elapsed: Duration,
    outcome: &Result<Value, VoxIpcError>,
    args: &Value,
) {
    let duration_ms = elapsed.as_millis();
    let redacted_args = redact_value(args);
    match outcome {
        Ok(_) if is_high_frequency(command) => log::debug!(
            "[CommandGateway] command={} duration_ms={} outcome=ok args={}",
            command,
            duration_ms,
            redacted_args
        ),
        Ok(_) => log::info!(
            "[CommandGateway] command={} duration_ms={} outcome=ok args={}",
            command,
            duration_ms,
            redacted_args
        ),
        Err(error) => log::warn!(
            "[CommandGateway] command={} duration_ms={} outcome={} args={}",
            command,
            duration_ms,
            error.category(),
            redacted_args
        ),
    }
}

fn redact_object(map: &Map<String, Value>) -> Map<String, Value> {
    map.iter()
        .map(|(key, value)| {
            let redacted = if key.eq_ignore_ascii_case(CLOUD_KEYS_FIELD) {
                redact_leaves(value)
            } else if is_sensitive_key(key) {
                Value::from(REDACTED_MARKER)
            } else {
                redact_value(value)
            };
            (key.clone(), redacted)
        })
        .collect()
}

fn is_sensitive_key(key: &str) -> bool {
    let lowered = key.to_lowercase();
    SENSITIVE_KEY_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

fn redact_leaves(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), redact_leaves(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_leaves).collect()),
        _ => Value::from(REDACTED_MARKER),
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn redacts_sensitive_keys_recursively() {
        let value = json!({
            "api_key": "sk-live-123",
            "nested": {
                "Authorization": "Bearer abc",
                "items": [{ "client_secret": "shh" }, { "safe": "keep" }]
            }
        });

        let redacted = redact_value(&value);

        assert_eq!(redacted["api_key"], REDACTED_MARKER);
        assert_eq!(redacted["nested"]["Authorization"], REDACTED_MARKER);
        assert_eq!(
            redacted["nested"]["items"][0]["client_secret"],
            REDACTED_MARKER
        );
        assert_eq!(redacted["nested"]["items"][1]["safe"], "keep");
    }

    #[test]
    fn redacts_every_value_under_cloud_keys() {
        let value = json!({
            "cloud_keys": {
                "openai": "sk-openai",
                "azure": { "region": "eastus", "key": "azure-secret" },
                "list": ["a-token"]
            },
            "provider": "openai"
        });

        let redacted = redact_value(&value);

        assert_eq!(redacted["cloud_keys"]["openai"], REDACTED_MARKER);
        assert_eq!(redacted["cloud_keys"]["azure"]["region"], REDACTED_MARKER);
        assert_eq!(redacted["cloud_keys"]["azure"]["key"], REDACTED_MARKER);
        assert_eq!(redacted["cloud_keys"]["list"][0], REDACTED_MARKER);
        assert_eq!(redacted["provider"], "openai");
    }

    #[test]
    fn redaction_marker_never_contains_the_secret() {
        let secret = "sk-unique-secret-value";
        let redacted = redact_value(&json!({ "apiKey": secret }));
        let text = redacted.to_string();

        assert!(!text.contains(secret));
        assert!(!text.contains("sk-unique"));
        assert!(text.contains(REDACTED_MARKER));
    }

    #[test]
    fn classifies_high_frequency_commands() {
        for command in HIGH_FREQUENCY_COMMANDS {
            assert!(is_high_frequency(command));
        }
        assert!(!is_high_frequency("manage_models"));
        assert!(!is_high_frequency("get_settings_contract"));
        assert!(!is_high_frequency(""));
    }
}
