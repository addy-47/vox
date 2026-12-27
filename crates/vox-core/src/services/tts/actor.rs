use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc,
    },
    thread::{Builder, JoinHandle},
};

use crate::{
    core::{
        error::{PipelineError, PipelineImpact},
        events::VoxEvent,
        metrics::TurnMetricsCollector,
    },
    services::{
        audio::PlaybackEngine,
        tts::{
            factory::create_tts_provider, providers::TtsProvider, TtsProvidersConfig, TtsSettings,
        },
    },
};

/// Commands accepted by the dedicated TTS synthesis worker thread.
#[derive(Debug)]
pub enum TtsCommand {
    Generate { turn_id: u32, text: String },
    SetVoice(i32),
    SetSpeed(f32),
    Shutdown,
}

/// Execution handles and atomics passed to the dedicated TTS worker thread.
pub struct TtsWorkerHandles {
    pub playback: Arc<PlaybackEngine>,
    pub event_tx: mpsc::Sender<VoxEvent>,
    pub cancel_flag: Arc<AtomicBool>,
    pub engine_shutdown: Arc<AtomicBool>,
    pub pending_synthesis_jobs: Option<Arc<AtomicU32>>,
    pub telemetry_rtf: Option<Arc<AtomicU32>>,
    pub turn_metrics: Option<Arc<TurnMetricsCollector>>,
}

pub fn spawn_tts_worker(
    rx: mpsc::Receiver<TtsCommand>,
    provider: Box<dyn TtsProvider>,
    handles: TtsWorkerHandles,
) {
    log::info!("[TTS Worker] Persistent loop started.");

    let mut job_seq = 0u64;
    while let Ok(cmd) = rx.recv() {
        if handles.engine_shutdown.load(Ordering::Relaxed) {
            log::info!("[TTS Worker] Engine shutdown detected; exiting loop");
            break;
        }
        match cmd {
            TtsCommand::Generate { turn_id, text } => {
                job_seq += 1;
                // Bind this job's audio to its originating turn so chunks synthesized after a
                // barge-in supersedes the turn are dropped at the playback ingest boundary
                // (the shared cancel flag is re-armed for the new turn almost immediately).
                handles.playback.begin_synthesis_turn(turn_id);
                if handles.cancel_flag.load(Ordering::Relaxed)
                    || handles.playback.current_turn_id() != turn_id
                {
                    log::info!(
                        "[TTS Worker] Dropping queued job {} for turn {} (turn superseded or cancelled)",
                        job_seq,
                        turn_id
                    );
                    if let Some(ref jobs) = handles.pending_synthesis_jobs {
                        let _ = jobs.try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                            Some(v.saturating_sub(1))
                        });
                    }
                    continue;
                }

                // RULE-HARN-20: single-source strip before any provider sees the text.
                let text = strip_link_targets_and_paths(&text);

                let pending = handles
                    .pending_synthesis_jobs
                    .as_ref()
                    .map(|j| j.load(Ordering::Relaxed))
                    .unwrap_or(0);
                log::info!(
                    "[TTS Worker] Job started (job {}, turn {}, chars {}, words {}, pending_jobs {})",
                    job_seq,
                    turn_id,
                    text.chars().count(),
                    text.split_whitespace().count(),
                    pending
                );
                log::debug!(
                    "[TTS Worker] Job text (job {}, turn {}): '{}'",
                    job_seq,
                    turn_id,
                    text
                );

                let text_clone = text.clone();
                let provider_ref = AssertUnwindSafe(&*provider);
                let ctx = super::providers::SynthesisContext {
                    turn_id,
                    cancel: handles.cancel_flag.clone(),
                    playback: &handles.playback,
                    event_tx: handles.event_tx.clone(),
                    telemetry_rtf: handles.telemetry_rtf.as_ref(),
                };

                let res = catch_unwind(AssertUnwindSafe(|| {
                    provider_ref.synthesize_chunk(&text_clone, &ctx)
                }));

                let mut remaining_jobs = 0u32;
                let mut flushed_pre_roll = false;
                if let Some(ref jobs) = handles.pending_synthesis_jobs {
                    let prev = jobs
                        .try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                            Some(v.saturating_sub(1))
                        })
                        .unwrap_or(0);
                    remaining_jobs = prev.saturating_sub(1);
                    if remaining_jobs == 0 && handles.playback.current_turn_id() == turn_id {
                        handles.playback.flush_pre_roll();
                        flushed_pre_roll = true;
                        if !handles.playback.is_armed() && handles.playback.occupied_len() == 0 {
                            log::info!(
                                "[TTS Worker] All jobs drained and no audio armed/queued for turn {} — emitting PlaybackFinished to unblock latch",
                                turn_id
                            );
                            let _ = handles
                                .event_tx
                                .send(VoxEvent::PlaybackFinished { turn_id });
                        }
                    }
                }
                if let Some(ref tm) = handles.turn_metrics {
                    tm.record_tts_job_completed(remaining_jobs == 0);
                }
                log::info!(
                    "[TTS Worker] Job finished (job {}, turn {}, remaining_jobs {}, flushed_pre_roll {})",
                    job_seq, turn_id, remaining_jobs, flushed_pre_roll
                );

                match res {
                    Ok(Err(e)) => {
                        log::error!(
                            "[TTS Worker] Synthesis chunk failed for turn {}: {}",
                            turn_id,
                            e
                        );
                        if let Err(send_err) =
                            handles.event_tx.send(VoxEvent::Error(PipelineError {
                                turn_id,
                                message: format!("TTS synthesis failed: {}", e),
                                source: "tts".into(),
                                impact: PipelineImpact::TurnAborted,
                            }))
                        {
                            log::warn!(
                                "[TTS Worker] Failed to dispatch synthesis error event: {}",
                                send_err
                            );
                        }
                    }
                    Err(payload) => {
                        let msg = payload
                            .downcast_ref::<&str>()
                            .copied()
                            .or_else(|| payload.downcast_ref::<String>().map(|s| s.as_str()))
                            .unwrap_or("unknown panic");
                        log::error!("[TTS Worker] Engine panicked on turn {}: {}", turn_id, msg);
                        if let Err(send_err) =
                            handles.event_tx.send(VoxEvent::Error(PipelineError {
                                turn_id,
                                message: format!("TTS engine panic: {}", msg),
                                source: "tts".into(),
                                impact: PipelineImpact::TurnAborted,
                            }))
                        {
                            log::warn!(
                                "[TTS Worker] Failed to dispatch engine panic error event: {}",
                                send_err
                            );
                        }
                    }
                    Ok(Ok(())) => {}
                }
            }
            TtsCommand::SetVoice(voice) => {
                log::info!("[TTS Worker] Setting voice to index: {}", voice);
                provider.set_voice(voice);
            }
            TtsCommand::SetSpeed(speed) => {
                log::info!("[TTS Worker] Setting speech speed to: {}", speed);
                provider.set_speed(speed);
            }
            TtsCommand::Shutdown => {
                log::info!("[TTS Worker] Shutdown command received. Exiting loop.");
                break;
            }
        }
    }

    log::info!("[TTS Worker] Loop exited. Releasing provider on worker thread.");
    drop(provider);
}

/// Handles and flags passed when warming up the TTS actor.
pub struct TtsWarmUpHandles<'a> {
    pub tts_tx: &'a mut Option<mpsc::Sender<TtsCommand>>,
    pub tts_handle: &'a mut Option<JoinHandle<()>>,
    pub cancel_flag: Arc<AtomicBool>,
    pub engine_shutdown: Arc<AtomicBool>,
    pub playback_engine: Arc<PlaybackEngine>,
    pub pending_synthesis_jobs: Option<Arc<AtomicU32>>,
    pub telemetry_rtf: Option<Arc<AtomicU32>>,
    pub turn_metrics: Option<Arc<TurnMetricsCollector>>,
}

/// Immutable configuration parameters for warming up the TTS worker actor.
pub struct TtsWarmUpConfig<'a> {
    pub paths: std::sync::Arc<crate::utils::paths::VoxPaths>,
    pub settings: &'a TtsSettings,
    pub providers: Option<&'a TtsProvidersConfig>,
    pub super_tts_path: &'a Path,
    pub reference_audio: Option<&'a str>,
    pub speed: f32,
}

/// Spawns and initializes a persistent TTS worker actor thread.
pub fn warm_up_tts(
    handles: TtsWarmUpHandles<'_>,
    cfg: TtsWarmUpConfig<'_>,
    event_tx: mpsc::Sender<VoxEvent>,
) -> Result<(), String> {
    if handles.tts_tx.is_some() {
        return Ok(());
    }

    log::info!("[TTS Actor] Warming up TTS worker");
    let provider = create_tts_provider(
        cfg.settings,
        cfg.providers,
        cfg.super_tts_path,
        cfg.reference_audio,
        cfg.speed,
        cfg.paths,
    )?;

    let (tx, rx) = mpsc::channel::<TtsCommand>();
    *handles.tts_tx = Some(tx);

    let worker_handles = TtsWorkerHandles {
        playback: handles.playback_engine,
        event_tx,
        cancel_flag: handles.cancel_flag,
        engine_shutdown: handles.engine_shutdown,
        pending_synthesis_jobs: handles.pending_synthesis_jobs,
        telemetry_rtf: handles.telemetry_rtf,
        turn_metrics: handles.turn_metrics,
    };

    let handle = Builder::new()
        .name("vox-tts-persistent".to_string())
        .spawn(move || {
            let _ =
                thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max);
            spawn_tts_worker(rx, provider, worker_handles);
        })
        .map_err(|e| e.to_string())?;

    *handles.tts_handle = Some(handle);
    Ok(())
}

/// Normalizes text for speech (RULE-HARN-20): Markdown link targets become
/// their link text, and bare local paths / URLs are removed entirely.
fn strip_link_targets_and_paths(text: &str) -> String {
    strip_bare_paths_and_urls(&normalize_markdown_links(text))
}

/// Replaces `[Title](target)` (and `![Alt](target)`) with only the link text.
/// A bracket immediately after an alphanumeric character is prose (e.g.
/// `array[0](x)`), not a link, and is left untouched.
fn normalize_markdown_links(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let image_open = chars[i] == '!' && i + 1 < chars.len() && chars[i + 1] == '[';
        let open = if chars[i] == '[' {
            Some(i)
        } else if image_open {
            Some(i + 1)
        } else {
            None
        };
        if let Some(open) = open {
            let at_word_boundary =
                i == 0 || !chars[i - 1].is_alphanumeric();
            if at_word_boundary {
                if let Some((label, next)) = parse_inline_link(&chars, open) {
                    out.push_str(&label);
                    i = next;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Parses `[label](target)` starting at `open`; returns the label and the
/// index just past the closing parenthesis.
fn parse_inline_link(chars: &[char], open: usize) -> Option<(String, usize)> {
    let mut j = open + 1;
    while j + 1 < chars.len() {
        if chars[j] == ']' && chars[j + 1] == '(' {
            let mut depth = 1i32;
            let mut k = j + 2;
            while k < chars.len() && depth > 0 {
                match chars[k] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                k += 1;
            }
            if depth != 0 {
                return None;
            }
            let label: String = chars[open + 1..j].iter().collect();
            if label.trim().is_empty() {
                return None;
            }
            return Some((label, k + 1));
        }
        j += 1;
    }
    None
}

/// Removes whitespace-delimited tokens that are raw local paths or URLs,
/// preserving surrounding sentence punctuation and all normal prose.
fn strip_bare_paths_and_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    for ch in text.chars() {
        if ch.is_whitespace() {
            out.push_str(&strip_path_token(&token));
            token.clear();
            out.push(ch);
        } else {
            token.push(ch);
        }
    }
    out.push_str(&strip_path_token(&token));
    out
}

fn strip_path_token(token: &str) -> String {
    if token.is_empty() {
        return String::new();
    }
    let core_end = token
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'', '’', '”'])
        .len();
    let (core, suffix) = token.split_at(core_end);
    if is_path_or_url_token(core) {
        suffix.to_string()
    } else {
        token.to_string()
    }
}

fn is_path_or_url_token(core: &str) -> bool {
    if core.contains("://") || core.starts_with("~/") || core.starts_with("\\\\") {
        return true;
    }
    if core.starts_with('/') && core[1..].contains('/') {
        return true;
    }
    let bytes = core.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Signals the running TTS worker thread to shutdown and drop its model instance.
pub fn cool_down_tts(
    tts_tx: &mut Option<mpsc::Sender<TtsCommand>>,
    tts_handle: &mut Option<JoinHandle<()>>,
) {
    if let Some(tx) = tts_tx.take() {
        let _ = tx.send(TtsCommand::Shutdown);
        log::info!("[TTS Actor] Shutdown command sent; joining worker");
    }
    if let Some(handle) = tts_handle.take() {
        if let Err(e) = handle.join() {
            log::warn!("[TTS Actor] Worker thread panicked on shutdown: {:?}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::strip_link_targets_and_paths;

    #[test]
    fn markdown_link_speaks_only_its_title() {
        assert_eq!(
            strip_link_targets_and_paths("See [the report](/home/addy/notes/x.md) today."),
            "See the report today."
        );
        assert_eq!(
            strip_link_targets_and_paths("[Title](<https://example.com/a b> \"hint\") end"),
            "Title end"
        );
        assert_eq!(
            strip_link_targets_and_paths("Diagram: ![flow chart](/tmp/f.png) done"),
            "Diagram: flow chart done"
        );
    }

    #[test]
    fn bare_paths_and_urls_are_stripped() {
        assert_eq!(
            strip_link_targets_and_paths("Read /home/addy/.vox/brain/x.md, then reply."),
            "Read , then reply."
        );
        assert_eq!(
            strip_link_targets_and_paths("Mirror at https://example.com/doc.md is up."),
            "Mirror at  is up."
        );
        assert_eq!(
            strip_link_targets_and_paths("Open file:///etc/hosts now."),
            "Open  now."
        );
    }

    #[test]
    fn normal_prose_is_untouched() {
        let prose = "Use and/or either 1/2 dose on 12/05/2026, array[0](x) stays.";
        assert_eq!(strip_link_targets_and_paths(prose), prose);
        let incomplete = "A [broken link (/nowhere";
        assert_eq!(strip_link_targets_and_paths(incomplete), incomplete);
    }
}
