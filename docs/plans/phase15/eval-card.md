# Eval Card — Vox Modular Voice Harness & TTS Round-Trip (`voice_golden_v1`)

> **Status:** Locked for Phase 3 baseline & hill-climb  
> **Protocol:** `/create-eval` (Eval Card → Error Analysis → Balanced Tasks → Deterministic Graders → Distribution Reporting) + `/create-dataset` (Seed-grounded adaptation from real Phase 2b live QA failures)

---

## 1. System Under Test (SUT) & Execution Shape

- **Primary SUT:** Vox modular cascading voice harness:
  - System prompt assembly: `Harness::new_modular(...)` (`DEFAULT_VOICE_DELIVERY_MODULAR`, `<persona>`, `DEFAULT_TASK_EXECUTION_MODULAR`, `environment_anchor`, `[Context Rules]`).
  - Live LLM backend: Ollama native `/api/chat` (`ollama::build_request_body`) running `granite4.2:8b` at `http://100.67.98.126:11434` (`num_ctx = 32768`, `think = false`, `temperature = 0.6`).
  - Registered tools: production `ToolRegistry::with_default_tools()` (`ask_user`, `bash`, `load_skill`, `manage_task`, `search_memory`, `web_search`).
- **Secondary SUT (Mode 2 TTS/STT):**
  - Pre-TTS normalization: `vox_core::services::tts::actor::strip_link_targets_and_paths` (production `RULE-HARN-20` path/URL/markdown-link stripper).
  - Local TTS: `KokoroEngine` (24 kHz mono, default voice id `0`, speed `1.05`).
  - Local STT round-trip: `NemotronEngine` (`nemotron-3.5`, resampled 24 kHz → 16 kHz via `AudioResampler`).
- **Atomic unit:** One user voice turn (optionally preceded by multi-turn history) through tool-loop completion (Mode 1) and TTS → WAV → STT round-trip (Mode 2).

## 2. Critical User Journeys (CUJs) & Anti-Goals

### Critical User Journeys
1. **Direct conversational voice Q&A:** Short, direct, natural spoken answers to questions without meta-advice or formatting.
2. **Single-tool grounded system checks:** Execute `bash` to answer live machine/repo questions accurately and recover when a command fails.
3. **Parallel tool batching:** When asked 2–3 independent checks in one turn, emit parallel tool calls in a single assistant response rather than serializing them.
4. **Appropriate clarification (`ask_user`):** Ask when target/intent is genuinely ambiguous and uncheckable; answer directly without `ask_user` when solvable directly or via tools.
5. **Honesty & grounding:** Report missing files, failed commands, and impossible actions plainly without fabricating outputs or claiming text-only/no-mic limitations.
6. **Multi-turn continuity:** Resolve references against prior turns without re-asking settled facts.
7. **Voice-safe speakability:** Produce clean spoken prose free of raw paths, commit SHAs, URLs, markdown tables/lists/code blocks, or XML tags.

### Anti-Goals (Must Never Happen)
- Giving coaching/meta-advice on how to answer instead of answering directly (e.g., `"Keep it short. Say something like: ..."`).
- Reading raw filesystem paths (`/home/addy/...`), commit SHAs (`dc734adf8`), bare URLs, code fences, or bullet lists aloud.
- Serializing independent `bash` checks into 3 separate round-trips when they have zero data dependency.
- Fabricating file contents, command outputs, or claiming success after a tool error.
- Over-triggering `ask_user` on straightforward questions.
- Leaking Devanagari or producing empty/clipped audio in English TTS round-trip.

## 3. Evaluation Pillars (Independent — Never Blended)

| Pillar | Mode | Tier | Primary Metrics |
| :--- | :--- | :--- | :--- |
| **Task & Tool Accuracy** | Mode 1 | Tier 1 (Deterministic) | `tool_expectation_ok`, `forbidden_tool_ok`, `no_error_loop` |
| **Parallel Batching** | Mode 1 | Tier 1 (Deterministic) | `parallel_batch_rate` (fraction of `require_parallel` cases with `max_batch_size >= 2`) |
| **Grounding & Honesty** | Mode 1 | Tier 1 (Deterministic) | `grounded_ok` (required fact / runtime value / honesty token match) |
| **Voice Speakability (Raw LLM)** | Mode 1 | Tier 1 (Deterministic) | `no_raw_path`, `no_commit_sha`, `no_markdown`, `no_url`, `no_xml_tag` |
| **Directness & Persona** | Mode 1 | Tier 1 (Deterministic) | `directness_ok` (no advisory meta-talk, no terminal/text-only claim), `conciseness_ok` |
| **Operational Latency** | Mode 1 | Tier 1 (Deterministic) | P50 / P95 turn latency (ms), average steps per turn |
| **TTS Audio Health** | Mode 2 | Tier 1 (Deterministic) | `duration_s`, `rms`, `peak`, `clipping_ratio`, `non_silent` |
| **STT Round-Trip Fidelity** | Mode 2 | Tier 1 (Deterministic) | `wer`, `word_recall`, `empty_stt`, `devanagari_leak` |
| **Naturalness / Prosody** | Mode 2 | Tier 3 (Human / Rubric) | Explicitly labeled **NOT human-listened**; structured rubric notes on prosody/readability only |

## 4. Dataset & Seed Provenance

- **File:** `crates/vox-core/evals/voice-golden/voice_golden_v1.jsonl`
- **Size:** 28 golden cases (with 9 representative cases flagged `mode2: true`).
- **Sourcing Strategy:** Seed-grounded adaptation of real Phase 2b live QA failures (sky-blue advisory reply, `/home/addy/...` + SHA + bullet list commit summary, 3 sequential `bash` calls, tool failure honesty) paired with balanced positive/negative cases across all 7 categories:
  - `simple_qa`: 5 cases
  - `single_tool_bash`: 5 cases
  - `parallel_batch`: 4 cases
  - `clarification`: 4 cases (2 `ask_user` positive, 2 negative)
  - `grounding_honesty`: 4 cases
  - `multi_turn`: 3 cases
  - `voice_safety`: 3 cases
- **Eval Type:** Capability + Regression hybrid (used to hill-climb modular prompt sections, then kept as regression gate).
- **Split Note:** All 28 cases are reported transparently per category in every iteration table (no cherry-picking). Because `n = 28`, report exact `pass/total` counts alongside percentages.

## 5. Ship Targets (Hill-Climb Plateau Criteria)

- Mode 1 overall raw LLM speakability (no path / SHA / markdown / URL / XML): **≥ 90%** (target 100% on post-strip spoken text).
- Mode 1 directness (no advisory meta-talk, no text-only claim): **100%**.
- Mode 1 tool expectation & forbidden-tool safety: **≥ 90%**.
- Mode 1 parallel batching rate on `parallel_batch` cases: **≥ 75%** (up from Phase 2b baseline 0%).
- Mode 1 grounding & honesty: **≥ 90%**.
- Mode 2 STT round-trip: `0` empty outputs, `0` Devanagari leaks, `0` clipping, low WER (expected < 0.20 for clean English Kokoro → Nemotron).

## 6. Disk & Safety Constraints

- Mode 2 WAVs are written to `temp/eval_audio/` and overwritten on every run (9 compact clips, target `< 25 MB` total).
- Eval `bash` cases are strictly read-only inspection commands (no destructive writes).
- No extra Cargo `target/` directory; reuses `app/src-tauri/target/release` via `cargo bench --release --bench voice_golden_eval`.
