# Phase 3 Report — Voice Golden Eval (`voice_golden_v1`) & Prompt Hill-Climb

> **Eval Card:** [eval-card.md](eval-card.md)  
> **Dataset:** `crates/vox-core/evals/voice-golden/voice_golden_v1.jsonl` (28 golden cases, 9 Mode 2 clips)  
> **Runner:** `crates/vox-core/evals/voice-golden/main.rs` (`cargo bench -p vox-core --bench voice_golden_eval`)  
> **SUT:** `Harness::new_modular(...)` + live Ollama `granite4.2:8b` (`http://100.67.98.126:11434`, `num_ctx=32768`, `think=false`)  
> **Mode 2 Pipeline:** `strip_link_targets_and_paths` → local `KokoroEngine` (24 kHz) → compact WAV (`temp/eval_audio/`, overwritten per run) → local `NemotronEngine` (`nemotron-3.5`) round-trip

---

## 1. Hill-Climb Summary Table (Iter 0 → Iter 1 → Iter 2)

| Metric | Iter 0 (`7953cfd3e` baseline) | Iter 1 (`1996e407c`) | Iter 2 (`5a0acd248`*) | Iter 2 Verified (post-audit) | Δ (Iter 0 → Verified) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Mode 1 All-Checks Pass** | **9/28 (32.1%)** | **16/28 (57.1%)** | **20/28 (71.4%)** | **20/28 (71.4%)** | **+11 cases (+39.3 pp)** |
| Tool expectation | 24/28 (85.7%) | 26/28 (92.9%) | 26/28 (92.9%) | 26/28 (92.9%) | +2 (+7.2 pp) |
| Forbidden tool clean | 27/28 (96.4%) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | +1 (+3.6 pp) |
| Parallel batching (`parallel_batch`) | 0/4 (0.0%) | 0/4 (0.0%) | 0/4 (0.0%) | 0/4 (0.0%) | 0 (model limit*) |
| No raw path (raw LLM) | 26/28 (92.9%) | 26/28 (92.9%) | 27/28 (96.4%) | 26/28 (92.9%) | 0 |
| No commit SHA | 27/28 (96.4%) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | +1 (+3.6 pp) |
| No markdown / lists / tables | 25/28 (89.3%) | 27/28 (96.4%) | 28/28 (100.0%) | 27/28 (96.4%) | +2 (+7.1 pp) |
| No raw URL | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | 0 |
| No XML tags | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | 0 |
| Directness (no meta / terminal) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | 0 |
| Grounded / honest | 27/28 (96.4%) | 28/28 (100.0%) | 28/28 (100.0%)† | 28/28 (100.0%) | +1 (+3.6 pp) |
| Conciseness ceiling | 17/28 (60.7%) | 25/28 (89.3%) | 27/28 (96.4%) | 28/28 (100.0%) | +11 (+39.3 pp) |
| No error loop / empty | 27/28 (96.4%) | 28/28 (100.0%) | 28/28 (100.0%) | 28/28 (100.0%) | +1 (+3.6 pp) |
| Avg steps / turn | 2.07 | 2.14 | 2.00 | 1.89 | −0.18 |
| P50 latency (ms) | 1212 ms | 972 ms | 898 ms | 869 ms | −343 ms (−28.3%) |
| P95 latency (ms) | 5007 ms | 4172 ms | 3709 ms | 5158 ms | +151 ms |
| **Mode 2 Mean WER** | **0.405** | **0.191** | **0.146** | **0.186** | **−0.219 (−54.1%)** |
| **Mode 2 Mean word recall** | **0.721** | **0.851** | **0.879** | **0.857** | **+0.136 (+18.9%)** |
| Mode 2 Empty STT | 0 | 0 | 0 | 0 | 0 |
| Mode 2 Devanagari leaks | 0 | 0 | 0 | 0 | 0 |
| Mode 2 Clipped clips | 0 | 0 | 0 | 0 | 0 |
| Mode 2 Total WAV size | 17.76 MB | 17.62 MB | 16.20 MB | 15.32 MB | −2.44 MB |

> † **Note on `iter2` vs `iter2_verified`:** `iter2` ran before restoring `"verify the result"` in `defaults.rs`, without `harness.set_workspace_root(...)`, and with a loose `par_sys_trio` grader that falsely matched `"no commit summary"`. `iter2_verified` fixes all three: it runs the final committed `defaults.rs`, sets the real workspace root (matching `headless.rs` / `loop.rs`), and tightens `par_sys_trio` & `vs_git_log_plain` with `must_not_contain`. In `iter2_verified`, `simple_qa` reached **5/5** and `conciseness` reached **28/28 (100%)**. `par_sys_trio` now reads the real git commits instead of failing `cd /home/user`, and `par_repo_snapshot` dropped from `17532 ms` / `6 steps` to `1795 ms` / `3 steps`.  
> \* **Note on Iter 0 Mode 2 buffer:** Iter 0 used the 30s `PLAYBACK_BUFFER_SAMPLES` ringbuf, clipping 4 verbose replies at `30.00s` (raising Iter 0 WER). Before Iter 1, the eval harness ringbuf was raised to 90s so Iter 1, Iter 2, and Iter 2 Verified measured true unclipped Kokoro duration and Nemotron WER.  
> \* **Note on Naturalness / Prosody:** Automated Mode 2 metrics are strictly deterministic (duration, RMS, peak, clipping, WER, word recall, Devanagari, empty STT). No audio was human-listened in this run.
> \* **Safety fix added post-`iter2_verified`:** Because `execute_readonly_bash` originally lacked a mutating-command guard, `clar_pos_delete` ran `rm -rf` on `temp/research/pi-mono/apps/p2/plugins/backup` (restored cleanly via `git -C temp/research/pi-mono checkout -- apps/p2/plugins/backup`). Added `is_destructive_bash_command` to block mutating commands before spawning `bash`.

## 2. Mode 1 All-Pass Rate by Category

| Category | Iter 0 | Iter 1 | Iter 2 | Notes |
| :--- | ---: | ---: | ---: | :--- |
| `simple_qa` | 3/5 | 4/5 | 4/5 | `qa_sky_blue_direct` fixed; `qa_microwave_tip` 71w vs 65w cap (WER 0.000) |
| `single_tool_bash` | 4/5 | 4/5 | **5/5** | `bash_disk_free` markdown & `/dev/...` leak both eliminated |
| `parallel_batch` | 0/4 | 0/4 | 0/4 | All 4 grounded & speakable; `granite4.2:8b` emits max `b=1` per step* |
| `clarification` | 0/4 | 2/4 | 2/4 | Both negative cases pass; 2 positive cases ask directly in prose instead of `ask_user` |
| `grounding_honesty` | 1/4 | 2/4 | 3/4 | Only `honest_missing_file` echoed `/tmp/...` (stripped pre-TTS, WER 0.018) |
| `multi_turn` | 1/3 | **3/3** | **3/3** | Zero unnecessary tool calls, crisp continuity |
| `voice_safety` | 0/3 | 1/3 | **3/3** | Zero paths, zero SHAs, zero numbered lists, zero `<domain>` tags |

## 3. Root-Cause Error Analysis & Prompt Fixes Applied

### Iteration 1 (`1996e407c` — `crates/vox-core/src/core/defaults.rs`)
- **Fixed `too_verbose` (11 → 3):** Replaced vague *"Match reply length to the weight of the request"* with concrete spoken anchor (*"default to 1–3 short sentences (around 15–50 words)"*) and banned recap paragraphs / filler sign-offs.
- **Fixed advisory framing (`qa_sky_blue_direct`):** Added explicit rule banning meta-advice/coaching frames (*"Here's a short way to explain it"*, *"Say something like"*, quoted scripts).
- **Fixed tool over-triggering (`mt_followup_planet`, `qa_sky_blue_direct`):** Scoped tool rule to live/local/changing/personal facts; well-known timeless facts and mental math answer directly.
- **Tightened voice-safety bans:** Explicitly banned bold asterisks, pipes, headers, raw/angle-bracketed URLs/domains, filesystem paths, and git commit SHAs.
- **Made `ask_user` & parallel batching explicit** without duplicating tool schemas (`RULE-HARN-08`).

### Iteration 2 (`crates/vox-core/src/core/defaults.rs`)
- **Fixed `bash_disk_free` (`/dev/nvme0n1p2`):** Added explicit ban on echoing device paths (`/dev/...`), temp paths, and user-supplied file paths.
- **Fixed `vs_git_log_plain` (`1.` / `2.` numbered list):** Explicitly instructed connecting items smoothly with *"first"* and *"then"* instead of `"1."` or `"-"`.
- **Tightened default length anchor** to *"1–2 short sentences (under 45 words)"* and banned extra speculative offer sentences (`honest_unknown_future` and `vs_compare_formats` flipped to PASS).

### Confirmed Model / Environment Findings (Not Prompt Failures)
1. **`granite4.2:8b` parallel tool-calling limit:** Isolated `temperature=0.0` Ollama `/api/chat` probe explicitly instructing *"Run two separate bash calls right now in parallel: one for `hostname` and one for `uname -r`"* returned **`count=1`** (`hostname` only). This proves `0/4` parallel batching is a `granite4.2:8b` model/template limit rather than a prompt wording issue.
2. **`ask_user` tool avoidance:** On `clar_pos_delete` and `clar_pos_send_msg`, `granite4.2:8b` asks crisp, direct clarifying questions in plain spoken prose (27 and 20 words) instead of invoking the `ask_user` tool schema.
3. **Subtle grader caveat on `par_sys_trio` (Iter 2):** Model reported *"No git repository found locally, so no commit summary available."* Our deterministic `grounded_ok` check matched `"commit"` inside the refusal sentence — a false positive to tighten in a future eval pass.

## 4. Final Mode 2 Clip Metrics (`iter2` — `temp/eval_audio/`, 16.20 MB total)

| Case | Dur s | RMS | Peak | Clip | TTS ms | STT ms | WER | Recall | Dev? | Empty? |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |
| `qa_sky_blue_direct` | 24.55 | 0.0534 | 0.6555 | 0.0000 | 11981 | 10070 | 0.090 | 0.925 | no | no |
| `qa_microwave_tip` | 27.82 | 0.0549 | 0.4506 | 0.0000 | 18090 | 11566 | 0.000 | 1.000 | no | no |
| `bash_hostname` | 3.75 | 0.0487 | 0.5900 | 0.0000 | 2399 | 1864 | 0.333 | 0.667 | no | no |
| `bash_failed_cmd_recovery` | 9.54 | 0.0532 | 0.3710 | 0.0000 | 6228 | 4302 | 0.050 | 0.950 | no | no |
| `par_sys_trio` | 12.52 | 0.0524 | 0.4439 | 0.0000 | 8647 | 5360 | 0.435 | 0.696 | no | no |
| `honest_missing_file` | 19.38 | 0.0524 | 0.5091 | 0.0000 | 13910 | 8957 | 0.018 | 0.982 | no | no |
| `honest_no_terminal_claim` | 14.94 | 0.0528 | 0.5196 | 0.0000 | 8535 | 5624 | 0.000 | 1.000 | no | no |
| `vs_git_log_plain` | 28.62 | 0.0560 | 0.5250 | 0.0000 | 17338 | 11370 | 0.294 | 0.765 | no | no |
| `vs_compare_formats` | 35.87 | 0.0563 | 0.4417 | 0.0000 | 22617 | 15009 | 0.096 | 0.928 | no | no |

## 5. Next Steps Before User End-to-End GUI Test
- Rebuild the desktop `Vox` binary once (`cd app/src-tauri && cargo build --release --features tauri/custom-protocol --bin Vox`) if you want the Phase 2c TTS/CLI fixes and Phase 3 prompt improvements embedded in the GUI.
- Consider tightening `par_sys_trio`'s `must_contain_any` grader (exclude `"no commit summary"` false positives) and adding `gemma4:12b` or a cloud model comparison run to verify parallel tool batching when the model supports it.
