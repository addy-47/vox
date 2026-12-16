use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering},
        Arc,
    },
    time::Instant,
};

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use sherpa_onnx::{
    GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
    OfflineTtsModelConfig,
};

use super::{
    devanagari::{DevanagariEngineCache, DEVANAGARI_ROUTE_PROVIDER},
    speed_range, SynthesisContext, TtsProvider,
};
use crate::{
    core::{
        error::{PipelineError, PipelineImpact},
        events::VoxEvent,
    },
    services::{
        translit::is_devanagari,
        tts::{
            ParamRange, ProviderCaps, TtsVoiceSource, MAX_SPEED, MIN_SPEED, SUPERTONIC_MODEL_DIR,
        },
    },
};

pub const MODEL_FILE_TTS_KOKORO_MODEL: &str = "model.onnx";
pub const MODEL_FILE_TTS_KOKORO_VOICES: &str = "voices.bin";
pub const MODEL_FILE_TTS_KOKORO_TOKENS: &str = "tokens.txt";
pub const MODEL_DIRNAME_TTS_KOKORO_ESPEAK: &str = "espeak-ng-data";
pub const MODEL_FILE_TTS_KOKORO_LEXICON_US: &str = "lexicon-us-en.txt";
/// Natural inter-sentence silence scale for complete sentences.
pub const KOKORO_SILENCE_SCALE: f32 = 0.85;
/// Stride of one voice row in voices.bin (511 frames x 256 dims x f32), from model metadata style_dim.
pub const KOKORO_VOICE_ROW_BYTES: u64 = 523264;

struct AtomicF32 {
    inner: AtomicU32,
}

impl AtomicF32 {
    const fn new(val: f32) -> Self {
        Self {
            inner: AtomicU32::new(val.to_bits()),
        }
    }

    fn load(&self, order: Ordering) -> f32 {
        f32::from_bits(self.inner.load(order))
    }

    fn store(&self, val: f32, order: Ordering) {
        self.inner.store(val.to_bits(), order);
    }
}

/// Speech synthesis engine wrapping the Kokoro multi-language ONNX model via Sherpa-ONNX.
pub struct KokoroEngine {
    models_dir: PathBuf,
    tts: Mutex<OfflineTts>,
    speed: AtomicF32,
    voice: AtomicI32,
    /// The Supertonic engine the Devanagari route uses.
    ///
    /// The cache belongs to this provider, so the 145 MB weight set is loaded
    /// once per provider lifetime and released when the provider is dropped.
    devanagari: DevanagariEngineCache,
}

impl KokoroEngine {
    pub const SPEED_RANGE: ParamRange = speed_range(MIN_SPEED, MAX_SPEED);

    /// Initializes Kokoro multi-lang v1.1 offline TTS components from the specified model directory.
    pub fn new(model_path: &Path, voice: i32, speed: f32, num_threads: u32) -> Result<Self> {
        let mp = |f: &str| -> String { model_path.join(f).to_string_lossy().into() };

        let config = OfflineTtsConfig {
            model: OfflineTtsModelConfig {
                kokoro: OfflineTtsKokoroModelConfig {
                    model: Some(mp(MODEL_FILE_TTS_KOKORO_MODEL)),
                    voices: Some(mp(MODEL_FILE_TTS_KOKORO_VOICES)),
                    tokens: Some(mp(MODEL_FILE_TTS_KOKORO_TOKENS)),
                    data_dir: Some(mp(MODEL_DIRNAME_TTS_KOKORO_ESPEAK)),
                    lexicon: Some(mp(MODEL_FILE_TTS_KOKORO_LEXICON_US)),
                    length_scale: 1.0,
                    ..Default::default()
                },
                num_threads: num_threads as i32,
                debug: false,
                provider: Some("cpu".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };

        let tts = OfflineTts::create(&config)
            .ok_or_else(|| anyhow!("[Kokoro] Failed to create OfflineTts instance"))?;

        // Clamp sid into the voices file so a stale settings index can never
        // drive an out-of-bounds style lookup in the native engine.
        let voice_count = std::fs::metadata(mp(MODEL_FILE_TTS_KOKORO_VOICES))
            .map(|m| m.len() / KOKORO_VOICE_ROW_BYTES)
            .unwrap_or(0);
        let clamped_voice = if voice_count > 0 {
            voice.clamp(0, voice_count.saturating_sub(1) as i32)
        } else {
            voice.max(0)
        };

        log::info!(
            "[Kokoro] Initialized Kokoro Multi-Lang v1.1 (voice={}, speed={}, threads={})",
            clamped_voice,
            speed,
            num_threads
        );

        Ok(Self {
            models_dir: model_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default(),
            tts: Mutex::new(tts),
            speed: AtomicF32::new(speed.clamp(Self::SPEED_RANGE.min, Self::SPEED_RANGE.max)),
            voice: AtomicI32::new(clamped_voice),
            devanagari: DevanagariEngineCache::new(),
        })
    }
}

impl Drop for KokoroEngine {
    fn drop(&mut self) {
        // Unbind the Supertonic ORT session before the Kokoro session is released.
        self.devanagari.clear();
        log::info!("[Kokoro] Released synthesis sessions in unwind order");
    }
}

impl TtsProvider for KokoroEngine {
    /// Declares this provider's capabilities.
    fn caps() -> ProviderCaps {
        ProviderCaps {
            voices: TtsVoiceSource::Catalog,
            clone: false,
            speed_range: Self::SPEED_RANGE,
            execution: crate::services::tts::TtsExecutionKind::Embedded,
        }
    }

    /// Hot-updates the playback speed factor.
    fn set_speed(&self, speed: f32) {
        self.speed.store(
            speed.clamp(Self::SPEED_RANGE.min, Self::SPEED_RANGE.max),
            Ordering::Relaxed,
        );
    }

    /// Hot-updates the active Kokoro speaker voice ID.
    fn set_voice(&self, voice: i32) {
        let clamped = voice.max(0);
        self.voice.store(clamped, Ordering::Relaxed);
        log::debug!("[Kokoro] Active speaker voice updated to {}", clamped);
    }

    /// Returns true confirming the engine is loaded in memory.
    fn health_check(&self) -> bool {
        true
    }

    /// Synthesizes text chunk directly into 24kHz audio and feeds to PlaybackEngine.
    fn synthesize_chunk(&self, text: &str, ctx: &SynthesisContext<'_>) -> Result<()> {
        if ctx.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }

        if is_devanagari(text) {
            log::warn!(
                "[Kokoro] Devanagari script detected in turn {}: routing to {}",
                ctx.turn_id,
                DEVANAGARI_ROUTE_PROVIDER
            );
            if let Err(e) = ctx.event_tx.send(VoxEvent::Error(PipelineError {
                turn_id: ctx.turn_id,
                message: format!(
                    "Configured TTS does not support Hindi (Devanagari). Routing to {}.",
                    DEVANAGARI_ROUTE_PROVIDER
                ),
                source: "Kokoro".to_string(),
                impact: PipelineImpact::Degraded,
            })) {
                log::warn!("[Kokoro] Failed to emit error event: {}", e);
            }
            let speed = self.speed.load(Ordering::Relaxed);
            return self.devanagari.synthesize(
                text,
                ctx,
                &self.models_dir.join(SUPERTONIC_MODEL_DIR),
                speed,
            );
        }

        let sid = self.voice.load(Ordering::Relaxed);

        log::info!(
            "[Kokoro] Synthesizing turn {}: '{}' sid={}",
            ctx.turn_id,
            text,
            sid
        );

        let start = Instant::now();
        let speed = self.speed.load(Ordering::Relaxed);

        let gen_config = GenerationConfig {
            sid,
            speed,
            silence_scale: KOKORO_SILENCE_SCALE,
            ..Default::default()
        };

        let cancel_cb = ctx.cancel.clone();
        let playback_cb = Arc::clone(ctx.playback);
        let streamed_samples_count = Arc::new(AtomicUsize::new(0));
        let streamed_count_cb = Arc::clone(&streamed_samples_count);

        let tts_guard = self.tts.lock();
        let sample_rate = tts_guard.sample_rate() as usize;
        let audio = tts_guard.generate_with_config(
            text,
            &gen_config,
            Some(move |raw_samples: &[f32], _progress: f32| -> bool {
                if cancel_cb.load(Ordering::Relaxed) {
                    return false;
                }
                if raw_samples.is_empty() {
                    return true;
                }
                streamed_count_cb.fetch_add(raw_samples.len(), Ordering::Relaxed);
                if !cancel_cb.load(Ordering::Relaxed) {
                    playback_cb.ingest_synthesis_chunk(raw_samples);
                }
                true
            }),
        );
        drop(tts_guard);

        if ctx.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }

        let streamed_total = streamed_samples_count.load(Ordering::Relaxed);
        let mut total_samples_count = streamed_total;
        if streamed_total == 0 {
            let samples = match audio {
                Some(ref audio_data) => audio_data.samples(),
                None => {
                    if !ctx.cancel.load(Ordering::Relaxed) {
                        return Err(anyhow!("[Kokoro] Generation failed"));
                    }
                    return Ok(());
                }
            };

            if !samples.is_empty() && !ctx.cancel.load(Ordering::Relaxed) {
                ctx.playback.ingest_synthesis_chunk(samples);
            }
            total_samples_count = samples.len();
        }

        let elapsed = start.elapsed().as_secs_f32();

        let audio_duration = if sample_rate > 0 {
            total_samples_count as f32 / sample_rate as f32
        } else {
            0.0
        };

        let rtf = if audio_duration > 0.0 {
            elapsed / audio_duration
        } else {
            0.0
        };

        log::info!(
            "[Kokoro] Synthesis complete (turn {}). {:.2}s audio, RTF: {:.3}",
            ctx.turn_id,
            audio_duration,
            rtf
        );

        if let Some(rtf_handle) = ctx.telemetry_rtf {
            rtf_handle.store(rtf.to_bits(), Ordering::Relaxed);
        }
        Ok(())
    }
}
