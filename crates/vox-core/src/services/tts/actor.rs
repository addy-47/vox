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

                let res = if text.trim().is_empty() {
                    log::debug!(
                        "[TTS Worker] Skipping empty post-normalization chunk (job {}, turn {})",
                        job_seq,
                        turn_id
                    );
                    Ok(Ok(()))
                } else {
                    catch_unwind(AssertUnwindSafe(|| {
                        provider_ref.synthesize_chunk(&text_clone, &ctx)
                    }))
                };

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
    let (tx, rx) = mpsc::channel::<TtsCommand>();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let settings = cfg.settings.clone();
    let providers = cfg.providers.cloned();
    let super_tts_path = cfg.super_tts_path.to_path_buf();
    let reference_audio = cfg.reference_audio.map(ToOwned::to_owned);
    let speed = cfg.speed;
    let paths = cfg.paths;

    let worker_handles = TtsWorkerHandles {
        playback: handles.playback_engine,
        event_tx,
        cancel_flag: handles.cancel_flag,
        engine_shutdown: handles.engine_shutdown,
        pending_synthesis_jobs: handles.pending_synthesis_jobs,
        telemetry_rtf: handles.telemetry_rtf,
        turn_metrics: handles.turn_metrics,
    };

    // Initialize the TTS provider inside the dedicated worker thread so ONNX
    // Runtime intra-op threads inherit `vox-tts-persistent` instead of `vox-router`.
    let handle = Builder::new()
        .name("vox-tts-persistent".to_string())
        .spawn(move || {
            let _ =
                thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max);
            let provider = match create_tts_provider(
                &settings,
                providers.as_ref(),
                &super_tts_path,
                reference_audio.as_deref(),
                speed,
                paths,
            ) {
                Ok(p) => {
                    let _ = init_tx.send(Ok(()));
                    p
                }
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };
            spawn_tts_worker(rx, provider, worker_handles);
        })
        .map_err(|e| e.to_string())?;

    match init_rx.recv() {
        Ok(Ok(())) => {
            *handles.tts_tx = Some(tx);
            *handles.tts_handle = Some(handle);
            Ok(())
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            let _ = handle.join();
            Err("TTS worker thread terminated during provider initialization".to_string())
        }
    }
}

/// Normalizes text for speech (RULE-HARN-20): Markdown link targets become
/// their link text, and bare local paths / URLs are removed entirely.
pub fn strip_link_targets_and_paths(text: &str) -> String {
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
/// dropping dangling colons and orphaned horizontal spaces while preserving
/// newlines, surviving sentence punctuation, and all normal prose.
fn strip_bare_paths_and_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut ws = String::new();
    let mut token = String::new();
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !token.is_empty() {
                flush_token(&mut out, &mut ws, &token);
                token.clear();
            }
            ws.push(ch);
        } else {
            token.push(ch);
        }
    }
    if !token.is_empty() {
        flush_token(&mut out, &mut ws, &token);
    }
    out
}

enum TokenOutcome<'a> {
    Kept(&'a str),
    Stripped(String),
}

fn flush_token(out: &mut String, ws: &mut String, token: &str) {
    match strip_path_token(token) {
        TokenOutcome::Kept(s) => {
            if !out.is_empty() {
                out.push_str(ws);
            }
            ws.clear();
            out.push_str(s);
        }
        TokenOutcome::Stripped(suffix) => {
            if !suffix.is_empty() && !out.is_empty() {
                append_stripped_suffix(out, &suffix);
            }
            ws.clear();
        }
    }
}

fn is_clause_or_sentence_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | ';' | ':' | '!' | '?')
}

/// Appends surviving trailing punctuation from a stripped path/URL token
/// without creating colliding or duplicate marks (e.g. `:.`, `,.`, `,,`).
fn append_stripped_suffix(out: &mut String, suffix: &str) {
    for ch in suffix.chars() {
        if is_clause_or_sentence_punct(ch) {
            match out.chars().last() {
                None => continue,
                Some(':' | '.' | '!' | '?') => continue,
                Some(',') | Some(';') => {
                    if matches!(ch, '.' | '!' | '?') {
                        out.pop();
                        out.push(ch);
                    }
                }
                Some(_) => out.push(ch),
            }
        } else {
            out.push(ch);
        }
    }
}

fn strip_path_token(token: &str) -> TokenOutcome<'_> {
    if token.is_empty() {
        return TokenOutcome::Kept(token);
    }
    let trimmed_end = token.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    let trailing_punct = &token[trimmed_end.len()..];
    let (core, unmatched_close) = unwrap_paired_delimiters(trimmed_end);
    if is_path_or_url_token(core) {
        let mut suffix = String::with_capacity(unmatched_close.len() + trailing_punct.len());
        suffix.push_str(unmatched_close);
        for ch in trailing_punct.chars() {
            if ch != ':' {
                suffix.push(ch);
            }
        }
        TokenOutcome::Stripped(suffix)
    } else {
        TokenOutcome::Kept(token)
    }
}

/// Strips matching outer wrapper delimiters (e.g. `(/a/b)` or `"/a/b"`) so
/// wrapped paths still match; returns `(inner, unmatched_trailing)`.
fn unwrap_paired_delimiters(mut s: &str) -> (&str, &str) {
    const PAIRS: &[(char, char)] = &[
        ('(', ')'),
        ('[', ']'),
        ('{', '}'),
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
        ('“', '”'),
        ('‘', '’'),
    ];
    loop {
        let mut stripped = false;
        for &(open, close) in PAIRS {
            if let Some(inner) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
                s = inner;
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    let core = s.trim_end_matches([')', ']', '}', '"', '\'', '”', '’']);
    (core, &s[core.len()..])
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
            "Read, then reply."
        );
        assert_eq!(
            strip_link_targets_and_paths("Mirror at https://example.com/doc.md is up."),
            "Mirror at is up."
        );
        assert_eq!(
            strip_link_targets_and_paths("Open file:///etc/hosts now."),
            "Open now."
        );
        assert_eq!(
            strip_link_targets_and_paths("Open (/home/addy/foo.txt)."),
            "Open."
        );
        assert_eq!(
            strip_link_targets_and_paths("See C:\\Users\\addy\\file.txt: ok."),
            "See ok."
        );
        assert_eq!(strip_link_targets_and_paths("/tmp/only"), "");
        assert_eq!(strip_link_targets_and_paths("/tmp/lead ready."), "ready.");
        assert_eq!(
            strip_link_targets_and_paths("Line one /tmp/a\nLine two."),
            "Line one\nLine two."
        );
    }

    #[test]
    fn dangling_colon_on_stripped_path_is_removed() {
        assert_eq!(
            strip_link_targets_and_paths(
                "Last two git commits in /home/addy/projects/apps/vox:"
            ),
            "Last two git commits in"
        );
        assert_eq!(
            strip_link_targets_and_paths("Error in /home/addy/a.rs: failed to parse."),
            "Error in failed to parse."
        );
        assert_eq!(
            strip_link_targets_and_paths("Check https://example.com/a: then go."),
            "Check then go."
        );
        assert_eq!(
            strip_link_targets_and_paths("See [the report](/home/addy/x.md): good."),
            "See the report: good."
        );
        assert_eq!(
            strip_link_targets_and_paths("Ratio is 3:4 at 12:30."),
            "Ratio is 3:4 at 12:30."
        );
        assert_eq!(
            strip_link_targets_and_paths("Check `/home/addy/projects/apps/vox`:"),
            "Check"
        );
        assert_eq!(strip_link_targets_and_paths("See `/tmp/a`."), "See.");
        assert_eq!(
            strip_link_targets_and_paths("Path: /home/addy/foo.txt."),
            "Path:"
        );
        assert_eq!(
            strip_link_targets_and_paths("Check /a/b.rs, /c/d.rs."),
            "Check."
        );
        assert_eq!(
            strip_link_targets_and_paths("Read /a/b.rs, /c/d.rs, and /e/f.rs."),
            "Read, and."
        );
    }

    #[test]
    fn worker_skips_provider_on_empty_stripped_chunk_and_unblocks_latch() {
        use std::sync::{
            atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
            mpsc, Arc,
        };

        use ringbuf::{traits::Split, HeapRb};

        use super::{spawn_tts_worker, TtsCommand, TtsWorkerHandles};
        use crate::{
            core::events::VoxEvent,
            services::{
                audio::{PlaybackEngine, PlaybackEngineHandles, PLAYBACK_BUFFER_SAMPLES},
                tts::{
                    providers::{SynthesisContext, TtsProvider},
                    ParamRange, ProviderCaps, TtsExecutionKind, TtsVoiceSource,
                },
            },
        };

        struct CountingProvider(Arc<AtomicUsize>);
        impl TtsProvider for CountingProvider {
            fn caps() -> ProviderCaps {
                ProviderCaps {
                    voices: TtsVoiceSource::Catalog,
                    clone: false,
                    speed_range: ParamRange {
                        min: 0.5,
                        max: 2.0,
                        step: 0.05,
                    },
                    execution: TtsExecutionKind::Embedded,
                }
            }
            fn synthesize_chunk(&self, _text: &str, _ctx: &SynthesisContext<'_>) -> anyhow::Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn health_check(&self) -> bool {
                true
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        let (prod, _cons) = HeapRb::<f32>::new(PLAYBACK_BUFFER_SAMPLES).split();
        let (event_tx, event_rx) = mpsc::channel();
        let pending = Arc::new(AtomicU32::new(1));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let playback = Arc::new(PlaybackEngine::from_parts(
            prod,
            PlaybackEngineHandles {
                cancel_flag: Arc::clone(&cancel_flag),
                state_atomic: Arc::new(AtomicU32::new(0)),
                current_turn_id: Arc::new(AtomicU32::new(42)),
                pending_synthesis_jobs: Arc::clone(&pending),
                sink_occupied: Arc::new(AtomicBool::new(false)),
                event_tx: event_tx.clone(),
                is_playback_muted: Arc::new(AtomicBool::new(false)),
                turn_metrics: None,
            },
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            rt.handle().clone(),
        ));
        let (tx, rx) = mpsc::channel();
        tx.send(TtsCommand::Generate {
            turn_id: 42,
            text: "/home/addy/projects/apps/vox".to_string(),
        })
        .expect("send generate");
        tx.send(TtsCommand::Shutdown).expect("send shutdown");

        spawn_tts_worker(
            rx,
            Box::new(CountingProvider(Arc::clone(&calls))),
            TtsWorkerHandles {
                playback,
                event_tx,
                cancel_flag,
                engine_shutdown: Arc::new(AtomicBool::new(false)),
                pending_synthesis_jobs: Some(Arc::clone(&pending)),
                telemetry_rtf: None,
                turn_metrics: None,
            },
        );

        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(pending.load(Ordering::SeqCst), 0);
        assert!(matches!(
            event_rx.try_recv(),
            Ok(VoxEvent::PlaybackFinished { turn_id: 42 })
        ));
    }

    #[test]
    fn normal_prose_is_untouched() {
        let prose = "Use and/or either 1/2 dose on 12/05/2026, array[0](x) stays.";
        assert_eq!(strip_link_targets_and_paths(prose), prose);
        let incomplete = "A [broken link (/nowhere";
        assert_eq!(strip_link_targets_and_paths(incomplete), incomplete);
    }
}
