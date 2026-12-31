use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::services::llm::{provider::Support, transport::TransportType};

/// Canonical capability-cache provider-kind labels. Writer (probe) and reader (session boot) must agree.
pub const CAP_KIND_EMBEDDED: &str = "embedded";
pub const CAP_KIND_SERVER: &str = "server";
pub const CAP_KIND_CLOUD: &str = "cloud";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelCapabilities {
    pub model_id: String,
    pub provider_kind: String,
    pub supports_tools: Support,
    pub supports_latin: Support,
    pub supports_devanagari: Support,
    pub context_window: Option<u32>,
    /// Loaded `n_ctx` reported by Ollama `/api/ps`, separate from the model's native ceiling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_context_length: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub provenance: CapabilityProvenance,
    pub tps: Option<f32>,
    pub ttft_ms: Option<u32>,
    pub server_has_gpu: bool,
    pub is_gpu_accelerated: bool,
    pub gpu_status: String,
    pub vram_bytes: Option<u64>,
    pub parameter_size: Option<String>,
    pub quantization: Option<String>,
    pub family: Option<String>,
    pub tested_at_epoch: u64,
    pub checks: Vec<ProbeCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LlmModelInfo {
    pub id: String,   // e.g. "gemma4:31b"
    pub name: String, // display name derived from id
    pub size_bytes: Option<u64>,
    pub quantization: Option<String>, // e.g. "Q4_K_M"
    pub family: Option<String>,       // e.g. "Gemma"
    pub provider_kind: String,        // e.g. "server", "cloud", "embedded"
    pub capabilities: Option<ModelCapabilities>,
}

/// Provenance tier identifying the source and confidence of a discovered capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityProvenance {
    /// Sourced directly from synchronized external catalog (models.dev / baseline).
    CatalogBaseline,
    /// Inferred from a matching model family when exact model ID is not listed.
    FamilyBaseline,
    /// Empirically verified or reported by the active runtime or provider endpoint.
    ProbedServer,
    /// Authored per-model static declaration (embedded manifests / weight headers).
    DeclaredStatic,
    /// Explicitly overridden by the user in settings.
    UserConfigured,
    /// Explicitly unobservable and unverified.
    #[default]
    Unknown,
}

impl CapabilityProvenance {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CatalogBaseline => "catalog_baseline",
            Self::FamilyBaseline => "family_baseline",
            Self::ProbedServer => "probed_server",
            Self::DeclaredStatic => "declared_static",
            Self::UserConfigured => "user_configured",
            Self::Unknown => "unknown",
        }
    }
}

/// Outcome of one independently fallible probe check (spec §6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    /// The check ran and produced an observation.
    Measured,
    /// The endpoint answered normally but lacks the capability.
    Unsupported,
    /// The check could not run to completion; `detail` carries the reason.
    Failed,
    /// The check is inapplicable; `detail` states why.
    Skipped,
}

/// One recorded sub-probe result with its evidence (spec §6.4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeCheck {
    pub id: String,
    pub label: String,
    pub outcome: ProbeOutcome,
    pub detail: Option<String>,
    pub duration_ms: Option<u32>,
}

/// Normalized model specification from catalog or capability discovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelSpec {
    pub model_id: String,
    pub name: String,
    pub family: Option<String>,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub supports_tools: bool,
    pub supports_structured: bool,
    pub provenance: CapabilityProvenance,
}

/// Catalog authentication scheme declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogAuthScheme {
    Bearer,
    AnthropicNative,
    None,
}

/// Off-switch value emitted when reasoning is Disabled (boolean or level string).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireValue {
    Bool(bool),
    Str(&'static str),
}

/// Reasoning off-switch: the wire path plus the value that disables thinking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningOff {
    pub path: &'static str,
    pub value: WireValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningOn {
    pub path: &'static str,
    pub value: WireValue,
}

/// Envelope selecting the `OutputConstraint` serialization per transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseEnvelope {
    Chat,
    Native,
    Text,
}

/// Stream shape the transport parser must handle for tool calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStreamShape {
    OpenaiDelta,
    OllamaNdjson,
}

/// Metadata and wire mapping for a curated provider preset.
/// Plain data in plain words: every canonical intent maps to an exact wire path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPresetMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub auth_scheme: CatalogAuthScheme,
    pub transport: TransportType,
    pub token_limit: &'static str,
    pub reasoning_off: Option<ReasoningOff>,
    #[serde(default)]
    pub reasoning_on: Option<ReasoningOn>,
    pub tool_choice: Option<&'static str>,
    pub stream_usage: bool,
    pub response_envelope: ResponseEnvelope,
    pub tool_stream: ToolStreamShape,
    pub top_k_field: Option<&'static str>,
    pub catalog: Option<&'static str>,
    pub context_window: Option<u32>,
    pub source: &'static str,
    pub checked: &'static str,
}

impl Default for ProviderPresetMeta {
    /// Documents current effective behavior for unknown presets (see spec §2.4).
    fn default() -> Self {
        Self {
            id: "unknown",
            name: "Unknown",
            base_url: "http://127.0.0.1:11434",
            auth_scheme: CatalogAuthScheme::None,
            transport: TransportType::ChatCompletions,
            token_limit: "max_tokens",
            reasoning_off: Some(ReasoningOff {
                path: "reasoning_effort",
                value: WireValue::Str("none"),
            }),
            reasoning_on: Some(ReasoningOn {
                path: "reasoning_effort",
                value: WireValue::Str("medium"),
            }),
            tool_choice: Some("auto"),
            stream_usage: true,
            response_envelope: ResponseEnvelope::Chat,
            tool_stream: ToolStreamShape::OpenaiDelta,
            top_k_field: None,
            catalog: None,
            context_window: None,
            source: "fallback default; no upstream citation",
            checked: "2026-09-22",
        }
    }
}

/// Result of an empirical capability probe dispatched over IPC.
#[derive(Debug, Serialize, Deserialize)]
pub struct ModelProbeResult {
    pub capabilities: ModelCapabilities,
    pub validated_cap: Option<u32>,
    pub cached_map: HashMap<String, ModelCapabilities>,
    pub cache_error: Option<String>,
}

/// Read-only view of the on-disk capability cache. No endpoint is contacted.
#[derive(Debug, Serialize, Deserialize)]
pub struct CapabilityCacheRead {
    pub cached_map: HashMap<String, ModelCapabilities>,
    pub cache_error: Option<String>,
}
