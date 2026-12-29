use serde::{Deserialize, Serialize};

use crate::services::llm::catalog::{lookup_preset, CatalogAuthScheme, ProviderPresetMeta};

/// Supported remote transport wire formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransportType {
    #[default]
    ChatCompletions,
    OllamaNative,
    Responses,
}

/// Authentication scheme for HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "type", content = "key", rename_all = "snake_case")]
pub enum AuthScheme {
    Bearer(Option<String>),
    AnthropicNative(String),
    #[default]
    None,
}

/// Authoritative connection configuration for a remote LLM endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectionConfig {
    pub transport: TransportType,
    pub base_url: String,
    pub model: String,
    pub auth: AuthScheme,
    pub provider_preset: Option<String>,
    pub policy: ProviderPresetMeta,
}

impl ConnectionConfig {
    /// Constructs a connection config from explicit parameters, applying preset defaults if provided.
    ///
    /// `provider_preset` must be a declarative preset/server id (e.g. `ollama`),
    /// never a display name such as `Local Ollama` (RULE-PROV-01).
    pub fn new(
        base_url: &str,
        model: &str,
        api_key: Option<&str>,
        provider_preset: Option<&str>,
    ) -> Self {
        Self::from_protocol(base_url, model, api_key, provider_preset, None)
    }

    /// Constructs a connection config honoring the declared wire `protocol`.
    ///
    /// A custom server whose `protocol` is `ollama` resolves to the native
    /// Ollama preset and transport even when its server id is not a curated
    /// preset id, so it never falls back to ChatCompletions (which would send
    /// the unsupported `tool_choice` field).
    pub fn from_protocol(
        base_url: &str,
        model: &str,
        api_key: Option<&str>,
        provider_preset: Option<&str>,
        protocol: Option<&str>,
    ) -> Self {
        let normalized_protocol = protocol.map(|p| p.trim().to_lowercase());
        // ISS-05: a server declared `openai` but actually hosted on Ollama's
        // default port/host was routed to ChatCompletions, which silently
        // drops `context_window` (no `num_ctx`) and the `think` flag. Route
        // such URLs to the native Ollama preset/transport instead. Explicit
        // `ollama`/`ollama_openai_compat`/`responses` protocols are honored.
        let ollama_url_override = matches!(
            normalized_protocol.as_deref(),
            None | Some("openai" | "openai_compat" | "chat_completions")
        ) && looks_like_ollama_url(base_url);
        let effective_protocol = if ollama_url_override {
            Some("ollama".to_string())
        } else {
            normalized_protocol.clone()
        };
        if ollama_url_override {
            log::info!(
                "[LlmTransport] URL {} looks like Ollama; routing declared protocol {:?} to OllamaNative so num_ctx/think are honored",
                base_url,
                normalized_protocol
            );
        }
        let protocol_preset_id = match effective_protocol.as_deref() {
            Some("ollama") => Some("ollama"),
            Some("ollama_openai_compat" | "ollama_compat") => Some("ollama_openai_compat"),
            _ => None,
        };
        let preset = protocol_preset_id
            .and_then(lookup_preset)
            .or_else(|| provider_preset.and_then(lookup_preset))
            .unwrap_or_default();

        let transport = match effective_protocol.as_deref() {
            Some("ollama") => TransportType::OllamaNative,
            Some("responses") => TransportType::Responses,
            Some("ollama_openai_compat" | "ollama_compat") => TransportType::ChatCompletions,
            _ => preset.transport,
        };

        let resolved_base_url = if base_url.trim().is_empty() {
            preset.base_url.to_string()
        } else {
            base_url.trim_end_matches('/').to_string()
        };

        let auth = if let Some(key) = api_key.filter(|k| !k.trim().is_empty()) {
            match preset.auth_scheme {
                CatalogAuthScheme::AnthropicNative => AuthScheme::AnthropicNative(key.to_string()),
                CatalogAuthScheme::Bearer => AuthScheme::Bearer(Some(key.to_string())),
                CatalogAuthScheme::None => AuthScheme::None,
            }
        } else if preset.auth_scheme == CatalogAuthScheme::Bearer {
            AuthScheme::Bearer(None)
        } else {
            AuthScheme::None
        };

        // Store the resolved preset id so downstream lookups (probe preset
        // seeding) hit even for custom servers resolved via protocol.
        let resolved_preset_id = if preset.id == "unknown" {
            provider_preset.map(|s| s.to_string())
        } else {
            Some(preset.id.to_string())
        };

        Self {
            transport,
            base_url: resolved_base_url,
            model: model.to_string(),
            auth,
            provider_preset: resolved_preset_id,
            policy: preset,
        }
    }
}

/// Heuristic Ollama endpoint signature: default port `11434` or an
/// `ollama`-named host. Pure string inspection — `from_protocol` is sync and
/// must not probe the network (dialect probing lives in `catalog::discovery`).
fn looks_like_ollama_url(base_url: &str) -> bool {
    let lower = base_url.trim().to_lowercase();
    if lower.contains("ollama") {
        return true;
    }
    let authority = lower
        .split("://")
        .nth(1)
        .unwrap_or(&lower)
        .split('/')
        .next()
        .unwrap_or("");
    authority
        .rsplit(':')
        .next()
        .map(|port| port == "11434")
        .unwrap_or(false)
}
