# Domain 6 Implementation Plan: Core Tool Registry, Agent Activity Timeline & Vox Brain

---

## 1. Target End-State

Domain 6 delivers a full-stack vertical across Rust (`app/src-tauri/`), Turso DB (v20), Tauri IPC, and React (`app/src/`):
1. **Unconstrained Parallel Tool Engine**: `ToolExecutionMode` (`Parallel`/`Exclusive`) and `ToolControlAction` (`Continue`/`SuspendForUser`) are deleted (`ZBC`). `ToolExecutor::execute_batch` pre-scans for `ask_user`, runs preceding calls via `join_all`, and coordinates file reads/writes per canonical path using a bounded `Weak`-backed `FileLockRegistry`.
2. **10 Core Tools (`ToolDomain::All` except `ask_user` = `Modular`)**: `set_title` (unified, deleting `SetSessionTitleTool`), `search_memory`, `web_search`, `bash`, `manage_task`, `read_file` (default 500 lines, `TruncationPolicy::None`), `write_file` (`{ path, content }` with symlink/mode preservation), `edit_file` (multi-hunk `edits` + `prepare_edit_arguments` normalizer + CRLF preservation), `ask_user` (multi-question, optional `options`, `maxItems: 3`), and `artifact` (`create|update|read|list` UTF-8 Markdown).
3. **Same-Turn `ask_user` & `InteractionState::AwaitingInput = 9`**: `ask_user` suspends inside the active turn via a `vox-router`-owned `oneshot` (`PendingQuestion`). In `AwaitingInput`, the mic ingestion gate stays open (`RULE-EVT-07`), voice STT streams directly into the `AskUserDrawer` input box without triggering barge-in or new turns, `PlaybackFinished` returns `Speaking -> AwaitingInput`, and `Submit`/`Skip` resumes the same turn with a valid `Role::Tool` response.
4. **Realtime Actor Parity**: `RealtimeActor` executes `ToolDomain::All` calls with real cancellation tokens, emits `tool_activity`, dispatches `StepCompleted` before `ToolCallExecuted` (`RULE-HARN-11D`), and forwards `TaskFinished` via `send_text`.
5. **Vox Brain (`~/.vox/brain/` Tier 8) & DB v20**: Durable Markdown artifacts save to `~/.vox/brain/artifacts/<session_id>/<artifact_id>.md` (`0700`), indexed in `session_artifacts` (relative `filename`). Soft-delete preserves Brain files; only hard-delete and orphan sweeps purge them. `session_tool_calls` gains `parallel_group_id`, `status`, and `metadata`.
6. **Clean IPC & Frameless `ai-elements` Vertical UI**: `tool_activity` emits `camelCase` (`RULE-IPC-03`) without unthrottled `CallProgress` spam (`RULE-EVT-02`, using on-demand `get_task_log_tail`). `continue_session` returns `{ session, turns, activities, artifacts }`; read-only `get_session_timeline`, `read_artifact`, `list_session_artifacts`, and `get_task_log_tail` register cleanly in `routing.rs` and `guard.rs`. Frontend composes `ai-elements` (`ChainOfThought`, `Tool`, `Artifact`, `Confirmation`) framelessly on the ambient field (user messages stay in bubbles), opens `AskUserDrawer` in `Drawer.tsx`, and splits `Home.tsx` (`>= 1024px`) for `ArtifactViewerPanel`.

*(Out of scope — deferred to Domain 7: `vox-cli` headless binary, Terminal-Bench/SWE-bench adapters, `/create-eval` distribution pipeline, and offline ADAS/RHI self-improvement.)*

---

## 2. Resolved Clarification Ledger (Grill-Me & Tech Lead Audit Closure)

1. **`ToolExecutionMode` & `ToolControlAction` Removal (`ZBC`)**: Eliminated everywhere rather than keeping 1-variant dead enums. `ToolResult` drops `control`; `steps.rs` deletes `step7_commit_suspended_question`.
2. **`ask_user` Pre-Scan Partition (P0-1)**: `execute_batch` locates `ask_user` *before* launching `join_all`, runs `calls[0..ask_idx]`, runs `ask_user`, and synthesizes skipped fallback outcomes (`is_error: true`) for `calls[ask_idx + 1..]` without spawning them.
3. **Same-Turn `AwaitingInput` vs New Turn (P0-2 + Guard 1)**: Same-turn `oneshot` under `vox-router`-owned `PendingQuestion` preserves clean `turns` rows and 1:1 `tool_calls <-> Role::Tool` bijection. `PipelineAtomics::update_ingestion_gate` includes `AwaitingInput`; `speech.rs`, `ptt.rs`, `transcript.rs`, `playback.rs`, `text.rs`, `session.rs`, `tasks.rs`, and `lifecycle.rs` explicitly handle `AwaitingInput`; `on_playback_finished` checks `pending_question.is_some()` before `current_activity` and `llm_done`; `on_user_answer_submitted` accepts both `AwaitingInput` and `Speaking`.
4. **Realtime Protocol Isolation (P0-4 + Guard 2)**: `ask_user` stays `ToolDomain::Modular` to avoid Gemini Live / Deepgram full-duplex WebSocket deadlocks; the other 9 tools are `ToolDomain::All`. `RealtimeActor` dispatches `PersistenceEvent::StepCompleted` before `PersistenceEvent::ToolCallExecuted` (`RULE-HARN-11D`).
5. **`RULE-EVT-02`, `RULE-IPC-03` & Remote Guard Precision (P0-3 + Guard 4)**: Dropped unthrottled `CallProgress` (replaced by on-demand `get_task_log_tail`). All `ToolActivityPayload` inner structs use `#[serde(rename_all = "camelCase")]`. Read-only commands (`get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail`) join `PERMITTED_DESKTOP_READS` in `guard.rs`; mutating `submit_user_answer` is controller-gated when attached.
6. **`write_file` / `edit_file` Industry Alignment**: `write_file` takes strictly `{ path, content }` (4/4 consensus across OpenCode, Pi, DeepSeek, Hermes); `edit_file` takes Pi's `{ path, edits }` with `prepare_edit_arguments` normalizing flat `{ old_string, new_string, replace_all? }`.
7. **`continue_session` vs `get_session_timeline`**: `continue_session` returns full `{ session, turns, activities, artifacts }` on session resume; `get_session_timeline` serves read-only History `DetailPanel` (`useDetailPanelTurns.ts`) and boot refresh (`useVoiceSessionStream.ts`) where audio must not engage.
8. **Soft-Delete Preservation & Bounded Locks (P0-5)**: `~/.vox/brain/artifacts/<session_id>/` survives cache wipes and soft-delete; purged only on hard-delete and startup orphan sweep. `FileLockRegistry` uses `Weak<tokio::sync::RwLock<()>>` with dead-weak pruning.
9. **Exhaustive `InteractionState` Consumers Traced**: Direct consumers matching `InteractionState` include `core/state.rs`, `pipeline/{atomics.rs, router.rs, lifecycle.rs}`, `pipeline/assistant/*`, `monitoring/snapshots.rs`, `services/remote/session/manager.rs`, `services/eventsService.ts`, and `shared/lib/activityRegistry.ts`.

---

## 3. Blast-Radius & Dependency Reasoning

Work is sequenced into **3 compile-verified Red-Seam Checkpoints** (`A` Backend, `B` Frontend, `C` Cleanup/Audit):
- **Why Phase A.1 (Minimal Signatures Stub) precedes Phase A.2 (Red Tests)**: Deleting `ToolExecutionMode`/`ToolControlAction` and adding `InteractionState::AwaitingInput` + `ToolActivityPayload` changes public `vox_lib` interfaces tested by `tests/harness_loop_test.rs` and `tests/remote_security_test.rs`. Stubbing all public signatures first lets the Test Engineer compile the 11 backend Red seam tests once (`cargo test --no-run --release`), confirm genuine failure, and freeze `tests/**` during implementation.
- **Why Batch 1 (Storage/DB/Locks/IPC) precedes Batch 2 (Tools) & Batch 3 (Router/Realtime)**: `artifact` and `tool_activity` persistence depend on `paths::brain_artifacts_dir`, DB v20 types, and `FileLockRegistry`; `RealtimeActor` and `vox-router` depend on `ToolExecutor` and `PendingQuestion` types stabilized in Batches 1–2.
- **Why Checkpoint B runs after Checkpoint A passes `./scripts/verify-targets.sh` + `nextest`**: Frontend TypeScript contracts (`eventsService.ts`, `pipelineService.ts`, `persistenceService.ts`) mirror Rust IPC payloads (`camelCase`) verbatim; building Frontend against a verified Backend prevents wire-drift rework.
- **Why Checkpoint C isolates `evals/agentic-tool/` + `probe.rs` + Mutation Proofs**: Removing `spoken_filler` from `evals/agentic-tool/` and running the mutation campaign (`scripts/mutation-runner.py`) validates the finished production code without blocking Checkpoint A/B feature delivery.

---

## 4. Execution Checkpoints & Batches

### Checkpoint A: Backend Chassis, Storage, DB v20, Tools, Router & Realtime

#### Phase A.1 — Minimal Signatures Stub & Interface Cleanup (Backend Engineer)
- **Depends on:** None
- **Build health:** Atomic across Rust signature deletions/additions; expected **GREEN compile** (`cargo test --no-run --release`) only once all files in this stub batch are updated together.
- **Scope:**
  - Add `InteractionState::AwaitingInput = 9` in `core/state.rs`, `pipeline/router.rs`, `monitoring/snapshots.rs`, `services/remote/session/manager.rs`.
  - Delete `ToolExecutionMode` and `ToolControlAction` across `harness/tools/{mod.rs, executor.rs, bash.rs, manage_task.rs, web_search.rs, search_memory.rs, set_title.rs}`, `harness/mod.rs`, `harness/steps.rs`, `harness/loop.rs`, and update existing `tests/common/harness.rs` / `tests/harness_loop_test.rs` compile callers (`ZBC`).
  - Delete `SetSessionTitleTool` from `set_title.rs`, `tools/mod.rs`, `tools/registry.rs`, `harness/mod.rs`.
  - Add `ToolActivityPayload`, `UserQuestionAnswer`, `QuestionItem`, `SessionArtifactSummary`, `ArtifactDocument`, `SessionTimelineResult`, `PendingQuestion` types + `VoxEvent::{QuestionPrompted, UserAnswerSubmitted}`, `IpcEvent::ToolActivity` in `core/events.rs`.
  - Add `FileLockRegistry` stub in `harness/tools/file_lock.rs`; add `read_file`, `write_file`, `edit_file`, `ask_user`, `artifact` stubs (`unimplemented!()`); add `paths::brain_artifacts_dir` stub; add IPC command stubs (`submit_user_answer`, `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail`), enrich `ContinueSessionResult`, and register all 5 commands in `services/remote/control/{routing.rs, guard.rs}` + `lib.rs`.
- **Done criteria:** `./scripts/verify-targets.sh` exits 0 (desktop + Android).

#### Phase A.2 — Backend Red Seam Tests (Test Engineer)
- **Depends on:** Phase A.1
- **Build health:** Compiles cleanly; all 11 new tests (`test_d6_01`–`test_d6_11` in `tests/harness_loop_test.rs` & `tests/remote_security_test.rs`) MUST fail (`RED`) for behavioral reasons (not compile errors).
- **Done criteria:** Single `cargo nextest run` confirms `test_d6_01`–`test_d6_11` RED, then `tests/**` is locked against production-agent edits.

#### Batch 1 — Vox Brain Paths, DB v20 Migration, `FileLockRegistry` & IPC Layer (Backend Engineer)
- **Depends on:** Phase A.2
- **Build health:** Green compile at batch completion (expected broken mid-batch while `PersistenceEvent` variants and `ContinueSessionResult` fields wire through).
- **Scope:**
  - `utils/paths.rs`: Tier 8 `brain` dir (`0700`), `brain_artifacts_dir(session_id)`, startup orphan sweep (`RULE-STORAGE-14`) leaving soft-deleted sessions intact and purging only missing/hard-deleted session folders.
  - `persistence/{schema.rs, artifacts.rs, tool_calls.rs, sessions.rs, worker.rs, mod.rs}`: `SCHEMA_VERSION = 20`, idempotent v19 $\to$ v20 `ALTER TABLE session_tool_calls` (`parallel_group_id`, `status`, `metadata`) + `CREATE TABLE session_artifacts`, hard-delete Brain dir purge in `ipc/persistence.rs::delete_session` (`hard=true` only), timeline & artifact DB queries.
  - `harness/tools/file_lock.rs`: Full `Weak<tokio::sync::RwLock<()>>` implementation with symlink-safe canonicalization and dead-weak pruning.
  - `ipc/{pipeline.rs, persistence.rs}` & `services/remote/control/{routing.rs, guard.rs}`: Full implementations for `submit_user_answer`, enriched `continue_session`, `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail`.
- **Done criteria:** `test_d6_03` (locks), `test_d6_10` (Brain/DB v20), and `test_d6_11` (IPC `camelCase`/routing) compile and pass.

#### Batch 2 — 10 Core Tools, Batch Pre-Scan & Step/Loop Wiring (Backend Engineer)
- **Depends on:** Batch 1
- **Build health:** Atomic across `tools/*`, `steps.rs`, `loop.rs`; green at batch completion.
- **Scope:**
  - Implement `read_file.rs` (default `limit: 500`, max `2000`, 50 KB cap, `<line>: <content>`, footer, `TruncationPolicy::None`, NUL binary, dir, UTF-8, offset guards).
  - Implement `write_file.rs` (`{ path, content }`, symlink resolution + POSIX mode preservation + empty parent guard + `FileLockRegistry`).
  - Implement `edit_file.rs` (Pi multi-hunk `edits`, `prepare_edit_arguments` normalizer, CRLF preservation, smart-quote fallback, ambiguity line diagnostics, atomic overlap abort, unified diff metadata).
  - Implement `ask_user.rs` (`ToolDomain::Modular`, `handles_own_timeout() == true`, `questions` max 3, optional `options`, `oneshot` await raced with `ctx.cancel.cancelled()`).
  - Implement `artifact.rs` (`create|update|read|list`, UTF-8 Markdown, session ownership check, `brain_artifacts_dir`, DB write, `ArtifactReady` emission).
  - Update `set_title.rs`, `web_search.rs`, `bash.rs`, `manage_task.rs`, `search_memory.rs` to `ToolDomain::All` without `"default"` JSON Schema keywords; update `registry.rs`.
  - Update `executor.rs` (pre-scanned `ask_user` partition + `join_all` + live `StepGroupStarted` / `CallStarted` / `CallFinished` `tool_activity` emission), `steps.rs`, and `loop.rs` (delete `step7_commit_suspended_question`, pass `parallel_group_id`/`status`/`metadata` to persistence).
- **Done criteria:** `test_d6_01`, `test_d6_02`, `test_d6_04`, `test_d6_05`, `test_d6_06` pass.

#### Batch 3 — `AwaitingInput` Router Matrix, Voice Routing & `RealtimeActor` Parity (Backend Engineer)
- **Depends on:** Batch 2
- **Build health:** Atomic across `pipeline/` and `services/realtime/`; green at batch completion.
- **Scope:**
  - `pipeline/atomics.rs`: Include `InteractionState::AwaitingInput` in `update_ingestion_gate` (`RULE-EVT-07`).
  - `pipeline/router.rs` & `pipeline/assistant/{mod.rs, speech.rs, ptt.rs, transcript.rs, playback.rs, text.rs, session.rs, tasks.rs}`:
    - Router-owned `pending_question: Option<PendingQuestion>`.
    - Handle `QuestionPrompted` (store, emit UI, concise TTS, enter `AwaitingInput`) and `UserAnswerSubmitted` (accept in `AwaitingInput | Speaking`, `.take()`, cancel TTS, emit `QuestionResolved`, enter `Working`, send on `oneshot`).
    - Guard `on_speech_start`, `on_speech_end`, `on_ptt_{start,stop,cancel}`, `on_transcript_final` on `AwaitingInput` so STT runs & emits `TranscriptFinal` without interrupting/turning.
    - `on_playback_started` allows `AwaitingInput -> Speaking`; `on_playback_finished` checks `pending_question.is_some()` **before** `current_activity` & `llm_done`.
    - `on_stop_turn`, `on_pause`, `on_end` dismiss `pending_question` cleanly; `on_text_input` rejects `InvalidState` in `AwaitingInput`; `on_task_finished` extends to 10 states (push to `StepInbox` + toast without proactive wake-up in `AwaitingInput`; in `PipelineMode::Realtime`, notify via `realtime_actor.send_text`).
    - `lifecycle.rs`: Verify `AwaitingInput` never triggers Ready auto-pause or Paused offload.
  - `services/realtime/actor.rs`: Wire real `CancellationToken`, emit `tool_activity` (`CallStarted`/`CallFinished`/`ArtifactReady`), and dispatch `PersistenceEvent::StepCompleted` **before** `PersistenceEvent::ToolCallExecuted` (`RULE-HARN-11D`).
- **Done criteria (Checkpoint A Gate):** `./scripts/verify-targets.sh` exits 0 (desktop + Android); `cargo nextest run --release --test-threads=1 --no-fail-fast` passes all 11 Domain 6 seam tests + entire existing suite.

---

### Checkpoint B: IPC Services & Frontend Vertical

#### Phase B.1 — Frontend Red Vitest Specs (Test Engineer)
- **Depends on:** Checkpoint A Gate
- **Build health:** Compiles/runs cleanly; `test_d6_12`–`test_d6_15` fail (`RED`) on missing components/store logic.
- **Done criteria:** `npx vitest run` confirms 4 Domain 6 specs RED.

#### Batch 4 — Frontend Transport, Stores & Stream Wiring (Frontend Engineer)
- **Depends on:** Phase B.1
- **Build health:** Atomic across `services/`, `store/`, `useVoiceSessionStream.ts`, `VoiceSessionContext.tsx`.
- **Scope:**
  - `services/eventsService.ts`: Add `"AwaitingInput"` to `InteractionState` & `VALID_INTERACTION_STATES`; add `ToolActivityPayload` TS union and `IpcEventMap["tool_activity"]`.
  - `services/{pipelineService.ts, persistenceService.ts, artifactService.ts}`: Update `ContinueSessionResult`, add `submitUserAnswer`, `getSessionTimeline`, `readArtifact`, `listSessionArtifacts`, `getTaskLogTail`.
  - `store/{activityTimelineStore.ts, sessionStore.ts, sessionPanelUiStore.ts}`: Track live step groups, 6 statuses, `pendingQuestion`, voice draft binding, `activeArtifactId` / cached `ArtifactDocument`, and attach turn activities on `commitTurn`.
  - `shared/lib/activityRegistry.ts`: Add `AwaitingInput` display mapping.
  - `shared/hooks/useVoiceSessionStream.ts` & `shared/context/VoiceSessionContext.tsx`: Subscribe to `tool_activity`, route `transcript_partial`/`transcript_final` to `activityTimelineStore` voice draft when `interactionState === "AwaitingInput"` (instead of active transcript!), hydrate via `continueSession` / `getSessionTimeline`.
- **Done criteria:** `npx tsc --noEmit` exits 0.

#### Batch 5 — `ai-elements`, Frameless Timeline, `AskUserDrawer` & Two-Column `Home.tsx` (Frontend Engineer)
- **Depends on:** Batch 4
- **Build health:** Incremental green once components wire into `ActiveTranscript.tsx`, `DetailPanel.tsx`, and `Home.tsx`.
- **Scope:**
  - Pull/adapt `ai-elements` primitives (`ChainOfThought`, `Tool`, `Artifact`, `Confirmation`) under `shared/components/ai-elements/` styled with `Liquid Space` tokens (`design-spec.md`).
  - `DialogueBubble.tsx` & `DetailPanel.tsx`: Keep user bubble; strip assistant card framing (`bg-transparent border-0 shadow-none p-0`) so Activity Timeline + assistant prose render framelessly on ambient field.
  - `shared/components/home/ActivityTimeline.tsx`: Render collapsible `ChainOfThought` step groups, concurrent parallel clusters, 6 status icons, tool-specific expandable views (unified diff for `edit_file`, line bounds for `read_file`, on-demand `get_task_log_tail` for `bash`/`manage_task`, clickable `Artifact` links).
  - `shared/components/home/AskUserDrawer.tsx`: Compose `Drawer.tsx` (`backdrop={false}`, `useOverlay`) with question tabs (`1/N`), option buttons, voice-bound text input, and **Skip** / **Submit** footer.
  - `shared/components/home/ArtifactViewerPanel.tsx` & `pages/Home.tsx`: Implement responsive `>= 1024px` two-column compression (`flex-row`, left stage + right slide-in `<SmoothScrollArea>` + `<Markdown variant="document" />` with `useOverlay` `Esc` close) and `< 1024px` Tier 2 `Drawer` fallback.
- **Done criteria (Checkpoint B Gate):** `npx tsc --noEmit`, Vite build, `pnpm lint`, `pnpm lint:arch`, and all Vitest tests (`test_d6_12`–`test_d6_15` + all 276 existing tests) pass.

---

### Checkpoint C: Fixture Cleanup, Mutation Proofs & Adversarial Sign-Off

#### Batch 6 — Stale `spoken_filler` Purge & Mutation Campaign (Backend + Test Engineer)
- **Depends on:** Checkpoint B Gate
- **Build health:** Always green.
- **Scope:**
  - Purge legacy `spoken_filler` fields from `app/src-tauri/evals/agentic-tool/{main.rs, tools/web_search.rs}` and `app/src-tauri/src/services/llm/catalog/probe.rs:2030,2104`.
  - Add Domain 6 two-ended mutants (`D6-M01`..`D6-M12`) to `app/src-tauri/tests/assets/mutants.json` and execute `scripts/mutation-runner.py`.
- **Done criteria (Checkpoint C Final Gate):** `./scripts/verify-targets.sh` exit 0; full `cargo nextest` green; 100% D6 mutants killed; `pnpm test`, `tsc`, `lint`, `lint:arch` green; clean-room Reviewer + UI Reviewer + Architect CUJ audit pass; `work_log.md` updated.

---

## 5. Risks & Inferred Details

1. **Tauri Event Volume & `Home.tsx` Left-Column Orb Resize**: `Home.tsx` currently positions the Orb via `left: 50%` and dialogue via `absolute right-0` (`Home.tsx:397-600`). When compressed into the left half of a two-column split (`~50vw`), `dialogue` must reflow inside the left column's container (`relative` or constrained flex column) rather than overlapping the right edge or colliding with the Orb. *Inferred layout rule:* test both `1280px` and `1024px` widths explicitly in Vitest / browser check.
2. **Gemini Live Strict JSON Schema Validation**: `services/realtime/providers/gemini/handshake.rs:167-184` sends raw `t.parameters`. Omitting `"default"` keys across all 10 tool schemas avoids HTTP 400 / WebSocket setup errors, verified against `probe.rs` during Checkpoint C.
3. **Symlink Write Atomicity on Windows/Android**: `std::fs::canonicalize` on Android app-private storage works cleanly; `#[cfg(unix)]` permission preservation (`PermissionsExt::mode`) must be gated for Unix/Android so Windows target checks remain clean if cross-compiled.

---

## 6. Spec Coverage Audit

Every requirement from `domain-6-tool-registry-and-activity-timeline.md` (Rev 2 + 4 Mandatory Guards) and updated `docs/specs/` lands in an explicit batch:
- Guard 1 (`AwaitingInput` ingestion gate, speech/PTT/transcript, `PlaybackFinished` order, fast submit during `Speaking`, 10-state `TaskFinished`, auto-pause inhibition) $\to$ **Batch 3**.
- Guard 2 (`RealtimeActor` `StepCompleted` before `ToolCallExecuted`) $\to$ **Batch 3**.
- Guard 3 (`ToolControlAction` & `step7_commit_suspended_question` ZBC removal) $\to$ **Phase A.1 + Batch 2**.
- Guard 4 (`routing.rs` + `guard.rs` `PERMITTED_DESKTOP_READS` vs controller-gated `submit_user_answer`) $\to$ **Phase A.1 + Batch 1**.
- `FileLockRegistry` (`Weak`-backed), pre-scan `ask_user` partition, 10 tools + hardened schemas $\to$ **Batch 1 & Batch 2**.
- `brain/` Tier 8 + DB v20 + soft-delete preservation $\to$ **Batch 1**.
- `ai-elements`, frameless timeline + assistant prose, `AskUserDrawer`, `Home.tsx` 2-column split $\to$ **Batch 4 & Batch 5**.
- `spoken_filler` cleanup (`evals/agentic-tool/`, `probe.rs`) & mutation proofs $\to$ **Batch 6**.
