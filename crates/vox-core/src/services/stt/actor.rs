use std::{
    fs::create_dir_all,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
    thread::{Builder, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    SttProvider, STT_DEFAULT_INFERENCE_DURATION_MS, STT_MIN_PARTIAL_THROTTLE_MS,
    STT_PARTIAL_ERROR_PENALTY_MS, STT_WORKER_RECV_TIMEOUT_MS, STT_WORKER_THREAD_PRIORITY,
};
use crate::{
    core::events::{InteractionOwner, VoxEvent},
    services::audio::{write_wav_f32_raw, SAMPLE_RATE},
};

const ENV_DEBUG_DUMP_AUDIO: &str = "VOX_DEBUG_DUMP_AUDIO";

pub enum SttCommand {
    StreamChunk {
        turn_id: u32,
        utterance_id: u32,
        audio: Vec<f32>,
        owner: InteractionOwner,
    },
    Partial {
        turn_id: u32,
        utterance_id: u32,
        audio: Vec<f32>,
        owner: InteractionOwner,
        recycle_tx: mpsc::SyncSender<Vec<f32>>,
    },
    Final {
        turn_id: u32,
        utterance_id: u32,
        audio: Vec<f32>,
        owner: InteractionOwner,
    },
    ResetStream,
    Warmup {
        done: Option<mpsc::SyncSender<Result<(), String>>>,
    },
    Shutdown,
}

/// Callback receiving owner-explicit partial transcripts from the STT worker.
pub type PartialEmitter = Arc<dyn Fn(u32, InteractionOwner, String) + Send + Sync>;

pub struct SttActorChannels {
    pub rx: mpsc::Receiver<SttCommand>,
    pub pipeline_event_tx: Option<mpsc::Sender<VoxEvent>>,
    pub partial_emitter: Option<PartialEmitter>,
    pub diagnostics_audio_dir: Option<PathBuf>,
}

pub struct SttActorHandles {
    pub cancel_flag: Arc<AtomicBool>,
    pub engine_shutdown: Arc<AtomicBool>,
}

struct WorkerState {
    last_emit_time: Instant,
    last_transcript: String,
    current_active_turn: u32,
    last_utterance_id: Option<u32>,
    stream_open: bool,
    last_inference_duration: Duration,
}

struct WorkerContext<'a> {
    pub provider: &'a dyn SttProvider,
    pub pipeline_event_tx: &'a Option<mpsc::Sender<VoxEvent>>,
    pub partial_emitter: &'a Option<PartialEmitter>,
    pub cancel_flag: &'a Arc<AtomicBool>,
    pub diagnostics_audio_dir: Option<&'a Path>,
}

/// Drains subsequent partial commands from the channel and returns the latest audio slice.
fn coalesce_partials(
    cmd: SttCommand,
    rx: &mpsc::Receiver<SttCommand>,
    pending_cmd: &mut Option<SttCommand>,
) -> SttCommand {
    if let SttCommand::Partial {
        mut turn_id,
        mut utterance_id,
        mut audio,
        mut owner,
        recycle_tx,
    } = cmd
    {
        let mut skipped = 0;
        let mut current_recycle_tx = recycle_tx;
        while let Ok(next_cmd) = rx.try_recv() {
            match next_cmd {
                SttCommand::Partial {
                    turn_id: next_tid,
                    utterance_id: next_utterance_id,
                    audio: next_audio,
                    owner: next_owner,
                    recycle_tx: next_recycle_tx,
                } => {
                    if let Err(e) = current_recycle_tx.try_send(audio) {
                        log::warn!(
                            "[STT] Failed to recycle previous partial audio buffer: {}",
                            e
                        );
                    }
                    turn_id = next_tid;
                    utterance_id = next_utterance_id;
                    audio = next_audio;
                    owner = next_owner;
                    current_recycle_tx = next_recycle_tx;
                    skipped += 1;
                }
                other => {
                    *pending_cmd = Some(other);
                    break;
                }
            }
        }
        if skipped > 0 {
            log::debug!("[STT] Coalesced {} stale partials in queue", skipped);
        }
        SttCommand::Partial {
            turn_id,
            utterance_id,
            audio,
            owner,
            recycle_tx: current_recycle_tx,
        }
    } else {
        cmd
    }
}

/// Dispatches a partial transcript event directly to UI via partial_emitter if changed.
fn emit_partial_event(
    ctx: &WorkerContext<'_>,
    tid: u32,
    owner: InteractionOwner,
    text: String,
    state: &mut WorkerState,
) {
    if !text.is_empty() && text != state.last_transcript {
        if let Some(ref emitter) = ctx.partial_emitter {
            emitter(tid, owner, text.clone());
        }
        state.last_transcript = text;
    }
}

/// Processes incoming partial speech frames with dynamic throttling and emits partial events.
fn handle_partial_command(
    ctx: &WorkerContext<'_>,
    tid: u32,
    utterance_id: u32,
    owner: InteractionOwner,
    utterance: &[f32],
    state: &mut WorkerState,
) {
    if tid != state.current_active_turn
        || state
            .last_utterance_id
            .map(|bound| bound != utterance_id)
            .unwrap_or(false)
    {
        log::info!(
            "[STT] New speech segment (turn {}, utterance {}); resetting decoder",
            tid,
            utterance_id
        );
        state.current_active_turn = tid;
        state.last_utterance_id = Some(utterance_id);
        state.last_transcript.clear();
        state.stream_open = false;
        if let Err(e) = ctx.provider.reset_state() {
            log::warn!(
                "[STT] Error resetting state for new speech segment: {:?}",
                e
            );
        }
    }

    let dynamic_throttle = state
        .last_inference_duration
        .max(Duration::from_millis(STT_MIN_PARTIAL_THROTTLE_MS));
    if state.last_emit_time.elapsed() < dynamic_throttle {
        return;
    }

    if ctx.cancel_flag.load(Ordering::Relaxed) {
        state.last_transcript.clear();
        state.stream_open = false;
        if let Err(e) = ctx.provider.reset_state() {
            log::warn!("[STT] Error resetting state on cancellation: {:?}", e);
        }
        return;
    }

    let start_inference = Instant::now();
    match ctx.provider.transcribe_chunk(utterance, false) {
        Ok(text) => {
            state.stream_open = true;
            state.last_inference_duration = start_inference.elapsed();

            if ctx.cancel_flag.load(Ordering::Relaxed) {
                state.last_transcript.clear();
                state.stream_open = false;
                if let Err(e) = ctx.provider.reset_state() {
                    log::warn!("[STT] Error resetting state on cancellation: {:?}", e);
                }
                return;
            }

            emit_partial_event(ctx, tid, owner, text, state);
        }
        Err(e) => {
            log::error!("[STT] Partial transcription failed: {}", e);
            state.last_inference_duration = Duration::from_millis(STT_PARTIAL_ERROR_PENALTY_MS);
        }
    }

    state.last_emit_time = Instant::now();
}

/// Ingests streaming audio chunk into provider active stream and throttles partial UI updates.
fn handle_stream_chunk_command(
    ctx: &WorkerContext<'_>,
    tid: u32,
    utterance_id: u32,
    owner: InteractionOwner,
    chunk: &[f32],
    state: &mut WorkerState,
) {
    if tid != state.current_active_turn
        || state
            .last_utterance_id
            .map(|bound| bound != utterance_id)
            .unwrap_or(false)
    {
        log::info!(
            "[STT] New speech segment (turn {}, utterance {}); resetting decoder",
            tid,
            utterance_id
        );
        state.current_active_turn = tid;
        state.last_utterance_id = Some(utterance_id);
        state.last_transcript.clear();
        state.stream_open = false;
        if let Err(e) = ctx.provider.reset_state() {
            log::warn!(
                "[STT] Error resetting state for new speech segment: {:?}",
                e
            );
        }
    }

    if ctx.cancel_flag.load(Ordering::Relaxed) {
        state.last_transcript.clear();
        state.stream_open = false;
        if let Err(e) = ctx.provider.reset_state() {
            log::warn!("[STT] Error resetting state on cancellation: {:?}", e);
        }
        return;
    }

    match ctx.provider.transcribe_chunk(chunk, false) {
        Ok(text) => {
            state.stream_open = true;
            let dynamic_throttle = Duration::from_millis(STT_MIN_PARTIAL_THROTTLE_MS);
            if state.last_emit_time.elapsed() >= dynamic_throttle {
                emit_partial_event(ctx, tid, owner, text, state);
                state.last_emit_time = Instant::now();
            }
        }
        Err(e) => {
            log::warn!("[STT] Error ingesting streaming chunk: {:?}", e);
        }
    }
}

/// Emits the final turn event to the pipeline event channel.
fn emit_final_events(
    ctx: &WorkerContext<'_>,
    tid: u32,
    transcript: String,
    owner: InteractionOwner,
) {
    if let Some(ref pipeline_tx) = ctx.pipeline_event_tx {
        if let Err(e) = pipeline_tx.send(VoxEvent::TranscriptFinal {
            turn_id: tid,
            text: transcript,
            owner,
        }) {
            log::warn!("[STT] Error sending final transcript event: {:?}", e);
        }
    }
}

/// Transcribes final speech buffer, dispatches final events, and resets worker state.
fn handle_final_command(
    ctx: &WorkerContext<'_>,
    tid: u32,
    utterance_id: u32,
    utterance: &[f32],
    owner: InteractionOwner,
    state: &mut WorkerState,
) {
    let cancelled = ctx.cancel_flag.load(Ordering::Relaxed);
    log::info!(
        "[STT] Final received (turn {}, utterance {}, samples {}, {:.2}s, cancelled {}, active_turn {}, owner {:?})",
        tid,
        utterance_id,
        utterance.len(),
        utterance.len() as f32 / SAMPLE_RATE as f32,
        cancelled,
        state.current_active_turn,
        owner,
    );

    // Do not reject turn N if turn N+1 just started due to a brief mid-sentence pause;
    // only reject if explicitly cancelled and no utterance audio is present.
    if cancelled && tid == state.current_active_turn {
        log::info!("[STT] Final rejected as cancelled (turn {})", tid);
        state.last_transcript.clear();
        state.stream_open = false;
        if let Err(e) = ctx.provider.reset_state() {
            log::warn!("[STT] Error resetting state on cancelled final: {:?}", e);
        }
        if let Some(ref pipeline_tx) = ctx.pipeline_event_tx {
            if let Err(e) = pipeline_tx.send(VoxEvent::Cancelled {
                turn_id: tid,
                owner,
            }) {
                log::warn!(
                    "[STT] Error sending cancelled event on cancelled final: {:?}",
                    e
                );
            }
        }
        return;
    }

    state.current_active_turn = tid;

    let (rms, peak) = compute_signal_metrics(utterance);
    let duration_s = utterance.len() as f32 / SAMPLE_RATE as f32;
    let duration_ms = (duration_s * 1000.0).round() as u64;

    if debug_dump_audio_enabled() {
        if let Some(dir) = ctx.diagnostics_audio_dir {
            dump_utterance_wav(dir, tid, utterance_id, utterance);
        }
    }

    let decode_start = Instant::now();
    let transcript = match ctx.provider.transcribe_chunk(utterance, true) {
        Ok(text) => text,
        Err(e) => {
            log::error!("[STT] Final transcription failed: {}", e);
            String::new()
        }
    };
    let decode_elapsed = decode_start.elapsed();
    let stream_discarded = ctx.provider.take_last_stream_discarded();
    let rtf = if duration_s > 0.0 {
        decode_elapsed.as_secs_f32() / duration_s
    } else {
        0.0
    };

    state.stream_open = false;
    if let Err(e) = ctx.provider.reset_state() {
        log::warn!("[STT] Error resetting provider state post-final: {:?}", e);
    }

    log::info!(
        "[STT::Boundary] turn={} utterance={} sample_rate={} channels=1 duration_ms={} rms={:.5} peak={:.5} stt_decode_ms={} rtf={:.3} stream_discarded={} chars={} words={}",
        tid,
        utterance_id,
        SAMPLE_RATE,
        duration_ms,
        rms,
        peak,
        decode_elapsed.as_millis(),
        rtf,
        stream_discarded,
        transcript.chars().count(),
        transcript.split_whitespace().count()
    );

    emit_final_events(ctx, tid, transcript, owner);

    state.last_transcript.clear();
    state.last_emit_time = Instant::now();
}

/// Computes `(rms, peak)` over a mono f32 utterance buffer on the non-real-time STT worker thread.
fn compute_signal_metrics(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    for &sample in samples {
        let abs = sample.abs();
        if abs > peak {
            peak = abs;
        }
        sum_sq += (sample as f64) * (sample as f64);
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    (rms, peak)
}

fn debug_dump_audio_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var(ENV_DEBUG_DUMP_AUDIO)
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    })
}

fn dump_utterance_wav(dir: &Path, turn_id: u32, utterance_id: u32, samples: &[f32]) {
    if let Err(e) = create_dir_all(dir) {
        log::warn!(
            "[STT::Boundary] Failed to create audio dump dir {:?}: {}",
            dir,
            e
        );
        return;
    }
    let path = dir.join(format!("turn_{}_utt_{}.wav", turn_id, utterance_id));
    if let Err(e) = write_wav_f32_raw(&path, samples, SAMPLE_RATE) {
        log::warn!(
            "[STT::Boundary] Failed to dump utterance WAV {:?}: {}",
            path,
            e
        );
    } else {
        log::info!("[STT::Boundary] Dumped utterance WAV to {:?}", path);
    }
}

/// Drains stream reset commands and clears transcription state.
fn drain_reset_stream(
    rx: &mpsc::Receiver<SttCommand>,
    provider: &dyn SttProvider,
    state: &mut WorkerState,
    pending_cmd: &mut Option<SttCommand>,
) -> bool {
    log::info!("[STT] ResetStream received. Aggressively clearing state.");
    state.last_transcript.clear();
    state.stream_open = false;
    if let Err(e) = provider.reset_state() {
        log::warn!("[STT] Error resetting provider on stream reset: {:?}", e);
    }
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            SttCommand::StreamChunk { .. } => continue,
            SttCommand::Partial {
                audio, recycle_tx, ..
            } => {
                if let Err(e) = recycle_tx.try_send(audio) {
                    log::warn!(
                        "[STT] Failed to recycle previous partial audio buffer: {}",
                        e
                    );
                }
                continue;
            }
            SttCommand::ResetStream | SttCommand::Warmup { done: None } => continue,
            cmd @ (SttCommand::Warmup { done: Some(_) } | SttCommand::Final { .. }) => {
                *pending_cmd = Some(cmd);
                break;
            }
            SttCommand::Shutdown => return true,
        }
    }
    false
}

/// Executes the core event polling and dispatch loop for speech recognition commands.
fn run_worker_loop(
    provider: &dyn SttProvider,
    channels: SttActorChannels,
    handles: SttActorHandles,
) {
    let ctx = WorkerContext {
        provider,
        pipeline_event_tx: &channels.pipeline_event_tx,
        partial_emitter: &channels.partial_emitter,
        cancel_flag: &handles.cancel_flag,
        diagnostics_audio_dir: channels.diagnostics_audio_dir.as_deref(),
    };

    let mut state = WorkerState {
        last_emit_time: Instant::now(),
        last_transcript: String::new(),
        current_active_turn: 0u32,
        last_utterance_id: None,
        stream_open: false,
        last_inference_duration: Duration::from_millis(STT_DEFAULT_INFERENCE_DURATION_MS),
    };
    let mut pending_cmd = None;

    loop {
        if handles.engine_shutdown.load(Ordering::Relaxed) {
            log::info!("[STT] Engine shutdown flag detected. Exiting loop.");
            break;
        }

        let raw_cmd = if let Some(c) = pending_cmd.take() {
            c
        } else {
            match channels
                .rx
                .recv_timeout(Duration::from_millis(STT_WORKER_RECV_TIMEOUT_MS))
            {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };

        let cmd = coalesce_partials(raw_cmd, &channels.rx, &mut pending_cmd);

        match cmd {
            SttCommand::Shutdown => {
                log::info!("[STT] Shutdown signal received. Exiting worker thread.");
                break;
            }
            SttCommand::StreamChunk {
                turn_id,
                utterance_id,
                audio,
                owner,
            } => {
                handle_stream_chunk_command(&ctx, turn_id, utterance_id, owner, &audio, &mut state);
            }
            SttCommand::Partial {
                turn_id,
                utterance_id,
                audio,
                owner,
                recycle_tx,
            } => {
                handle_partial_command(&ctx, turn_id, utterance_id, owner, &audio, &mut state);
                if let Err(e) = recycle_tx.try_send(audio) {
                    log::warn!(
                        "[STT] Error recycling partial audio buffer on command completion: {}",
                        e
                    );
                }
            }
            SttCommand::Final {
                turn_id,
                utterance_id,
                audio,
                owner,
            } => {
                handle_final_command(&ctx, turn_id, utterance_id, &audio, owner, &mut state);
            }
            SttCommand::ResetStream => {
                if drain_reset_stream(&channels.rx, ctx.provider, &mut state, &mut pending_cmd) {
                    break;
                }
            }
            SttCommand::Warmup { done } => {
                log::info!("[STT] Warming up STT engine...");
                let start = Instant::now();
                let outcome = match ctx.provider.warmup() {
                    Ok(()) => {
                        log::info!(
                            "[STT] STT engine warmed up in {}ms",
                            start.elapsed().as_millis()
                        );
                        Ok(())
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        log::warn!("[STT] STT warmup failed: {}", msg);
                        Err(msg)
                    }
                };
                if let Some(done_tx) = done {
                    let _ = done_tx.try_send(outcome);
                }
            }
        }
    }
    log::info!("[STT] Worker thread exiting.");
}

/// Spawns dedicated OS worker thread for speech recognition inference and event dispatching.
pub fn spawn_stt_worker(
    channels: SttActorChannels,
    provider: Box<dyn SttProvider>,
    handles: SttActorHandles,
) -> Result<JoinHandle<()>, String> {
    Builder::new()
        .name("vox-stt-worker".to_string())
        .spawn(move || {
            use thread_priority::*;
            if let Err(e) = set_current_thread_priority(ThreadPriority::Crossplatform(
                ThreadPriorityValue::try_from(STT_WORKER_THREAD_PRIORITY).unwrap(),
            )) {
                log::warn!("[STT] Failed to set high priority: {:?}", e);
            }

            log::info!("[STT] >>> Dedicated worker thread started.");
            run_worker_loop(&*provider, channels, handles);
        })
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::services::stt::SttProviderKind;

    struct CountingProvider {
        resets: AtomicUsize,
    }

    impl CountingProvider {
        fn new() -> Self {
            Self {
                resets: AtomicUsize::new(0),
            }
        }

        fn reset_count(&self) -> usize {
            self.resets.load(Ordering::SeqCst)
        }
    }

    impl SttProvider for CountingProvider {
        fn transcribe_chunk(&self, _chunk: &[f32], _is_final: bool) -> anyhow::Result<String> {
            Ok(String::new())
        }

        fn reset_state(&self) -> anyhow::Result<()> {
            self.resets.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn health_check(&self) -> bool {
            true
        }

        fn kind(&self) -> SttProviderKind {
            SttProviderKind::Embedded
        }
    }

    fn worker_state() -> WorkerState {
        WorkerState {
            last_emit_time: Instant::now(),
            last_transcript: String::new(),
            current_active_turn: 0,
            last_utterance_id: None,
            stream_open: false,
            last_inference_duration: Duration::from_millis(STT_DEFAULT_INFERENCE_DURATION_MS),
        }
    }

    fn partial(turn_id: u32, audio: Vec<f32>) -> (SttCommand, mpsc::Receiver<Vec<f32>>) {
        let (recycle_tx, recycle_rx) = mpsc::sync_channel(1);
        (
            SttCommand::Partial {
                turn_id,
                utterance_id: 0,
                audio,
                owner: InteractionOwner::Assistant,
                recycle_tx,
            },
            recycle_rx,
        )
    }

    #[test]
    fn coalesce_partials_leaves_non_partial_commands_untouched() {
        let (_tx, rx) = mpsc::channel();
        let mut pending = None;
        let cmd = SttCommand::Final {
            turn_id: 3,
            utterance_id: 0,
            audio: vec![0.0; 4],
            owner: InteractionOwner::Assistant,
        };

        let out = coalesce_partials(cmd, &rx, &mut pending);
        assert!(matches!(
            out,
            SttCommand::Final {
                turn_id: 3,
                utterance_id: 0,
                owner: InteractionOwner::Assistant,
                ..
            }
        ));
        assert!(pending.is_none(), "nothing was queued behind a Final");
    }

    #[test]
    fn coalesce_partials_keeps_latest_audio_and_recycles_earlier_buffers() {
        let (tx, rx) = mpsc::channel();
        let (first, first_rx) = partial(0, vec![0.0]);
        let (second, second_rx) = partial(1, vec![1.0]);
        let (third, third_rx) = partial(2, vec![2.0]);
        tx.send(second).expect("queue second partial");
        tx.send(third).expect("queue third partial");
        tx.send(SttCommand::StreamChunk {
            turn_id: 2,
            utterance_id: 0,
            audio: vec![],
            owner: InteractionOwner::Assistant,
        })
        .expect("queue stream chunk");

        let mut pending = None;
        let out = coalesce_partials(first, &rx, &mut pending);

        match out {
            SttCommand::Partial { turn_id, audio, .. } => {
                assert_eq!(turn_id, 2, "the newest turn id must win");
                assert_eq!(audio, vec![2.0], "the newest audio must win");
            }
            _ => panic!("expected the latest Partial, got a non-partial command"),
        }
        assert_eq!(
            first_rx.recv_timeout(Duration::from_millis(100)),
            Ok(vec![0.0]),
            "the superseded first buffer must be recycled"
        );
        assert_eq!(
            second_rx.recv_timeout(Duration::from_millis(100)),
            Ok(vec![1.0]),
            "the superseded second buffer must be recycled"
        );
        assert!(
            matches!(pending, Some(SttCommand::StreamChunk { .. })),
            "the first non-partial command must be preserved for the next loop turn"
        );
        drop(third_rx);
    }

    #[test]
    fn coalesce_partials_stops_at_the_first_non_partial() {
        let (tx, rx) = mpsc::channel();
        let (first, _first_rx) = partial(1, vec![1.0]);
        tx.send(SttCommand::ResetStream).expect("queue reset");
        tx.send(SttCommand::Warmup { done: None })
            .expect("queue warmup");

        let mut pending = None;
        let _ = coalesce_partials(first, &rx, &mut pending);

        assert!(matches!(pending, Some(SttCommand::ResetStream)));
        assert!(
            matches!(rx.try_recv(), Ok(SttCommand::Warmup { done: None })),
            "commands after the boundary must remain queued"
        );
    }

    #[test]
    fn drain_reset_stream_recycles_partials_and_drops_chunks() {
        let (tx, rx) = mpsc::channel();
        tx.send(SttCommand::StreamChunk {
            turn_id: 1,
            utterance_id: 0,
            audio: vec![0.0; 8],
            owner: InteractionOwner::Assistant,
        })
        .expect("queue chunk");
        let (queued_partial, recycled) = partial(1, vec![0.5; 4]);
        tx.send(queued_partial).expect("queue partial");
        tx.send(SttCommand::ResetStream).expect("queue reset");

        let provider = CountingProvider::new();
        let mut state = worker_state();
        let mut pending = None;
        let stop = drain_reset_stream(&rx, &provider, &mut state, &mut pending);

        assert!(!stop);
        assert!(pending.is_none());
        assert_eq!(provider.reset_count(), 1);
        assert_eq!(
            recycled.recv_timeout(Duration::from_millis(100)),
            Ok(vec![0.5; 4]),
            "dropped partial audio must return to the pool"
        );
    }

    #[test]
    fn drain_reset_stream_preserves_a_queued_final() {
        let (tx, rx) = mpsc::channel();
        tx.send(SttCommand::Final {
            turn_id: 2,
            utterance_id: 0,
            audio: vec![0.0; 8],
            owner: InteractionOwner::Assistant,
        })
        .expect("queue final");

        let provider = CountingProvider::new();
        let mut state = worker_state();
        let mut pending = None;
        let stop = drain_reset_stream(&rx, &provider, &mut state, &mut pending);

        assert!(!stop);
        assert!(
            matches!(
                pending,
                Some(SttCommand::Final {
                    turn_id: 2,
                    utterance_id: 0,
                    ..
                })
            ),
            "the final must be deferred, not dropped"
        );
    }

    #[test]
    fn drain_reset_stream_reports_shutdown() {
        let (tx, rx) = mpsc::channel();
        tx.send(SttCommand::Shutdown).expect("queue shutdown");

        let provider = CountingProvider::new();
        let mut state = worker_state();
        let mut pending = None;
        let stop = drain_reset_stream(&rx, &provider, &mut state, &mut pending);

        assert!(stop, "shutdown must terminate the drain");
    }
}
