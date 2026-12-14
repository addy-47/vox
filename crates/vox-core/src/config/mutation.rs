use super::VoxSettings;
use crate::{
    config::ActiveSelection,
    core::{events::InteractionMode, state::AppState},
    persistence::models::update_model_parameters,
    services::{
        llm::LlmCustomServer, memory::scheduler::parse_consolidation_time, tts::TtsCustomServer,
    },
};

/// Lists every key `apply_setting_mutation` accepts for a domain, used in rejection messages.
pub fn supported_keys_for_domain(domain: &str) -> &'static [&'static str] {
    match domain {
        "appearance" => &[
            "theme",
            "preset",
            "dark_accent",
            "light_accent",
            "dark_bg",
            "light_bg",
        ],
        "vad" => &[
            "threshold",
            "ptt_noise_gate",
            "silence_duration_ms",
            "speech_onset_ms",
            "vad_backend",
        ],
        "stt" => &["active", "last_selected", "transliterate_enabled"],
        "llm" => &["active", "last_selected", "servers", "cloud_keys"],
        "tts" => &[
            "active",
            "last_selected",
            "active_voice_id",
            "voice",
            "voice_id",
            "servers",
            "azure_tts",
            "google_tts",
        ],
        "interaction" => &["mode", "pipeline_mode", "web_search_enabled"],
        "dictation" => &[
            "enabled",
            "interaction_mode",
            "hotkey",
            "output_mode",
            "silence_auto_stop_ms",
            "session_idle_timeout_secs",
        ],
        "memory" => &[
            "context_retrieval_enabled",
            "pipeline_processing_enabled",
            "private_mode",
            "consolidation_cadence",
            "consolidation_time",
            "suggestion_policy",
            "auto_compaction",
            "max_context_share",
            "top_k_facts",
            "semantic_similarity_cutoff",
        ],
        "persona" => &["modular_prompt", "realtime_prompt"],
        "realtime" => &["active", "active_voice_id", "voice", "voice_id", "api_keys"],
        "system" => &["setup_completed"],
        "remote" => &["accepts_controllers"],
        _ => &[],
    }
}

fn normalize_server_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("server url must not be empty".to_string());
    }

    let mut s = trimmed.to_string();
    if s.starts_with("https//") {
        s = format!("https://{}", &s[7..]);
    } else if s.starts_with("http//") {
        s = format!("http://{}", &s[6..]);
    } else if s.starts_with("https:/") && !s.starts_with("https://") {
        s = format!("https://{}", &s[7..]);
    } else if s.starts_with("http:/") && !s.starts_with("http://") {
        s = format!("http://{}", &s[6..]);
    }

    if !s.starts_with("http://") && !s.starts_with("https://") {
        s = format!("http://{}", s);
    }

    let s_clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let final_url = s_clean.trim_end_matches('/').to_string();

    let parsed =
        reqwest::Url::parse(&final_url).map_err(|e| format!("invalid server url: {}", e))?;
    if parsed.host_str().is_none() {
        return Err("server url must contain a valid host".to_string());
    }

    Ok(final_url)
}

/// Validates an LLM custom server list: non-empty ids, well-formed normalized URLs, no duplicate ids or URLs.
fn validate_llm_server_list(servers: &mut [LlmCustomServer]) -> Result<(), String> {
    for server in servers.iter_mut() {
        if server.id.trim().is_empty() {
            return Err("server id must not be empty".to_string());
        }
        server.url = normalize_server_url(&server.url)?;
    }
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_urls = std::collections::HashSet::new();
    for server in servers.iter() {
        if !seen_ids.insert(server.id.clone()) {
            return Err(format!("duplicate server id: {}", server.id));
        }
        let url_key = server.url.to_lowercase();
        if !seen_urls.insert(url_key) {
            return Err(format!("duplicate server url: {}", server.url));
        }
    }
    Ok(())
}

/// Validates a TTS custom server list: non-empty ids, well-formed normalized URLs and paths, no duplicate ids or URLs.
fn validate_tts_server_list(servers: &mut [TtsCustomServer]) -> Result<(), String> {
    for server in servers.iter_mut() {
        if server.id.trim().is_empty() {
            return Err("server id must not be empty".to_string());
        }
        server.url = normalize_server_url(&server.url)?;
        if server.remote_path.trim().is_empty() {
            return Err(format!(
                "server '{}' remote_path must not be empty",
                server.id
            ));
        }
    }
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_urls = std::collections::HashSet::new();
    for server in servers.iter() {
        if !seen_ids.insert(server.id.clone()) {
            return Err(format!("duplicate server id: {}", server.id));
        }
        let url_key = server.url.to_lowercase();
        if !seen_urls.insert(url_key) {
            return Err(format!("duplicate server url: {}", server.url));
        }
    }
    Ok(())
}

pub fn is_valid_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn apply_appearance_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "theme" => {
            let t = value.as_str().ok_or("theme must be a string")?;
            if t.trim().is_empty() {
                return Err("theme must not be empty".to_string());
            }
            settings.appearance.theme = t.to_string();
        }
        "preset" => {
            let p = value.as_str().ok_or("preset must be a string")?;
            if p.trim().is_empty() {
                return Err("preset must not be empty".to_string());
            }
            settings.appearance.preset = p.to_string();
        }
        "dark_accent" => {
            let hex = value.as_str().ok_or("dark_accent must be a string")?;
            if !is_valid_hex_color(hex) {
                return Err(format!(
                    "dark_accent must be a valid #RRGGBB hex color, got '{hex}'"
                ));
            }
            settings.appearance.dark_accent = hex.to_uppercase();
        }
        "light_accent" => {
            let hex = value.as_str().ok_or("light_accent must be a string")?;
            if !is_valid_hex_color(hex) {
                return Err(format!(
                    "light_accent must be a valid #RRGGBB hex color, got '{hex}'"
                ));
            }
            settings.appearance.light_accent = hex.to_uppercase();
        }
        "dark_bg" => {
            let hex = value.as_str().ok_or("dark_bg must be a string")?;
            if !is_valid_hex_color(hex) {
                return Err(format!(
                    "dark_bg must be a valid #RRGGBB hex color, got '{hex}'"
                ));
            }
            settings.appearance.dark_bg = hex.to_uppercase();
        }
        "light_bg" => {
            let hex = value.as_str().ok_or("light_bg must be a string")?;
            if !is_valid_hex_color(hex) {
                return Err(format!(
                    "light_bg must be a valid #RRGGBB hex color, got '{hex}'"
                ));
            }
            settings.appearance.light_bg = hex.to_uppercase();
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_vad_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "threshold" => {
            let threshold = value.as_f64().ok_or("threshold must be a number")? as f32;
            if !(0.0..=1.0).contains(&threshold) {
                return Err("threshold must be between 0.0 and 1.0".to_string());
            }
            settings.vad.threshold = threshold;
        }
        "ptt_noise_gate" => {
            settings.vad.ptt_noise_gate =
                value.as_f64().ok_or("ptt_noise_gate must be a number")? as f32;
        }
        "silence_duration_ms" => {
            let duration = value
                .as_u64()
                .ok_or("silence_duration_ms must be an integer")? as u32;
            if !(100..=5000).contains(&duration) {
                return Err("silence_duration_ms must be between 100 and 5000 ms".to_string());
            }
            settings.vad.silence_duration_ms = duration;
        }
        "speech_onset_ms" => {
            let onset = value.as_u64().ok_or("speech_onset_ms must be an integer")? as u32;
            if !(16..=1000).contains(&onset) {
                return Err("speech_onset_ms must be between 16 and 1000 ms".to_string());
            }
            settings.vad.speech_onset_ms = onset;
        }
        "vad_backend" => {
            settings.vad.vad_backend = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid vad backend: {}", e))?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_stt_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "active" => {
            let active: ActiveSelection = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid STT active selection: {}", e))?;
            if active.category == "embedded" {
                settings.stt.last_selected.embedded = Some(active.model.clone());
            }
            settings.stt.active = active;
        }
        "last_selected" => {
            settings.stt.last_selected = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid STT last_selected: {}", e))?;
        }
        "transliterate_enabled" => {
            settings.stt.transliterate_enabled = value
                .as_bool()
                .ok_or("transliterate_enabled must be a boolean")?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_llm_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "active" => {
            let active: ActiveSelection = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid LLM active selection: {}", e))?;
            match active.category.as_str() {
                "embedded" => settings.llm.last_selected.embedded = Some(active.model.clone()),
                "server" => settings.llm.last_selected.server = Some(active.model.clone()),
                "cloud" => settings.llm.last_selected.cloud = Some(active.model.clone()),
                _ => {}
            }
            settings.llm.active = active;
        }
        "last_selected" => {
            settings.llm.last_selected = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid LLM last_selected: {}", e))?;
        }
        "servers" => {
            let mut servers: Vec<LlmCustomServer> = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid LLM servers list: {}", e))?;
            validate_llm_server_list(&mut servers)?;
            settings.providers.llm.servers = servers;
        }
        "cloud_keys" => {
            settings.providers.llm.cloud_keys = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid LLM cloud_keys config: {}", e))?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_tts_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "active" => {
            let active: ActiveSelection = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid TTS active selection: {}", e))?;
            match active.category.as_str() {
                "embedded" => settings.tts.last_selected.embedded = Some(active.model.clone()),
                "server" => settings.tts.last_selected.server = Some(active.model.clone()),
                "cloud" => settings.tts.last_selected.cloud = Some(active.model.clone()),
                _ => {}
            }
            settings.tts.active = active;
        }
        "last_selected" => {
            settings.tts.last_selected = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid TTS last_selected: {}", e))?;
        }
        "active_voice_id" | "voice" | "voice_id" => {
            let val = value
                .as_str()
                .ok_or("voice must be a string id")?
                .to_string();
            if val.trim().is_empty() || val.len() > 128 {
                return Err("voice id must be 1..128 chars".to_string());
            }
            settings.tts.active_voice_id = val;
        }
        "servers" => {
            let mut servers: Vec<TtsCustomServer> = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid TTS servers list: {}", e))?;
            validate_tts_server_list(&mut servers)?;
            settings.providers.tts.servers = servers;
        }
        "azure_tts" => {
            let cfg: crate::services::tts::config::TtsAzureConfig =
                serde_json::from_value(value.clone())
                    .map_err(|e| format!("Invalid Azure TTS config: {}", e))?;
            if cfg.region_or_endpoint.trim().is_empty() {
                return Err("azure region_or_endpoint must not be empty".to_string());
            }
            if cfg.voice.trim().is_empty() {
                return Err("azure voice must not be empty".to_string());
            }
            if !cfg.key.trim().is_empty() && cfg.key.trim().len() < 8 {
                return Err("azure key must be at least 8 chars".to_string());
            }
            settings.providers.tts.azure_tts = cfg;
        }
        "google_tts" => {
            let cfg: crate::services::tts::config::TtsGoogleConfig =
                serde_json::from_value(value.clone())
                    .map_err(|e| format!("Invalid Google TTS config: {}", e))?;
            if cfg.voice.trim().is_empty() {
                return Err("google voice must not be empty".to_string());
            }
            if let Some(ref p) = cfg.project_override {
                if p.trim().is_empty() {
                    return Err(
                        "google project_override must not be empty when provided".to_string()
                    );
                }
            }
            settings.providers.tts.google_tts = cfg;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_interaction_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "mode" => {
            let mode: InteractionMode = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid interaction mode: {}", e))?;
            settings.interaction.mode = mode;
        }
        "pipeline_mode" => {
            settings.interaction.pipeline_mode = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid pipeline_mode: {}", e))?;
        }
        "web_search_enabled" => {
            settings.interaction.web_search_enabled = value
                .as_bool()
                .ok_or("web_search_enabled must be a boolean")?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_dictation_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "enabled" => {
            settings.dictation.enabled = value.as_bool().ok_or("enabled must be a boolean")?;
        }
        "interaction_mode" => {
            settings.dictation.interaction_mode = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid interaction_mode: {}", e))?;
        }
        "hotkey" => {
            settings.dictation.hotkey =
                value.as_str().ok_or("hotkey must be a string")?.to_string();
        }
        "output_mode" => {
            settings.dictation.output_mode = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid output_mode: {}", e))?;
        }
        "silence_auto_stop_ms" => {
            settings.dictation.silence_auto_stop_ms = value
                .as_u64()
                .ok_or("silence_auto_stop_ms must be an unsigned integer")?;
        }
        "session_idle_timeout_secs" => {
            settings.dictation.session_idle_timeout_secs = value
                .as_u64()
                .ok_or("session_idle_timeout_secs must be an unsigned integer")?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_memory_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "context_retrieval_enabled" => {
            settings.memory.context_retrieval_enabled = value
                .as_bool()
                .ok_or("context_retrieval_enabled must be a boolean")?;
        }
        "pipeline_processing_enabled" => {
            settings.memory.pipeline_processing_enabled = value
                .as_bool()
                .ok_or("pipeline_processing_enabled must be a boolean")?;
        }
        "private_mode" => {
            settings.memory.private_mode =
                value.as_bool().ok_or("private_mode must be a boolean")?;
        }
        "consolidation_cadence" => {
            let val = value
                .as_str()
                .ok_or("consolidation_cadence must be a string")?;
            if !matches!(val, "manual" | "daily") {
                return Err("consolidation_cadence must be one of: manual, daily".to_string());
            }
            settings.memory.consolidation_cadence = val.to_string();
        }
        "consolidation_time" => {
            let val = value
                .as_str()
                .ok_or("consolidation_time must be a string")?;
            parse_consolidation_time(val)
                .ok_or("consolidation_time must be in HH:MM 24-hour format".to_string())?;
            settings.memory.consolidation_time = val.to_string();
        }
        "suggestion_policy" => {
            let val = value.as_str().ok_or("suggestion_policy must be a string")?;
            if !matches!(val, "manual_review" | "auto_apply") {
                return Err(
                    "suggestion_policy must be one of: manual_review, auto_apply".to_string(),
                );
            }
            settings.memory.suggestion_policy = val.to_string();
        }
        "auto_compaction" => {
            settings.memory.auto_compaction =
                value.as_bool().ok_or("auto_compaction must be a boolean")?;
        }
        "max_context_share" => {
            let val = value.as_f64().ok_or("max_context_share must be a number")? as f32;
            if !(0.0..=1.0).contains(&val) {
                return Err("max_context_share must be between 0.0 and 1.0".to_string());
            }
            settings.memory.max_context_share = val;
        }
        "top_k_facts" => {
            let top_k = value
                .as_u64()
                .ok_or("top_k_facts must be a positive integer")? as u32;
            if top_k == 0 || top_k > 100 {
                return Err("top_k_facts must be between 1 and 100".to_string());
            }
            settings.memory.top_k_facts = top_k;
        }
        "semantic_similarity_cutoff" => {
            let val = value
                .as_f64()
                .ok_or("semantic_similarity_cutoff must be a number")? as f32;
            if !(0.0..=1.0).contains(&val) {
                return Err("semantic_similarity_cutoff must be between 0.0 and 1.0".to_string());
            }
            settings.memory.semantic_similarity_cutoff = val;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_persona_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "modular_prompt" => {
            settings.persona.modular_prompt = value
                .as_str()
                .ok_or("modular_prompt must be a string")?
                .to_string();
        }
        "realtime_prompt" => {
            settings.persona.realtime_prompt = value
                .as_str()
                .ok_or("realtime_prompt must be a string")?
                .to_string();
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_realtime_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "active" => {
            settings.realtime.active = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid realtime active selection: {}", e))?;
        }
        "active_voice_id" | "voice" | "voice_id" => {
            settings.realtime.active_voice_id = value
                .as_str()
                .ok_or("active_voice_id must be a string")?
                .to_string();
        }
        "api_keys" => {
            settings.providers.realtime.api_keys = serde_json::from_value(value.clone())
                .map_err(|e| format!("Invalid realtime api_keys: {}", e))?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_system_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "setup_completed" => {
            settings.system.setup_completed =
                value.as_bool().ok_or("setup_completed must be a boolean")?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_remote_mutation(
    settings: &mut VoxSettings,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match key {
        "accepts_controllers" => {
            settings.remote.accepts_controllers = value
                .as_bool()
                .ok_or("accepts_controllers must be a boolean")?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Applies a mutation to the settings struct by domain+key routing.
/// Returns `true` if the key was recognized and applied.
pub fn apply_setting_mutation(
    settings: &mut VoxSettings,
    domain: &str,
    key: &str,
    value: &serde_json::Value,
) -> Result<bool, String> {
    match domain {
        "appearance" => apply_appearance_mutation(settings, key, value),
        "vad" => apply_vad_mutation(settings, key, value),
        "stt" => apply_stt_mutation(settings, key, value),
        "llm" => apply_llm_mutation(settings, key, value),
        "tts" => apply_tts_mutation(settings, key, value),
        "interaction" => apply_interaction_mutation(settings, key, value),
        "dictation" => apply_dictation_mutation(settings, key, value),
        "memory" => apply_memory_mutation(settings, key, value),
        "persona" => apply_persona_mutation(settings, key, value),
        "realtime" => apply_realtime_mutation(settings, key, value),
        "system" => apply_system_mutation(settings, key, value),
        "remote" => apply_remote_mutation(settings, key, value),
        _ => Ok(false),
    }
}

/// Applies a batched settings patch (domain -> { key -> value }) in memory.
pub fn apply_settings_patch_tree(
    settings: &mut VoxSettings,
    patch: &serde_json::Value,
) -> Result<Vec<(String, String)>, String> {
    let patch_obj = patch
        .as_object()
        .ok_or_else(|| "patch must be a JSON object".to_string())?;

    let mut working = settings.clone();
    let mut changed: Vec<(String, String)> = Vec::new();

    for (domain, domain_patch) in patch_obj {
        let domain_obj = domain_patch
            .as_object()
            .ok_or_else(|| format!("domain '{}' patch must be an object", domain))?;
        for (key, value) in domain_obj {
            let applied = apply_setting_mutation(&mut working, domain, key, value)?;
            if !applied {
                let valid = supported_keys_for_domain(domain).join(", ");
                return Err(format!(
                    "Unknown setting: {}.{} (valid {} keys: {})",
                    domain, key, domain, valid
                ));
            }
            changed.push((domain.clone(), key.clone()));
        }
    }

    *settings = working;
    Ok(changed)
}

/// Applies an atomic mutation to per-model parameters stored in the database models table.
pub async fn apply_model_parameter_mutation(
    state: &AppState,
    model_id: &str,
    patch: &serde_json::Value,
) -> Result<(), String> {
    let conn = state
        .db
        .connect()
        .map_err(|e| format!("Database connection error: {}", e))?;
    update_model_parameters(&conn, model_id, patch)
        .await
        .map_err(|e| format!("Failed to update model parameters: {}", e))?;
    log::info!(
        "[Config::Mutation] Model parameters updated in database for model={}",
        model_id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_mutation_contract_accepts_only_inventory_keys() {
        let keys = supported_keys_for_domain("llm");
        for expected in ["active", "last_selected", "servers", "cloud_keys"] {
            assert!(keys.contains(&expected), "missing {}", expected);
        }
        for phantom in [
            "server",
            "cloud",
            "embedded",
            "model",
            "provider",
            "temperature",
            "threads",
            "context_window",
        ] {
            assert!(
                !keys.contains(&phantom),
                "phantom key accepted: {}",
                phantom
            );
        }
    }

    #[test]
    fn server_list_validation_rejects_duplicates_and_malformed_urls() {
        let mut servers = vec![
            LlmCustomServer {
                id: "a".to_string(),
                name: "A".to_string(),
                url: "http://10.0.0.1:11434/".to_string(),
                model: String::new(),
                protocol: "openai".to_string(),
                api_key: None,
            },
            LlmCustomServer {
                id: "b".to_string(),
                name: "B".to_string(),
                url: "http://10.0.0.1:11434".to_string(),
                model: String::new(),
                protocol: "openai".to_string(),
                api_key: None,
            },
        ];
        assert!(validate_llm_server_list(&mut servers).is_err());

        let mut no_scheme = vec![LlmCustomServer {
            id: "a".to_string(),
            name: "A".to_string(),
            url: "10.0.0.1:11434".to_string(),
            model: String::new(),
            protocol: "openai".to_string(),
            api_key: None,
        }];
        assert!(validate_llm_server_list(&mut no_scheme).is_ok());
        assert_eq!(no_scheme[0].url, "http://10.0.0.1:11434");

        let mut typo_scheme = vec![LlmCustomServer {
            id: "b".to_string(),
            name: "B".to_string(),
            url: "http//localhost:8000".to_string(),
            model: String::new(),
            protocol: "openai".to_string(),
            api_key: None,
        }];
        assert!(validate_llm_server_list(&mut typo_scheme).is_ok());
        assert_eq!(typo_scheme[0].url, "http://localhost:8000");

        let mut empty_scheme = vec![LlmCustomServer {
            id: "c".to_string(),
            name: "C".to_string(),
            url: "   ".to_string(),
            model: String::new(),
            protocol: "openai".to_string(),
            api_key: None,
        }];
        assert!(validate_llm_server_list(&mut empty_scheme).is_err());

        let mut ok = vec![LlmCustomServer {
            id: "a".to_string(),
            name: "A".to_string(),
            url: "http://10.0.0.1:11434/".to_string(),
            model: String::new(),
            protocol: "openai".to_string(),
            api_key: None,
        }];
        assert!(validate_llm_server_list(&mut ok).is_ok());
        assert_eq!(ok[0].url, "http://10.0.0.1:11434");
    }
}
