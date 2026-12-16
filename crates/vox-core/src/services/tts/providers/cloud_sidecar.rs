use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

use anyhow::{anyhow, Result};
use futures_util::StreamExt;

use super::{speed_range, SynthesisContext, TtsProvider};
use crate::services::{
    sidecar::{global_sidecar_supervisor, SidecarKind},
    tts::{
        voice::write_f32_wav, ParamRange, ProviderCaps, TtsExecutionKind, TtsVoiceSource,
        MAX_SPEED, MIN_SPEED, TTS_CHUNK_SIZE,
    },
};

pub enum CloudProviderKind {
    Google {
        voice: String,
        project_override: Option<String>,
    },
    Azure {
        region_or_endpoint: String,
        voice: String,
        key: String,
        resource_id: Option<String>,
    },
}

pub struct CloudTtsSidecarProvider {
    paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    kind: CloudProviderKind,
    speed: AtomicU32,
}

impl CloudTtsSidecarProvider {
    pub const SPEED_RANGE: ParamRange = speed_range(MIN_SPEED, MAX_SPEED);

    pub fn new_google(
        voice: &str,
        project_override: Option<&str>,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, String> {
        Ok(Self {
            paths,
            kind: CloudProviderKind::Google {
                voice: voice.to_string(),
                project_override: project_override.map(str::to_string),
            },
            speed: AtomicU32::new(1.0f32.to_bits()),
        })
    }

    pub fn new_azure(
        region_or_endpoint: &str,
        voice: &str,
        key: &str,
        resource_id: Option<&str>,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, String> {
        Ok(Self {
            paths,
            kind: CloudProviderKind::Azure {
                region_or_endpoint: region_or_endpoint.to_string(),
                voice: voice.to_string(),
                key: key.to_string(),
                resource_id: resource_id.map(str::to_string),
            },
            speed: AtomicU32::new(1.0f32.to_bits()),
        })
    }
}

impl TtsProvider for CloudTtsSidecarProvider {
    fn caps() -> ProviderCaps {
        ProviderCaps {
            voices: TtsVoiceSource::Cloud,
            clone: false,
            speed_range: Self::SPEED_RANGE,
            execution: TtsExecutionKind::Cloud,
        }
    }

    fn synthesize_chunk(&self, text: &str, ctx: &SynthesisContext<'_>) -> Result<()> {
        let text_clean = text.trim();
        if text_clean.is_empty() {
            return Ok(());
        }

        let speed = f32::from_bits(self.speed.load(Ordering::Relaxed));
        let playback = Arc::clone(ctx.playback);
        let cancel = ctx.cancel.clone();

        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let sidecar_endpoint = global_sidecar_supervisor()
                    .ensure_ready(SidecarKind::TtsCloud, &[], &self.paths)
                    .await
                    .map_err(|e| anyhow!("Failed to start Cloud TTS sidecar: {}", e))?;

                let client = sidecar_endpoint
                    .client(None)
                    .map_err(|e| anyhow!("Failed to build Cloud TTS sidecar client: {}", e))?;

                let (endpoint, payload) = match &self.kind {
                    CloudProviderKind::Google {
                        voice,
                        project_override,
                    } => (
                        sidecar_endpoint.url("/v1/google/speech"),
                        serde_json::json!({
                            "voice": voice,
                            "text": text_clean,
                            "speed": speed,
                            "project_override": project_override,
                        }),
                    ),
                    CloudProviderKind::Azure {
                        region_or_endpoint,
                        voice,
                        key,
                        resource_id,
                    } => (
                        sidecar_endpoint.url("/v1/azure/speech"),
                        serde_json::json!({
                            "region_or_endpoint": region_or_endpoint,
                            "voice": voice,
                            "key": key,
                            "resource_id": resource_id,
                            "text": text_clean,
                            "speed": speed,
                        }),
                    ),
                };

                let resp = client
                    .post(&endpoint)
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| anyhow!("Cloud TTS sidecar request failed: {}", e))?;

                if !resp.status().is_success() {
                    return Err(anyhow!("Cloud TTS sidecar error HTTP {}", resp.status()));
                }

                let mut stream = resp.bytes_stream();
                let mut byte_buf = Vec::new();
                let mut pending = Vec::new();

                while let Some(chunk_res) = stream.next().await {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let chunk = chunk_res.map_err(|e| anyhow!("Stream read error: {}", e))?;
                    byte_buf.extend_from_slice(&chunk);

                    let count = byte_buf.len() / 2;
                    if count > 0 {
                        for c in byte_buf[..count * 2].as_chunks::<2>().0.iter() {
                            let s16 = i16::from_le_bytes(*c);
                            pending.push(s16 as f32 / 32768.0);
                        }
                        byte_buf.drain(..count * 2);
                    }

                    while pending.len() >= TTS_CHUNK_SIZE {
                        if cancel.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let to_send: Vec<f32> = pending.drain(..TTS_CHUNK_SIZE).collect();
                        playback.ingest_synthesis_chunk(&to_send);
                    }
                }

                if !pending.is_empty() && !cancel.load(Ordering::Relaxed) {
                    playback.ingest_synthesis_chunk(&pending);
                }

                Ok(())
            })
        })
    }

    fn set_speed(&self, speed: f32) {
        let clamped = speed.clamp(Self::SPEED_RANGE.min, Self::SPEED_RANGE.max);
        self.speed.store(clamped.to_bits(), Ordering::Relaxed);
    }

    fn health_check(&self) -> bool {
        true
    }
}

pub struct GoogleTtsProvider(pub CloudTtsSidecarProvider);

impl GoogleTtsProvider {
    pub fn new(
        voice: &str,
        project_override: Option<&str>,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, String> {
        CloudTtsSidecarProvider::new_google(voice, project_override, paths).map(Self)
    }

    pub fn new_google(
        voice: &str,
        project_override: Option<&str>,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, String> {
        Self::new(voice, project_override, paths)
    }
}

impl TtsProvider for GoogleTtsProvider {
    fn caps() -> ProviderCaps {
        CloudTtsSidecarProvider::caps()
    }
    fn synthesize_chunk(&self, text: &str, ctx: &SynthesisContext<'_>) -> Result<()> {
        self.0.synthesize_chunk(text, ctx)
    }
    fn set_speed(&self, speed: f32) {
        self.0.set_speed(speed);
    }
    fn health_check(&self) -> bool {
        self.0.health_check()
    }
}

pub struct AzureTtsProvider(pub CloudTtsSidecarProvider);

impl AzureTtsProvider {
    pub fn new(
        region_or_endpoint: &str,
        voice: &str,
        key: &str,
        resource_id: Option<&str>,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, String> {
        CloudTtsSidecarProvider::new_azure(region_or_endpoint, voice, key, resource_id, paths)
            .map(Self)
    }

    pub fn new_azure(
        region_or_endpoint: &str,
        voice: &str,
        key: &str,
        resource_id: Option<&str>,
        paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    ) -> Result<Self, String> {
        Self::new(region_or_endpoint, voice, key, resource_id, paths)
    }
}

impl TtsProvider for AzureTtsProvider {
    fn caps() -> ProviderCaps {
        CloudTtsSidecarProvider::caps()
    }
    fn synthesize_chunk(&self, text: &str, ctx: &SynthesisContext<'_>) -> Result<()> {
        self.0.synthesize_chunk(text, ctx)
    }
    fn set_speed(&self, speed: f32) {
        self.0.set_speed(speed);
    }
    fn health_check(&self) -> bool {
        self.0.health_check()
    }
}

pub async fn google_synthesize_to_wav(
    voice: &str,
    text: &str,
    speed: f32,
    project_override: Option<&str>,
    target_path: &std::path::Path,
    paths: &crate::utils::paths::VoxPaths,
) -> Result<()> {
    let sidecar_endpoint = global_sidecar_supervisor()
        .ensure_ready(SidecarKind::TtsCloud, &[], paths)
        .await
        .map_err(|e| anyhow!("Failed to start Cloud TTS sidecar: {}", e))?;

    let client = sidecar_endpoint
        .client(None)
        .map_err(|e| anyhow!("Failed to build Cloud TTS sidecar client: {}", e))?;
    let resp = client
        .post(sidecar_endpoint.url("/v1/google/speech"))
        .json(&serde_json::json!({
            "voice": voice,
            "text": text,
            "speed": speed,
            "project_override": project_override,
        }))
        .send()
        .await
        .map_err(|e| anyhow!("Google TTS preview failed: {}", e))?;

    if !resp.status().is_success() {
        return Err(anyhow!("Google TTS preview HTTP {}", resp.status()));
    }

    let pcm_bytes = resp.bytes().await?;
    let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
    for chunk in pcm_bytes.as_chunks::<2>().0.iter() {
        let s16 = i16::from_le_bytes(*chunk);
        samples.push(s16 as f32 / 32768.0);
    }

    write_f32_wav(target_path, &samples, 24000)
        .map_err(|e| anyhow!("Failed to write preview WAV: {}", e))?;
    Ok(())
}

/// Parameters for one Azure preview synthesis.
pub struct AzureSynthesizeRequest<'a> {
    pub region_or_endpoint: &'a str,
    pub voice: &'a str,
    pub key: &'a str,
    pub resource_id: Option<&'a str>,
    pub text: &'a str,
    pub speed: f32,
    pub target_path: &'a std::path::Path,
}

pub async fn azure_synthesize_to_wav(
    req: AzureSynthesizeRequest<'_>,
    paths: &crate::utils::paths::VoxPaths,
) -> Result<()> {
    let AzureSynthesizeRequest {
        region_or_endpoint,
        voice,
        key,
        resource_id,
        text,
        speed,
        target_path,
    } = req;
    let sidecar_endpoint = global_sidecar_supervisor()
        .ensure_ready(SidecarKind::TtsCloud, &[], paths)
        .await
        .map_err(|e| anyhow!("Failed to start Cloud TTS sidecar: {}", e))?;

    let client = sidecar_endpoint
        .client(None)
        .map_err(|e| anyhow!("Failed to build Cloud TTS sidecar client: {}", e))?;
    let resp = client
        .post(sidecar_endpoint.url("/v1/azure/speech"))
        .json(&serde_json::json!({
            "region_or_endpoint": region_or_endpoint,
            "voice": voice,
            "key": key,
            "resource_id": resource_id,
            "text": text,
            "speed": speed,
        }))
        .send()
        .await
        .map_err(|e| anyhow!("Azure TTS preview failed: {}", e))?;

    if !resp.status().is_success() {
        return Err(anyhow!("Azure TTS preview HTTP {}", resp.status()));
    }

    let pcm_bytes = resp.bytes().await?;
    let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
    for chunk in pcm_bytes.as_chunks::<2>().0.iter() {
        let s16 = i16::from_le_bytes(*chunk);
        samples.push(s16 as f32 / 32768.0);
    }

    write_f32_wav(target_path, &samples, 24000)
        .map_err(|e| anyhow!("Failed to write preview WAV: {}", e))?;
    Ok(())
}
