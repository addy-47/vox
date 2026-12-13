//! ============================================================================
//! tests/common/audio.rs — Shared Audio Helpers for Integration Tests
//! ============================================================================

use std::{path::Path, time::Duration};

use ringbuf::traits::{Observer, Producer};
use vox_core::services::vad::VAD_CHUNK_SIZE;

/// Decodes a WAV file into 16kHz mono f32 PCM samples normalized to [-1.0, 1.0].
pub fn decode_wav_to_mono_16k(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|e| format!("Failed to open WAV at {:?}: {}", path, e))?;
    let spec = reader.spec();

    let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, _) => reader.samples::<f32>().filter_map(|s| s.ok()).collect(),
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / 32768.0)
            .collect(),
        (hound::SampleFormat::Int, 24) => reader
            .samples::<i32>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / 8388608.0)
            .collect(),
        (hound::SampleFormat::Int, 32) => reader
            .samples::<i32>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / 2147483648.0)
            .collect(),
        (hound::SampleFormat::Int, bits) => {
            let max_val = (2u64.pow(bits as u32) / 2 - 1) as f32;
            reader
                .samples::<i32>()
                .filter_map(|s| s.ok())
                .map(|s| s as f32 / max_val)
                .collect()
        }
    };

    let mono: Vec<f32> = if spec.channels > 1 {
        samples
            .chunks(spec.channels as usize)
            .map(|chunk| chunk.iter().sum::<f32>() / chunk.len() as f32)
            .collect()
    } else {
        samples
    };

    if spec.sample_rate == 16000 || mono.is_empty() {
        Ok(mono)
    } else {
        let ratio = 16000.0 / spec.sample_rate as f64;
        let target_len = (mono.len() as f64 * ratio).round() as usize;
        let mut out = Vec::with_capacity(target_len);
        for i in 0..target_len {
            let src_pos = i as f64 / ratio;
            let idx0 = src_pos.floor() as usize;
            let frac = (src_pos - idx0 as f64) as f32;
            let s0 = mono[idx0.min(mono.len() - 1)];
            let s1 = mono[(idx0 + 1).min(mono.len() - 1)];
            out.push(s0 + frac * (s1 - s0));
        }
        Ok(out)
    }
}

/// Decodes a WAV file into mono f32 PCM at its native sample rate.
/// Returns (samples, sample_rate). No resampling is applied.
pub fn decode_wav_to_mono_native(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|e| format!("Failed to open WAV at {:?}: {}", path, e))?;
    let spec = reader.spec();

    let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, _) => reader.samples::<f32>().filter_map(|s| s.ok()).collect(),
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / 32768.0)
            .collect(),
        (hound::SampleFormat::Int, 24) => reader
            .samples::<i32>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / 8388608.0)
            .collect(),
        (hound::SampleFormat::Int, 32) => reader
            .samples::<i32>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / 2147483648.0)
            .collect(),
        (hound::SampleFormat::Int, bits) => {
            let max_val = (2u64.pow(bits as u32) / 2 - 1) as f32;
            reader
                .samples::<i32>()
                .filter_map(|s| s.ok())
                .map(|s| s as f32 / max_val)
                .collect()
        }
    };

    let mono: Vec<f32> = if spec.channels > 1 {
        samples
            .chunks(spec.channels as usize)
            .map(|chunk| chunk.iter().sum::<f32>() / chunk.len() as f32)
            .collect()
    } else {
        samples
    };

    Ok((mono, spec.sample_rate))
}

/// Decodes a WAV file to mono i16 PCM samples (for realtime PTT engines).
pub fn decode_wav_to_i16(path: &Path) -> Result<Vec<i16>, String> {
    let f32_samples = decode_wav_to_mono_16k(path)?;
    Ok(f32_samples
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect())
}

/// Inserts `gap_samples` of silence into `samples` after index `at`.
pub fn insert_silence(samples: &[f32], at: usize, gap_samples: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(samples.len() + gap_samples);
    out.extend_from_slice(&samples[..at.min(samples.len())]);
    out.extend(std::iter::repeat_n(0.0f32, gap_samples));
    out.extend_from_slice(&samples[at.min(samples.len())..]);
    out
}

/// Streams f32 audio samples to a ring buffer producer in VAD_CHUNK_SIZE chunks.
pub fn stream_audio_to_ring_buffer(audio: &[f32], producer: &mut impl Producer<Item = f32>) {
    stream_audio_to_ring_buffer_paced(audio, producer, None);
}

/// Streams the clip paced so it plays out at `speed_factor` × realtime
/// (1.0 = realtime, 2.0 = twice as fast). `None` keeps the legacy fast push.
/// Used when a scene depends on speech running concurrently with another stage.
pub fn stream_audio_to_ring_buffer_paced(
    audio: &[f32],
    producer: &mut impl Producer<Item = f32>,
    speed_factor: Option<f64>,
) {
    const SAMPLES_PER_SECOND: f64 = 16_000.0;
    for chunk in audio.chunks(VAD_CHUNK_SIZE) {
        if chunk.len() == VAD_CHUNK_SIZE {
            while producer.vacant_len() < chunk.len() {
                std::thread::sleep(Duration::from_millis(1));
            }
            producer.push_slice(chunk);
        } else {
            let mut padded = chunk.to_vec();
            padded.resize(VAD_CHUNK_SIZE, 0.0);
            while producer.vacant_len() < padded.len() {
                std::thread::sleep(Duration::from_millis(1));
            }
            producer.push_slice(&padded);
        }
        if let Some(speed) = speed_factor {
            let pace = chunk.len() as f64 / SAMPLES_PER_SECOND / speed;
            std::thread::sleep(Duration::from_secs_f64(pace.max(0.001)));
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Injects N frames of zero-valued silence into the ring buffer.
pub fn stream_silence_frames(producer: &mut impl Producer<Item = f32>, n_frames: usize) {
    let silence = vec![0.0f32; VAD_CHUNK_SIZE];
    for _ in 0..n_frames {
        while producer.vacant_len() < silence.len() {
            std::thread::sleep(Duration::from_millis(1));
        }
        producer.push_slice(&silence);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Spin-waits until the ring buffer producer reports occupied_len == 0 or timeout expires.
pub fn wait_for_buffer_drain(producer: &impl Observer, timeout_secs: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    while producer.occupied_len() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Decodes a golden clip from `tests/assets/`, streams it into `producer` in
/// `VAD_CHUNK_SIZE` chunks, and blocks until the actor loop drains the ring.
/// Single home for the decode/stream/drain trio previously duplicated across
/// dictation, passive and PTT tests.
pub fn stream_test_clip(filename: &str, producer: &mut impl Producer<Item = f32>) {
    let path = super::paths::get_asset_path(filename);
    let audio = decode_wav_to_mono_16k(&path)
        .unwrap_or_else(|e| panic!("Failed to decode {}: {}", filename, e));
    stream_audio_to_ring_buffer(&audio, producer);
    wait_for_buffer_drain(producer, 5);
}

/// Streams the first `max_samples` of a golden clip (for cancel-path tests
/// that must not feed a full utterance) and waits for the drain.
pub fn stream_test_clip_prefix(
    filename: &str,
    max_samples: usize,
    producer: &mut impl Producer<Item = f32>,
) {
    let path = super::paths::get_asset_path(filename);
    let audio = decode_wav_to_mono_16k(&path)
        .unwrap_or_else(|e| panic!("Failed to decode {}: {}", filename, e));
    let len = audio.len().min(max_samples);
    stream_audio_to_ring_buffer(&audio[..len], producer);
    wait_for_buffer_drain(producer, 5);
}

/// Root-mean-square of a sample slice. Shared by the AEC seams.
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

/// Echo Return Loss Enhancement in dB: how much of the echo energy the AEC removed.
/// Returns 60 dB when the residual is silent (the clamp used by both AEC suites).
pub fn erle_db(input_echo: &[f32], output_residual: &[f32]) -> f64 {
    let rms_in = rms(input_echo) as f64;
    let rms_out = rms(output_residual) as f64;
    if rms_out < 1e-9 {
        return 60.0;
    }
    20.0 * (rms_in / rms_out).log10()
}
