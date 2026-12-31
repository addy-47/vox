use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Result};
use ringbuf::{traits::*, HeapCons};
use sonora::{
    config::{
        AdaptiveDigital, Config, EchoCanceller, FixedDigital, GainController2, HighPassFilter,
        NoiseSuppression, NoiseSuppressionLevel, TransparentModeType,
    },
    AudioProcessing, StreamConfig,
};

use super::{AEC_FRAME_SAMPLES, AEC_SAMPLE_RATE};

const DEFAULT_STREAM_DELAY_MS: i32 = 120;
const MAX_RENDER_QUEUE_BACKLOG_SAMPLES: usize = 9600;
/// Bounded wait for the paired render frame before falling back to silence (ms).
const RENDER_PAIR_WAIT_MS: u64 = 10;
/// Rate limit for compact `[Audio::AEC]` health telemetry emitted by the worker thread.
const AEC_TELEMETRY_LOG_INTERVAL: Duration = Duration::from_secs(2);
/// Residual-echo likelihood (sonora `[0.0, 1.0]`) at or above which the clean
/// output is considered echo-dominated rather than a doubletalk onset.
#[cfg(test)]
const AEC_RESIDUAL_ECHO_DOMINANT_THRESHOLD: f64 = 0.5;

/// Commands dispatched to the dedicated AEC worker thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AecCommand {
    SetEnabled(bool),
    SetStreamDelayMs(i32),
    ClearRenderQueue,
}

/// Telemetry statistics from the AEC processor.
#[derive(Debug, Clone, Default)]
pub struct AecStatistics {
    pub echo_return_loss: Option<f64>,
    pub echo_return_loss_enhancement: Option<f64>,
    pub delay_ms: Option<i32>,
    pub delay_median_ms: Option<i32>,
    pub residual_echo_likelihood: Option<f64>,
    pub underruns: u64,
    pub overflows: u64,
}

/// Acoustic Echo Cancellation (AEC3) processing engine wrapping Sonora WebRTC APM.
pub struct AecProcessor {
    apm: AudioProcessing,
    render_consumer: Option<HeapCons<f32>>,
    render_buf: [f32; AEC_FRAME_SAMPLES],
    render_dest: [f32; AEC_FRAME_SAMPLES],
    capture_buf: [f32; AEC_FRAME_SAMPLES],
    capture_dest: [f32; AEC_FRAME_SAMPLES],
    enabled: bool,
    stream_delay_ms: i32,
    ringbuf_underruns: u64,
    ringbuf_overflows: u64,
}

impl AecProcessor {
    /// Creates a new AEC processor for 16kHz mono audio with an optional render reference consumer.
    pub fn new(render_consumer: Option<HeapCons<f32>>) -> Result<Self> {
        let config = build_apm_config();

        let stream_config = StreamConfig::new(AEC_SAMPLE_RATE, 1);
        let mut apm = AudioProcessing::builder()
            .config(config)
            .capture_config(stream_config)
            .render_config(stream_config)
            .echo_detector(true)
            .build();

        apm.set_stream_delay_ms(DEFAULT_STREAM_DELAY_MS)
            .map_err(|e| anyhow!("Failed to set AEC initial stream delay: {}", e))?;

        Ok(Self {
            apm,
            render_consumer,
            render_buf: [0.0; AEC_FRAME_SAMPLES],
            render_dest: [0.0; AEC_FRAME_SAMPLES],
            capture_buf: [0.0; AEC_FRAME_SAMPLES],
            capture_dest: [0.0; AEC_FRAME_SAMPLES],
            enabled: true,
            stream_delay_ms: DEFAULT_STREAM_DELAY_MS,
            ringbuf_underruns: 0,
            ringbuf_overflows: 0,
        })
    }

    /// Clears any pending render reference audio immediately (e.g. on playback cancel or interrupt).
    pub fn clear_render_queue(&mut self) {
        if let Some(ref mut cons) = self.render_consumer {
            let occupied = cons.occupied_len();
            if occupied > 0 {
                cons.skip(occupied);
            }
        }
    }

    /// Enables or disables AEC processing (bypass mode).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear_render_queue();
        }
    }

    /// Returns whether AEC processing is currently active.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Sets the estimated delay in milliseconds between playback render and microphone capture.
    pub fn set_stream_delay_ms(&mut self, delay_ms: i32) -> Result<()> {
        self.stream_delay_ms = delay_ms;
        self.apm
            .set_stream_delay_ms(delay_ms)
            .map_err(|e| anyhow!("Failed to set AEC delay: {}", e))
    }

    /// Returns the current stream delay in milliseconds.
    pub fn stream_delay_ms(&self) -> i32 {
        self.stream_delay_ms
    }

    /// Drains available samples from the render reference queue into the internal render buffer.
    fn drain_render_reference(&mut self) {
        if let Some(ref mut cons) = self.render_consumer {
            let occupied = cons.occupied_len();
            // Discard only the excess over the bounded backlog, preserving reference continuity.
            if occupied > MAX_RENDER_QUEUE_BACKLOG_SAMPLES {
                let excess = occupied - MAX_RENDER_QUEUE_BACKLOG_SAMPLES;
                cons.skip(excess);
                self.ringbuf_overflows += 1;
            }

            // Advance the render clock by exactly one frame per capture frame so AEC3 keeps
            // its render and capture call counters in lockstep. Burst-draining extra render
            // frames would desynchronize the two clocks and force the delay estimator to
            // relearn the acoustic path.
            // Render and capture are produced by independent clocks/threads.
            // Feeding silence while a real render frame is still in flight
            // leaves that frame queued, shifting every later render frame by
            // 10 ms against capture and forcing the delay estimator to relearn
            // (residual bursts while it does). Wait briefly for the paired
            // frame; only fall back to silence on a genuine render underrun.
            let mut waited_ms = 0u64;
            while cons.occupied_len() < AEC_FRAME_SAMPLES && waited_ms < RENDER_PAIR_WAIT_MS {
                std::thread::sleep(std::time::Duration::from_millis(1));
                waited_ms += 1;
            }
            if cons.occupied_len() >= AEC_FRAME_SAMPLES {
                let popped = cons.pop_slice(&mut self.render_buf);
                if popped == AEC_FRAME_SAMPLES {
                    let render_in: [&[f32]; 1] = [&self.render_buf];
                    let mut render_out: [&mut [f32]; 1] = [&mut self.render_dest];
                    let _ = self.apm.process_render_f32(&render_in, &mut render_out);
                }
            } else {
                self.ringbuf_underruns += 1;
                self.render_buf.fill(0.0);
                let render_in: [&[f32]; 1] = [&self.render_buf];
                let mut render_out: [&mut [f32]; 1] = [&mut self.render_dest];
                let _ = self.apm.process_render_f32(&render_in, &mut render_out);
            }
        }
    }

    /// Processes a single 10ms capture frame (160 samples @ 16kHz), removing acoustic echo.
    pub fn process_frame(&mut self, capture: &[f32], output: &mut [f32]) -> Result<()> {
        if capture.len() != AEC_FRAME_SAMPLES || output.len() != AEC_FRAME_SAMPLES {
            return Err(anyhow!(
                "Frame length mismatch: expected {}, got capture={}, output={}",
                AEC_FRAME_SAMPLES,
                capture.len(),
                output.len()
            ));
        }

        if !self.enabled {
            output.copy_from_slice(capture);
            self.clear_render_queue();
            return Ok(());
        }

        self.drain_render_reference();

        self.capture_buf.copy_from_slice(capture);
        let capture_in: [&[f32]; 1] = [&self.capture_buf];
        let mut capture_out: [&mut [f32]; 1] = [&mut self.capture_dest];
        self.apm
            .process_capture_f32(&capture_in, &mut capture_out)
            .map_err(|e| anyhow!("AEC capture processing error: {}", e))?;

        output.copy_from_slice(&self.capture_dest);

        // No dynamic delay adaptation here: sonora 0.3.0 never populates
        // `delay_median_ms` (verified in its `stats.rs`/`audio_processing_impl.rs`
        // — only instantaneous `delay_ms` is assigned), so the former
        // median-adoption block was dead code. The pinned `stream_delay_ms`
        // stays settable via `AecCommand::SetStreamDelayMs`.

        Ok(())
    }

    /// Collects AEC operational statistics and telemetry metrics.
    pub fn statistics(&self) -> AecStatistics {
        let stats = self.apm.statistics();
        AecStatistics {
            echo_return_loss: stats.echo_return_loss,
            echo_return_loss_enhancement: stats.echo_return_loss_enhancement,
            delay_ms: stats.delay_ms,
            delay_median_ms: stats.delay_median_ms,
            residual_echo_likelihood: stats.residual_echo_likelihood,
            underruns: self.ringbuf_underruns,
            overflows: self.ringbuf_overflows,
        }
    }
}

/// Pure threshold for echo-dominated residual likelihood detection.
#[cfg(test)]
fn residual_echo_dominant(likelihood: Option<f64>) -> bool {
    likelihood.is_some_and(|v| v >= AEC_RESIDUAL_ECHO_DOMINANT_THRESHOLD)
}

/// Builds the single-owner WebRTC APM configuration: HMM transparent AEC,
/// high-pass filter, moderate noise suppression, and AGC2 adaptive digital gain.
fn build_apm_config() -> Config {
    Config {
        echo_canceller: Some(EchoCanceller {
            transparent_mode: TransparentModeType::Hmm,
            ..Default::default()
        }),
        high_pass_filter: Some(HighPassFilter {
            apply_in_full_band: true,
        }),
        noise_suppression: Some(NoiseSuppression {
            level: NoiseSuppressionLevel::Moderate,
            analyze_linear_aec_output_when_available: true,
        }),
        gain_controller2: Some(GainController2 {
            adaptive_digital: Some(AdaptiveDigital::default()),
            input_volume_controller: false,
            fixed_digital: FixedDigital::default(),
        }),
        ..Default::default()
    }
}

/// Spawns the dedicated, synchronous AEC worker thread on an elevated OS thread.
pub fn spawn_aec_worker<CapC, CleanP>(
    mut aec: AecProcessor,
    mut capture_consumer: CapC,
    mut clean_producer: CleanP,
    shutdown: Arc<AtomicBool>,
    command_rx: Option<mpsc::Receiver<AecCommand>>,
) -> Result<std::thread::JoinHandle<()>>
where
    CapC: Consumer<Item = f32> + Send + 'static,
    CleanP: Producer<Item = f32> + Send + 'static,
{
    std::thread::Builder::new()
        .name("vox-aec-worker".to_string())
        .spawn(move || {
            if let Err(e) =
                thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max)
            {
                log::warn!("[Audio::AEC] Thread priority elevation failed: {:?}", e);
            }
            log::info!("[Audio::AEC] Synchronous AEC worker loop started on dedicated thread");

            let mut capture_frame = [0.0f32; AEC_FRAME_SAMPLES];
            let mut clean_frame = [0.0f32; AEC_FRAME_SAMPLES];
            let mut last_telemetry_log = Instant::now();
            let mut frames_since_log: u64 = 0;

            while !shutdown.load(Ordering::Relaxed) {
                if let Some(ref rx) = command_rx {
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            AecCommand::SetEnabled(enabled) => {
                                log::info!("[Audio::AEC] Updating enabled state to: {}", enabled);
                                aec.set_enabled(enabled);
                            }
                            AecCommand::SetStreamDelayMs(delay) => {
                                log::info!("[Audio::AEC] Updating stream delay to: {} ms", delay);
                                if let Err(e) = aec.set_stream_delay_ms(delay) {
                                    log::warn!("[Audio::AEC] Failed to set stream delay: {}", e);
                                }
                            }
                            AecCommand::ClearRenderQueue => {
                                aec.clear_render_queue();
                                log::debug!("[Audio::AEC] Flushed render reference backlog queue");
                            }
                        }
                    }
                }

                if capture_consumer.occupied_len() >= AEC_FRAME_SAMPLES {
                    let popped = capture_consumer.pop_slice(&mut capture_frame);
                    if popped == AEC_FRAME_SAMPLES {
                        if let Err(e) = aec.process_frame(&capture_frame, &mut clean_frame) {
                            log::warn!("[Audio::AEC] AEC processing error: {}", e);
                            clean_frame.copy_from_slice(&capture_frame);
                        }
                        let pushed = clean_producer.push_slice(&clean_frame);
                        if pushed < AEC_FRAME_SAMPLES {
                            log::warn!(
                                "[Audio::AEC] Clean audio buffer overflow — dropped {} samples",
                                AEC_FRAME_SAMPLES - pushed
                            );
                        }
                        frames_since_log += 1;
                        if last_telemetry_log.elapsed() >= AEC_TELEMETRY_LOG_INTERVAL {
                            let stats = aec.statistics();
                            log::info!(
                                "[Audio::AEC] frames={} delay_ms={:?} erle={:?} residual_echo_likelihood={:?} underruns={} overflows={}",
                                frames_since_log,
                                stats.delay_ms,
                                stats.echo_return_loss_enhancement,
                                stats.residual_echo_likelihood,
                                stats.underruns,
                                stats.overflows,
                            );
                            last_telemetry_log = Instant::now();
                            frames_since_log = 0;
                        }
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }

            log::info!("[Audio::AEC] AEC worker loop stopped");
        })
        .map_err(|e| anyhow!("Failed to spawn AEC worker thread: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apm_config_enables_hmm_aec_noise_suppression_and_agc2() {
        let config = build_apm_config();
        let aec = config.echo_canceller.expect("AEC3 must be enabled");
        assert_eq!(aec.transparent_mode, TransparentModeType::Hmm);
        assert!(
            config
                .high_pass_filter
                .expect("high-pass filter must be enabled")
                .apply_in_full_band
        );
        let ns = config
            .noise_suppression
            .expect("noise suppression must be enabled");
        assert_eq!(ns.level, NoiseSuppressionLevel::Moderate);
        assert!(ns.analyze_linear_aec_output_when_available);
        let agc = config.gain_controller2.expect("AGC2 must be enabled");
        assert!(!agc.input_volume_controller);
        assert!(agc.adaptive_digital.is_some());
        assert_eq!(agc.fixed_digital.gain_db, 0.0);
    }

    #[test]
    fn residual_echo_gate_only_fires_at_or_above_threshold_when_available() {
        assert!(!residual_echo_dominant(None));
        assert!(!residual_echo_dominant(Some(0.0)));
        assert!(!residual_echo_dominant(Some(
            AEC_RESIDUAL_ECHO_DOMINANT_THRESHOLD - 0.01
        )));
        assert!(residual_echo_dominant(Some(
            AEC_RESIDUAL_ECHO_DOMINANT_THRESHOLD
        )));
        assert!(residual_echo_dominant(Some(1.0)));
    }
}
