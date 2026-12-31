//! ============================================================================
//! tts_bench.rs — TTS Synthesis Benchmark (Production-Seam, Max Quality)
//! ============================================================================
//! Category     : Benchmark
//! Component    : services::tts, services::audio::playback (TtsProvider seam)
//! Prerequisites: Local model weights in ~/.vox/models/tts/{supertonic-3,kokoro,chatterbox}
//! Execution    : cargo test --bench tts_bench --release -- --model supertonic --clip clip_01_en_briefing.wav
//!                cargo bench --bench tts_bench -- --model all
//! Metrics      : Synthesis Latency (ms), Audio Duration (s), RTF, Throughput (spl/s), Memory (MB)
//! Artifacts    : benches/results/tts_bench/<run_id>/report.json + wav/[label/]/*.wav + latest.json
//! Notes        : Uses max quality steps (Supertonic 16, Chatterbox 10, speed 1.0).
//!                Kokoro uses diff voice per clip (voice = clip_idx % 10). Wavs @ 24 kHz.
//! ZipVoice sweep flags (bench-only surface):
//!   --zv-model-dir <dir>   weight precision A/B (zipvoice | zipvoice-fp32 | zipvoice-fp16)
//!   --zv-pack-dir <dir>    candidate voice pack in sandbox; live pack never mutated
//!   --text-file <file>     one synthesis text per line ('#' comments skipped)
//!   --label <tag>          run label; wavs land in wav/<tag>/ and names are prefixed
//! ============================================================================

mod common;

use std::path::{Path, PathBuf};

use clap::Parser;
use common::{
    reporting::{generate_run_id, save_benchmark_report, BenchmarkReport, BenchmarkSystemInfo},
    tts_harness::{benchmark_tts_provider, TtsBenchmarkPrompt},
};

#[derive(Parser, Debug)]
#[command(
    name = "tts_bench",
    about = "Vox TTS Synthesis Benchmark (max quality, production seam)"
)]
struct CliArgs {
    /// Model to benchmark: 'supertonic', 'kokoro', 'chatterbox', 'zipvoice', 'edge' or 'all' (default: all local)
    #[arg(long, default_value = "all")]
    model: String,

    /// Benchmark a single prompt by clip filename (e.g. clip_01_en_briefing.wav) to pull its transcript
    #[arg(long)]
    clip: Option<String>,

    /// Single custom text to synthesize (overrides clip lookup)
    #[arg(long)]
    text: Option<String>,

    /// Destination directory for benchmark JSON reports (defaults to benches/results/tts_bench/)
    #[arg(long)]
    output_dir: Option<PathBuf>,

    /// Optional directory to also write wav files outside the run dir
    #[arg(long)]
    wav_dir: Option<PathBuf>,

    /// Voice index for non-kokoro models (0..9). Kokoro auto-cycles per clip.
    #[arg(long, default_value_t = 0)]
    voice: i32,

    /// ZipVoice-only: restrict to a single pack slug (e.g. atlas). Default: all voices.
    #[arg(long)]
    slug: Option<String>,

    /// ZipVoice-only: flow-matching steps (defaults to the engine's ZIPVOICE_STEPS).
    #[arg(long, default_value_t = vox_core::services::tts::providers::zipvoice::ZIPVOICE_STEPS)]
    zv_steps: i32,

    /// ZipVoice-only: classifier-free guidance scale. Defaults to the engine's
    /// ZIPVOICE_GUIDANCE_SCALE so a "default" bench run measures what production runs.
    #[arg(
        long,
        default_value_t = vox_core::services::tts::providers::zipvoice::ZIPVOICE_GUIDANCE_SCALE
    )]
    zv_guidance: f32,

    /// ZipVoice-only: prompt mel log scaling factor (default 0.1).
    #[arg(long, default_value_t = 0.1)]
    zv_feat_scale: f32,

    /// ZipVoice-only: decoder timestep shift. Defaults to the engine's
    /// DEFAULT_ZIPVOICE_T_SHIFT so bench and production cannot diverge.
    #[arg(
        long,
        default_value_t = vox_core::services::tts::providers::zipvoice::DEFAULT_ZIPVOICE_T_SHIFT
    )]
    zv_t_shift: f32,

    /// ZipVoice-only: prompt RMS normalization target (default 0.1).
    #[arg(long, default_value_t = 0.1)]
    zv_target_rms: f32,

    /// ZipVoice-only: min sentence-chunk chars (default 10).
    #[arg(long, default_value_t = 10)]
    zv_min_char: i32,

    /// Kokoro-only: ONNX threads per provider (default 2).
    #[arg(long, default_value_t = 2)]
    kokoro_threads: u32,

    /// ZipVoice-only: ONNX threads per provider (default 2).
    #[arg(long, default_value_t = 2)]
    zv_threads: u32,

    /// ZipVoice-only: override the model directory (e.g. .../zipvoice-fp32, .../zipvoice-fp16).
    /// Defaults to ~/.vox/models/tts/zipvoice. Enables A/B of weight precision without
    /// mutating the live model directory.
    #[arg(long)]
    zv_model_dir: Option<PathBuf>,

    /// ZipVoice-only: override the voice-pack directory (dir containing voices.json + slug dirs).
    /// Defaults to <zv-model-dir>/voices. Lets candidate prompt packs in sandbox be benched
    /// without touching the live pack.
    #[arg(long)]
    zv_pack_dir: Option<PathBuf>,

    /// Load synthesis texts from a file, one per line (blank lines and lines starting with
    /// '#' are skipped). Overrides --clip/--text. Intended for ZipVoice prompt sweeps where a
    /// single run must cover several distinct input texts.
    #[arg(long)]
    text_file: Option<PathBuf>,

    /// Run label stamped into engine-run names and wav filenames so concurrent or repeated
    /// sweeps never collide on disk.
    #[arg(long, default_value = "")]
    label: String,

    /// Passed by cargo bench harness runner (ignored)
    #[arg(long, hide = true)]
    bench: bool,
}

struct CanonicalPromptDef {
    filename: &'static str,
    lang: &'static str,
    text: &'static str,
}

// Verbatim transcripts from test-clips (same as stt_bench CANONICAL_TEST_CLIPS)
const CANONICAL_TTS_PROMPTS: &[CanonicalPromptDef] = &[
    CanonicalPromptDef {
        filename: "clip_01_en_briefing.wav",
        lang: "EN",
        text: "Hey Vox, good morning! Can you check my calendar and give me a quick briefing on today's scheduled meetings?",
    },
    CanonicalPromptDef {
        filename: "clip_02_en_weather.wav",
        lang: "EN",
        text: "Vox, what's the weather like outside right now? Is it going to rain later this afternoon?",
    },
    CanonicalPromptDef {
        filename: "clip_03_en_code.wav",
        lang: "EN",
        text: "Can you help me refactor this Rust async function to reduce mutex contention across our background threads?",
    },
    CanonicalPromptDef {
        filename: "clip_04_en_summary.wav",
        lang: "EN",
        text: "Hey Vox, summarize the key action items from my design review notes and draft a quick email to the team.",
    },
    CanonicalPromptDef {
        filename: "clip_05_en_timer.wav",
        lang: "EN",
        text: "Set a timer for twenty-five minutes for a focused Pomodoro session, and minimize background notifications.",
    },
    CanonicalPromptDef {
        filename: "clip_06_hi_greeting.wav",
        lang: "HI",
        text: "हे वॉक्स, नमस्ते! क्या आप मेरा आज का शेड्यूल देखकर बता सकते हैं कि मेरी अगली मीटिंग कब है?",
    },
    CanonicalPromptDef {
        filename: "clip_07_hi_weather.wav",
        lang: "HI",
        text: "वॉक्स, आज बाहर का मौसम कैसा है? क्या शाम को बारिश होने की कोई संभावना है?",
    },
    CanonicalPromptDef {
        filename: "clip_08_hi_reminder.wav",
        lang: "HI",
        text: "मेरे लिए एक ज़रूरी रिमाइंडर सेट कर दो, शाम को पाँच बजे टीम के साथ प्रोजेक्ट रिव्यू करना है।",
    },
    CanonicalPromptDef {
        filename: "clip_09_hi_system_cmd.wav",
        lang: "HI",
        text: "वॉक्स, टर्मिनल खोलिए और हाई परफॉरमेंस मोड ऑन करके लोकल सर्वर शुरू कर दीजिए।",
    },
    CanonicalPromptDef {
        filename: "clip_10_hi_qa.wav",
        lang: "HI",
        text: "वॉक्स, मुझे समझाइए कि मशीन लर्निंग में स्पीच-टू-टेक्स्ट मॉडल इतनी तेज़ी से आवाज़ कैसे पहचानते हैं?",
    },
];

fn load_benchmark_prompts(args: &CliArgs) -> Vec<TtsBenchmarkPrompt> {
    // Priority: --text-file > --text > --clip > canonical all
    if let Some(ref text_file) = args.text_file {
        let raw = std::fs::read_to_string(text_file).unwrap_or_else(|e| {
            panic!(
                "[TTS Bench] Failed to read --text-file {:?}: {}",
                text_file, e
            )
        });
        let lines: Vec<String> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_string)
            .collect();
        if lines.is_empty() {
            panic!(
                "[TTS Bench] --text-file {:?} contained no usable lines",
                text_file
            );
        }
        return lines
            .into_iter()
            .enumerate()
            .map(|(i, text)| TtsBenchmarkPrompt {
                filename: format!("text{:02}", i + 1),
                lang: if vox_core::services::translit::is_devanagari(&text) {
                    "HI".to_string()
                } else {
                    "EN".to_string()
                },
                text,
            })
            .collect();
    }

    if let Some(ref custom) = args.text {
        let filename = args
            .clip
            .clone()
            .unwrap_or_else(|| "custom_prompt.txt".to_string());
        let lang = if vox_core::services::translit::is_devanagari(custom) {
            "HI"
        } else {
            "EN"
        };
        return vec![TtsBenchmarkPrompt {
            filename,
            lang: lang.to_string(),
            text: custom.clone(),
        }];
    }

    if let Some(ref clip_name) = args.clip {
        // Resolve clip_name to canonical entry if known, else treat as raw filename with empty text lookup fallback
        let basename = Path::new(clip_name)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| clip_name.clone());
        if let Some(canon) = CANONICAL_TTS_PROMPTS
            .iter()
            .find(|c| c.filename == basename)
        {
            return vec![TtsBenchmarkPrompt {
                filename: canon.filename.to_string(),
                lang: canon.lang.to_string(),
                text: canon.text.to_string(),
            }];
        }
        // Unknown clip name but user provided explicit clip with text override already handled; fallback to verbatim search by exact string
        if let Some(canon) = CANONICAL_TTS_PROMPTS
            .iter()
            .find(|c| c.filename == clip_name.as_str())
        {
            return vec![TtsBenchmarkPrompt {
                filename: canon.filename.to_string(),
                lang: canon.lang.to_string(),
                text: canon.text.to_string(),
            }];
        }
        // If user passed e.g. "clip_01..." without path, still allow
        eprintln!(
            "[TTS Bench] Unknown clip '{}', falling back to canonical list filtered",
            clip_name
        );
        // Try prefix match
        let filtered: Vec<_> = CANONICAL_TTS_PROMPTS
            .iter()
            .filter(|c| c.filename.contains(clip_name.as_str()) || clip_name.contains(c.filename))
            .map(|c| TtsBenchmarkPrompt {
                filename: c.filename.to_string(),
                lang: c.lang.to_string(),
                text: c.text.to_string(),
            })
            .collect();
        if !filtered.is_empty() {
            return filtered;
        }
        // Last resort: treat clip arg as raw text
        return vec![TtsBenchmarkPrompt {
            filename: basename,
            lang: "EN".to_string(),
            text: clip_name.clone(),
        }];
    }

    // Default: all 10 canonical prompts verbatim
    CANONICAL_TTS_PROMPTS
        .iter()
        .map(|c| TtsBenchmarkPrompt {
            filename: c.filename.to_string(),
            lang: c.lang.to_string(),
            text: c.text.to_string(),
        })
        .collect()
}

fn main() {
    let args = CliArgs::parse();

    println!("================================================================================");
    println!("Vox TTS Synthesis Benchmark (Production Seam, Max Quality)");
    println!("================================================================================");

    let home = dirs::home_dir().expect("Unable to find home dir");
    let supertonic_dir = home.join(".vox/models/tts/supertonic-3");
    let kokoro_dir = home.join(".vox/models/tts/kokoro");
    let chatterbox_dir = home.join(".vox/models/tts/chatterbox");
    let zipvoice_dir = args
        .zv_model_dir
        .clone()
        .unwrap_or_else(|| home.join(".vox/models/tts/zipvoice"));
    // Pack dir defaults to <model-dir>/voices but is independently overridable so a
    // candidate prompt pack in sandbox can be benched against any weight precision.
    let zipvoice_pack_dir = args
        .zv_pack_dir
        .clone()
        .unwrap_or_else(|| zipvoice_dir.join("voices"));

    println!("Model Paths:");
    println!("  Supertonic (16 steps) : {:?}", supertonic_dir);
    println!("  Kokoro v1.1 (multi)   : {:?}", kokoro_dir);
    println!("  Chatterbox (10 steps) : {:?}", chatterbox_dir);
    println!("  ZipVoice (4 steps)    : {:?}", zipvoice_dir);
    println!("  ZipVoice pack dir     : {:?}", zipvoice_pack_dir);
    println!("Configuration:");
    println!("  Target Model : {}", args.model);
    println!("  Clip Filter  : {:?}", args.clip);
    println!("  Custom Text  : {:?}", args.text);
    println!("  Text File    : {:?}", args.text_file);
    println!("  Run Label    : {:?}", args.label);
    println!("  Voice (base) : {}", args.voice);
    println!("  Output Dir   : {:?}", args.output_dir);
    println!("  WAV Dir      : {:?}", args.wav_dir);
    println!(
        "  Fixed steps : Supertonic=12, Chatterbox=10, Kokoro=n/a, ZipVoice=4 (flow-distilled)"
    );
    println!("  Kokoro Policy: diff voice per clip (voice = idx % 10)");

    let prompts = load_benchmark_prompts(&args);
    println!(
        "Loaded {} prompt(s) (verbatim from test-clips)",
        prompts.len()
    );
    for p in &prompts {
        println!(
            "  - {:<28} [{}] \"{}\"",
            p.filename,
            p.lang,
            p.text.chars().take(80).collect::<String>()
        );
    }

    let model_arg = args.model.to_lowercase();
    let run_supertonic = matches!(model_arg.as_str(), "supertonic" | "super" | "all");
    let run_kokoro = matches!(model_arg.as_str(), "kokoro" | "all");
    let run_chatterbox = matches!(model_arg.as_str(), "chatterbox" | "cb" | "all");
    let run_zipvoice = matches!(model_arg.as_str(), "zipvoice" | "zv" | "all");
    let run_edge = matches!(model_arg.as_str(), "edge" | "edge_tts");
    let run_azure = matches!(model_arg.as_str(), "azure" | "azure_tts");
    let run_google = matches!(model_arg.as_str(), "google" | "google_tts");

    // Wav persistence: per-run wav dir under report dir + optional extra dir
    let base_output_dir = args
        .output_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("benches/results/tts_bench"));
    let run_id = generate_run_id();
    let run_dir = base_output_dir.join(&run_id);
    // A label gets its own wav subdir so repeated prompt/param sweeps stay separable.
    let wav_run_dir = if args.label.is_empty() {
        run_dir.join("wav")
    } else {
        run_dir.join("wav").join(&args.label)
    };
    std::fs::create_dir_all(&wav_run_dir).expect("Failed to create wav run dir");

    let mut engine_runs = Vec::new();

    let base_voice = args.voice;

    // 1) Supertonic — 12 fixed steps, speed 1.0, realtime via production seam (hot-swap voice not needed)
    if run_supertonic {
        if supertonic_dir.exists() {
            let supertonic_path_str = supertonic_dir.to_string_lossy().to_string();
            let voice = base_voice;
            let provider: Box<dyn vox_core::services::tts::providers::TtsProvider> = Box::new(
                vox_core::services::tts::TtsEngine::new(&supertonic_dir, voice, 1.0, 2)
                    .expect("Failed to init Supertonic"),
            );
            let run = benchmark_tts_provider(
                "Supertonic 3 Multilingual (12 fixed steps, speed 1.0)",
                "supertonic",
                &supertonic_path_str,
                &prompts,
                provider,
                Some(&wav_run_dir),
                voice,
            );
            engine_runs.push(run);
        } else {
            eprintln!(
                "[WARN] Supertonic model dir not found at {:?}",
                supertonic_dir
            );
        }
    }

    // 2) Kokoro — diff voice per clip via SetVoice hot-swap, speed 1.0
    if run_kokoro {
        if kokoro_dir.exists() && kokoro_dir.join("model.onnx").exists() {
            let kd_str = kokoro_dir.to_string_lossy().to_string();
            let voice = base_voice;
            let provider: Box<dyn vox_core::services::tts::providers::TtsProvider> = Box::new(
                vox_core::services::tts::KokoroEngine::new(
                    &kokoro_dir,
                    voice,
                    1.0,
                    args.kokoro_threads,
                )
                    .expect("Failed to init Kokoro"),
            );
            let run = benchmark_tts_provider(
                "Kokoro Multi-Lang v1.1 (diff voice per clip, speed 1.0)",
                "kokoro",
                &kd_str,
                &prompts,
                provider,
                Some(&wav_run_dir),
                voice,
            );
            engine_runs.push(run);

            println!("\n[Kokoro] Voices cycled per clip (0..9) via SetVoice hot-swap. Check wavs for Hindi prosody: HI clips should retain Devanagari phonemes if model supports it.");
        } else {
            eprintln!("[WARN] Kokoro model not found at {:?} — reinstall via sherpa-onnx tts-models/kokoro-multi-lang-v1_1.tar.bz2", kokoro_dir);
        }
    }

    // 3) Chatterbox — 10 fixed steps
    if run_chatterbox {
        if chatterbox_dir.join("t3-q4_0.gguf").exists() {
            let cd_str = chatterbox_dir.to_string_lossy().to_string();
            let voice = base_voice;
            let provider: Box<dyn vox_core::services::tts::providers::TtsProvider> = Box::new(
                vox_core::services::tts::ChatterboxEngine::new(
                    &chatterbox_dir,
                    "en",
                    1.0,
                    None,
                    std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
                        vox_core::utils::paths::HostPathsConfig::from_env(),
                    )),
                )
                .expect("Failed to init Chatterbox"),
            );
            let run = benchmark_tts_provider(
                "Chatterbox Local (10 fixed steps, speed 1.0)",
                "chatterbox",
                &cd_str,
                &prompts,
                provider,
                Some(&wav_run_dir),
                voice,
            );
            engine_runs.push(run);
        } else {
            eprintln!("[WARN] Chatterbox model not found at {:?}", chatterbox_dir);
        }
    }

    // 4) ZipVoice — distilled target, one provider per packaged voice (or --slug), bench-driven tuning
    if run_zipvoice {
        if zipvoice_dir.exists() && zipvoice_dir.join("decoder.int8.onnx").exists() {
            let zd_str = zipvoice_dir.to_string_lossy().to_string();
            let voice = base_voice;
            let voices_dir = zipvoice_pack_dir.clone();
            let pack = vox_core::services::tts::providers::zipvoice::load_voice_pack(&voices_dir)
                .unwrap_or_default();
            if pack.is_empty() {
                eprintln!(
                    "[WARN] No ZipVoice reference voices found in {:?}",
                    voices_dir
                );
            }
            let tuning = vox_core::services::tts::providers::zipvoice::ZipvoiceTuning {
                steps: args.zv_steps,
                guidance_scale: args.zv_guidance,
                feat_scale: args.zv_feat_scale,
                t_shift: args.zv_t_shift,
                target_rms: args.zv_target_rms,
                min_char_in_sentence: args.zv_min_char,
            };
            for entry in &pack {
                if let Some(ref want) = args.slug {
                    if entry.slug != *want {
                        continue;
                    }
                }
                let initial_ref =
                    vox_core::services::tts::providers::zipvoice::resolve_zipvoice_reference(
                        &voices_dir,
                        Some(&entry.slug),
                    )
                    .ok();
                let engine = vox_core::services::tts::ZipvoiceEngine::new(
                    &zipvoice_dir,
                    1.0,
                    1.0,
                    args.zv_threads,
                    initial_ref,
                )
                .expect("Failed to init ZipVoice");
                engine.set_tuning(&tuning);
                let provider: Box<dyn vox_core::services::tts::providers::TtsProvider> =
                    Box::new(engine);
                // Precision tag derived from the model dir so fp32/fp16 runs are never
                // mistaken for the default int8 run in reports or wav filenames.
                let precision = zipvoice_dir
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "zipvoice".to_string());
                let label_tag = if args.label.is_empty() {
                    String::new()
                } else {
                    format!("{}_", args.label)
                };
                let run = benchmark_tts_provider(
                    &format!(
                        "ZipVoice {} [{}] (steps {}, guidance {:.1}, t_shift {}, feat_scale {}, rms {}, min_char {}, threads {})",
                        precision,
                        entry.slug,
                        args.zv_steps,
                        args.zv_guidance,
                        args.zv_t_shift,
                        args.zv_feat_scale,
                        args.zv_target_rms,
                        args.zv_min_char,
                        args.zv_threads
                    ),
                    &format!(
                        "{}{}_{}_s{}_g{:.1}_ts{}_fs{}_t{}",
                        label_tag,
                        precision,
                        entry.slug,
                        args.zv_steps,
                        args.zv_guidance,
                        args.zv_t_shift,
                        args.zv_feat_scale,
                        args.zv_min_char
                    ),
                    &zd_str,
                    &prompts,
                    provider,
                    Some(&wav_run_dir),
                    voice,
                );
                engine_runs.push(run);
            }
        } else {
            eprintln!("[WARN] ZipVoice model not found at {:?}", zipvoice_dir);
        }
    }

    if run_edge {
        eprintln!("[INFO] EdgeTTS is cloud and requires network; skipping bench by default (use --model edge explicitly if needed)");
    }

    if run_google {
        let google_voices = [
            ("en-US-Chirp3-HD-Kore", "Google Cloud TTS (Chirp 3 HD Kore)"),
            (
                "en-US-Chirp3-HD-Fenrir",
                "Google Cloud TTS (Chirp 3 HD Fenrir)",
            ),
            ("en-US-Chirp3-HD-Puck", "Google Cloud TTS (Chirp 3 HD Puck)"),
            (
                "en-US-Chirp3-HD-Aoede",
                "Google Cloud TTS (Chirp 3 HD Aoede)",
            ),
        ];

        for (voice_name, desc) in google_voices {
            if let Ok(provider_impl) = vox_core::services::tts::GoogleTtsProvider::new(
                voice_name,
                Some("vox-agent-001"),
                std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
                    vox_core::utils::paths::HostPathsConfig::from_env(),
                )),
            ) {
                let provider: Box<dyn vox_core::services::tts::providers::TtsProvider> =
                    Box::new(provider_impl);
                let tag = format!("google_tts_{}", voice_name.replace("en-US-Chirp3-HD-", ""));
                let run = benchmark_tts_provider(
                    desc,
                    &tag,
                    "https://texttospeech.googleapis.com",
                    &prompts,
                    provider,
                    Some(&wav_run_dir),
                    base_voice,
                );
                engine_runs.push(run);
            } else {
                eprintln!(
                    "[WARN] Failed to initialize GoogleTtsProvider for voice {}",
                    voice_name
                );
            }
        }
    }

    if run_azure {
        let key = std::env::var("AZURE_SPEECH_KEY").unwrap_or_default();
        let region = std::env::var("AZURE_SPEECH_REGION").unwrap_or_else(|_| "eastus".to_string());
        let azure_voices = [
            ("en-US-JennyNeural", "Azure AI Speech (JennyNeural)"),
            ("en-US-GuyNeural", "Azure AI Speech (GuyNeural)"),
            (
                "en-US-AvaMultilingualNeural",
                "Azure AI Speech (AvaMultilingualNeural)",
            ),
            (
                "en-US-AndrewMultilingualNeural",
                "Azure AI Speech (AndrewMultilingualNeural)",
            ),
        ];

        if key.is_empty() {
            eprintln!("[WARN] AZURE_SPEECH_KEY not set; set AZURE_SPEECH_KEY to benchmark Azure AI Speech");
        } else {
            for (voice_name, desc) in azure_voices {
                if let Ok(provider_impl) = vox_core::services::tts::AzureTtsProvider::new(
                    &region,
                    voice_name,
                    &key,
                    None,
                    std::sync::Arc::new(vox_core::utils::paths::VoxPaths::resolve(
                        vox_core::utils::paths::HostPathsConfig::from_env(),
                    )),
                ) {
                    let provider: Box<dyn vox_core::services::tts::providers::TtsProvider> =
                        Box::new(provider_impl);
                    let tag = format!("azure_tts_{}", voice_name.replace("en-US-", ""));
                    let run = benchmark_tts_provider(
                        desc,
                        &tag,
                        &region,
                        &prompts,
                        provider,
                        Some(&wav_run_dir),
                        base_voice,
                    );
                    engine_runs.push(run);
                } else {
                    eprintln!(
                        "[WARN] Failed to initialize AzureTtsProvider for voice {}",
                        voice_name
                    );
                }
            }
        }
    }

    if engine_runs.is_empty() {
        eprintln!("\n[ERROR] No engine runs completed — check model paths and --model flag");
        std::process::exit(1);
    }

    // 4) Persist report (also copies wav_run_dir already populated)
    let report = BenchmarkReport {
        run_id: run_id.clone(),
        timestamp_utc: chrono::Utc::now().to_rfc3339(),
        benchmark_name: "tts_bench".to_string(),
        system_info: BenchmarkSystemInfo::default(),
        runs: engine_runs.clone(),
    };

    match save_benchmark_report(&base_output_dir, &report) {
        Ok(saved_path) => {
            // Ensure wav dir is discoverable from run dir (already there)
            // Also mirror wav dir to latest symlink style: keep wavs under run_dir/wav
            // If user requested extra wav_dir, copy there too
            if let Some(extra) = args.wav_dir {
                let _ = std::fs::create_dir_all(&extra);
                if let Ok(entries) = std::fs::read_dir(&wav_run_dir) {
                    for e in entries.flatten() {
                        let dest = extra.join(e.file_name());
                        let _ = std::fs::copy(e.path(), dest);
                    }
                }
            }
            println!("\n================================================================================");
            println!("TTS Benchmark Artifact Saved!");
            println!("Run ID   : {}", run_id);
            println!("Report   : {:?}", saved_path);
            println!("WAVs     : {:?}", wav_run_dir);
            println!("Latest   : {:?}", base_output_dir.join("latest.json"));
            println!(
                "================================================================================"
            );
            println!("Manual QA: play wavs per clip and compare EN prosody vs HI (kokoro HI may be limited).");
            for run in &engine_runs {
                println!(
                    "  {} : avg RTF {:.3} | avg latency {:.0} ms | total audio {:.2}s",
                    run.model_type, run.avg_rtf, run.avg_post_speech_latency_ms, run.total_audio_s
                );
            }
        }
        Err(e) => {
            eprintln!("\n[ERROR] Failed to persist benchmark report: {}", e);
            std::process::exit(1);
        }
    }
}
