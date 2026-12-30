use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};

use anyhow::{anyhow, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat, StreamConfig,
};
use ringbuf::{traits::Producer, HeapCons};

use super::{
    sink::{PlaybackReferenceTap, PlaybackStreamContext},
    AudioCapture, AudioResampler, AudioSink, MockAudioCapture, PlaybackEngineHandles,
    PlaybackTelemetryHandles, INGESTION_BUFFER_CAPACITY_SAMPLES, INGESTION_OVERFLOW_LOG_INTERVAL,
    PLAYBACK_CHANNELS, PLAYBACK_SAMPLE_RATE, SAMPLE_RATE,
};

/// Channel RMS ratio below which two channels are treated as dual mono and averaged.
/// Above it, the louder channel is the live microphone and the other is dead.
const DUAL_MONO_RMS_TOLERANCE: f32 = 1.5;

/// Shared ring buffer producer enabling both local CPAL stream and remote network capture
/// to feed concurrently into the identical VAD/STT ingestion queue.
#[derive(Clone)]
pub struct SharedRingProducer {
    inner: Arc<parking_lot::Mutex<ringbuf::HeapProd<f32>>>,
}

impl SharedRingProducer {
    pub fn new(prod: ringbuf::HeapProd<f32>) -> Self {
        Self {
            inner: Arc::new(parking_lot::Mutex::new(prod)),
        }
    }

    pub fn push_slice(&self, slice: &[f32]) -> usize {
        self.inner.lock().push_slice(slice)
    }

    pub fn try_push(&self, sample: f32) -> Result<(), f32> {
        self.inner.lock().try_push(sample)
    }

    /// Non-blocking push for the CPAL callback; drops the frame on lock contention.
    pub fn try_push_slice(&self, slice: &[f32]) -> Option<usize> {
        self.inner
            .try_lock()
            .map(|mut guard| guard.push_slice(slice))
    }
}

/// Hardware audio capture implementation wrapping a live CPAL input stream.
pub struct CpalAudioCapture {
    stream: cpal::Stream,
}

unsafe impl Send for CpalAudioCapture {}
unsafe impl Sync for CpalAudioCapture {}

impl AudioCapture for CpalAudioCapture {
    fn start(&self) -> Result<()> {
        log::info!("[Audio::Device] Starting hardware ingestion");
        self.stream
            .play()
            .map_err(|e| anyhow!("Failed to start ingestion stream: {}", e))
    }

    fn pause(&self) -> Result<()> {
        log::info!("[Audio::Device] Pausing hardware ingestion");
        self.stream
            .pause()
            .map_err(|e| anyhow!("Failed to pause ingestion stream: {}", e))
    }
}

impl Drop for CpalAudioCapture {
    fn drop(&mut self) {
        log::info!("[Audio::Device] Dropping hardware stream. Ensuring mic is released");
        if let Err(e) = self.stream.pause() {
            log::warn!("[Audio::Device] Failed to pause stream on drop: {}", e);
        }
    }
}

/// Manages the low-level audio ingestion stream for microphone capture via a pluggable AudioCapture backend.
pub struct AudioStream {
    capture: Box<dyn AudioCapture>,
}

unsafe impl Send for AudioStream {}
unsafe impl Sync for AudioStream {}

impl AudioStream {
    /// Creates and configures a new hardware audio ingestion stream using CPAL.
    pub fn new(producer: SharedRingProducer, ingestion_gate: Arc<AtomicBool>) -> Result<Self> {
        let (device, config) = resolve_input_device()?;
        let sample_rate = config.sample_rate.0;
        let channels = config.channels as usize;

        log::info!(
            "[Audio::Device] Using input device: {}",
            device.name().unwrap_or_else(|_| "Unknown".into())
        );
        log::info!(
            "[Audio::Device] Config: {}Hz, {} channels",
            sample_rate,
            channels
        );

        let stream = build_input_stream(
            device,
            &config,
            channels,
            sample_rate,
            producer,
            ingestion_gate,
        )?;
        Ok(Self {
            capture: Box::new(CpalAudioCapture { stream }),
        })
    }

    /// Creates an AudioStream from an arbitrary AudioCapture trait object (network, mock, etc.).
    pub fn from_capture(capture: Box<dyn AudioCapture>) -> Self {
        Self { capture }
    }

    /// Creates a mock AudioStream for integration testing without audio hardware.
    pub fn mock() -> Self {
        Self {
            capture: Box::new(MockAudioCapture),
        }
    }

    /// Starts the hardware audio stream.
    pub fn start(&self) -> Result<()> {
        self.capture.start()
    }

    /// Pauses the hardware audio stream.
    pub fn pause(&self) -> Result<()> {
        self.capture.pause()
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        let _ = self.capture.pause();
    }
}

/// ALSA device names that route through PipeWire/PulseAudio, so capture and
/// playback share one server clock instead of two independent hardware clocks
/// (bare `default` resolved to 44.1 kHz in / 48 kHz out on PipeWire systems).
#[cfg(target_os = "linux")]
const PREFERRED_LINUX_ALSA_DEVICES: [&str; 2] = ["pipewire", "pulse"];

/// Picks the preferred PipeWire/Pulse ALSA device on Linux by name, falling
/// back to the host default. Returns `None` off Linux or when absent.
#[cfg(target_os = "linux")]
fn preferred_linux_device(host: &cpal::Host, input: bool) -> Option<cpal::Device> {
    let devices: Vec<cpal::Device> = if input {
        host.input_devices().ok()?.collect()
    } else {
        host.output_devices().ok()?.collect()
    };
    for preferred in PREFERRED_LINUX_ALSA_DEVICES {
        if let Some(device) = devices
            .iter()
            .find(|d| d.name().is_ok_and(|n| n.eq_ignore_ascii_case(preferred)))
        {
            log::info!(
                "[Audio::Device] Preferring {} {} device: {:?}",
                if input { "input" } else { "output" },
                preferred,
                device.name()
            );
            return devices
                .into_iter()
                .find(|d| d.name().is_ok_and(|n| n.eq_ignore_ascii_case(preferred)));
        }
    }
    None
}

/// Candidate input stream configuration extracted from CPAL for pure rate selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InputConfigCandidate {
    pub channels: u16,
    pub min_rate: u32,
    pub max_rate: u32,
    pub is_f32: bool,
}

/// Selects `(channels, sample_rate)` from supported input ranges, preferring `preferred_rate` Hz F32.
/// Falls back to the F32 range whose clamped rate is closest to `preferred_rate`, breaking ties by lowest channel count.
pub(crate) fn select_preferred_input_config(
    candidates: &[InputConfigCandidate],
    preferred_rate: u32,
) -> Option<(u16, u32)> {
    let mut best: Option<(u32, u16, u32)> = None;
    for candidate in candidates.iter().filter(|c| c.is_f32) {
        let clamped_rate = preferred_rate.clamp(candidate.min_rate, candidate.max_rate);
        let distance = clamped_rate.abs_diff(preferred_rate);
        let key = (distance, candidate.channels, clamped_rate);
        if best.is_none_or(|(best_dist, best_ch, _)| {
            distance < best_dist || (distance == best_dist && candidate.channels < best_ch)
        }) {
            best = Some(key);
        }
    }
    best.map(|(_, channels, rate)| (channels, rate))
}

/// Negotiates an explicit F32 input stream config preferring `PLAYBACK_SAMPLE_RATE` (48 kHz)
/// to match output playback and avoid 44.1 kHz / 48 kHz clock mismatches (RULE-AUDIO-01).
pub(crate) fn negotiate_input_config(device: &cpal::Device) -> Result<cpal::StreamConfig> {
    let candidates: Vec<InputConfigCandidate> = device
        .supported_input_configs()
        .map_err(|e| anyhow!("[Audio::Device] Failed to query input configs: {}", e))?
        .map(|r| InputConfigCandidate {
            channels: r.channels(),
            min_rate: r.min_sample_rate().0,
            max_rate: r.max_sample_rate().0,
            is_f32: r.sample_format() == SampleFormat::F32,
        })
        .collect();

    let (channels, sample_rate) = select_preferred_input_config(&candidates, PLAYBACK_SAMPLE_RATE)
        .ok_or_else(|| anyhow!("[Audio::Device] No F32 input stream configuration supported"))?;

    if sample_rate != PLAYBACK_SAMPLE_RATE {
        log::warn!(
            "[Audio::Device] {}Hz f32 input not supported; negotiated closest rate {}Hz ({} ch)",
            PLAYBACK_SAMPLE_RATE,
            sample_rate,
            channels
        );
    }

    Ok(cpal::StreamConfig {
        channels,
        sample_rate: cpal::SampleRate(sample_rate),
        buffer_size: cpal::BufferSize::Default,
    })
}

/// Resolves the default audio host and queries the default input device.
fn resolve_input_device() -> Result<(cpal::Device, cpal::StreamConfig)> {
    let host = resolve_audio_host();
    log::info!("[Audio::Device] Using audio host: {:?}", host.id());

    #[cfg(target_os = "linux")]
    let preferred = preferred_linux_device(&host, true);
    #[cfg(not(target_os = "linux"))]
    let preferred: Option<cpal::Device> = None;

    let device = preferred
        .or_else(|| host.default_input_device())
        .ok_or_else(|| anyhow!("No input device found on host {:?}", host.id()))?;

    let config = negotiate_input_config(&device)?;
    Ok((device, config))
}

/// Resolves the preferred CPAL host platform.
pub fn resolve_audio_host() -> cpal::Host {
    cpal::default_host()
}

/// Builds the CPAL input ingestion stream with lock-free ringbuf forwarding and anti-aliasing downsampling.
fn build_input_stream(
    device: cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    sample_rate: u32,
    producer: SharedRingProducer,
    ingestion_gate: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    let mut resampler =
        AudioResampler::new(sample_rate, SAMPLE_RATE, INGESTION_BUFFER_CAPACITY_SAMPLES)?;
    let mut mono_buffer = Vec::with_capacity(INGESTION_BUFFER_CAPACITY_SAMPLES);
    let mut resampled_buffer = Vec::with_capacity(INGESTION_BUFFER_CAPACITY_SAMPLES);
    let mut channel_rms = vec![0.0f32; channels];

    let stream = device.build_input_stream(
        config,
        move |data: &[f32], _: &cpal::InputCallbackInfo| {
            if !ingestion_gate.load(Ordering::Relaxed) {
                return;
            }

            let n_frames = data.len() / channels;
            if n_frames == 0 {
                return;
            }

            mono_buffer.clear();
            resampled_buffer.clear();
            channel_rms.fill(0.0);

            for chunk in data.chunks_exact(channels) {
                for (rms, &sample) in channel_rms.iter_mut().zip(chunk.iter()) {
                    *rms += sample * sample;
                }
            }
            for rms in channel_rms.iter_mut() {
                *rms = (*rms / n_frames as f32).sqrt();
            }

            let loudest = channel_rms
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(index, _)| index)
                .unwrap_or(0);
            let loudest_rms = channel_rms[loudest];
            let quietest_rms = channel_rms
                .iter()
                .min_by(|a, b| a.total_cmp(b))
                .copied()
                .unwrap_or(0.0);
            let dual_mono = loudest_rms <= quietest_rms * DUAL_MONO_RMS_TOLERANCE;

            for chunk in data.chunks_exact(channels) {
                if mono_buffer.len() >= INGESTION_BUFFER_CAPACITY_SAMPLES {
                    break;
                }
                let sample = if dual_mono {
                    chunk.iter().sum::<f32>() / channels as f32
                } else {
                    chunk[loudest]
                };
                mono_buffer.push(sample);
            }

            if let Err(e) = resampler.process_f32_into(&mono_buffer, &mut resampled_buffer) {
                log::warn!("[Audio::Device] Resampling failed: {}", e);
                return;
            }

            if !resampled_buffer.is_empty() {
                let dropped = match producer.try_push_slice(&resampled_buffer) {
                    Some(pushed) => pushed < resampled_buffer.len(),
                    None => true,
                };
                if dropped {
                    static DROP_COUNT: AtomicU32 = AtomicU32::new(0);
                    let prev = DROP_COUNT.fetch_add(1, Ordering::Relaxed);
                    if prev.is_multiple_of(INGESTION_OVERFLOW_LOG_INTERVAL) {
                        log::warn!(
                            "[Audio::Device] Ring buffer overflow! Dropped {} chunks so far",
                            prev + 1
                        );
                    }
                }
            }
        },
        move |err| {
            log::error!("[Audio::Device] Stream error: {}", err);
        },
        None,
    )?;

    Ok(stream)
}

/// Resolves default output device and validates 48kHz stereo stream config.
pub fn resolve_output_device_and_config(host: &cpal::Host) -> Result<(cpal::Device, StreamConfig)> {
    #[cfg(target_os = "linux")]
    let preferred = preferred_linux_device(host, false);
    #[cfg(not(target_os = "linux"))]
    let preferred: Option<cpal::Device> = None;

    let device = preferred
        .or_else(|| host.default_output_device())
        .ok_or_else(|| anyhow!("[Audio::Playback] No default output device found"))?;

    log::info!("[Audio::Playback] Output device: {:?}", device.name());

    let config = StreamConfig {
        channels: PLAYBACK_CHANNELS,
        sample_rate: cpal::SampleRate(PLAYBACK_SAMPLE_RATE),
        buffer_size: cpal::BufferSize::Default,
    };

    let supported = device
        .supported_output_configs()
        .map_err(|e| anyhow!("[Audio::Playback] Failed to query output configs: {}", e))?
        .find(|c| {
            c.channels() == PLAYBACK_CHANNELS
                && c.sample_format() == SampleFormat::F32
                && c.min_sample_rate().0 <= PLAYBACK_SAMPLE_RATE
                && c.max_sample_rate().0 >= PLAYBACK_SAMPLE_RATE
        });

    if supported.is_none() {
        log::warn!(
            "[Audio::Playback] {}Hz stereo f32 not reported as supported — trying anyway",
            PLAYBACK_SAMPLE_RATE
        );
    }

    Ok((device, config))
}

/// Concrete hardware audio playback sink wrapping a live CPAL stream.
pub struct CpalAudioSink {
    _stream: cpal::Stream,
}

unsafe impl Send for CpalAudioSink {}
unsafe impl Sync for CpalAudioSink {}

impl AudioSink for CpalAudioSink {}

/// Builds and starts the CPAL 48kHz stereo output stream with the sacred callback sink.
pub fn build_output_stream(
    consumer: HeapCons<f32>,
    handles: PlaybackEngineHandles,
    discard_request: Arc<AtomicBool>,
    turn_armed: Arc<AtomicBool>,
    is_remote_active: Arc<AtomicBool>,
    telemetry: &PlaybackTelemetryHandles,
    reference_tap: Option<PlaybackReferenceTap>,
) -> Result<Box<dyn AudioSink>> {
    let host = resolve_audio_host();
    let (device, config) = resolve_output_device_and_config(&host)?;

    let mut cb_ctx = PlaybackStreamContext::new(
        consumer,
        handles,
        discard_request,
        turn_armed,
        is_remote_active,
        telemetry,
        reference_tap,
    );

    let stream = device
        .build_output_stream(
            &config,
            move |output: &mut [f32], _info| {
                cb_ctx.process_output_buffer(output);
            },
            move |err| {
                log::error!("[Audio::Playback] CPAL output error: {}", err);
            },
            None,
        )
        .map_err(|e| anyhow!("[Audio::Playback] Failed to build output stream: {}", e))?;

    stream
        .play()
        .map_err(|e| anyhow!("[Audio::Playback] Failed to start stream: {}", e))?;
    log::info!(
        "[Audio::Playback] CPAL stream started ({}Hz stereo f32)",
        PLAYBACK_SAMPLE_RATE
    );

    Ok(Box::new(CpalAudioSink { _stream: stream }))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    use super::*;

    #[test]
    fn audio_stream_mock_starts_and_pauses() {
        let stream = AudioStream::mock();
        assert!(stream.start().is_ok());
        assert!(stream.pause().is_ok());
    }

    #[test]
    fn audio_stream_accepts_an_injected_capture() {
        struct TrackingCapture {
            started: Arc<AtomicBool>,
            paused: Arc<AtomicBool>,
        }
        impl AudioCapture for TrackingCapture {
            fn start(&self) -> Result<()> {
                self.started.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn pause(&self) -> Result<()> {
                self.paused.store(true, Ordering::SeqCst);
                Ok(())
            }
        }

        let started = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let capture = Box::new(TrackingCapture {
            started: Arc::clone(&started),
            paused: Arc::clone(&paused),
        });
        let stream = AudioStream::from_capture(capture);

        assert!(!started.load(Ordering::SeqCst));
        assert!(stream.start().is_ok());
        assert!(
            started.load(Ordering::SeqCst),
            "capture start() must be invoked"
        );

        assert!(!paused.load(Ordering::SeqCst));
        assert!(stream.pause().is_ok());
        assert!(
            paused.load(Ordering::SeqCst),
            "capture pause() must be invoked"
        );
    }

    #[test]
    fn audio_sink_mock_can_be_constructed_and_dropped() {
        struct TrackingSink {
            dropped: Arc<AtomicBool>,
        }
        impl AudioSink for TrackingSink {}
        impl Drop for TrackingSink {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let sink: Box<dyn AudioSink> = Box::new(TrackingSink {
            dropped: Arc::clone(&dropped),
        });
        assert!(!dropped.load(Ordering::SeqCst));
        drop(sink);
        assert!(
            dropped.load(Ordering::SeqCst),
            "AudioSink must be cleanly dropped"
        );
    }

    #[test]
    fn select_preferred_input_config_prefers_48khz_f32_mono_over_44k_or_stereo() {
        let candidates = [
            InputConfigCandidate {
                channels: 2,
                min_rate: 44_100,
                max_rate: 44_100,
                is_f32: true,
            },
            InputConfigCandidate {
                channels: 2,
                min_rate: 44_100,
                max_rate: 48_000,
                is_f32: true,
            },
            InputConfigCandidate {
                channels: 1,
                min_rate: 16_000,
                max_rate: 48_000,
                is_f32: true,
            },
        ];
        assert_eq!(
            select_preferred_input_config(&candidates, PLAYBACK_SAMPLE_RATE),
            Some((1, 48_000))
        );
    }

    #[test]
    fn select_preferred_input_config_falls_back_to_closest_f32_rate_and_ignores_non_f32() {
        let candidates = [
            InputConfigCandidate {
                channels: 1,
                min_rate: 48_000,
                max_rate: 48_000,
                is_f32: false,
            },
            InputConfigCandidate {
                channels: 1,
                min_rate: 44_100,
                max_rate: 44_100,
                is_f32: true,
            },
            InputConfigCandidate {
                channels: 1,
                min_rate: 16_000,
                max_rate: 16_000,
                is_f32: true,
            },
        ];
        assert_eq!(
            select_preferred_input_config(&candidates, PLAYBACK_SAMPLE_RATE),
            Some((1, 44_100))
        );
        assert_eq!(
            select_preferred_input_config(&candidates[..1], PLAYBACK_SAMPLE_RATE),
            None
        );
    }
}
