//! `vox status`: query the live Exclusive host over `vox.sock`, or
//! report stopped plus local dictation-model health.

use std::time::Duration;

use vox_core::setup::{check_dictation_models, DictationModelsCheck};

use crate::{client, resolve_paths, StatusFormat};

const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

pub fn run(format: StatusFormat) -> i32 {
    let paths = resolve_paths();
    match client::snapshot_query(&paths.socket, QUERY_TIMEOUT) {
        Ok(response) if response.ok => {
            let payload = response.payload.unwrap_or(serde_json::Value::Null);
            match format {
                StatusFormat::Json => {
                    anstream::println!(
                        "{}",
                        serde_json::to_string_pretty(&payload)
                            .unwrap_or_else(|_| payload.to_string())
                    );
                }
                StatusFormat::Text => print_text_summary(&payload),
            }
            0
        }
        _ => {
            anstream::println!("status: stopped");
            let health = check_dictation_models(&paths);
            let line = match health {
                DictationModelsCheck::Ready => "ready".to_string(),
                DictationModelsCheck::MissingVad => {
                    "missing VAD model (run `vox models pull <vad-id>`)".to_string()
                }
                DictationModelsCheck::MissingStt => {
                    "missing STT model (run `vox models pull <stt-id>`)".to_string()
                }
                DictationModelsCheck::MissingVadAndStt => {
                    "missing VAD and STT models (run `vox models list`)".to_string()
                }
            };
            anstream::println!("dictation_models: {line}");
            0
        }
    }
}

fn print_text_summary(payload: &serde_json::Value) {
    anstream::println!("status: running");
    string_field(payload, "pipeline_state", "pipeline_state");
    number_field(payload, "conversation_id", "conversation_id");
    number_field(payload, "current_turn_id", "current_turn_id");
    number_field(payload, "vox_ram_mb", "vox_ram_mb");
    number_field(payload, "system_ram_mb", "system_ram_mb");
    number_field(payload, "total_ram_mb", "total_ram_mb");
    number_field(payload, "cpu_cores", "cpu_cores");
}

fn string_field(payload: &serde_json::Value, key: &str, label: &str) {
    if let Some(value) = payload.get(key).and_then(|v| v.as_str()) {
        anstream::println!("{label}: {value}");
    }
}

fn number_field(payload: &serde_json::Value, key: &str, label: &str) {
    if let Some(value) = payload.get(key) {
        anstream::println!("{label}: {value}");
    }
}
