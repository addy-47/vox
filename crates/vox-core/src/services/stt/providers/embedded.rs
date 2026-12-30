use std::path::{Path, PathBuf};

use parking_lot::Mutex;

use super::{
    nemotron::SttEngine as NemotronEngine, qwen::SttEngine as QwenEngine, SttEngine, SttProvider,
    SttProviderKind,
};
use crate::services::stt::{itn::apply_tier1_refinement, NEMOTRON_WARMUP_SILENCE_SAMPLES};

struct EmbeddedSttProviderInner {
    model_path: PathBuf,
    model_type: String,
    num_threads: u32,
    nemotron_engine: Option<NemotronEngine>,
    qwen_engine: Option<QwenEngine>,
    stitched_transcript: String,
    /// Qwen3-ASR is offline-only: buffer stream chunks and decode once at finalization.
    qwen_buffer: Vec<f32>,
}

impl EmbeddedSttProviderInner {
    /// Loads the target ONNX speech recognition engine into memory if not already active.
    fn ensure_loaded(&mut self) -> anyhow::Result<()> {
        if self.nemotron_engine.is_some() || self.qwen_engine.is_some() {
            return Ok(());
        }

        log::info!(
            "[STT] Lazy-loading embedded STT engine: {}",
            self.model_type
        );
        match self.model_type.as_str() {
            "nvidia_nemotron" | "nemotron" => {
                let engine = NemotronEngine::new(&self.model_path, self.num_threads)?;
                self.nemotron_engine = Some(engine);
            }
            _ => {
                let engine = QwenEngine::new(&self.model_path, self.num_threads)?;
                self.qwen_engine = Some(engine);
            }
        }
        Ok(())
    }
}

/// Local embedded Speech-to-Text provider wrapping ONNX inference models (Qwen3-ASR or Nemotron-3.5).
pub struct EmbeddedSttProvider {
    inner: Mutex<EmbeddedSttProviderInner>,
}

impl EmbeddedSttProvider {
    /// Instantiates an embedded speech-to-text provider with lazy engine loading on first transcription.
    pub fn new(model_path: &Path, model_type: &str, num_threads: u32) -> anyhow::Result<Self> {
        Ok(Self {
            inner: Mutex::new(EmbeddedSttProviderInner {
                model_path: model_path.to_path_buf(),
                model_type: model_type.to_string(),
                num_threads,
                nemotron_engine: None,
                qwen_engine: None,
                stitched_transcript: String::new(),
                qwen_buffer: Vec::new(),
            }),
        })
    }
}

impl SttProvider for EmbeddedSttProvider {
    /// Transcribes streaming audio chunks or finalizes the active turn transcript.
    fn transcribe_chunk(&self, chunk: &[f32], is_final: bool) -> anyhow::Result<String> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded()?;

        if let Some(ref engine) = inner.nemotron_engine {
            if is_final {
                let transcript = if chunk.is_empty() {
                    engine.finalize_stream()?
                } else {
                    engine.transcribe(chunk)?
                };
                inner.stitched_transcript.clear();
                return Ok(apply_tier1_refinement(&transcript));
            }
            engine.accept_audio_chunk(chunk)?;
            let partial = engine.get_partial_result()?;
            inner.stitched_transcript = partial.clone();
            return Ok(partial);
        }

        if inner.qwen_engine.is_some() {
            if !chunk.is_empty() {
                inner.qwen_buffer.extend_from_slice(chunk);
            }
            if is_final {
                let buffered = std::mem::take(&mut inner.qwen_buffer);
                if let Some(ref engine) = inner.qwen_engine {
                    let transcript = engine.transcribe(&buffered)?;
                    inner.stitched_transcript.clear();
                    return Ok(apply_tier1_refinement(&transcript));
                }
            }
            // Offline engine has no true partials; the pill shows the energy meter
            // until finalization instead of decoding every 16 ms chunk.
            return Ok(inner.stitched_transcript.clone());
        }

        anyhow::bail!("No STT engine initialized")
    }

    /// Clears internal accumulated stitched transcripts and resets active online stream.
    fn reset_state(&self) -> anyhow::Result<()> {
        let mut inner = self.inner.lock();
        inner.stitched_transcript.clear();
        inner.qwen_buffer.clear();
        if let Some(ref engine) = inner.nemotron_engine {
            engine.reset_stream()?;
        }
        Ok(())
    }

    /// Returns true if an engine is loaded or the model file path exists.
    fn health_check(&self) -> bool {
        let inner = self.inner.lock();
        inner.nemotron_engine.is_some() || inner.qwen_engine.is_some() || inner.model_path.exists()
    }

    /// Returns the SttProviderKind::Embedded variant identifier.
    fn kind(&self) -> SttProviderKind {
        SttProviderKind::Embedded
    }

    /// Pre-loads ONNX speech recognition weights into memory during session initialization.
    fn warmup(&self) -> anyhow::Result<()> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded()?;

        // One silent pass primes the onnxruntime graph before the first real utterance.
        let silence = vec![0.0f32; NEMOTRON_WARMUP_SILENCE_SAMPLES];
        if let Some(ref engine) = inner.nemotron_engine {
            engine.accept_audio_chunk(&silence)?;
            let _ = engine.get_partial_result()?;
            engine.reset_stream()?;
        } else if let Some(ref engine) = inner.qwen_engine {
            let _ = engine.transcribe(&silence)?;
        }
        Ok(())
    }

    fn take_last_stream_discarded(&self) -> bool {
        let inner = self.inner.lock();
        inner
            .nemotron_engine
            .as_ref()
            .map(|engine| engine.take_last_stream_discarded())
            .unwrap_or(false)
    }
}
