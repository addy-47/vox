use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::Sender,
    Arc,
};

use anyhow::Result;
use parking_lot::Mutex;
use ringbuf::{traits::*, HeapProd};

use super::{
    build_output_stream, resampler::upsample_2x_into, sink::PlaybackReferenceTap, AudioResampler,
    AudioSink, MODULAR_PREROLL_THRESHOLD_SAMPLES, PLAYBACK_BUFFER_SAMPLES,
    PLAYBACK_PRODUCER_SCRATCH_CAPACITY, REALTIME_PREROLL_THRESHOLD_SAMPLES, SINC_CHUNK_SIZE_OUTPUT,
};
pub use super::{PlaybackEngineHandles, PlaybackTelemetryHandles};
use crate::{
    core::{events::VoxEvent, metrics::TurnMetricsCollector},
    services::realtime::{RealtimeAudioConfig, DEFAULT_OUTPUT_SAMPLE_RATE},
};

/// Sentinel turn id meaning no synthesis job has streamed audio into this engine yet.
const SYNTHESIS_TURN_UNSET: u32 = u32::MAX;

/// Max samples per ingest slice at 24 kHz (100 ms), so the preroll gate in
/// `ingest_chunk_with_threshold` is re-checked throughout a large synthesized
/// buffer instead of only once at its end (ISS-08: whole 4.4–8.3 s clauses
/// arrived before `PlaybackStarted` fired).
const SYNTHESIS_INGEST_SLICE_SAMPLES: usize = 2_400;

/// Core audio playback engine managing an audio sink, SPSC lock-free ring buffer, and volume ramps.
pub struct PlaybackEngine {
    producer: Mutex<(HeapProd<f32>, Vec<f32>)>,
    cancel_flag: Arc<AtomicBool>,
    discard_request: Arc<AtomicBool>,
    event_tx: Sender<VoxEvent>,
    current_turn_id: Arc<AtomicU32>,
    synthesis_turn: Arc<AtomicU32>,
    turn_armed: Arc<AtomicBool>,
    is_remote_active: Arc<AtomicBool>,
    pending_synthesis_jobs: Arc<AtomicU32>,
    sink_occupied: Arc<AtomicBool>,
    pub turn_metrics: Option<Arc<TurnMetricsCollector>>,
    _sink: Option<Box<dyn AudioSink>>,
    remote_sink: parking_lot::RwLock<Option<Arc<crate::services::remote::audio::NetworkAudioSink>>>,
    runtime_handle: tokio::runtime::Handle,
}

unsafe impl Send for PlaybackEngine {}
unsafe impl Sync for PlaybackEngine {}

impl Drop for PlaybackEngine {
    /// Cleans up and halts output on engine drop.
    fn drop(&mut self) {
        self.cancel();
    }
}

impl PlaybackEngine {
    /// Initialise audio sink output stream at 48kHz without starting playback immediately.
    pub fn new(
        handles: PlaybackEngineHandles,
        telemetry: PlaybackTelemetryHandles,
        reference_tap: Option<PlaybackReferenceTap>,
        runtime_handle: tokio::runtime::Handle,
    ) -> Result<Self> {
        let rb = ringbuf::HeapRb::<f32>::new(PLAYBACK_BUFFER_SAMPLES);
        let (producer, consumer) = rb.split();
        let discard_request = Arc::new(AtomicBool::new(false));
        let turn_armed = Arc::new(AtomicBool::new(false));
        let is_remote_active = Arc::new(AtomicBool::new(false));
        let synthesis_turn = Arc::new(AtomicU32::new(SYNTHESIS_TURN_UNSET));

        let sink = build_output_stream(
            consumer,
            handles.clone(),
            Arc::clone(&discard_request),
            Arc::clone(&turn_armed),
            Arc::clone(&is_remote_active),
            &telemetry,
            reference_tap,
        )?;

        Ok(Self {
            producer: Mutex::new((
                producer,
                Vec::with_capacity(PLAYBACK_PRODUCER_SCRATCH_CAPACITY),
            )),
            cancel_flag: handles.cancel_flag,
            discard_request,
            event_tx: handles.event_tx,
            current_turn_id: handles.current_turn_id,
            synthesis_turn,
            turn_armed,
            is_remote_active,
            pending_synthesis_jobs: handles.pending_synthesis_jobs,
            sink_occupied: handles.sink_occupied,
            turn_metrics: handles.turn_metrics,
            _sink: Some(sink),
            remote_sink: parking_lot::RwLock::new(None),
            runtime_handle,
        })
    }

    /// Creates a PlaybackEngine from constituent components without building a hardware stream.
    pub fn from_parts(
        producer: HeapProd<f32>,
        handles: PlaybackEngineHandles,
        discard_request: Arc<AtomicBool>,
        turn_armed: Arc<AtomicBool>,
        sink: Option<Box<dyn AudioSink>>,
        runtime_handle: tokio::runtime::Handle,
    ) -> Self {
        Self {
            producer: Mutex::new((
                producer,
                Vec::with_capacity(PLAYBACK_PRODUCER_SCRATCH_CAPACITY),
            )),
            cancel_flag: handles.cancel_flag,
            discard_request,
            event_tx: handles.event_tx,
            current_turn_id: handles.current_turn_id,
            synthesis_turn: Arc::new(AtomicU32::new(SYNTHESIS_TURN_UNSET)),
            turn_armed,
            is_remote_active: Arc::new(AtomicBool::new(false)),
            pending_synthesis_jobs: handles.pending_synthesis_jobs,
            sink_occupied: handles.sink_occupied,
            turn_metrics: handles.turn_metrics,
            _sink: sink,
            remote_sink: parking_lot::RwLock::new(None),
            runtime_handle,
        }
    }

    /// Sets the remote downlink sink used during a remote session.
    pub fn set_remote_sink(
        &self,
        sink: Option<Arc<crate::services::remote::audio::NetworkAudioSink>>,
    ) {
        self.is_remote_active
            .store(sink.is_some(), Ordering::Relaxed);
        *self.remote_sink.write() = sink;
    }

    /// Marks the pipeline turn whose synthesis job is currently streaming audio into this engine.
    ///
    /// The TTS worker processes jobs strictly sequentially, so a single atomic captures the
    /// originating turn of every in-flight synthesis chunk.
    pub fn begin_synthesis_turn(&self, turn_id: u32) {
        self.synthesis_turn.store(turn_id, Ordering::Relaxed);
    }

    /// Ingest a 24kHz synthesis chunk, dropping audio from a superseded turn.
    pub fn ingest_synthesis_chunk(&self, chunk_24khz: &[f32]) {
        let synthesis_turn = self.synthesis_turn.load(Ordering::Relaxed);
        let current_turn = self.current_turn_id.load(Ordering::Relaxed);
        if !is_synthesis_turn_current(synthesis_turn, current_turn) {
            // Barge-in superseded the originating turn mid-synthesis. The shared cancel flag is
            // re-armed for the new turn within microseconds, so turn identity is the durable
            // guard that keeps a cancelled turn's late chunks from re-arming and playing back.
            log::debug!(
                "[Audio::Playback] Dropping stale synthesis audio (job turn {}, active turn {})",
                synthesis_turn,
                current_turn
            );
            return;
        }
        for slice in chunk_24khz.chunks(SYNTHESIS_INGEST_SLICE_SAMPLES) {
            self.ingest_chunk_with_threshold(slice, MODULAR_PREROLL_THRESHOLD_SAMPLES);
        }
    }

    /// Ingest a 24kHz audio chunk from TTS, upsample 2x to 48kHz, and push to ring buffer using default pre-roll.
    pub fn ingest_chunk(&self, chunk_24khz: &[f32]) {
        self.ingest_chunk_with_threshold(chunk_24khz, MODULAR_PREROLL_THRESHOLD_SAMPLES);
    }

    /// Ingest a 24kHz audio chunk, upsample 2x to 48kHz, push to ring buffer, and check against custom pre-roll threshold.
    pub fn ingest_chunk_with_threshold(&self, chunk_24khz: &[f32], preroll_threshold: usize) {
        if self.cancel_flag.load(Ordering::Relaxed) {
            return;
        }
        // Publish occupancy before the TTS worker decrements pending_tts_jobs.
        self.sink_occupied.store(true, Ordering::Release);

        // Remote session: route TTS output to the phone speaker in addition to
        // driving the local pacing and event lifecycle.
        if let Some(sink) = self.remote_sink.read().clone() {
            let i16_samples: Vec<i16> = chunk_24khz
                .iter()
                .map(|&s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16)
                .collect();
            self.runtime_handle.spawn(async move {
                sink.send_samples(i16_samples).await;
            });
        }

        if let Some(ref metrics) = self.turn_metrics {
            metrics.record_tts_first_audio();
            metrics.record_tts_samples(chunk_24khz.len() as u64);
        }

        let mut guard = self.producer.lock();
        let (ref mut prod, ref mut scratch) = *guard;
        upsample_2x_into(chunk_24khz, scratch);

        let pushed = prod.push_slice(scratch);
        if pushed < scratch.len() {
            log::warn!(
                "[Audio::Playback] Buffer overflow — dropped {} samples",
                scratch.len() - pushed
            );
        }

        // Gate 1 (Start): Preroll cushion threshold check before dispatching PlaybackStarted
        if !self.turn_armed.load(Ordering::Relaxed) {
            let occupied = prod.occupied_len();
            if occupied >= preroll_threshold {
                self.turn_armed.store(true, Ordering::Relaxed);
                let tid = self.current_turn_id.load(Ordering::Relaxed);
                if let Err(e) = self
                    .event_tx
                    .send(VoxEvent::PlaybackStarted { turn_id: tid })
                {
                    log::warn!("[Audio::Playback] Failed to emit PlaybackStarted: {}", e);
                } else {
                    log::info!(
                        "[Audio::Playback] Preroll cushion satisfied ({} samples) — PlaybackStarted emitted (turn {})",
                        occupied,
                        tid
                    );
                }
            }
        }
    }

    /// Ingest a raw PCM i16 chunk with arbitrary sample rate, normalize, resample to 24kHz if needed, and push with realtime pre-roll cushion.
    pub fn ingest_chunk_i16(&self, chunk_i16: &[i16], resampler: &mut Option<AudioResampler>) {
        if self.cancel_flag.load(Ordering::Relaxed) || chunk_i16.is_empty() {
            return;
        }

        let pcm_resampled: Option<Vec<i16>> = if let Some(ref mut r) = resampler {
            match r.process_i16(chunk_i16) {
                Ok(out) => Some(out),
                Err(e) => {
                    log::error!("[Audio::Playback] Resampling error: {:?}", e);
                    return;
                }
            }
        } else {
            None
        };

        let slice = match pcm_resampled {
            Some(ref v) => v.as_slice(),
            None => chunk_i16,
        };

        let mut f32_chunk = Vec::with_capacity(slice.len());
        for &s in slice {
            f32_chunk.push(s as f32 / super::PCM_S16_SCALE);
        }

        self.ingest_chunk_with_threshold(&f32_chunk, REALTIME_PREROLL_THRESHOLD_SAMPLES);
    }

    /// Flushes pre-roll cushion on generation completion, immediately arming playback if unplayed samples exist.
    pub fn flush_pre_roll(&self) {
        if self.cancel_flag.load(Ordering::Relaxed) {
            return;
        }

        if !self.turn_armed.load(Ordering::Relaxed) {
            let occupied = self.producer.lock().0.occupied_len();
            if occupied > 0 {
                self.turn_armed.store(true, Ordering::Relaxed);
                let tid = self.current_turn_id.load(Ordering::Relaxed);
                if let Err(e) = self
                    .event_tx
                    .send(VoxEvent::PlaybackStarted { turn_id: tid })
                {
                    log::warn!(
                        "[Audio::Playback] Failed to emit PlaybackStarted on flush_pre_roll: {}",
                        e
                    );
                } else {
                    log::info!(
                        "[Audio::Playback] Pre-roll flushed ({} samples) — PlaybackStarted emitted (turn {})",
                        occupied,
                        tid
                    );
                }
            }
        }
    }

    /// Returns true if the playback buffer has satisfied preroll cushion and is currently armed for playback.
    pub fn is_armed(&self) -> bool {
        self.turn_armed.load(Ordering::Relaxed)
    }

    /// Returns the number of unplayed audio samples currently buffered in the playback ring buffer.
    pub fn occupied_len(&self) -> usize {
        self.producer.lock().0.occupied_len()
    }

    /// Spawns an async receiver worker reading PCM i16 from a Tokio channel and streaming into PlaybackEngine.
    pub fn spawn_pcm_stream_worker(
        self: &Arc<Self>,
        mut rx: tokio::sync::mpsc::Receiver<Vec<i16>>,
        config: RealtimeAudioConfig,
        handle: &tokio::runtime::Handle,
    ) {
        let engine = Arc::clone(self);
        handle.spawn(async move {
            let mut resampler = if config.requires_output_resampling
                || config.output_sample_rate != DEFAULT_OUTPUT_SAMPLE_RATE
            {
                match AudioResampler::new(
                    config.output_sample_rate,
                    DEFAULT_OUTPUT_SAMPLE_RATE,
                    SINC_CHUNK_SIZE_OUTPUT,
                ) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        log::error!(
                            "[Audio::Playback] Failed to create output resampler: {:?}",
                            e
                        );
                        None
                    }
                }
            } else {
                None
            };

            while let Some(pcm) = rx.recv().await {
                engine.ingest_chunk_i16(&pcm, &mut resampler);
            }
        });
    }

    /// Returns a clone of the pending synthesis jobs atomic counter.
    pub fn pending_synthesis_jobs(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.pending_synthesis_jobs)
    }

    /// Returns the current turn ID.
    pub fn current_turn_id(&self) -> u32 {
        self.current_turn_id.load(Ordering::Relaxed)
    }

    /// Cancels active playback and flushes buffers without mutating the hardware cancel flag.
    pub fn cancel(&self) {
        self.discard_request.store(true, Ordering::Relaxed);
        self.turn_armed.store(false, Ordering::Relaxed);
        self.sink_occupied.store(false, Ordering::Release);
        if let Some(sink) = self.remote_sink.read().clone() {
            self.runtime_handle.spawn(async move {
                let _ = sink.send_flush().await;
            });
        }
        log::info!(
            "[Audio::Playback] Cancelled (turn {}) — buffer signal sent",
            self.current_turn_id.load(Ordering::Relaxed)
        );
    }

    /// Stage-1 acoustic pause that preserves buffered PCM for possible resume.
    ///
    /// Unlike `cancel()`, this does not set `discard_request`, so the sink
    /// silences output while disarmed without skipping the ring buffer.
    /// Pipeline hook: call on `SpeechStart` during `Speaking` (the state
    /// transition out of `Speaking` is what stops the sink draining), then
    /// `resume_after_false_barge_in()` if the final transcript is empty.
    /// Real barge-in keeps using `cancel()`.
    pub fn stage1_pause_preserving_buffer(&self) {
        self.turn_armed.store(false, Ordering::Relaxed);
        log::info!(
            "[Audio::Playback] Stage-1 pause preserving {} buffered samples (turn {})",
            self.occupied_len(),
            self.current_turn_id.load(Ordering::Relaxed)
        );
    }

    /// Re-arms preserved buffered PCM after a false barge-in (empty final).
    /// Returns `false` when nothing is buffered or the turn was cancelled.
    pub fn resume_after_false_barge_in(&self) -> bool {
        if self.cancel_flag.load(Ordering::Relaxed) || self.occupied_len() == 0 {
            return false;
        }
        self.turn_armed.store(true, Ordering::Relaxed);
        let tid = self.current_turn_id.load(Ordering::Relaxed);
        if let Err(e) = self.event_tx.send(VoxEvent::PlaybackStarted { turn_id: tid }) {
            self.turn_armed.store(false, Ordering::Relaxed);
            log::warn!("[Audio::Playback] Failed to emit PlaybackStarted on resume: {}", e);
            return false;
        }
        log::info!("[Audio::Playback] Resumed preserved playback (turn {})", tid);
        true
    }

    /// Returns true if playback has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }

    /// Returns the number of unplayed audio samples remaining in the buffer.
    pub fn buffer_len(&self) -> usize {
        self.producer.lock().0.occupied_len()
    }
}

/// Returns true when the in-flight synthesis job's originating turn still matches the
/// pipeline's active turn; an unset sentinel (no job streamed yet) is always accepted.
fn is_synthesis_turn_current(synthesis_turn: u32, current_turn: u32) -> bool {
    synthesis_turn == SYNTHESIS_TURN_UNSET || synthesis_turn == current_turn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesis_turn_gate_accepts_the_current_and_the_unset_turn() {
        assert!(is_synthesis_turn_current(SYNTHESIS_TURN_UNSET, 7));
        assert!(is_synthesis_turn_current(7, 7));
    }

    #[test]
    fn synthesis_turn_gate_rejects_a_superseded_turn() {
        assert!(!is_synthesis_turn_current(5, 6));
    }
}
