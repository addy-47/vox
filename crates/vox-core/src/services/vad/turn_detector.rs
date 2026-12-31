use std::{
    f32::consts::PI,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{anyhow, Result};
use ndarray::Array3;
use ort::session::{builder::GraphOptimizationLevel, Session};
use parking_lot::Mutex;
use realfft::{RealFftPlanner, RealToComplex};

const SAMPLE_RATE: usize = 16_000;
const MAX_DURATION_SECS: usize = 8;
const MAX_SAMPLES: usize = SAMPLE_RATE * MAX_DURATION_SECS;
const N_FFT: usize = 400;
const HOP_LENGTH: usize = 160;
const N_MELS: usize = 80;
const N_FRAMES: usize = 800;
const N_FREQS: usize = N_FFT / 2 + 1;
const F_MIN: f32 = 0.0;
const F_MAX: f32 = 8_000.0;
const LOG_MEL_FLOOR: f32 = 1e-10;
const NORM_EPS: f64 = 1e-7;
const DYNAMIC_RANGE_DB: f32 = 8.0;
const INPUT_FEATURE_NAME: &str = "input_features";

/// End-of-Utterance (EOU) classifier wrapping `pipecat-ai/smart-turn-v3` (Whisper Tiny encoder).
///
/// Consumes an 80-band Whisper log-mel spectrogram (`[1, 80, 800]`) computed from up to the
/// trailing 8 seconds of 16 kHz mono audio (left-padded with zeros to 128,000 samples).
pub struct SmartTurnDetector {
    session: Option<Arc<Mutex<Session>>>,
    model_path: PathBuf,
    frontend: Option<WhisperLogMelFrontend>,
}

struct WhisperLogMelFrontend {
    fft: Arc<dyn RealToComplex<f32>>,
    hann_window: [f32; N_FFT],
    mel_filters: Vec<f32>,
}

impl WhisperLogMelFrontend {
    fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(N_FFT);
        let mut hann_window = [0.0f32; N_FFT];
        for (i, w) in hann_window.iter_mut().enumerate() {
            // Periodic Hann window matching `np.hanning(n_fft + 1)[:-1]` / torch.hann_window(periodic=True).
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / N_FFT as f32).cos());
        }
        Self {
            fft,
            hann_window,
            mel_filters: build_slaney_mel_filters(),
        }
    }

    /// Computes a Whisper `[80, 800]` log-mel spectrogram matching `WhisperFeatureExtractor(chunk_length=8)`.
    fn extract(&self, audio_16k: &[f32]) -> Result<Vec<f32>> {
        // Left-pad with zeros (or keep trailing 8 seconds) to 128,000 samples.
        let mut padded_wav = vec![0.0f32; MAX_SAMPLES];
        if audio_16k.len() >= MAX_SAMPLES {
            padded_wav.copy_from_slice(&audio_16k[audio_16k.len() - MAX_SAMPLES..]);
        } else {
            let offset = MAX_SAMPLES - audio_16k.len();
            padded_wav[offset..].copy_from_slice(audio_16k);
        }

        // Zero-mean, unit-variance normalization across the full 128,000-sample buffer.
        let mean = padded_wav.iter().map(|&x| x as f64).sum::<f64>() / MAX_SAMPLES as f64;
        let var = padded_wav
            .iter()
            .map(|&x| {
                let d = x as f64 - mean;
                d * d
            })
            .sum::<f64>()
            / MAX_SAMPLES as f64;
        let inv_std = (1.0 / (var + NORM_EPS).sqrt()) as f32;
        let mean_f32 = mean as f32;
        for sample in &mut padded_wav {
            *sample = (*sample - mean_f32) * inv_std;
        }

        // Reflection-pad by n_fft / 2 on both sides (matching torch.stft center=True, pad_mode="reflect").
        let pad = N_FFT / 2;
        let mut reflected = vec![0.0f32; MAX_SAMPLES + N_FFT];
        for i in 0..pad {
            reflected[i] = padded_wav[pad - i];
        }
        reflected[pad..pad + MAX_SAMPLES].copy_from_slice(&padded_wav);
        for i in 0..pad {
            reflected[pad + MAX_SAMPLES + i] = padded_wav[MAX_SAMPLES - 2 - i];
        }

        let mut features = vec![0.0f32; N_MELS * N_FRAMES];
        let mut frame_buf = self.fft.make_input_vec();
        let mut spectrum_buf = self.fft.make_output_vec();
        let mut scratch_buf = self.fft.make_scratch_vec();
        let mut power = [0.0f32; N_FREQS];
        let mut max_log = f32::NEG_INFINITY;

        for frame_idx in 0..N_FRAMES {
            let start = frame_idx * HOP_LENGTH;
            for i in 0..N_FFT {
                frame_buf[i] = reflected[start + i] * self.hann_window[i];
            }
            self.fft
                .process_with_scratch(&mut frame_buf, &mut spectrum_buf, &mut scratch_buf)
                .map_err(|e| anyhow!("FFT failed on frame {}: {}", frame_idx, e))?;
            for (k, bin) in spectrum_buf.iter().enumerate() {
                power[k] = bin.re * bin.re + bin.im * bin.im;
            }
            for mel in 0..N_MELS {
                let row = &self.mel_filters[mel * N_FREQS..(mel + 1) * N_FREQS];
                let energy: f32 = row.iter().zip(power.iter()).map(|(&w, &p)| w * p).sum();
                let log_val = energy.max(LOG_MEL_FLOOR).log10();
                if log_val > max_log {
                    max_log = log_val;
                }
                features[mel * N_FRAMES + frame_idx] = log_val;
            }
        }

        let floor = max_log - DYNAMIC_RANGE_DB;
        for val in &mut features {
            *val = (val.max(floor) + 4.0) / 4.0;
        }
        Ok(features)
    }
}

impl SmartTurnDetector {
    /// Initializes the turn detector from the model path if present on disk.
    /// Gracefully degrades to a dormant state when the model is absent (Tier 1A fallback).
    pub fn new(model_path: &Path) -> Result<Self> {
        let model_path_buf = model_path.to_path_buf();
        if !model_path_buf.exists() {
            log::info!(
                "[TurnDetector] smart-turn-v3 model not found at {:?}; graceful fallback to timing active",
                model_path_buf
            );
            return Ok(Self {
                session: None,
                model_path: model_path_buf,
                frontend: None,
            });
        }

        let session = Session::builder()
            .map_err(|e| anyhow!("Failed to create session builder: {}", e))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| anyhow!("Failed to set optimization level: {}", e))?
            .with_intra_threads(1)
            .map_err(|e| anyhow!("Failed to set intra threads: {}", e))?
            .with_inter_threads(1)
            .map_err(|e| anyhow!("Failed to set inter threads: {}", e))?
            .commit_from_file(&model_path_buf)
            .map_err(|e| anyhow!("Failed to load smart-turn-v3 model from file: {}", e))?;

        log::info!(
            "[TurnDetector] smart-turn-v3 loaded successfully from {:?}",
            model_path_buf
        );

        Ok(Self {
            session: Some(Arc::new(Mutex::new(session))),
            model_path: model_path_buf,
            frontend: Some(WhisperLogMelFrontend::new()),
        })
    }

    /// Evaluates trailing audio samples (16 kHz mono f32) and predicts turn completion probability (0.0..=1.0).
    /// Returns `Ok(None)` when the model is absent or input audio is empty.
    pub fn predict_eou(&self, audio_16k: &[f32]) -> Result<Option<f32>> {
        let (Some(ref sess_mutex), Some(ref frontend)) = (&self.session, &self.frontend) else {
            return Ok(None);
        };

        if audio_16k.is_empty() {
            return Ok(None);
        }

        let features = frontend.extract(audio_16k)?;
        let arr = Array3::from_shape_vec((1, N_MELS, N_FRAMES), features)
            .map_err(|e| anyhow!("Failed to reshape log-mel features: {}", e))?;

        let input_tensor = ort::value::Tensor::from_array(arr)
            .map_err(|e| anyhow!("Failed to create input_features tensor: {}", e))?;

        let mut sess = sess_mutex.lock();
        let outputs = sess
            .run(ort::inputs![
                INPUT_FEATURE_NAME => input_tensor
            ])
            .map_err(|e| anyhow!("smart-turn-v3 inference failed: {}", e))?;

        if let Some(val) = outputs.values().next() {
            if let Ok(tensor_view) = val.try_extract_tensor::<f32>() {
                if let Some(&first_val) = tensor_view.1.first() {
                    if !first_val.is_finite() {
                        return Err(anyhow!(
                            "smart-turn-v3 returned non-finite score: {}",
                            first_val
                        ));
                    }
                    // `smart-turn-v3.2-cpu.onnx` terminates with `Sigmoid`, so output
                    // tensor `"logits"` is already a probability in [0.0, 1.0].
                    return Ok(Some(first_val.clamp(0.0, 1.0)));
                }
            }
        }

        Ok(None)
    }

    /// Returns true if the neural model is loaded.
    pub fn is_loaded(&self) -> bool {
        self.session.is_some()
    }

    /// Returns the filesystem path configured for the turn detector model.
    pub fn model_path(&self) -> &Path {
        &self.model_path
    }
}

fn hz_to_mel_slaney(freq: f32) -> f32 {
    const MIN_LOG_HZ: f32 = 1000.0;
    const MIN_LOG_MEL: f32 = 15.0;
    const F_SP: f32 = 200.0 / 3.0;
    let logstep = 6.4f32.ln() / 27.0;
    if freq >= MIN_LOG_HZ {
        MIN_LOG_MEL + (freq / MIN_LOG_HZ).ln() / logstep
    } else {
        freq / F_SP
    }
}

fn mel_to_hz_slaney(mel: f32) -> f32 {
    const MIN_LOG_HZ: f32 = 1000.0;
    const MIN_LOG_MEL: f32 = 15.0;
    const F_SP: f32 = 200.0 / 3.0;
    let logstep = 6.4f32.ln() / 27.0;
    if mel >= MIN_LOG_MEL {
        MIN_LOG_HZ * (logstep * (mel - MIN_LOG_MEL)).exp()
    } else {
        F_SP * mel
    }
}

/// Builds the 80×201 Slaney-normalized mel filterbank used by Whisper's feature extractor.
fn build_slaney_mel_filters() -> Vec<f32> {
    let mel_min = hz_to_mel_slaney(F_MIN);
    let mel_max = hz_to_mel_slaney(F_MAX);
    let n_points = N_MELS + 2;
    let filter_freqs: Vec<f32> = (0..n_points)
        .map(|i| {
            let mel = mel_min + (mel_max - mel_min) * (i as f32 / (n_points - 1) as f32);
            mel_to_hz_slaney(mel)
        })
        .collect();
    let freq_step = SAMPLE_RATE as f32 / N_FFT as f32;
    let mut filters = vec![0.0f32; N_MELS * N_FREQS];

    for mel in 0..N_MELS {
        let f_left = filter_freqs[mel];
        let f_center = filter_freqs[mel + 1];
        let f_right = filter_freqs[mel + 2];
        let enorm = 2.0 / (f_right - f_left);
        for k in 0..N_FREQS {
            let freq = k as f32 * freq_step;
            let down = (freq - f_left) / (f_center - f_left);
            let up = (f_right - freq) / (f_right - f_center);
            let weight = down.min(up).max(0.0) * enorm;
            filters[mel * N_FREQS + k] = weight;
        }
    }
    filters
}
