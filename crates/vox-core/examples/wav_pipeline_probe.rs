//! Repeatable WAV speech-in / speech-out probe for STT comparison and end-to-end voice checks.
//!
//! Usage:
//!   cargo run --release --example wav_pipeline_probe -- stt-compare
//!   cargo run --release --example wav_pipeline_probe -- roundtrip \
//!     --wav app/src-tauri/test-clips/clip_02_en_weather.wav \
//!     --out temp/phase2a_wav_outputs/roundtrip_weather.wav \
//!     [--stt nemotron|qwen] [--tts supertonic|kokoro] \
//!     [--llm-url http://100.67.98.126:11434 --llm-model granite4.2:8b] [--apm]

use std::{
    fs::{create_dir_all, read_dir},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32},
        mpsc, Arc,
    },
    time::Instant,
};

use anyhow::{anyhow, Context, Result};
use ringbuf::traits::{Consumer, Split};
use vox_core::{
    config::VoxSettings,
    core::defaults::{
        DEFAULT_AUTO_MAX_CONTEXT_WINDOW, DEFAULT_SYSTEM_PROMPT_MODULAR, DEFAULT_TTS_SPEED,
    },
    harness::{ChatMessage, Harness, LlmExecutionParams, Role},
    services::{
        audio::{
            decode_to_24khz_mono, write_wav_f32, AecProcessor, AudioResampler,
            PlaybackEngine, PlaybackEngineHandles, AEC_FRAME_SAMPLES, PLAYBACK_BUFFER_SAMPLES,
            PLAYBACK_SAMPLE_RATE, SAMPLE_RATE,
        },
        llm::{
            transport::{config::ConnectionConfig, ollama},
            ConversationInput, GenerationPurpose, GenerationRequest, OutputConstraint,
        },
        stt::{
            providers::{NemotronEngine, QwenEngine, SttEngine},
            NEMOTRON_MODEL_DIR, QWEN_ASR_MODEL_DIR,
        },
        translit::{is_devanagari, transliterate_if_hi},
        tts::{
            providers::SynthesisContext, KokoroEngine, TtsEngine as SupertonicEngine,
            TtsProvider, KOKORO_MODEL_DIR, SUPERTONIC_MODEL_DIR,
        },
    },
    utils::paths::{HostPathsConfig, VoxPaths},
};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("stt-compare");
    let models_dir = std::env::var("VOX_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            dirs_home()
                .join(".vox")
                .join("models")
        });
    let paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(
        dirs_home().join(".vox"),
    ));

    match mode {
        "stt-compare" => run_stt_compare(&models_dir, &paths),
        "roundtrip" => run_roundtrip(&args[1..], &models_dir, &paths),
        other => Err(anyhow!(
            "Unknown mode '{}'. Expected 'stt-compare' or 'roundtrip'.",
            other
        )),
    }
}

fn dirs_home() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn load_wav_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let reader = hound::WavReader::open(path)
        .with_context(|| format!("Failed to open WAV {:?}", path))?;
    let spec = reader.spec();
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .into_samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<Vec<_>, _>>()?
        }
        hound::SampleFormat::Float => reader.into_samples::<f32>().collect::<Result<Vec<_>, _>>()?,
    };
    let channels = spec.channels as usize;
    let mono: Vec<f32> = if channels <= 1 {
        raw
    } else {
        raw.chunks_exact(channels)
            .map(|ch| ch.iter().sum::<f32>() / channels as f32)
            .collect()
    };
    if spec.sample_rate == SAMPLE_RATE {
        return Ok(mono);
    }
    let decoded = decode_to_24khz_mono(path).map_err(|e| anyhow!(e))?;
    let mut resampler = AudioResampler::new(decoded.sample_rate, SAMPLE_RATE, 1024)?;
    let mut out = Vec::new();
    resampler.process_f32_into(&decoded.samples, &mut out)?;
    Ok(out)
}

fn apply_apm(samples: &[f32]) -> Result<Vec<f32>> {
    let mut aec = AecProcessor::new(None)?;
    let mut out = Vec::with_capacity(samples.len());
    let mut frame_out = [0.0f32; AEC_FRAME_SAMPLES];
    for chunk in samples.chunks(AEC_FRAME_SAMPLES) {
        if chunk.len() == AEC_FRAME_SAMPLES {
            aec.process_frame(chunk, &mut frame_out)?;
            out.extend_from_slice(&frame_out);
        } else {
            let mut padded = [0.0f32; AEC_FRAME_SAMPLES];
            padded[..chunk.len()].copy_from_slice(chunk);
            aec.process_frame(&padded, &mut frame_out)?;
            out.extend_from_slice(&frame_out[..chunk.len()]);
        }
    }
    Ok(out)
}

fn signal_metrics(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    for &s in samples {
        peak = peak.max(s.abs());
        sum_sq += (s as f64) * (s as f64);
    }
    ((sum_sq / samples.len() as f64).sqrt() as f32, peak)
}

fn collect_clips() -> Vec<PathBuf> {
    let mut clips = Vec::new();
    for dir in ["app/src-tauri/test-clips", "crates/vox-core/tests/assets"] {
        if let Ok(entries) = read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("wav") {
                    clips.push(path);
                }
            }
        }
    }
    clips.sort();
    clips
}

fn run_stt_compare(models_dir: &Path, paths: &VoxPaths) -> Result<()> {
    let clips = collect_clips();
    if clips.is_empty() {
        return Err(anyhow!("No WAV clips found"));
    }

    let nemotron_dir = models_dir.join(NEMOTRON_MODEL_DIR);
    let qwen_dir = models_dir.join(QWEN_ASR_MODEL_DIR);
    let nemotron = NemotronEngine::new(&nemotron_dir, 4)?;
    let qwen = QwenEngine::new(&qwen_dir, 4)?;

    println!("| Clip | Mode | Engine | Decode ms | RTF | Devanagari | Translit? | Transcript |");
    println!("| :--- | :--- | :--- | ---: | ---: | :---: | :---: | :--- |");

    for clip in &clips {
        let name = clip
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");
        let raw = load_wav_16k_mono(clip)?;
        let apm = apply_apm(&raw)?;
        let dur_s = raw.len() as f32 / SAMPLE_RATE as f32;

        for (mode_label, buf) in [("raw", &raw), ("apm", &apm)] {
            for (engine_label, engine) in [
                ("nemotron-3.5", &nemotron as &dyn SttEngine),
                ("qwen3-asr", &qwen as &dyn SttEngine),
            ] {
                let t0 = Instant::now();
                let text = engine.transcribe(buf)?;
                let ms = t0.elapsed().as_millis();
                let rtf = if dur_s > 0.0 {
                    (ms as f32 / 1000.0) / dur_s
                } else {
                    0.0
                };
                let has_dev = is_devanagari(&text);
                let translit = transliterate_if_hi(&text, true, true, paths);
                let changed = translit != text;
                let shown = if changed {
                    format!("{} -> {}", text, translit)
                } else {
                    text.clone()
                };
                println!(
                    "| {} | {} | {} | {} | {:.3} | {} | {} | {} |",
                    name,
                    mode_label,
                    engine_label,
                    ms,
                    rtf,
                    if has_dev { "YES" } else { "no" },
                    if changed { "YES" } else { "no" },
                    shown.replace('|', "\\|").replace('\n', " ")
                );
            }
        }
    }

    Ok(())
}

fn call_ollama(url: &str, model: &str, prompt: &str) -> Result<(String, u128)> {
    let config = ConnectionConfig::from_protocol(url, model, None, Some("ollama"), Some("ollama"));
    let settings = VoxSettings::default();
    let params = LlmExecutionParams {
        context_window: DEFAULT_AUTO_MAX_CONTEXT_WINDOW as usize,
        ..LlmExecutionParams::default()
    };
    let (llm_tx, _llm_rx) = mpsc::channel();
    let harness = Harness::new_modular(
        None,
        DEFAULT_SYSTEM_PROMPT_MODULAR.to_string(),
        None,
        &settings,
        params,
        llm_tx,
        false,
    );
    let system = harness.initial_warmup_prompt();
    let options = harness.generation_options().clone();
    let request = GenerationRequest {
        input: ConversationInput {
            messages: vec![
                ChatMessage::new(Role::System, system),
                ChatMessage::new(Role::User, prompt.to_string()),
            ],
        },
        options,
        output: OutputConstraint::Text,
        purpose: GenerationPurpose::Conversation,
        tools: None,
    };
    let mut body = ollama::build_request_body(&config, &request);
    body["stream"] = serde_json::json!(false);

    let endpoint = ollama::resolve_url(url);
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let t0 = Instant::now();
    let resp: serde_json::Value = client
        .post(&endpoint)
        .json(&body)
        .send()?
        .error_for_status()?
        .json()?;
    let ms = t0.elapsed().as_millis();
    let text = resp["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok((text, ms))
}

fn run_roundtrip(args: &[String], models_dir: &Path, paths: &VoxPaths) -> Result<()> {
    let wav_path = arg_value(args, "--wav")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("app/src-tauri/test-clips/clip_02_en_weather.wav"));
    let out_path = arg_value(args, "--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("temp/phase2a_wav_outputs/roundtrip.wav"));
    let stt_name = arg_value(args, "--stt").unwrap_or_else(|| "nemotron".to_string());
    let tts_name = arg_value(args, "--tts").unwrap_or_else(|| "kokoro".to_string());
    let llm_url = arg_value(args, "--llm-url");
    let llm_model = arg_value(args, "--llm-model").unwrap_or_else(|| "granite4.2:8b".to_string());
    let use_apm = has_flag(args, "--apm");

    let raw = load_wav_16k_mono(&wav_path)?;
    let input = if use_apm { apply_apm(&raw)? } else { raw };
    let (rms, peak) = signal_metrics(&input);
    let dur_ms = (input.len() as f32 / SAMPLE_RATE as f32 * 1000.0).round() as u64;

    let stt_t0 = Instant::now();
    let transcript = match stt_name.as_str() {
        "qwen" => {
            let engine = QwenEngine::new(&models_dir.join(QWEN_ASR_MODEL_DIR), 4)?;
            engine.transcribe(&input)?
        }
        _ => {
            let engine = NemotronEngine::new(&models_dir.join(NEMOTRON_MODEL_DIR), 4)?;
            engine.transcribe(&input)?
        }
    };
    let stt_ms = stt_t0.elapsed().as_millis();
    let transcript = transliterate_if_hi(&transcript, true, true, paths);

    let (reply, llm_ms) = if let Some(url) = llm_url.as_deref() {
        call_ollama(url, &llm_model, &transcript)?
    } else {
        (
            format!("Got it — I heard you ask: {}", transcript),
            0,
        )
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (prod, mut cons) = ringbuf::HeapRb::<f32>::new(PLAYBACK_BUFFER_SAMPLES).split();
    let (event_tx, _event_rx) = mpsc::channel();
    let handles = PlaybackEngineHandles {
        cancel_flag: Arc::new(AtomicBool::new(false)),
        state_atomic: Arc::new(AtomicU32::new(0)),
        current_turn_id: Arc::new(AtomicU32::new(1)),
        pending_synthesis_jobs: Arc::new(AtomicU32::new(1)),
        sink_occupied: Arc::new(AtomicBool::new(false)),
        event_tx: event_tx.clone(),
        is_playback_muted: Arc::new(AtomicBool::new(false)),
        turn_metrics: None,
    };
    let playback = Arc::new(PlaybackEngine::from_parts(
        prod,
        handles,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        None,
        rt.handle().clone(),
    ));
    playback.begin_synthesis_turn(1);

    let tts_t0 = Instant::now();
    let tts: Box<dyn TtsProvider> = match tts_name.as_str() {
        "supertonic" => Box::new(SupertonicEngine::new(
            &models_dir.join(SUPERTONIC_MODEL_DIR),
            0,
            DEFAULT_TTS_SPEED,
            4,
        )?),
        _ => Box::new(KokoroEngine::new(
            &models_dir.join(KOKORO_MODEL_DIR),
            0,
            DEFAULT_TTS_SPEED,
            4,
        )?),
    };
    let ctx = SynthesisContext {
        turn_id: 1,
        cancel: Arc::new(AtomicBool::new(false)),
        playback: &playback,
        event_tx,
        telemetry_rtf: None,
    };
    tts.synthesize_chunk(&reply, &ctx)?;
    let tts_ms = tts_t0.elapsed().as_millis();

    let mut out_samples = Vec::new();
    let mut scratch = [0.0f32; 4096];
    loop {
        let n = cons.pop_slice(&mut scratch);
        if n == 0 {
            break;
        }
        out_samples.extend_from_slice(&scratch[..n]);
    }
    if let Some(parent) = out_path.parent() {
        create_dir_all(parent)?;
    }
    write_wav_f32(&out_path, &out_samples, PLAYBACK_SAMPLE_RATE).map_err(|e| anyhow!(e))?;

    println!("wav_in         = {}", wav_path.display());
    println!("apm            = {}", use_apm);
    println!("duration_ms    = {}", dur_ms);
    println!("rms            = {:.5}", rms);
    println!("peak           = {:.5}", peak);
    println!("stt_engine     = {}", stt_name);
    println!("stt_ms         = {}", stt_ms);
    println!("stt_transcript = {}", transcript);
    println!("llm_ms         = {}", llm_ms);
    println!("llm_reply      = {}", reply);
    println!("tts_engine     = {}", tts_name);
    println!("tts_ms         = {}", tts_ms);
    println!("out_wav        = {}", out_path.display());
    println!(
        "out_duration_s = {:.2}",
        out_samples.len() as f32 / PLAYBACK_SAMPLE_RATE as f32
    );
    Ok(())
}
