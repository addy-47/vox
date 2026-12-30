use std::{path::Path, time::Instant};

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};

use super::SttEngine as SttEngineTrait;
use crate::services::{
    audio::SAMPLE_RATE,
    stt::{
        MODEL_FILE_ASR_DECODER, MODEL_FILE_ASR_ENCODER, MODEL_FILE_ASR_JOINER,
        MODEL_FILE_ASR_TOKENS, NEMOTRON_TRAILING_SILENCE_SAMPLES, NEMOTRON_WARMUP_SILENCE_SAMPLES,
    },
};

struct NemotronInner {
    recognizer: OnlineRecognizer,
    stream: Option<OnlineStream>,
    fed_samples: usize,
    stream_start: Option<Instant>,
    last_stream_discarded: bool,
}

/// Speech-to-text inference engine wrapping Sherpa-ONNX Nemotron-3.5 online streaming transducer.
pub struct SttEngine {
    inner: Mutex<NemotronInner>,
    /// Expected language token (e.g. `<en-US>`), if the caller configured one.
    /// sherpa-onnx 1.13.8 `OnlineRecognizerConfig` has no language field
    /// (verified in the installed crate's `online_asr.rs`), so decoding cannot
    /// be pinned through the API; this only drives leading-token stripping
    /// and mismatch logging in `normalize_language_token`.
    language: Option<String>,
}

impl SttEngine {
    /// Loads Nemotron-3.5 with no expected-language token.
    pub fn new(model_dir: &Path, num_threads: u32) -> Result<Self> {
        Self::new_with_language(model_dir, num_threads, None)
    }

    /// Loads Nemotron-3.5 streaming transducer ONNX model components and initializes the Sherpa recognizer.
    pub fn new_with_language(
        model_dir: &Path,
        num_threads: u32,
        language: Option<String>,
    ) -> Result<Self> {
        log::info!("[STT] >>> Initializing Sherpa-ONNX Nemotron-3.5 Transducer Engine...");

        let encoder_path = model_dir.join(MODEL_FILE_ASR_ENCODER);
        let decoder_path = model_dir.join(MODEL_FILE_ASR_DECODER);
        let joiner_path = model_dir.join(MODEL_FILE_ASR_JOINER);
        let tokens_path = model_dir.join(MODEL_FILE_ASR_TOKENS);

        let mut config = OnlineRecognizerConfig::default();
        config.model_config.transducer.encoder = Some(encoder_path.to_string_lossy().to_string());
        config.model_config.transducer.decoder = Some(decoder_path.to_string_lossy().to_string());
        config.model_config.transducer.joiner = Some(joiner_path.to_string_lossy().to_string());
        config.model_config.tokens = Some(tokens_path.to_string_lossy().to_string());
        config.model_config.num_threads = num_threads as i32;
        config.model_config.provider = Some("cpu".to_string());
        config.decoding_method = Some("greedy_search".to_string());

        let recognizer = OnlineRecognizer::create(&config).ok_or_else(|| {
            anyhow!(
                "Failed to initialize Sherpa-ONNX OnlineRecognizer for Nemotron at {:?}",
                model_dir
            )
        })?;

        log::info!("[STT] Nemotron-3.5 Transducer Engine loaded successfully.");
        Ok(Self {
            inner: Mutex::new(NemotronInner {
                recognizer,
                stream: None,
                fed_samples: 0,
                stream_start: None,
                last_stream_discarded: false,
            }),
            language,
        })
    }
}

impl SttEngineTrait for SttEngine {
    /// Ingests an incremental streaming audio chunk into the active OnlineStream and decodes ready frames.
    fn accept_audio_chunk(&self, audio: &[f32]) -> Result<()> {
        if audio.is_empty() {
            return Ok(());
        }

        let mut inner = self.inner.lock();
        if inner.stream.is_none() {
            inner.stream = Some(create_warmed_stream(&inner.recognizer));
            inner.stream_start = Some(Instant::now());
            inner.fed_samples = 0;
        }

        inner.fed_samples += audio.len();
        if let Some(ref stream) = inner.stream {
            stream.accept_waveform(SAMPLE_RATE as i32, audio);
            while inner.recognizer.is_ready(stream) {
                inner.recognizer.decode(stream);
            }
        }

        Ok(())
    }

    /// Fetches the intermediate recognition hypothesis decoded thus far in the active stream.
    fn get_partial_result(&self) -> Result<String> {
        let inner = self.inner.lock();
        if let Some(ref stream) = inner.stream {
            let result = inner.recognizer.get_result(stream);
            Ok(result
                .map(|r| normalize_language_token(r.text, &r.tokens, self.language.as_deref()))
                .unwrap_or_default())
        } else {
            Ok(String::new())
        }
    }

    /// Finalizes the active stream, drains trailing context frames, and returns the full finalized transcript.
    fn finalize_stream(&self) -> Result<String> {
        let start = Instant::now();
        let mut inner = self.inner.lock();
        let stream = inner.stream.take();
        let full_text = if let Some(stream) = stream {
            let trailing = vec![0.0f32; NEMOTRON_TRAILING_SILENCE_SAMPLES];
            stream.accept_waveform(SAMPLE_RATE as i32, &trailing);
            stream.input_finished();
            while inner.recognizer.is_ready(&stream) {
                inner.recognizer.decode(&stream);
            }
            let result = inner.recognizer.get_result(&stream);
            result
                .map(|r| normalize_language_token(r.text, &r.tokens, self.language.as_deref()))
                .unwrap_or_default()
        } else {
            String::new()
        };

        let duration_s = inner.fed_samples as f32 / SAMPLE_RATE as f32;
        inner.fed_samples = 0;
        inner.stream_start = None;
        inner.last_stream_discarded = false;

        let elapsed = start.elapsed().as_secs_f32();
        let rtf = if duration_s > 0.0 {
            elapsed / duration_s
        } else {
            0.0
        };

        log::info!(
            "[STT-Nemotron] Stream Finalized: {:?}. (Audio: {:.2}s, Finalize Latency: {:.3}s, RTF: {:.3})",
            full_text,
            duration_s,
            elapsed,
            rtf
        );

        Ok(full_text)
    }

    /// Resets and discards any active online stream and resets accumulated sample counters.
    fn reset_stream(&self) -> Result<()> {
        let mut inner = self.inner.lock();
        inner.stream = None;
        inner.fed_samples = 0;
        inner.stream_start = None;
        inner.last_stream_discarded = false;
        Ok(())
    }

    /// Transcribes complete audio buffer, reusing pre-streamed audio if aligned, or performing clean one-shot decoding.
    fn transcribe(&self, audio: &[f32]) -> Result<String> {
        if audio.is_empty() {
            return Ok(String::new());
        }

        let start = Instant::now();
        let mut inner = self.inner.lock();

        // Reuse the active online stream only on an exact sample-count match.
        // Any divergence means the fed stream cannot be reconciled with the
        // final utterance by slicing an approximate margin; rebuild over the
        // complete audio instead (RULE-DICT-11).
        let fed_samples = inner.fed_samples;
        let mut stream_discarded = false;
        let stream = match inner.stream.take() {
            Some(existing_stream) if fed_samples == audio.len() => existing_stream,
            Some(_) => {
                stream_discarded = true;
                log::info!(
                    "[STT-Nemotron] Stream sample count ({}) diverged from final utterance ({}); rebuilding stream (stream_discarded=true).",
                    fed_samples,
                    audio.len()
                );
                let fresh = create_warmed_stream(&inner.recognizer);
                fresh.accept_waveform(SAMPLE_RATE as i32, audio);
                fresh
            }
            None => {
                let fresh = create_warmed_stream(&inner.recognizer);
                fresh.accept_waveform(SAMPLE_RATE as i32, audio);
                fresh
            }
        };

        let trailing = vec![0.0f32; NEMOTRON_TRAILING_SILENCE_SAMPLES];
        stream.accept_waveform(SAMPLE_RATE as i32, &trailing);
        stream.input_finished();

        while inner.recognizer.is_ready(&stream) {
            inner.recognizer.decode(&stream);
        }

        let result = inner.recognizer.get_result(&stream);
        let full_text = result
            .map(|r| normalize_language_token(r.text, &r.tokens, self.language.as_deref()))
            .unwrap_or_default();

        let audio_duration = audio.len() as f32 / SAMPLE_RATE as f32;
        inner.fed_samples = 0;
        inner.stream_start = None;
        inner.stream = None;
        inner.last_stream_discarded = stream_discarded;

        let elapsed = start.elapsed();
        let elapsed_s = elapsed.as_secs_f32();
        let rtf = if audio_duration > 0.0 {
            elapsed_s / audio_duration
        } else {
            0.0
        };

        log::info!(
            "[STT-Nemotron] Transcribed: {:?}. (Audio: {:.2}s, stt_decode_ms: {}, rtf: {:.3}, stream_discarded: {})",
            full_text,
            audio_duration,
            elapsed.as_millis(),
            rtf,
            stream_discarded
        );

        Ok(full_text)
    }

    fn take_last_stream_discarded(&self) -> bool {
        std::mem::take(&mut self.inner.lock().last_stream_discarded)
    }
}

/// True for sherpa language-id tokens such as `<en-US>` / `<hi-IN>`.
fn is_language_token(token: &str) -> bool {
    let inner = token.strip_prefix('<').and_then(|t| t.strip_suffix('>'));
    inner.is_some_and(|t| {
        let mut parts = t.split('-');
        matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if a.len() == 2 && b.len() == 2 && a.bytes().all(|c| c.is_ascii_lowercase()) && b.bytes().all(|c| c.is_ascii_uppercase()))
    })
}

/// Strips a leading language-id token from decoded text and logs when the
/// detected language differs from the configured expectation. Decoding
/// itself cannot be pinned (no language field in the sherpa online API),
/// so this is detection hygiene, not LID control.
fn normalize_language_token(text: String, tokens: &[String], expected: Option<&str>) -> String {
    let Some(first) = tokens.first() else {
        return text;
    };
    if !is_language_token(first) {
        return text;
    }
    if let Some(expected) = expected {
        if expected != first.as_str() {
            log::warn!(
                "[STT-Nemotron] Detected language token {} differs from configured {}",
                first,
                expected
            );
        }
    }
    text.strip_prefix(first.as_str())
        .map(|rest| rest.trim_start().to_string())
        .unwrap_or(text)
}

/// Creates a fresh online stream primed with leading silence so the chunked encoder opens with acoustic context on abrupt onsets.
// INVARIANT: warmup samples are encoder context only and are never counted in fed_samples.
fn create_warmed_stream(recognizer: &OnlineRecognizer) -> OnlineStream {
    let stream = recognizer.create_stream();
    let warmup = vec![0.0f32; NEMOTRON_WARMUP_SILENCE_SAMPLES];
    stream.accept_waveform(SAMPLE_RATE as i32, &warmup);
    stream
}

#[cfg(test)]
mod tests {
    use super::{is_language_token, normalize_language_token};

    #[test]
    fn language_token_recognizes_two_letter_locale_tokens_only() {
        assert!(is_language_token("<en-US>"));
        assert!(is_language_token("<hi-IN>"));
        assert!(!is_language_token("<unk>"));
        assert!(!is_language_token("hello"));
        assert!(!is_language_token("<en-us>"));
    }

    #[test]
    fn language_token_is_stripped_from_text_only_when_leading() {
        let tokens = vec!["<en-US>".to_string(), "hello".to_string()];
        assert_eq!(
            normalize_language_token("<en-US>hello world".to_string(), &tokens, Some("<en-US>")),
            "hello world"
        );
        assert_eq!(
            normalize_language_token(
                "hello world".to_string(),
                &["hello".to_string()],
                Some("<en-US>")
            ),
            "hello world"
        );
    }
}
