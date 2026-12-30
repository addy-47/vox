# Phase 15.5 Retro — Why Voice, Harness, Test, and UI Failures Escaped

**Date:** 2026-12-30  
**Scope:** Retrospective on confirmed Phase 1 RCA failures across voice pipeline, LLM/harness, tests, and UI — plus highest-leverage environment upgrades applied **before** Phase 2 production fixes begin.  
**Constraint:** Zero production code (`crates/vox-core/src/`, `app/src/`, `app/src-tauri/src/`) modified in this phase.

---

## 1. Evidence & Verification Status

| Source | Status |
| :--- | :--- |
| `crates/vox-core/src/services/audio/device.rs:202,321-342` | **Confirmed** — input uses bare `default_input_config()`, output negotiates `48000 Hz` |
| `crates/vox-core/src/services/tts/voice.rs:368` | **Confirmed** — second bare `default_input_config()` site discovered during retro scan |
| `crates/vox-core/src/services/stt/providers/nemotron.rs:185-189` | **Confirmed** — drops active online stream when `fed_samples != audio.len()` |
| `crates/vox-core/src/services/translit.rs:365,425,506-509` | **Confirmed** — `is_consistent_devanagari` gates transliteration purely on script consistency |
| `crates/vox-core/src/services/audio/aec.rs:41,199,214` | **Confirmed** — `delay_median_ms` wired from `sonora` stats that never populate it |
| `crates/vox-core/src/core/defaults.rs:88-107` | **Confirmed** — `DEFAULT_SYSTEM_PROMPT_MODULAR` holds all grounding/tool rules; line 102 bans fillers |
| `app/src/main.tsx:51`, `OrbitField.tsx:121-125`, `orbitFieldEngine.ts:525-526` | **Confirmed** — `StrictMode` double-mount + `loseContext()` on caller-owned `<canvas>` kills Mount 2 |
| `app/src/pages/Home.tsx:466-470`, `orbitFieldEngine.ts:62` | **Confirmed** — static ring shown when `!isEngaged && !isSearchMode` |
| `app/src/shared/lib/glUtils.ts:12,21` | **Confirmed** — disposable offscreen probe canvas (safe under StrictMode; omits `!gl.isContextLost()` check before `loseContext()`) |
| `app/src/shared/components/home/AdvancedOrb.tsx:850,860,1115` & `useMemoryGraphScene.ts:756,767,1085` | **Confirmed** — allocate fresh `THREE.WebGLRenderer` canvas per mount without `{ canvas: ... }` (safe under StrictMode) |
| `docs/specs/design-spec.md:153,478-479`, `Drawer.tsx:275,292` & `app/src/index.css:873-883` | **Confirmed** — commit `98df759bb` disabled blur globally in §2, leaving §12.2 contradicting it; backdrop uses `bg-[rgb(var(--background))]/75`, sheet uses `bg-[rgb(var(--card))]/96`; ~15 components still carry dead `backdrop-blur-*` utilities |
| `docs/specs/harness-spec.md:107` (`RULE-HARN-04A`) & `docs/specs/providers-spec.md:120` | **Confirmed** — specs currently **mandate** `ReasoningMode::Enabled` + auto-max `context_window` (`options.num_ctx`) + auto-max `max_output_tokens` (floor `8192`) |
| `docs/specs/storage-spec.md:171` | **Confirmed** — defines `config/agent.jsonc` as storing `modular_prompt` / `realtime_prompt` (full prompt replacement, next-turn hot reload) |
| `docs/specs/events-spec.md:111,234` | **Confirmed** — `Sleeping -> Ready` says re-warm *before* `Ready`, while `SessionStart` says mounts session, warms models, transitions to `Ready` without explicitly gating on STT load completion |
| `app/scripts/lint-arch.mjs` Invariant 4 vs `66049862d` | **Confirmed** — T5 removed `transform-gpu`/`will-change-transform` from `Drawer.tsx` without running `pnpm lint:arch`; Invariant 4 has been red since `66049862d` |
| `scripts/test.sh:32-39`, `app/src-tauri/tests/tier-default.txt`, `scripts/live_drive.sh` | **Confirmed** — blank `mktemp -d` `VOX_HOME`, `e2e_voice_pipeline_test` outside default tier (needs models), `live_drive.sh` unwired from `scripts/test.sh` |
| `vox.log.2026-12-30`, `~/.vox/config/*`, Turso `1798468106040`, remote Ollama `/api/show`, `app/dist/` timestamps | **Reported by Phase 1 RCA** (not re-queried outside repo during this retro) |

---

## 2. Root Systemic Gaps Matrix

| Failure Class | Symptom(s) | Systemic Root Gap (Why It Escaped) | Environment Upgrade Applied |
| :--- | :--- | :--- | :--- |
| **Rule Actively Prescribed the Bug** | `orbitFieldEngine.ts:525-526` calls `loseContext()` on React-owned `<canvas>`, breaking `React.StrictMode` Mount 2 and falling back to a static ring. | `.agents/rules/frontend-style-guide.md §4.6` and `.agents/rules/frontend-engineer.md:30` mandated `forceContextLoss()` unconditionally without distinguishing disposable canvases from reused React `<canvas>` refs; `lint-arch.mjs` Invariant 3 even counted `forceContextLoss()` as a pass signal. | Rewrote `frontend-style-guide.md §4.6` and `frontend-engineer.md:30`; added **Invariant 38** to `app/scripts/lint-arch.mjs` with stale-detecting `PENDING_PHASE2_WEBGL_FIX` allowlist. |
| **Spec Self-Contradiction Drift** | `design-spec.md:153` disabled blur globally while `§12.2` (`:478-479`) still mandated `backdrop-blur-[2px]` / `backdrop-blur-sm`. | Commit `98df759bb` patched §2 without cross-checking §12.2, and no automated check guarded spec internal consistency. | Aligned `docs/specs/design-spec.md §12.2` with §2; added **Invariant 39** to `app/scripts/lint-arch.mjs` banning `backdrop-blur-*` mandates in §12.2. |
| **Asymmetric Hardware Config Guard** | `device.rs:202` (and `voice.rs:368`) call bare `default_input_config()`, mismatching 44.1 kHz input vs 48 kHz output even on ALSA `"pipewire"`. | Output stream negotiation (`device.rs:321-342`) was fixed once as a local patch; no static rule prohibited bare `.default_input_config()` elsewhere. | Added **Check 14 (`RULE-AUDIO-01`)** to `scripts/lint-arch.sh` with stale-detecting `PENDING_PHASE2_INPUT_CONFIG` allowlist; codified rule in `backend-style-guide.md §7`. |
| **Diagnostic Blindness at Stage Boundaries** | 6 empty transcripts (`""`), `Idle → Ready` 5.5s before Nemotron loaded, stream discards, pinned AEC delay, `EACCES` thread priority — no RMS/SNR/WAV trail. | No logging standard required per-utterance/per-stream signal metrics (sample rate, channels, duration, RMS/peak, discard count) at audio/STT boundaries. | Added audio/STT boundary diagnostic standard to `.agents/rules/backend-style-guide.md §8`. |
| **Unrealistic Test Isolation ("Blank Sandbox Illusion")** | `settings.jsonc` overrides, 4-line `agent.jsonc` dropping all grounding rules, Ollama `"protocol": "openai"` routing, and `granite4.2:8b` thinking/ctx quirks all escaped. | `scripts/test.sh` runs in blank `mktemp -d`; `e2e_voice_pipeline_test` uses `ScriptedLlmProvider` (3/4 scenes) + local Qwen GGUF (1/4) with zero realistic config overrides or remote LLM contract tests. | Added **§14.1 Voice Pipeline & Release Pre-Flight Gaps** to `.agents/rules/testing-style-guide.md` covering realistic `VOX_HOME`, multilingual STT traps, remote LLM contract checks, StrictMode WebGL, live-host drive, and clean-tree `app/dist/`. |
| **Unwired Existing Tooling & Artifact Drift** | `scripts/live_drive.sh` was written in T6 but never wired into `scripts/test.sh`; `app/dist/` drifted from commits after dirty builds. | Existing CLI smoke driver sat standalone and undiscoverable; no gate reminder checked clean-tree rebuild before live claims. | Wired `./scripts/test.sh live` → `scripts/live_drive.sh`; added concise 2-line pointer in `AGENTS.md §3` and `frontend-engineer.md §4`. |
| **Missing Multilingual & WebGL Test Layers** | English mis-decoded as Devanagari passes `is_consistent_devanagari`; Vitest `jsdom` cannot execute WebGL2 / `OrbitField` remount. | Test suites lacked negative multilingual LID/transliteration fixtures and StrictMode canvas/WebGL checks. | Codified both as mandatory pre-flight checks (or explicit `unverified` declarations) in `testing-style-guide.md §14.1` and `frontend-engineer.md §4`. |
| **Skipped Frontend Arch Lint Gate** | `pnpm --dir app lint:arch` fails on Invariant 4 (`Drawer.tsx` missing `transform-gpu` / `will-change-transform`). | Commit `66049862d` ran `pnpm build` + `vitest` (`work_log.md:590`) but skipped `pnpm lint:arch`; `.git/hooks/pre-commit` only runs `gitleaks`. | Left Invariant 4 unweakened (honest red); flagged as Phase 2 Decision #9 below. |

---

## 3. Environment Upgrades Committed (No Production Code Touched)

1. `app/scripts/lint-arch.mjs` — updated **Invariant 3** (removed `forceContextLoss()` as a valid teardown pass), added **Invariant 38** (WebGL StrictMode context-loss safety rejecting borrowed `new THREE.WebGLRenderer({ canvas: ... })` + stale-entry detection for `orbitFieldEngine.ts`), and added **Invariant 39** (whole-file `design-spec.md` `backdrop-blur-*` ban).
2. `scripts/lint-arch.sh` — Check 14 (`RULE-AUDIO-01`: ban bare `.default_input_config()` + stale-entry detection for `device.rs` and `voice.rs`).
3. `scripts/test.sh` — added `live` tier wrapping `scripts/live_drive.sh` (skips creating/exporting the temp `VOX_HOME` sandbox when `TIER == live` so `--external` reaches the real host and `exec` leaks no temp dir).
4. `docs/specs/design-spec.md` — aligned §12.2 Backdrop Dimming Contract with §2 global WebKitGTK blur ban and actual `Drawer.tsx:275,292` classes (`bg-[rgb(var(--background))]/75` backdrop, `bg-[rgb(var(--card))]/96` sheet).
5. `.agents/rules/frontend-style-guide.md` — fixed §4.6 WebGL teardown rule (StrictMode-safe canvas ownership distinction).
6. `.agents/rules/frontend-engineer.md` — aligned teardown rule + added StrictMode remount & clean `app/dist/` verification.
7. `.agents/rules/backend-style-guide.md` — added explicit input sample-rate negotiation & audio/STT boundary diagnostics standards.
8. `.agents/rules/testing-style-guide.md` — added §14.1 Voice Pipeline & Release Pre-Flight Gaps.
9. `AGENTS.md` — added 1-bullet router in §3 for `./scripts/test.sh live` and clean-tree `app/dist/` freshness.
10. `docs/plans/phase15/rca-retro.md` — this artifact.

---

## 4. Non-Blocking Backlog Noted (Deferred to Phase 2+)

- **~15 dead `backdrop-blur-*` utility classes in `app/src/`** (globally overridden by `index.css:873-876`). Clean up during Phase 2 UI sweep rather than expanding a large lint allowlist now.
- **`.drawer-keep-blur` class name** in `Drawer.tsx:292` and `index.css:880` is now semantically inverted (`backdrop-filter: none !important`). Rename/remove during Phase 2 UI sweep.
- **`voice.rs:381-388` hot-path mutex & heap allocation** — the cpal input callback in `start_recording()` acquires `samples_clone.lock()` and pushes to a `Vec` inside the real-time audio callback (violates `backend-style-guide.md §7`). Fix alongside its `.default_input_config()` site in Phase 2.
- **Invariant 38 `createElement("canvas")` heuristic** — a file that creates an unrelated 2D canvas and also calls `loseContext()` on a prop/ref WebGL canvas would bypass the check; full ownership tracing requires AST analysis.
- **Stale `app/src/test/unit/remoteStore.test.ts` pattern** — good precedent for StrictMode unit testing, but WebGL2 canvas remount needs a real browser/Playwright/WebKitGTK check or dedicated canvas-mock test.
- **Authoritative spec updates required before Phase 2 edits** — `harness-spec.md` (`RULE-HARN-04A`), `providers-spec.md:120`, `storage-spec.md:171`, and `events-spec.md:111,234` must be updated first (`AGENTS.md §5`) where Phase 2 changes current mandates; see §5 below.

---

## 5. Spec & Config Decisions Phase 2 MUST Lock Before Editing Production Code

1. **System prompt layering (`agent.jsonc` vs `DEFAULT_SYSTEM_PROMPT_MODULAR`):** Update `docs/specs/storage-spec.md:171` FIRST (`AGENTS.md §5`) — currently it specifies `agent.jsonc` storing full `modular_prompt` / `realtime_prompt` overrides. Decide whether user `agent.jsonc` persona overrides **append/slot** inside a locked grounding/tool/verification base prompt (XML-delimited `<prosody>` / `<persona>` / `<grounding>` / `<tools>`) rather than replacing the entire prompt. Also resolve `defaults.rs:102` ("No filler") vs voice-cascading prosody needs.
2. **STT readiness gating (`Idle → Ready`):** Align `docs/specs/events-spec.md:111,234` FIRST — `Sleeping → Ready` already says re-warm before `Ready`, while `SessionStart` says warms models and transitions to `Ready` without explicitly blocking on STT load completion. Lock whether `Ready` waits for STT model load completion (or emits an explicit `Loading` / warming state) so Turn 1 cannot silently queue for 4s+ behind model initialization.
3. **Multilingual LID & transliteration policy:** Decide how Nemotron-3.5 English/Hindi sessions prevent Devanagari mis-decode (e.g. session language hint vs script/confidence gate vs disabling transliteration when session locale is `en`). Update spec before modifying `nemotron.rs` / `translit.rs`.
4. **Ollama `granite4.2:8b` request policy (`RULE-HARN-04A` conflict):** Update `docs/specs/harness-spec.md:107` (`RULE-HARN-04A`) and `docs/specs/providers-spec.md:120` FIRST (`AGENTS.md §5`) — both currently **mandate** `ReasoningMode::Enabled` and auto-max `context_window` (`options.num_ctx`, floor `8192`) + auto-max `max_output_tokens`. Lock capped defaults (`think` / `num_ctx` / `temperature` / `max_output_tokens`) when capabilities report `["tools","thinking","completion"]` and `context_length: 131072`.
5. **User `~/.vox/config/settings.jsonc` defaults & VAD floor:** Decide whether `silence_duration_ms: 400`, `threshold: 0.5`, `speech_onset_ms: 120` remain unrestricted user overrides when `smart_turn.onnx` is absent, or whether docs/UI/warnings flag aggressive cutoffs.
6. **`Home.tsx` `Idle` visual contract:** Confirm whether `Idle` should animate a subtle live `OrbitField` (or ambient ring) instead of rendering a static CSS border ring (`resolveFieldKey("Idle")` returns `null`).
7. **Audio diagnostic telemetry level:** Confirm whether RMS/peak/duration/drop-count logs live at `info` per utterance (plus optional gated WAV dump env flag for RCA) while keeping the audio callback hot path allocation-free.
8. **ActivityTimeline `bash` display contract:** Confirm whether `ActivityTimeline.tsx` must always render the command string alongside `description` and include `duration_ms` (and error status badge for `duration_ms=0` schema rejections).
9. **`Drawer.tsx` GPU layer promotion vs WebKitGTK tiling (Invariant 4):** Decide whether `Drawer.tsx` keeps `transform-gpu`/`will-change-transform` removed (and Invariant 4 in `app/scripts/lint-arch.mjs` narrows to `EdgePanel.tsx` + `Modal.tsx`) or re-enables promotion safely without tiling.
