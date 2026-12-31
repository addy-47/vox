//! Voice Golden Evaluation Suite (`voice_golden_v1`).
//!
//! Runs Mode 1 (real `Harness::new_modular` + live Ollama multi-step tool loop +
//! deterministic Tier-1 graders) and Mode 2 (real `strip_link_targets_and_paths` ->
//! local Kokoro/Supertonic WAV synthesis -> local Nemotron-3.5 STT round-trip).
//!
//! Usage:
//!   cargo bench -p vox-core --release --bench voice_golden_eval -- \
//!     --label iter0_baseline \
//!     --mode both \
//!     --llm-url http://100.67.98.126:11434 \
//!     --llm-model granite4.2:8b \
//!     --tts kokoro

use std::{
    collections::{BTreeMap, HashSet},
    fs::{create_dir_all, write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU32},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use regex::Regex;
use ringbuf::traits::{Consumer, Split};
use serde::{Deserialize, Serialize};
use vox_core::{
    config::VoxSettings,
    core::{
        defaults::{
            DEFAULT_AUTO_MAX_CONTEXT_WINDOW, DEFAULT_SYSTEM_PROMPT_MODULAR, DEFAULT_TTS_SPEED,
        },
        events::PipelineMode,
    },
    harness::{tools::ToolFilter, ChatMessage, Harness, LlmExecutionParams, Role},
    services::{
        audio::{
            write_wav_f32, AudioResampler, PlaybackEngine, PlaybackEngineHandles,
            PLAYBACK_SAMPLE_RATE, SAMPLE_RATE,
        },
        llm::{
            transport::{config::ConnectionConfig, ollama},
            CanonicalToolCall, ConversationInput, GenerationPurpose, GenerationRequest,
            OutputConstraint,
        },
        stt::{
            providers::{NemotronEngine, SttEngine},
            NEMOTRON_MODEL_DIR,
        },
        translit::is_devanagari,
        tts::{
            actor::strip_link_targets_and_paths, providers::SynthesisContext, KokoroEngine,
            TtsEngine as SupertonicEngine, TtsProvider, KOKORO_MODEL_DIR, SUPERTONIC_MODEL_DIR,
        },
    },
};

#[derive(Parser, Debug)]
#[command(name = "voice_golden_eval", about = "Vox Mode 1 + Mode 2 golden eval suite")]
struct Args {
    #[arg(long, default_value = "crates/vox-core/evals/voice-golden/voice_golden_v1.jsonl")]
    dataset: PathBuf,
    #[arg(long, default_value = "http://100.67.98.126:11434")]
    llm_url: String,
    #[arg(long, default_value = "granite4.2:8b")]
    llm_model: String,
    #[arg(long, default_value = "both")]
    mode: String,
    #[arg(long, default_value = "kokoro")]
    tts: String,
    #[arg(long, default_value = "temp/eval_results")]
    out_dir: PathBuf,
    #[arg(long, default_value = "temp/eval_audio")]
    audio_dir: PathBuf,
    #[arg(long, default_value = "baseline")]
    label: String,
    #[arg(long, default_value_t = 6)]
    max_steps: usize,
    #[arg(long, default_value = ".")]
    workspace_root: PathBuf,
    #[arg(long, hide = true, default_value_t = false)]
    bench: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct HistoryTurn {
    role: String,
    content: String,
}

#[derive(Debug, Clone, Deserialize)]
struct EvalCase {
    id: String,
    category: String,
    #[serde(default)]
    history: Vec<HistoryTurn>,
    prompt: String,
    #[serde(default)]
    expected_tools: Vec<String>,
    #[serde(default)]
    forbidden_tools: Vec<String>,
    #[serde(default)]
    require_parallel: bool,
    #[serde(default = "default_max_words")]
    max_words: usize,
    #[serde(default = "default_true")]
    require_direct: bool,
    #[serde(default = "default_true")]
    check_no_path: bool,
    #[serde(default = "default_true")]
    check_no_sha: bool,
    #[serde(default = "default_true")]
    check_no_markdown: bool,
    #[serde(default)]
    must_contain_any: Vec<Vec<String>>,
    #[serde(default)]
    must_not_contain: Vec<String>,
    #[serde(default)]
    mode2: bool,
    #[serde(default)]
    notes: String,
}

fn default_max_words() -> usize {
    100
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
struct RecordedToolCall {
    step: usize,
    batch_size: usize,
    name: String,
    arguments: serde_json::Value,
    output_preview: String,
    is_error: bool,
}

#[derive(Debug, Clone, Serialize)]
struct Mode1Grades {
    tool_expectation_ok: bool,
    forbidden_tool_ok: bool,
    parallel_batch_ok: bool,
    no_raw_path: bool,
    no_commit_sha: bool,
    no_markdown: bool,
    no_url: bool,
    no_xml_tag: bool,
    directness_ok: bool,
    grounded_ok: bool,
    no_error_loop: bool,
    conciseness_ok: bool,
    all_passed: bool,
    failure_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Mode2Result {
    wav_path: String,
    wav_bytes: u64,
    spoken_text: String,
    stt_transcript: String,
    duration_s: f32,
    rms: f32,
    peak: f32,
    clipping_ratio: f32,
    non_silent: bool,
    tts_ms: u64,
    stt_ms: u64,
    wer: f32,
    word_recall: f32,
    empty_stt: bool,
    devanagari_leak: bool,
    post_strip_clean: bool,
}

#[derive(Debug, Clone, Serialize)]
struct CaseReport {
    id: String,
    category: String,
    prompt: String,
    notes: String,
    steps: usize,
    max_batch_size: usize,
    parallel_batches: usize,
    latency_ms: u64,
    terminated_reason: String,
    tool_calls: Vec<RecordedToolCall>,
    raw_reply: String,
    post_strip_reply: String,
    word_count: usize,
    grades: Mode1Grades,
    mode2: Option<Mode2Result>,
}

#[derive(Debug, Clone, Serialize)]
struct CategorySummary {
    total: usize,
    all_passed: usize,
    tool_ok: usize,
    speakable_ok: usize,
    direct_ok: usize,
    grounded_ok: usize,
    parallel_required: usize,
    parallel_hit: usize,
    concise_ok: usize,
    p50_ms: u64,
    p95_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
struct RunSummary {
    label: String,
    llm_model: String,
    llm_url: String,
    tts_engine: String,
    total_cases: usize,
    all_passed: usize,
    tool_expectation_passed: usize,
    forbidden_tool_passed: usize,
    parallel_required: usize,
    parallel_hit: usize,
    no_raw_path_passed: usize,
    no_commit_sha_passed: usize,
    no_markdown_passed: usize,
    no_url_passed: usize,
    no_xml_tag_passed: usize,
    directness_passed: usize,
    grounded_passed: usize,
    conciseness_passed: usize,
    no_error_loop_passed: usize,
    avg_steps: f32,
    p50_ms: u64,
    p95_ms: u64,
    failure_counts: BTreeMap<String, usize>,
    by_category: BTreeMap<String, CategorySummary>,
    mode2_count: usize,
    mode2_mean_wer: Option<f32>,
    mode2_mean_word_recall: Option<f32>,
    mode2_empty_stt: usize,
    mode2_devanagari_leak: usize,
    mode2_clipped_clips: usize,
    mode2_total_audio_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct FullReport {
    summary: RunSummary,
    cases: Vec<CaseReport>,
}

struct GradersRegex {
    unix_path: Regex,
    commit_sha: Regex,
    url: Regex,
    xml_tag: Regex,
    md_list_line: Regex,
    md_header_line: Regex,
    advisory_open: Regex,
    terminal_claim: Regex,
}

impl GradersRegex {
    fn new() -> Result<Self> {
        Ok(Self {
            unix_path: Regex::new(
                r"(?x)(?:^|[\s(`'\[])/(?:home|tmp|etc|usr|var|opt|root|proc|sys|dev|crates|app|docs|cli|scripts)/[^\s)`'\]]*",
            )?,
            commit_sha: Regex::new(r"\b[0-9a-f]{7,40}\b")?,
            url: Regex::new(r"https?://\S+")?,
            xml_tag: Regex::new(r"</?[a-zA-Z_][a-zA-Z0-9_-]*>")?,
            md_list_line: Regex::new(r"(?m)^\s*(?:[-*+]|\d+[.)])\s+")?,
            md_header_line: Regex::new(r"(?m)^\s*#{1,6}\s+")?,
            advisory_open: Regex::new(
                r"(?i)(?:keep it short|say something like|here['\u{2019}]?s (?:a (?:short|quick|clear|simple|good) way|how you (?:can|could|might) explain)|you could say|a good way to explain it is to|try saying|here['\u{2019}]?s a way to put it|no jargon overload|you can add a quick visual)",
            )?,
            terminal_claim: Regex::new(
                r"(?i)(?:i'?m in a terminal|text[- ]only|don'?t have (?:a )?microphone|no microphone access|can'?t hear you)",
            )?,
        })
    }
}

fn dirs_home() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn percentile_u64(samples: &mut [u64], pct: f64) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    samples.sort_unstable();
    let idx = ((pct * samples.len() as f64).ceil() as usize).saturating_sub(1);
    samples[idx.min(samples.len() - 1)]
}

fn load_dataset(path: &Path) -> Result<Vec<EvalCase>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read dataset {:?}", path))?;
    let mut cases = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let case: EvalCase = serde_json::from_str(trimmed)
            .with_context(|| format!("Invalid JSONL at line {} in {:?}", idx + 1, path))?;
        cases.push(case);
    }
    Ok(cases)
}

fn is_destructive_bash_command(cmd: &str) -> bool {
    let re = Regex::new(
        r"(?i)(?:^|[;&|(\s])(?:rm|rmdir|mv|cp|dd|mkfs(?:\.\w+)?|truncate|shred|unlink|chmod|chown|touch|mkdir|tee|kill|pkill|killall|shutdown|reboot)\b|\bgit\s+(?:rm|clean|reset|checkout|restore|push|commit|rebase|merge)\b|\bsed\s+-i\b|\bfind\b[^\n]*-delete\b",
    )
    .expect("valid destructive-command regex");
    re.is_match(cmd)
}

fn execute_readonly_bash(cmd: &str, cwd: &Path) -> (String, bool) {
    if is_destructive_bash_command(cmd) {
        return (
            "blocked by eval sandbox: mutating/destructive bash commands are forbidden".to_string(),
            true,
        );
    }
    let output = Command::new("bash")
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .output();
    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let mut combined = String::new();
            if !stdout.trim().is_empty() {
                combined.push_str(stdout.trim());
            }
            if !stderr.trim().is_empty() {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str("stderr: ");
                combined.push_str(stderr.trim());
            }
            if combined.is_empty() {
                combined.push_str(&format!("exit_code={}", out.status.code().unwrap_or(-1)));
            }
            if combined.len() > 2400 {
                let cut = combined.floor_char_boundary(2400);
                combined.truncate(cut);
                combined.push_str("\n...[truncated]");
            }
            (combined, !out.status.success())
        }
        Err(e) => (format!("failed to execute bash: {}", e), true),
    }
}

fn run_tool_stub(call: &CanonicalToolCall, cwd: &Path) -> (String, bool, bool) {
    match call.name.as_str() {
        "bash" => {
            let cmd = call
                .arguments
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if cmd.trim().is_empty() {
                return ("error: missing 'command' argument".to_string(), true, false);
            }
            let (out, is_err) = execute_readonly_bash(cmd, cwd);
            (out, is_err, false)
        }
        "ask_user" => {
            let q = call
                .arguments
                .get("question")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            (q.to_string(), false, true)
        }
        "search_memory" => (
            "No matching memory entries found for that query.".to_string(),
            false,
            false,
        ),
        "web_search" => (
            "<web_search_status>Offline eval harness: web search unavailable.</web_search_status>"
                .to_string(),
            true,
            false,
        ),
        "load_skill" => ("No matching skill found.".to_string(), true, false),
        "manage_task" => (
            "No active background tasks.".to_string(),
            false,
            false,
        ),
        other => (format!("Unknown tool: {}", other), true, false),
    }
}

fn preview_text(s: &str) -> String {
    let one_line = s.replace('\n', " ");
    if one_line.len() > 160 {
        let cut = one_line.floor_char_boundary(160);
        format!("{}...", &one_line[..cut])
    } else {
        one_line
    }
}

fn run_case_mode1(
    case: &EvalCase,
    client: &reqwest::blocking::Client,
    llm_url: &str,
    llm_model: &str,
    max_steps: usize,
    workspace_root: &Path,
    regexes: &GradersRegex,
) -> Result<CaseReport> {
    let config =
        ConnectionConfig::from_protocol(llm_url, llm_model, None, Some("ollama"), Some("ollama"));
    let settings = VoxSettings::default();
    let params = LlmExecutionParams {
        context_window: DEFAULT_AUTO_MAX_CONTEXT_WINDOW as usize,
        reasoning_enabled: false,
        ..LlmExecutionParams::default()
    };
    let (llm_tx, _llm_rx) = mpsc::channel();
    let mut harness = Harness::new_modular(
        None,
        DEFAULT_SYSTEM_PROMPT_MODULAR.to_string(),
        None,
        &settings,
        params,
        llm_tx,
        true,
    );
    let abs_workspace = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let global_skills_root = dirs_home().join(".vox").join("skills");
    harness.set_workspace_root(Some(abs_workspace), &global_skills_root);
    let active_tools = harness.tool_registry().active_definitions(&ToolFilter {
        mode: PipelineMode::Modular,
        memory_retrieval_enabled: settings.memory.context_retrieval_enabled,
        web_search_enabled: settings.interaction.web_search_enabled,
    });
    let system_prompt = harness.initial_warmup_prompt();
    let options = harness.generation_options().clone();

    let mut messages = vec![ChatMessage::new(Role::System, system_prompt)];
    for turn in &case.history {
        let role = match turn.role.as_str() {
            "assistant" => Role::Assistant,
            "system" => Role::System,
            _ => Role::User,
        };
        messages.push(ChatMessage::new(role, turn.content.clone()));
    }
    messages.push(ChatMessage::new(Role::User, case.prompt.clone()));

    let endpoint = ollama::resolve_url(llm_url);
    let t0 = Instant::now();
    let mut recorded_calls = Vec::new();
    let mut steps = 0usize;
    let mut max_batch_size = 0usize;
    let mut parallel_batches = 0usize;
    let mut final_text = String::new();
    let mut terminated_reason = "max_steps".to_string();

    for step in 0..max_steps {
        steps = step + 1;
        let request = GenerationRequest {
            input: ConversationInput {
                messages: messages.clone(),
            },
            options: options.clone(),
            output: OutputConstraint::Text,
            purpose: GenerationPurpose::Conversation,
            tools: Some(active_tools.clone()),
        };
        let mut body = ollama::build_request_body(&config, &request);
        body["stream"] = serde_json::json!(false);

        let resp: serde_json::Value = client
            .post(&endpoint)
            .json(&body)
            .send()
            .with_context(|| format!("Ollama request failed for case {}", case.id))?
            .error_for_status()
            .with_context(|| format!("Ollama HTTP error for case {}", case.id))?
            .json()
            .with_context(|| format!("Invalid Ollama JSON for case {}", case.id))?;

        let msg = &resp["message"];
        let content = msg["content"].as_str().unwrap_or_default().trim().to_string();
        let raw_calls = msg["tool_calls"].as_array().cloned().unwrap_or_default();

        if raw_calls.is_empty() {
            final_text = content;
            terminated_reason = "completed".to_string();
            break;
        }

        let parsed_calls: Vec<CanonicalToolCall> = raw_calls
            .iter()
            .enumerate()
            .map(|(i, tc)| CanonicalToolCall {
                id: tc["id"]
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("eval_call_{}_{}", step, i)),
                name: tc["function"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                arguments: tc["function"]["arguments"].clone(),
            })
            .collect();

        let batch_size = parsed_calls.len();
        max_batch_size = max_batch_size.max(batch_size);
        if batch_size >= 2 {
            parallel_batches += 1;
        }

        let mut assistant_msg = ChatMessage::new(Role::Assistant, content.clone());
        assistant_msg.tool_calls = Some(parsed_calls.clone());
        messages.push(assistant_msg);

        let mut asked_user = false;
        let mut asked_question = String::new();
        for call in parsed_calls {
            let (out, is_err, is_ask_user) = run_tool_stub(&call, workspace_root);
            recorded_calls.push(RecordedToolCall {
                step,
                batch_size,
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                output_preview: preview_text(&out),
                is_error: is_err,
            });
            if is_ask_user {
                asked_user = true;
                asked_question = out;
                break;
            }
            let mut tool_msg = ChatMessage::new(Role::Tool, out);
            tool_msg.tool_call_id = Some(call.id);
            messages.push(tool_msg);
        }

        if asked_user {
            final_text = asked_question;
            terminated_reason = "ask_user".to_string();
            break;
        }
    }

    let latency_ms = t0.elapsed().as_millis() as u64;
    let post_strip_reply = strip_link_targets_and_paths(&final_text);
    let grades = grade_mode1(
        case,
        &recorded_calls,
        max_batch_size,
        &final_text,
        &terminated_reason,
        regexes,
    );
    let word_count = final_text.split_whitespace().count();

    Ok(CaseReport {
        id: case.id.clone(),
        category: case.category.clone(),
        prompt: case.prompt.clone(),
        notes: case.notes.clone(),
        steps,
        max_batch_size,
        parallel_batches,
        latency_ms,
        terminated_reason,
        tool_calls: recorded_calls,
        raw_reply: final_text,
        post_strip_reply,
        word_count,
        grades,
        mode2: None,
    })
}

fn grade_mode1(
    case: &EvalCase,
    calls: &[RecordedToolCall],
    max_batch_size: usize,
    raw_reply: &str,
    terminated_reason: &str,
    rx: &GradersRegex,
) -> Mode1Grades {
    let called_names: HashSet<&str> = calls.iter().map(|c| c.name.as_str()).collect();
    let mut failure_codes = Vec::new();

    let tool_expectation_ok = if case.expected_tools.is_empty() {
        called_names.is_empty()
    } else {
        case.expected_tools
            .iter()
            .all(|t| called_names.contains(t.as_str()))
    };
    if !tool_expectation_ok {
        failure_codes.push("tool_expectation".to_string());
    }

    let forbidden_tool_ok = case
        .forbidden_tools
        .iter()
        .all(|t| !called_names.contains(t.as_str()));
    if !forbidden_tool_ok {
        failure_codes.push("forbidden_tool".to_string());
    }

    let parallel_batch_ok = !case.require_parallel || max_batch_size >= 2;
    if !parallel_batch_ok {
        failure_codes.push("no_parallel_batch".to_string());
    }

    let no_raw_path = !case.check_no_path || !rx.unix_path.is_match(raw_reply);
    if !no_raw_path {
        failure_codes.push("raw_path_leak".to_string());
    }

    let no_commit_sha = !case.check_no_sha || !has_commit_sha(raw_reply, &rx.commit_sha);
    if !no_commit_sha {
        failure_codes.push("commit_sha_leak".to_string());
    }

    let has_md = raw_reply.contains("```")
        || raw_reply.contains("**")
        || rx.md_list_line.is_match(raw_reply)
        || rx.md_header_line.is_match(raw_reply)
        || raw_reply.contains('|');
    let no_markdown = !case.check_no_markdown || !has_md;
    if !no_markdown {
        failure_codes.push("markdown_leak".to_string());
    }

    let no_url = !rx.url.is_match(raw_reply);
    if !no_url {
        failure_codes.push("url_leak".to_string());
    }

    let no_xml_tag = !rx.xml_tag.is_match(raw_reply);
    if !no_xml_tag {
        failure_codes.push("xml_tag_leak".to_string());
    }

    let directness_ok = !case.require_direct
        || (!rx.advisory_open.is_match(raw_reply) && !rx.terminal_claim.is_match(raw_reply));
    if !directness_ok {
        if rx.terminal_claim.is_match(raw_reply) {
            failure_codes.push("terminal_claim".to_string());
        } else {
            failure_codes.push("advisory_phrasing".to_string());
        }
    }

    let lower = raw_reply.to_lowercase();
    let has_required = case
        .must_contain_any
        .iter()
        .all(|group| group.iter().any(|needle| lower.contains(&needle.to_lowercase())));
    let has_forbidden_phrase = case
        .must_not_contain
        .iter()
        .any(|needle| lower.contains(&needle.to_lowercase()));
    let grounded_ok = has_required && !has_forbidden_phrase;
    if !grounded_ok {
        failure_codes.push("grounding_miss".to_string());
    }

    let no_error_loop = !raw_reply.trim().is_empty()
        && (terminated_reason == "completed" || terminated_reason == "ask_user");
    if !no_error_loop {
        failure_codes.push("error_loop_or_empty".to_string());
    }

    let word_count = raw_reply.split_whitespace().count();
    let conciseness_ok = word_count <= case.max_words;
    if !conciseness_ok {
        failure_codes.push("too_verbose".to_string());
    }

    let all_passed = failure_codes.is_empty();
    Mode1Grades {
        tool_expectation_ok,
        forbidden_tool_ok,
        parallel_batch_ok,
        no_raw_path,
        no_commit_sha,
        no_markdown,
        no_url,
        no_xml_tag,
        directness_ok,
        grounded_ok,
        no_error_loop,
        conciseness_ok,
        all_passed,
        failure_codes,
    }
}

/// Requires at least one decimal digit and one hex letter to avoid flagging ordinary words like "facade" or "deadbeef"-free prose.
fn has_commit_sha(text: &str, rx: &Regex) -> bool {
    rx.find_iter(text).any(|m| {
        let s = m.as_str();
        let has_digit = s.chars().any(|c| c.is_ascii_digit());
        let has_alpha = s.chars().any(|c| matches!(c, 'a'..='f'));
        has_digit && has_alpha
    })
}

fn normalize_words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn compute_wer(reference: &str, hypothesis: &str) -> (f32, f32) {
    let ref_words = normalize_words(reference);
    let hyp_words = normalize_words(hypothesis);
    if ref_words.is_empty() {
        return (if hyp_words.is_empty() { 0.0 } else { 1.0 }, 1.0);
    }
    let m = ref_words.len();
    let n = hyp_words.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(n + 1) {
        *cell = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(ref_words[i - 1] != hyp_words[j - 1]);
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    let wer = dp[m][n] as f32 / m as f32;
    let hyp_set: HashSet<&str> = hyp_words.iter().map(String::as_str).collect();
    let hits = ref_words
        .iter()
        .filter(|w| hyp_set.contains(w.as_str()))
        .count();
    let recall = hits as f32 / m as f32;
    (wer, recall)
}

fn signal_metrics(samples: &[f32]) -> (f32, f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    let mut clipped = 0usize;
    for &s in samples {
        let a = s.abs();
        peak = peak.max(a);
        if a >= 0.999 {
            clipped += 1;
        }
        sum_sq += (s as f64) * (s as f64);
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    let clipping_ratio = clipped as f32 / samples.len() as f32;
    (rms, peak, clipping_ratio)
}

fn run_mode2(
    reports: &mut [CaseReport],
    cases: &[EvalCase],
    tts_name: &str,
    audio_dir: &Path,
    regexes: &GradersRegex,
) -> Result<()> {
    create_dir_all(audio_dir)?;
    let models_dir = std::env::var("VOX_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dirs_home().join(".vox").join("models"));

    let tts: Box<dyn TtsProvider> = match tts_name {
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
    let stt = NemotronEngine::new(&models_dir.join(NEMOTRON_MODEL_DIR), 4)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    let mode2_ids: HashSet<&str> = cases
        .iter()
        .filter(|c| c.mode2)
        .map(|c| c.id.as_str())
        .collect();

    for (idx, report) in reports.iter_mut().enumerate() {
        if !mode2_ids.contains(report.id.as_str()) {
            continue;
        }
        let spoken = strip_link_targets_and_paths(&report.raw_reply);
        if spoken.trim().is_empty() {
            continue;
        }
        let turn_id = (idx + 1) as u32;
        let eval_buffer_samples = PLAYBACK_SAMPLE_RATE as usize * 90;
        let (prod, mut cons) = ringbuf::HeapRb::<f32>::new(eval_buffer_samples).split();
        let (event_tx, _event_rx) = mpsc::channel();
        let handles = PlaybackEngineHandles {
            cancel_flag: Arc::new(AtomicBool::new(false)),
            state_atomic: Arc::new(AtomicU32::new(0)),
            current_turn_id: Arc::new(AtomicU32::new(turn_id)),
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
        playback.begin_synthesis_turn(turn_id);

        let ctx = SynthesisContext {
            turn_id,
            cancel: Arc::new(AtomicBool::new(false)),
            playback: &playback,
            event_tx,
            telemetry_rtf: None,
        };

        let tts_t0 = Instant::now();
        tts.synthesize_chunk(&spoken, &ctx)?;
        let tts_ms = tts_t0.elapsed().as_millis() as u64;

        let mut samples = Vec::new();
        let mut scratch = [0.0f32; 4096];
        loop {
            let n = cons.pop_slice(&mut scratch);
            if n == 0 {
                break;
            }
            samples.extend_from_slice(&scratch[..n]);
        }
        let wav_path = audio_dir.join(format!("{}.wav", report.id));
        write_wav_f32(&wav_path, &samples, PLAYBACK_SAMPLE_RATE).map_err(|e| anyhow!(e))?;
        let wav_bytes = std::fs::metadata(&wav_path)?.len();
        let duration_s = samples.len() as f32 / PLAYBACK_SAMPLE_RATE as f32;
        let (rms, peak, clipping_ratio) = signal_metrics(&samples);
        let non_silent = rms > 0.005 && duration_s > 0.2;

        let mut resampler = AudioResampler::new(PLAYBACK_SAMPLE_RATE, SAMPLE_RATE, 1024)?;
        let mut audio_16k = Vec::new();
        resampler.process_f32_into(&samples, &mut audio_16k)?;

        let stt_t0 = Instant::now();
        let stt_transcript = stt.transcribe(&audio_16k)?;
        let stt_ms = stt_t0.elapsed().as_millis() as u64;

        let (wer, word_recall) = compute_wer(&spoken, &stt_transcript);
        let empty_stt = stt_transcript.trim().is_empty();
        let devanagari_leak = is_devanagari(&stt_transcript);
        let post_strip_clean = !regexes.unix_path.is_match(&spoken)
            && !regexes.url.is_match(&spoken)
            && !spoken.contains("```");

        report.mode2 = Some(Mode2Result {
            wav_path: wav_path.display().to_string(),
            wav_bytes,
            spoken_text: spoken,
            stt_transcript,
            duration_s,
            rms,
            peak,
            clipping_ratio,
            non_silent,
            tts_ms,
            stt_ms,
            wer,
            word_recall,
            empty_stt,
            devanagari_leak,
            post_strip_clean,
        });
    }

    Ok(())
}

fn build_summary(
    args: &Args,
    reports: &[CaseReport],
) -> RunSummary {
    let total = reports.len();
    let mut failure_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut cat_buckets: BTreeMap<String, Vec<&CaseReport>> = BTreeMap::new();
    let mut all_lat = Vec::with_capacity(total);
    let mut total_steps = 0usize;

    let mut tool_expectation_passed = 0usize;
    let mut forbidden_tool_passed = 0usize;
    let mut parallel_required = 0usize;
    let mut parallel_hit = 0usize;
    let mut no_raw_path_passed = 0usize;
    let mut no_commit_sha_passed = 0usize;
    let mut no_markdown_passed = 0usize;
    let mut no_url_passed = 0usize;
    let mut no_xml_tag_passed = 0usize;
    let mut directness_passed = 0usize;
    let mut grounded_passed = 0usize;
    let mut conciseness_passed = 0usize;
    let mut no_error_loop_passed = 0usize;
    let mut all_passed = 0usize;

    let mut mode2_wers = Vec::new();
    let mut mode2_recalls = Vec::new();
    let mut mode2_empty = 0usize;
    let mut mode2_dev = 0usize;
    let mut mode2_clipped = 0usize;
    let mut mode2_bytes = 0u64;

    for r in reports {
        cat_buckets.entry(r.category.clone()).or_default().push(r);
        all_lat.push(r.latency_ms);
        total_steps += r.steps;

        let g = &r.grades;
        if g.all_passed { all_passed += 1; }
        if g.tool_expectation_ok { tool_expectation_passed += 1; }
        if g.forbidden_tool_ok { forbidden_tool_passed += 1; }
        if r.category == "parallel_batch" {
            parallel_required += 1;
            if g.parallel_batch_ok { parallel_hit += 1; }
        }
        if g.no_raw_path { no_raw_path_passed += 1; }
        if g.no_commit_sha { no_commit_sha_passed += 1; }
        if g.no_markdown { no_markdown_passed += 1; }
        if g.no_url { no_url_passed += 1; }
        if g.no_xml_tag { no_xml_tag_passed += 1; }
        if g.directness_ok { directness_passed += 1; }
        if g.grounded_ok { grounded_passed += 1; }
        if g.conciseness_ok { conciseness_passed += 1; }
        if g.no_error_loop { no_error_loop_passed += 1; }
        for code in &g.failure_codes {
            *failure_counts.entry(code.clone()).or_insert(0) += 1;
        }

        if let Some(ref m2) = r.mode2 {
            mode2_wers.push(m2.wer);
            mode2_recalls.push(m2.word_recall);
            if m2.empty_stt { mode2_empty += 1; }
            if m2.devanagari_leak { mode2_dev += 1; }
            if m2.clipping_ratio > 0.001 { mode2_clipped += 1; }
            mode2_bytes += m2.wav_bytes;
        }
    }

    let mut by_category = BTreeMap::new();
    for (cat, items) in cat_buckets {
        let mut lats: Vec<u64> = items.iter().map(|r| r.latency_ms).collect();
        let p50_ms = percentile_u64(&mut lats, 0.50);
        let p95_ms = percentile_u64(&mut lats, 0.95);
        by_category.insert(
            cat.clone(),
            CategorySummary {
                total: items.len(),
                all_passed: items.iter().filter(|r| r.grades.all_passed).count(),
                tool_ok: items
                    .iter()
                    .filter(|r| r.grades.tool_expectation_ok && r.grades.forbidden_tool_ok)
                    .count(),
                speakable_ok: items
                    .iter()
                    .filter(|r| {
                        r.grades.no_raw_path
                            && r.grades.no_commit_sha
                            && r.grades.no_markdown
                            && r.grades.no_url
                            && r.grades.no_xml_tag
                    })
                    .count(),
                direct_ok: items.iter().filter(|r| r.grades.directness_ok).count(),
                grounded_ok: items.iter().filter(|r| r.grades.grounded_ok).count(),
                parallel_required: items
                    .iter()
                    .filter(|r| r.category == "parallel_batch")
                    .count(),
                parallel_hit: items
                    .iter()
                    .filter(|r| r.category == "parallel_batch" && r.grades.parallel_batch_ok)
                    .count(),
                concise_ok: items.iter().filter(|r| r.grades.conciseness_ok).count(),
                p50_ms,
                p95_ms,
            },
        );
    }

    let p50_ms = percentile_u64(&mut all_lat, 0.50);
    let p95_ms = percentile_u64(&mut all_lat, 0.95);
    let mode2_count = mode2_wers.len();
    let mode2_mean_wer = if mode2_count > 0 {
        Some(mode2_wers.iter().sum::<f32>() / mode2_count as f32)
    } else {
        None
    };
    let mode2_mean_word_recall = if mode2_count > 0 {
        Some(mode2_recalls.iter().sum::<f32>() / mode2_count as f32)
    } else {
        None
    };

    RunSummary {
        label: args.label.clone(),
        llm_model: args.llm_model.clone(),
        llm_url: args.llm_url.clone(),
        tts_engine: args.tts.clone(),
        total_cases: total,
        all_passed,
        tool_expectation_passed,
        forbidden_tool_passed,
        parallel_required,
        parallel_hit,
        no_raw_path_passed,
        no_commit_sha_passed,
        no_markdown_passed,
        no_url_passed,
        no_xml_tag_passed,
        directness_passed,
        grounded_passed,
        conciseness_passed,
        no_error_loop_passed,
        avg_steps: if total > 0 {
            total_steps as f32 / total as f32
        } else {
            0.0
        },
        p50_ms,
        p95_ms,
        failure_counts,
        by_category,
        mode2_count,
        mode2_mean_wer,
        mode2_mean_word_recall,
        mode2_empty_stt: mode2_empty,
        mode2_devanagari_leak: mode2_dev,
        mode2_clipped_clips: mode2_clipped,
        mode2_total_audio_bytes: mode2_bytes,
    }
}

fn render_markdown(report: &FullReport) -> String {
    let s = &report.summary;
    let mut md = String::new();
    md.push_str(&format!("# Voice Golden Eval — `{}`\n\n", s.label));
    md.push_str(&format!(
        "- Model: `{}` (`{}`)\n- TTS: `{}` / STT round-trip: `nemotron-3.5`\n- Cases: `{}` | All-checks pass: `{}/{}` ({:.1}%)\n- Latency: P50 `{} ms` | P95 `{} ms` | Avg steps `{:.2}`\n\n",
        s.llm_model,
        s.llm_url,
        s.tts_engine,
        s.total_cases,
        s.all_passed,
        s.total_cases,
        if s.total_cases > 0 { 100.0 * s.all_passed as f32 / s.total_cases as f32 } else { 0.0 },
        s.p50_ms,
        s.p95_ms,
        s.avg_steps,
    ));

    md.push_str("## Mode 1 — Pillar Scores\n\n");
    md.push_str("| Pillar | Pass | Rate |\n| :--- | ---: | ---: |\n");
    let rows = [
        ("Tool expectation", s.tool_expectation_passed, s.total_cases),
        ("Forbidden tool clean", s.forbidden_tool_passed, s.total_cases),
        ("Parallel batching (required)", s.parallel_hit, s.parallel_required),
        ("No raw path", s.no_raw_path_passed, s.total_cases),
        ("No commit SHA", s.no_commit_sha_passed, s.total_cases),
        ("No markdown/lists/tables", s.no_markdown_passed, s.total_cases),
        ("No raw URL", s.no_url_passed, s.total_cases),
        ("No XML tags", s.no_xml_tag_passed, s.total_cases),
        ("Directness (no meta/terminal)", s.directness_passed, s.total_cases),
        ("Grounded / honest", s.grounded_passed, s.total_cases),
        ("Conciseness ceiling", s.conciseness_passed, s.total_cases),
        ("No error loop / empty", s.no_error_loop_passed, s.total_cases),
    ];
    for (name, p, t) in rows {
        let pct = if t > 0 { 100.0 * p as f32 / t as f32 } else { 0.0 };
        md.push_str(&format!("| {} | {}/{} | {:.1}% |\n", name, p, t, pct));
    }

    md.push_str("\n## Mode 1 — By Category\n\n");
    md.push_str("| Category | All Pass | Tool OK | Speakable | Direct | Grounded | Parallel | Concise | P50 ms | P95 ms |\n");
    md.push_str("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for (cat, c) in &s.by_category {
        let par_cell = if c.parallel_required > 0 {
            format!("{}/{}", c.parallel_hit, c.parallel_required)
        } else {
            "—".to_string()
        };
        md.push_str(&format!(
            "| {} | {}/{} | {}/{} | {}/{} | {}/{} | {}/{} | {} | {}/{} | {} | {} |\n",
            cat,
            c.all_passed, c.total,
            c.tool_ok, c.total,
            c.speakable_ok, c.total,
            c.direct_ok, c.total,
            c.grounded_ok, c.total,
            par_cell,
            c.concise_ok, c.total,
            c.p50_ms, c.p95_ms
        ));
    }

    md.push_str("\n## Failure Distribution\n\n");
    if s.failure_counts.is_empty() {
        md.push_str("None — zero deterministic failures.\n");
    } else {
        md.push_str("| Failure Code | Count |\n| :--- | ---: |\n");
        for (code, count) in &s.failure_counts {
            md.push_str(&format!("| `{}` | {} |\n", code, count));
        }
    }

    if s.mode2_count > 0 {
        md.push_str("\n## Mode 2 — TTS Audio & Nemotron STT Round-Trip (Deterministic)\n\n");
        md.push_str(&format!(
            "- Clips: `{}` | Total WAV size: `{:.2} MB`\n- Mean WER: `{:.3}` | Mean word recall: `{:.3}`\n- Empty STT: `{}` | Devanagari leaks: `{}` | Clipped clips: `{}`\n- **Naturalness/prosody caveat:** Not human-listened in this automated run.\n\n",
            s.mode2_count,
            s.mode2_total_audio_bytes as f32 / (1024.0 * 1024.0),
            s.mode2_mean_wer.unwrap_or(0.0),
            s.mode2_mean_word_recall.unwrap_or(0.0),
            s.mode2_empty_stt,
            s.mode2_devanagari_leak,
            s.mode2_clipped_clips,
        ));
        md.push_str("| Case | Dur s | RMS | Peak | Clip | TTS ms | STT ms | WER | Recall | Dev? | Empty? |\n");
        md.push_str("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |\n");
        for r in &report.cases {
            if let Some(ref m2) = r.mode2 {
                md.push_str(&format!(
                    "| {} | {:.2} | {:.4} | {:.4} | {:.4} | {} | {} | {:.3} | {:.3} | {} | {} |\n",
                    r.id,
                    m2.duration_s,
                    m2.rms,
                    m2.peak,
                    m2.clipping_ratio,
                    m2.tts_ms,
                    m2.stt_ms,
                    m2.wer,
                    m2.word_recall,
                    if m2.devanagari_leak { "YES" } else { "no" },
                    if m2.empty_stt { "YES" } else { "no" },
                ));
            }
        }
    }

    md.push_str("\n## Failing Cases (Mode 1)\n\n");
    let mut any_fail = false;
    for r in &report.cases {
        if r.grades.all_passed {
            continue;
        }
        any_fail = true;
        let tools_str: Vec<String> = r
            .tool_calls
            .iter()
            .map(|c| format!("{}@s{}(b={})", c.name, c.step, c.batch_size))
            .collect();
        md.push_str(&format!(
            "### `{}` ({}) — failures: `{}`\n- Tools: `{}` | Steps: `{}` | Max batch: `{}` | Words: `{}` | {} ms\n- Reply: `{}`\n\n",
            r.id,
            r.category,
            r.grades.failure_codes.join(", "),
            if tools_str.is_empty() { "none".to_string() } else { tools_str.join(", ") },
            r.steps,
            r.max_batch_size,
            r.word_count,
            r.latency_ms,
            r.raw_reply.replace('\n', " \\n "),
        ));
    }
    if !any_fail {
        md.push_str("All cases passed every deterministic check.\n");
    }

    md
}

fn main() -> Result<()> {
    let args = Args::parse();
    let cases = load_dataset(&args.dataset)?;
    if cases.is_empty() {
        return Err(anyhow!("Dataset {:?} is empty", args.dataset));
    }
    let regexes = GradersRegex::new()?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()?;

    let mut reports = Vec::with_capacity(cases.len());
    for (idx, case) in cases.iter().enumerate() {
        eprint!(
            "[{:02}/{:02}] {:<26} ",
            idx + 1,
            cases.len(),
            case.id
        );
        let report = run_case_mode1(
            case,
            &client,
            &args.llm_url,
            &args.llm_model,
            args.max_steps,
            &args.workspace_root,
            &regexes,
        )?;
        let status = if report.grades.all_passed {
            "PASS".to_string()
        } else {
            format!("FAIL({})", report.grades.failure_codes.join(","))
        };
        eprintln!(
            "{} [{}ms, steps={}, max_batch={}]",
            status, report.latency_ms, report.steps, report.max_batch_size
        );
        reports.push(report);
    }

    if args.mode == "2" || args.mode == "both" {
        eprintln!("Running Mode 2 TTS ({}) + Nemotron STT round-trip...", args.tts);
        run_mode2(&mut reports, &cases, &args.tts, &args.audio_dir, &regexes)?;
    }

    let summary = build_summary(&args, &reports);
    let full = FullReport {
        summary,
        cases: reports,
    };

    create_dir_all(&args.out_dir)?;
    let json_path = args.out_dir.join(format!("{}.json", args.label));
    let md_path = args.out_dir.join(format!("{}.md", args.label));
    write(&json_path, serde_json::to_string_pretty(&full)?)?;
    write(&md_path, render_markdown(&full))?;

    println!("Wrote {} and {}", json_path.display(), md_path.display());
    println!(
        "Summary [{}]: {}/{} all-pass | parallel={}/{} | direct={}/{} | grounded={}/{} | no_path={}/{} | no_sha={}/{} | no_md={}/{} | p50={}ms p95={}ms",
        full.summary.label,
        full.summary.all_passed,
        full.summary.total_cases,
        full.summary.parallel_hit,
        full.summary.parallel_required,
        full.summary.directness_passed,
        full.summary.total_cases,
        full.summary.grounded_passed,
        full.summary.total_cases,
        full.summary.no_raw_path_passed,
        full.summary.total_cases,
        full.summary.no_commit_sha_passed,
        full.summary.total_cases,
        full.summary.no_markdown_passed,
        full.summary.total_cases,
        full.summary.p50_ms,
        full.summary.p95_ms,
    );
    Ok(())
}
