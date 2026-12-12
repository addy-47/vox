# Domain 6: Core Tool Registry, Agent Activity Timeline & Vox Brain
## Authoritative Architecture, Ground-Truth Trace & Hybrid Specification Contract (Rev 2 — P0 Closure)

---

## 1. Executive Summary & System Objectives

Domain 6 transforms Vox Harness v2 from a backend step loop into a **complete full-stack vertical** inside the desktop/mobile runtime, deferring the standalone headless CLI, container benchmarks, and autonomous self-improvement loop to **Domain 7**:

1. **Elimination of `ToolExecutionMode` + Pre-Scanned `ask_user` Gate (`ZBC`)**:
   The coarse `ToolExecutionMode::{Parallel, Exclusive}` enum is removed. Tools execute concurrently via `join_all` by default, while conflicts are resolved via:
   - **`FileLockRegistry`** (`Weak`-backed per-canonical-path `tokio::sync::RwLock`): Concurrent `read_file` calls share read access; `write_file`, `edit_file`, and `artifact` on disjoint paths run 100% in parallel; same-path mutations serialize safely with $O(\text{active locks})$ memory.
   - **Pre-Dispatch `ask_user` Partition**: `ToolExecutor::execute_batch` scans for `ask_user` *before* launching `join_all`, runs `calls[0..ask_idx]` concurrently, runs `ask_user` alone, and synthesizes skipped outcomes for `calls[ask_idx + 1..]` without ever launching them—preserving strict `tool_calls` $\leftrightarrow$ `Role::Tool` bijection (`RULE-HARN-11B`).
2. **Same-Turn `ask_user` Suspension & Canonical `InteractionState::AwaitingInput`**:
   Matches OpenCode's `question.ts` same-turn suspension model while honoring `RULE-EVT-01`:
   - `ask_user` suspends *inside the active turn* via a `vox-router`-owned `oneshot` (`PendingQuestion`), never ending the turn prematurely or misusing `StepInbox` (`RULE-HARN-18`).
   - Introduces `InteractionState::AwaitingInput = 9` (the 10th canonical state; fulfills "Blocked" semantics without conflating with error states).
   - While `AwaitingInput`, user voice (`SpeechStart` $\to$ `TranscriptPartial`/`TranscriptFinal`) **does NOT trigger barge-in cancellation**; instead, live STT populates the active question's input box in the Bottom **`Drawer`** until the user clicks **Submit** or **Skip**.
   - **Protocol Boundary (`ToolDomain::Modular`)**: `ask_user` is scoped strictly to `ToolDomain::Modular` because Realtime WebSocket providers (Gemini Live, Deepgram Agent) converse in full-duplex audio and require immediate `functionResponse` frames without UI suspension. All other 9 tools belong to `ToolDomain::All`, with `RealtimeActor` wired to real `CancellationToken`s, `tool_activity` emission, and `TaskFinished` routing.
3. **Industry-Standard Split: `write_file` + `edit_file` (10 Core Tools)**:
   Verified across **OpenCode**, **Pi (`pi-mono`)**, **DeepSeek Harness**, and **Hermes Agent**:
   - **`write_file`**: Strictly `{ path, content }` (no `mode`, no `edits`). Preserves symlinks and POSIX permissions on overwrite.
   - **`edit_file`**: Dedicated multi-hunk surgical editor (`{ path, edits: [{ old_text, new_text }] }`) with Pi's `prepare_edit_arguments` normalizer (`old_string`/`new_string`/`replace_all?`), CRLF preservation, and multi-match line diagnostics.
   - **`set_title`**: Unified `ToolDomain::All`; duplicate `set_session_title` is deleted. Artificial path blocklists are omitted.
4. **Frameless Agent Activity Timeline & `ai-elements` Composition**:
   Composes Vercel **`ai-elements`** primitives (`ChainOfThought`, `Tool`, `Artifact`, `Confirmation`) via the installed `shadcn` toolchain styled with `Liquid Space` tokens (`design-spec.md`). User messages stay in bubbles (`Message from="user"`); the **Activity Timeline** and **Final Assistant Response** render **frameless directly on the ambient background** (removing assistant bubble chrome from `DialogueBubble.tsx` and `DetailPanel.tsx`).
5. **Vox Brain (`~/.vox/brain/` Tier 8) & Two-Column Slide-In Artifact Layout**:
   Adds durable `~/.vox/brain/artifacts/<session_id>/<artifact_id>.md` (`0700`), Turso Migration v20 (`session_artifacts` + `session_tool_calls` status/group columns), and soft-delete preservation (`RULE-DB-09` / `RULE-DB-10`: purged ONLY on hard delete or orphaned startup sweep). Clicking an artifact link smoothly splits `Home.tsx` (`>= 1024px`) into Left Stage + Right Slide-In `ArtifactViewerPanel` (or Tier 2 `Drawer` on mobile).
6. **Clean IPC Hydration & Routing**:
   - Enriches `continue_session` (`ContinueSessionResult`) to return `{ session, turns, activities, artifacts }` in one call when resuming a session.
   - Keeps read-only `get_session_timeline(sessionId)` strictly for History `DetailPanel` inspection and page-refresh hydration where `continue_session` cannot run (because `continue_session` engages audio hardware), plus `read_artifact(artifactId)` for lazy-loading markdown bodies on click.
   - All payloads/arguments strictly `camelCase` (`RULE-IPC-03`), throttled (`RULE-EVT-02`, no unthrottled `CallProgress` log spam), and registered in `remote/control/routing.rs`.

---

## 2. Ground-Truth Trace: Mapping the Existing Flow

### 2.1 Trace Scoping
- **Entry Points**:
  1. `ToolRegistry::with_default_tools()` in [app/src-tauri/src/harness/tools/registry.rs:37-46](file:///home/addy/projects/apps/vox/app/src-tauri/src/harness/tools/registry.rs#L37-L46).
  2. `ToolExecutor::execute_batch()` in [app/src-tauri/src/harness/tools/executor.rs:135-243](file:///home/addy/projects/apps/vox/app/src-tauri/src/harness/tools/executor.rs#L135-L243).
  3. `step7_commit_suspended_question()` in [app/src-tauri/src/harness/steps.rs:870-899](file:///home/addy/projects/apps/vox/app/src-tauri/src/harness/steps.rs#L870-L899) and `on_speech_start()` in [app/src-tauri/src/pipeline/assistant/speech.rs:12-70](file:///home/addy/projects/apps/vox/app/src-tauri/src/pipeline/assistant/speech.rs#L12-L70).
  4. `RealtimeActor::start()` tool handler in [app/src-tauri/src/services/realtime/actor.rs:174-240](file:///home/addy/projects/apps/vox/app/src-tauri/src/services/realtime/actor.rs#L174-L240).
  5. `continue_session()` in [app/src-tauri/src/ipc/pipeline.rs:384-412](file:///home/addy/projects/apps/vox/app/src-tauri/src/ipc/pipeline.rs#L384-L412) and `DialogueBubble.tsx` in [app/src/shared/components/home/DialogueBubble.tsx:48-56](file:///home/addy/projects/apps/vox/app/src/shared/components/home/DialogueBubble.tsx#L48-L56).

### 2.2 Verified Defects in Current Code
1. **Coarse Serialization**: `executor.rs:151-190` stalls unrelated file writes and `bash` calls behind `ToolExecutionMode::Exclusive`.
2. **Premature Turn Termination on `ask_user`**: `steps.rs:870-899` ends Turn $T$ (`step7_commit_completed`) when `SuspendForUser` triggers, polluting `turns` with partial Q&A turns and leaving no same-turn continuation or voice-to-input-box state (`AwaitingInput`).
3. **Unwired `RealtimeActor` Tool Seam**: `actor.rs:199-205` passes a fresh unlinked `CancellationToken::new()`, skips `tool_activity` emission, and never persists `session_tool_calls`.
4. **Assistant Bubble Framing Drift**: `DialogueBubble.tsx:55` and `DetailPanel.tsx:54` wrap assistant responses in bordered card bubbles (`bg-[rgb(var(--card))]`), contradicting frameless agent UI and `design-spec.md §9`.
5. **Single-Label Status Bottleneck**: `steps.rs:175-185` emits only `ActivityEnvelope { kind, name, call_id }`; `useVoiceSessionStream.ts:89-111` drops all tool steps on `commitTurn`; `ToolCard.tsx` is unused.
6. **Stale v1 `spoken_filler`**: `evals/agentic-tool/tools/web_search.rs:39`, `evals/agentic-tool/main.rs:101`, and `probe.rs:2030,2104` retain removed v1 schema fields.

---

## 3. Blast Radius & Specification Impact Analysis

| Layer | Files / Specs Touched |
| :--- | :--- |
| **Specs (`docs/specs/`)** | `tools-specs/lld.md`, `events-spec.md` (add `AwaitingInput` + `RULE-EVT-14`), `harness-spec.md` (replace `RULE-HARN-11` / `11A`, update `SuspendForUser`), `ipc-spec.md`, `remote-control-spec.md`, `db-spec.md` (v20), `storage-spec.md` (Tier 8 `brain/`), `design-spec.md` (frameless assistant prose + two-column split) |
| **Rust Backend (`app/src-tauri/src/`)** | `utils/paths.rs`, `core/{state.rs, events.rs}`, `persistence/{schema.rs, artifacts.rs, tool_calls.rs, sessions.rs}`, `harness/tools/{mod.rs, registry.rs, executor.rs, file_lock.rs, read_file.rs, write_file.rs, edit_file.rs, ask_user.rs, artifact.rs, set_title.rs, bash.rs, manage_task.rs}`, `harness/{steps.rs, loop.rs}`, `pipeline/{router.rs, assistant/speech.rs, assistant/transcript.rs, assistant/session.rs}`, `services/realtime/actor.rs`, `services/remote/control/routing.rs`, `ipc/{mod.rs, pipeline.rs, persistence.rs}` |
| **React Frontend (`app/src/`)** | `services/{eventsService.ts, pipelineService.ts, persistenceService.ts, artifactService.ts}`, `store/{sessionStore.ts, activityTimelineStore.ts, sessionPanelUiStore.ts}`, `shared/hooks/useVoiceSessionStream.ts`, `shared/components/ai-elements/*` (pulled/composed `ChainOfThought`, `Tool`, `Artifact`, `Confirmation`), `shared/components/home/{ActiveTranscript.tsx, DialogueBubble.tsx, ActivityTimeline.tsx, AskUserDrawer.tsx, ArtifactViewerPanel.tsx, recall/DetailPanel.tsx}`, `pages/Home.tsx` |
| **Tests & Fixture Cleanup** | `app/src-tauri/tests/harness_loop_test.rs`, `remote_security_test.rs`, `app/src-tauri/evals/agentic-tool/{main.rs, tools/web_search.rs}`, `app/src-tauri/src/services/llm/catalog/probe.rs`, `app/src/test/` |

---

## 4. The 5 Mandatory Pivot Gates

### Gate 1: Lifecycle & Command Orthogonality Check
1. **Tool Execution Lifecycle**: `Pending` $\to$ `Running` $\to$ `Completed` | `Failed` | `Cancelled` | `Backgrounded`.
2. **Same-Turn Question Suspension Lifecycle**: `Working` $\to$ (`Speaking` if TTS active) $\to$ `AwaitingInput` $\to$ `Working` (on `UserAnswerSubmitted` via `oneshot`) OR `Ready`/`Idle` (on `StopTurn`/`PauseSession`/`EndSession`). Discrete IPC command: `submit_user_answer`.
3. **Artifact & Split-Layout Lifecycle**: Durable files in `~/.vox/brain/artifacts/`; UI opens/closes the right split pane via `activeArtifactId: string | null` without mutating backend state.

### Gate 2: State Space Bijection (`InteractionState::AwaitingInput = 9`)
- `core/state.rs::InteractionState` gains `AwaitingInput = 9` (TS `InteractionState` union + `VALID_INTERACTION_STATES` updated in lockstep).
- `AwaitingInput` unambiguously represents *"Turn suspended mid-execution awaiting user answers to `pending_question`"*. Frontend never guesses whether a turn is waiting on a question by inspecting `pendingQuestion !== null && state === 'Ready'`.
- Two-column split state derives strictly from `activeArtifactId !== null` (`>= 1024px`).

### Gate 3: The 4-Boundary End-to-End Trace
1. **Boundary 1 (UI $\to$ Backend IPC, `camelCase`)**:
   - `submit_user_answer(sessionId, turnId, callId, answers, skipped)`
   - `continue_session(sessionId)` $\to$ `{ session, turns, activities, artifacts }`
   - `get_session_timeline(sessionId)` $\to$ `{ activities, artifacts }` (read-only hydration for History `DetailPanel` & boot refresh)
   - `read_artifact(artifactId)` $\to$ `ArtifactDocument`
   - `get_task_log_tail(taskId, lines)` $\to$ `String` (on-demand tail when a user expands a running/backgrounded `bash` card)
2. **Boundary 2 (Backend $\to$ UI IPC Events, `camelCase`)**:
   - `tool_activity` (`StepGroupStarted`, `CallStarted`, `CallFinished`, `QuestionPrompted`, `QuestionResolved`, `ArtifactReady`)
   - `state_changed` (`AwaitingInput` transitions)
   - `transcript_partial` / `transcript_final` (routed to active question input box when `interactionState === "AwaitingInput"`)
3. **Boundary 3 (Backend $\leftrightarrow$ OS / Peer)**:
   - `FileLockRegistry` (`Weak<RwLock<()>>`), atomic temp write preserving symlink target & POSIX mode, isolated PGIDs.
   - `RealtimeActor` executes `ToolDomain::All` tools (excluding `ask_user`) via `ToolExecutor::execute_tool`, emits `tool_activity`, persists `session_tool_calls`, and handles `TaskFinished` via `session.send_text(...)`.
4. **Boundary 4 (Backend $\leftrightarrow$ Storage)**:
   - Turso DB v20 (`session_artifacts`, `session_tool_calls` + `parallel_group_id`, `status`, `metadata`) + `~/.vox/brain/artifacts/<session_id>/<artifact_id>.md`.

### Gate 4: Asymmetry & Worst-Case Failure Matrix (Complete Edge Cases)
1. **User Speaks During `AwaitingInput` (Voice-to-Question-Box)**:
   - `on_speech_start`: When `state == AwaitingInput`, mutes any ongoing TTS prompt playback and enters STT capture **without** calling `on_interrupt` / `cancel_active_turn()` and **without** changing state away from `AwaitingInput`.
   - `TranscriptPartial` / `TranscriptFinal`: Emits to UI with `turn_id` (`owner: Assistant`); `AskUserDrawer` binds incoming text into the currently focused question's custom text input (`customText`) without submitting automatically or starting a new turn.
   - Only clicking **Submit** or **Skip** in the Drawer sends `submit_user_answer`.
2. **Simultaneous UI Submit + Duplicate Click / Voice Race**:
   - `vox-router` owns `pending_question: Option<PendingQuestion>` (`RULE-EVT-01`). `UserAnswerSubmitted` atomically runs `.take()`, verifies `pending.call_id == call_id && pending.turn_id == turn_id`, resolves the `oneshot` once, and ignores late duplicates idempotently.
3. **`StopTurn` (`Esc`), `PauseSession`, or `EndSession` During `AwaitingInput`**:
   - `vox-router` takes `pending_question`, drops the `oneshot` sender (signaling cancellation), emits `QuestionResolved { status: "dismissed" }`, cancels `turn_cancel_token`, and transitions cleanly (`Ready` or `Paused` or `Idle`). `ask_user` catches `oneshot` close / `ctx.cancel`, returns `ToolError::Cancelled`, and `commit_tool_step` writes `"Tool execution cancelled"` for `call_id` (zero dangling `tool_calls`).
4. **`TextInput` While in `AwaitingInput`**:
   - `submit_text_input` rejects with `VoxIpcError::InvalidState` while `state == AwaitingInput` (user answers or skips via the open `AskUserDrawer`, preventing dual conflicting inputs).
5. **Barge-In Mid-Parallel Batch**:
   - `turn_cancel_token` aborts active futures; `ToolExecutor` emits `CallFinished { status: "cancelled" }` for every unfinished call so UI spinners always terminate cleanly.
6. **Soft-Delete vs. Hard-Delete (`RULE-DB-09` / `RULE-DB-10`)**:
   - Soft-delete (`delete_session(..., hard=false)`) preserves `~/.vox/brain/artifacts/<session_id>/`. Disk purge runs **exclusively** on hard delete (`hard=true`) and startup sweep of orphaned session directories.
7. **Concurrent Same-File Edits & Overlapping Hunks**:
   - `FileLockRegistry` serializes same-path writes across direct paths and symlinks (`canonicalize`). Inside one `edit_file` call, overlapping spans abort atomically before disk touch.

### Gate 5: Spec-Wide Referential Integrity
- `ToolExecutionMode` is removed everywhere (`tools/mod.rs`, `tools/executor.rs`, `harness/mod.rs`, all tools, `harness-spec.md`, `tools-specs/lld.md`).
- `SetSessionTitleTool` (`set_session_title`) is deleted; `SetTitleTool` (`set_title`) becomes `ToolDomain::All`.
- Legacy `spoken_filler` fields removed from `evals/agentic-tool/` and `probe.rs`.
- `InteractionState::AwaitingInput` added to `events-spec.md`, `core/state.rs`, `eventsService.ts`, `design-spec.md §8.1`.
- All new IPC commands registered in `services/remote/control/routing.rs` and `remote-control-spec.md`.

---

## 5. Part I: Concurrency Model, `FileLockRegistry` & Batch Execution

### 5.1 Bounded `FileLockRegistry` (Resolving P0-5 Memory Leak)
Modeled on Pi `packages/durable/src/tools/file-mutation-queue.ts:16-55` with bounded `Weak` retention:
```rust
pub struct FileLockRegistry {
    locks: parking_lot::Mutex<HashMap<PathBuf, std::sync::Weak<tokio::sync::RwLock<()>>>>,
}
```
- `canonical_lock_key(path)`: If `path` exists, uses `std::fs::canonicalize(path)` (following symlinks so direct path and symlink share one lock!). If `path` does not exist yet (e.g., new file creation), canonicalizes the deepest existing ancestor joined with remaining path segments.
- On lock acquisition: upgrades `Weak` if alive, or inserts a new `Arc::downgrade(&arc)` and prunes dead `Weak` entries whenever `locks.len() > 64`.
- `read_file` acquires `.read_owned().await`; `write_file`, `edit_file`, and `artifact` acquire `.write_owned().await`.

### 5.2 Pre-Scanned `ToolExecutor::execute_batch` (Resolving P0-1)
```rust
// 1. Pre-scan BEFORE launching join_all
let ask_idx = calls.iter().position(|c| c.name == "ask_user");
```
- **Case A (`ask_idx == None`)**: Dispatch all `calls` concurrently via `futures_util::future::join_all`.
- **Case B (`ask_idx == Some(idx)`)**:
  1. Execute `calls[0..idx]` concurrently via `join_all` (if `idx > 0`).
  2. If cancelled while `calls[0..idx]` ran, synthesize `"Tool execution cancelled"` for `calls[idx..]` and return.
  3. Execute `calls[idx]` (`ask_user`) alone.
  4. Synthesize `"Tool execution skipped due to user interaction suspension"` (`is_error: true`) for `calls[idx + 1..]` **without ever spawning them**.
  5. Sort outcomes by original `calls` index to preserve 1:1 declaration order (`RULE-HARN-11B`).

### 5.3 Same-Turn `ask_user` & `AwaitingInput` Wiring (Resolving P0-2)
1. **Router-Owned `PendingQuestion`**:
   ```rust
   pub struct PendingQuestion {
       pub turn_id: u32,
       pub call_id: String,
       pub questions: Vec<QuestionItem>,
       pub responder: tokio::sync::oneshot::Sender<UserAnswerResolution>,
   }
   ```
   Owned exclusively by `PipelineState` on the `vox-router` thread (`RULE-EVT-01`).
2. **Execution Flow**:
   - `ask_user::execute` creates `(tx, rx)`, sends `VoxEvent::QuestionPrompted { turn_id, call_id, questions, responder: tx }` to `event_tx`, and awaits `tokio::select!` on `rx` vs `ctx.cancel.cancelled()`.
   - `ask_user::handles_own_timeout()` returns `true` so `executor.rs` does NOT apply a 13s/120s timeout while waiting for human input.
   - `vox-router` handles `VoxEvent::QuestionPrompted`: stores `PendingQuestion`, emits `ToolActivityPayload::QuestionPrompted` to UI, dispatches concise TTS prompt (transitions immediately to `AwaitingInput`, then `PlaybackStarted` transitions `AwaitingInput` $\to$ `Speaking`, and `on_playback_finished` checks `pending_question.is_some()` **before** `current_activity.is_some()` and `llm_done` so `Speaking` $\to$ `AwaitingInput` wins cleanly!).
   - `vox-router` handles `VoxEvent::UserAnswerSubmitted { session_id, turn_id, call_id, answers, skipped }`: accepts submissions while `state` is `AwaitingInput` **or** `Speaking` (with `pending_question.is_some()`), atomically `.take()`s `pending_question` (idempotent first-responder wins), cancels any ongoing prompt TTS playback (`playback_engine.cancel()` + `ClearRenderQueue`), emits `QuestionResolved`, transitions to `Working`, and sends `UserAnswerResolution` over `responder`.
   - `AwaitingInput` Router Matrix (Guard 1):
     - `PipelineAtomics::update_ingestion_gate` includes `InteractionState::AwaitingInput` in the OPEN set (`RULE-EVT-07`).
     - `on_speech_start` / `on_speech_end` / `on_ptt_{start,stop,cancel}` / `on_transcript_final` guard on `AwaitingInput` so audio dispatches to STT and emits `IpcEvent::TranscriptFinal` to `AskUserDrawer` without transitioning to `Listening`/`Thinking`, calling `cancel_active_turn()`, or starting a new turn.
     - `on_task_finished` extends Domain 5's matrix to 10 states: `AwaitingInput` persists DB, emits `ToastAndNotification`, and pushes to `StepInbox` via `push_task_notification` without waking a proactive spoken turn.
     - `spawn_idle_monitor` / inactivity auto-pause inhibits `Ready` auto-pause while `pending_question.is_some()`.
   - Legacy `ToolControlAction` (including `SuspendForUser`) and `step7_commit_suspended_question` are permanently deleted (`ZBC`, Guard 3).
   - `ask_user::execute` wakes up, formats `"User answered: ..."` (or `"User skipped the questions."`), and returns `Ok(ToolResult::new(...))`.
   - `commit_tool_step` commits the real `Role::Tool(call_id, ...)` observation in the **same turn**, and `loop.rs` enters Step $K+1$ cleanly!

---

## 6. Part II: Complete 10-Tool Registry & Audited Schemas

### 6.1 Domain Allocation (Resolving P0-4)
- **9 Tools are `ToolDomain::All`**: `set_title`, `search_memory`, `web_search`, `read_file`, `write_file`, `edit_file`, `bash`, `manage_task`, `artifact`.
- **1 Tool is `ToolDomain::Modular`**: `ask_user` (Realtime S2S models natively ask questions over full-duplex audio and cannot pause `toolResponse` frames for a UI Drawer while listening on the mic).
- **`RealtimeActor` Alignment (`actor.rs:174-240`)**:
  - Passes a session/turn `CancellationToken` (cancelled on `RealtimeActor::stop` or `Interrupt`).
  - Emits `ToolActivityPayload::{CallStarted, CallFinished, ArtifactReady}` to the UI.
  - Persists parent `PersistenceEvent::StepCompleted` **before** `PersistenceEvent::ToolCallExecuted` in FIFO order (`RULE-HARN-11D`, Guard 2) so `session_tool_calls.step_id` foreign key never fails.
  - When `TaskFinished` fires on `vox-router` while `PipelineMode::Realtime`, `vox-router` notifies the peer via `realtime_actor.send_text(...)` (`gemini/session.rs:180`).
- **Gemini Schema Hygiene**: All tool JSON schemas **omit `"default"`** keywords (documenting defaults in `"description"`) to prevent HTTP 400 rejections from strict Gemini `functionDeclarations` validators.

### 6.2 Audited Tool Specifications

| # | Tool | Domain | `TruncationPolicy` | Parameters Schema (Exact) | Key Audit Hardening |
| :-: | :--- | :--- | :--- | :--- | :--- |
| **1** | `set_title` | `All` | `None` | `{ title: string }` (req: `title`) | Deletes `SetSessionTitleTool`; single universal tool with idempotency guard |
| **2** | `search_memory` | `All` | `HeadTail { 0.8 }` | `{ query: string }` (req: `query`) | Existing hybrid RRF search |
| **3** | `web_search` | `All` | `HeadTail { 0.8 }` | Existing `nexus-rs` params (zero `spoken_filler`) | Moved from `Modular` to `All` |
| **4** | `bash` | `All` | `TailHeavy { 0.8 }` | `{ command: string, run_in_background?: bool }` | Domain 5 PGID + 5s auto-promote; default `true` in desc |
| **5** | `manage_task` | `All` | `None` | `{ action: "list"\|"status"\|"kill"\|"kill_all", task_id?: string }` | Domain 5; `BackgroundTaskManager` internal mutex sync |
| **6** | `read_file` | `All` | **`None`** (self-windowed) | `{ path: string, offset?: int >= 1, limit?: int 1..2000 }` | **Default `limit: 500`**, max `2000`; 50 KB byte cap; `None` policy preserves footer; handles `IsADirectory`, `offset > total_lines`, invalid UTF-8, NUL-byte binary check |
| **7** | `write_file` | `All` | `None` | **`{ path: string, content: string }`** | Strictly 4/4 standard; guards empty parent `""`; resolves symlink target & preserves existing POSIX mode before atomic `.tmp` + `rename` |
| **8** | `edit_file` | `All` | `None` | `{ path: string, edits: [{ old_text, new_text }] }` | Pi multi-hunk + `prepare_edit_arguments` (`old_string`/`new_string`/`replace_all?`); rejects empty `old_text` or `old_text == new_text`; preserves CRLF on untouched lines; returns all matching line numbers on ambiguity; atomic overlap abort |
| **9** | `ask_user` | **`Modular`** | `None` | `{ questions: [{ header (max 30 chars), question, options?: [{ label, description? }], multiple? }] }` (`maxItems: 3`) | `options` optional (`[]` allowed for open-ended); `handles_own_timeout() == true`; emits `QuestionPrompted` + awaits `oneshot` |
| **10** | `artifact` | `All` | `None` | `{ action: "create"\|"update"\|"read"\|"list", artifact_id?, title?, kind?: "report"\|"plan"\|"document", content? }` | Consistent 4 actions (no LLM `delete`); enforces `session_id` ownership on `read`/`update`/`list`; UTF-8 Markdown only |

---

## 7. Part III: Vox Brain Directory & Turso Schema v20

### 7.1 `storage-spec.md` Tier 8 (`~/.vox/brain/`)
- `VoxPaths` (`utils/paths.rs`) adds `brain: PathBuf` (`root.join("brain")`, POSIX `0700`) and `paths::brain_artifacts_dir(session_id)` (`brain/artifacts/<session_id>/`).
- **Durability Invariant**: Deleting `~/.vox/cache/` never touches `~/.vox/brain/`. Soft-deleting a session (`RULE-DB-09`) preserves `~/.vox/brain/artifacts/<session_id>/`. Hard-deleting a session (`RULE-DB-10`) and startup orphan sweeps remove `~/.vox/brain/artifacts/<session_id>/`.

### 7.2 Turso DB Migration v20 (`persistence/schema.rs`)
1. **Schema Migration (`SCHEMA_VERSION: u32 = 20`)**:
   Includes explicit v19 $\to$ v20 `ALTER TABLE` statements (idempotent column checks via `PRAGMA table_info(session_tool_calls)`):
   ```sql
   CREATE TABLE IF NOT EXISTS session_artifacts (
       artifact_id TEXT PRIMARY KEY,
       session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
       turn_id INTEGER NOT NULL,
       call_id TEXT,
       title TEXT NOT NULL,
       kind TEXT NOT NULL DEFAULT 'report' CHECK (kind IN ('report', 'plan', 'document')),
       filename TEXT NOT NULL,
       version INTEGER NOT NULL DEFAULT 1,
       byte_size INTEGER NOT NULL,
       created_at INTEGER NOT NULL,
       updated_at INTEGER NOT NULL
   );
   CREATE INDEX IF NOT EXISTS idx_session_artifacts_session_id ON session_artifacts(session_id, updated_at DESC);

   ALTER TABLE session_tool_calls ADD COLUMN parallel_group_id TEXT;
   ALTER TABLE session_tool_calls ADD COLUMN status TEXT NOT NULL DEFAULT 'completed' CHECK (status IN ('completed', 'failed', 'cancelled', 'backgrounded'));
   ALTER TABLE session_tool_calls ADD COLUMN metadata TEXT;
   ```
   *(Note: `filename` stores only `<artifact_id>.md`; full path resolves dynamically through `paths::brain_artifacts_dir(session_id).join(&filename)`, honoring `RULE-STORAGE-01` across `$VOX_HOME` moves. `is_error` is retained on `session_tool_calls` alongside `status`.)*

---

## 8. Part IV: Granular `tool_activity` IPC & Routing Completeness

### 8.1 `camelCase` Wire Payloads (`RULE-IPC-03` & `RULE-EVT-02`)
Every inner payload struct carries `#[serde(rename_all = "camelCase")]`:
```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolActivityPayload {
    StepGroupStarted(StepGroupStartedPayload),     // { turnId, stepIndex, groupId, calls }
    CallStarted(CallStartedPayload),               // { turnId, stepIndex, groupId, callId, toolName, args, startedAt }
    CallFinished(CallFinishedPayload),             // { turnId, stepIndex, callId, status, durationMs, summary, outputPreview, spilloverPath, error, metadata }
    QuestionPrompted(QuestionPromptedPayload),     // { turnId, callId, questions }
    QuestionResolved(QuestionResolvedPayload),     // { turnId, callId, status, answers }
    ArtifactReady(ArtifactReadyPayload),           // { turnId, callId, artifact }
}
```
*(Unthrottled `CallProgress` is omitted to uphold `RULE-EVT-02`; running/backgrounded `bash` cards fetch live tails on demand via `get_task_log_tail(taskId, lines)` when expanded by the user.)*

### 8.2 Complete IPC Command Surface & Remote Routing Registration
All new commands use `camelCase` parameters (`RULE-IPC-03`), MUST be registered in `services/remote/control/routing.rs` (`CommandClass::Remote`), and MUST respect `guard.rs` / `remote-control-spec.md §8.2.1` (Guard 4):
- **Permitted Desktop Reads (`PERMITTED_DESKTOP_READS`)**: `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail`.
- **Controller-Gated Mutation (Blocked from Desktop when remote controller active)**: `submit_user_answer`.
1. `submit_user_answer(sessionId: i64, turnId: u32, callId: String, answers: Vec<UserQuestionAnswer>, skipped: bool) -> Result<(), VoxIpcError>`
   where `UserQuestionAnswer { questionIndex: usize, header: String, selected: Vec<String>, customText?: String }`.
2. `continue_session(sessionId: i64) -> Result<ContinueSessionResult, VoxIpcError>`
   Enriched to return `{ session, turns, activities, activityGroups, artifacts }` in one round trip when resuming a session. `activityGroups` carries `ActivityStepGroup { groupId, turnId, stepIndex, calls }` because the flat `ActivityCallSummary` cannot expose turn/step identity without breaking its established shape.
3. `get_session_timeline(sessionId: i64) -> Result<SessionTimelineResult, VoxIpcError>`
   Returns `{ activities, activityGroups, artifacts }` strictly for **read-only** History `DetailPanel` inspection and page-refresh hydration (`useVoiceSessionStream.ts`) where `continue_session` cannot run because `continue_session` engages audio hardware.
4. `read_artifact(artifactId: String) -> Result<ArtifactDocument, VoxIpcError>`
   Lazy-loads full Markdown content from `~/.vox/brain/artifacts/` when the user clicks an artifact link.
5. `list_session_artifacts(sessionId: i64) -> Result<Vec<SessionArtifactSummary>, VoxIpcError>`
   Lists artifacts for a session.
6. `get_task_log_tail(taskId: String, lines?: u32) -> Result<String, VoxIpcError>`
   On-demand log tail for expanded `bash` / background task cards.

---

## 9. Part V: Frontend Vertical — `ai-elements`, Frameless Timeline, Bottom Drawer & Split Artifacts

### 9.1 Component Reuse (`ai-elements` / `shadcn`) & Frameless Agent UI
- Pull and adapt Vercel **`ai-elements`** primitives via the installed `shadcn` CLI (`app/package.json:48`):
  - `ChainOfThought` (collapsible step phases)
  - `Tool` (status pill, expandable input/output/diff)
  - `Artifact` (clickable document link card + panel container)
  - `Confirmation` (interactive question choices)
- **Frameless Assistant Invariant**:
  - **User messages**: Keep bubble framing (`Message from="user"` + `MessageContent` card styling) in `DialogueBubble.tsx` and `DetailPanel.tsx`.
  - **Agent Activity Timeline + Final Assistant Response**: Render **frameless directly on the ambient field** (`bg-transparent border-0 shadow-none p-0`)—removing the assistant card bubble from `DialogueBubble.tsx:55` and `DetailPanel.tsx:54` so timeline steps and spoken prose flow cleanly like modern agent UIs.
- **6 Canonical Statuses**: `pending` (muted dot), `running` (`Loader2` accent), `completed` (`--success`), `failed` (`--error`), `cancelled` (`--warning`), `backgrounded` (`--info` + expandable `get_task_log_tail` view).
- **Artifact Hyperlinks**: `artifact` tool results render compact clickable document pills/links in the timeline (document icon + title + `"Markdown"` badge) that open the full Markdown view on click via `read_artifact`.

### 9.2 `AskUserDrawer` (Composing Canonical Bottom `Drawer.tsx`)
- Composes `app/src/shared/ui/Drawer.tsx` without altering `Drawer.tsx`'s protected structure:
  - Opens automatically when `pendingQuestion !== null` (`height={48}`, `backdrop={false}` so the user still sees the Orb & timeline).
  - Header shows active question tab/stepper (`1 / N` + `header` labels so multi-question voice focus is unambiguous).
  - Body shows `question`, clickable option buttons (`label` + `description`, single or multi-select), and a custom text input (`"Or type / speak your answer..."`).
  - **Voice-to-Input-Box Binding**: When `interactionState === "AwaitingInput"`, incoming `transcript_partial` / `transcript_final` text streams live into the currently focused question's custom input box.
  - Fixed `<Drawer footer={...}>` renders **Skip** (`skipped: true`) and **Submit** (`answers`) buttons. If minimized via `Escape`/handle, a compact `"Question awaiting answer"` banner in `ActiveTranscript` re-opens the drawer.

### 9.3 `Home.tsx` Two-Column Slide-In Artifact Layout
- **Desktop (`>= 1024px`)**: When `activeArtifactId !== null`, `Home.tsx` transitions smoothly to `flex-row`:
  - **Left Column (`flex-1 min-w-[420px]`)**: Compressed ambient stage (`PipelineField`, scaled `VoxOrb`, `DynamicStatusBadge`, `ActiveTranscript` + `ActivityTimeline`, `HomeControls`). Dialogue stream flows cleanly inside the left column without colliding with the right edge.
  - **Right Column (`w-[48vw] max-w-[740px] min-w-[400px] border-l border-[rgba(var(--border),0.08)] bg-[rgb(var(--card))]/85 backdrop-blur-md`)**: Slides in from right with `ArtifactViewerPanel` (title, copy button, close button registered with `useOverlay` for `Escape`, and `<SmoothScrollArea>` + `<Markdown variant="document" />`).
- **Mobile (`< 1024px`)**: Opens inside Tier 2 `Drawer.tsx`.

---

## 10. Domain 7 Handoff Boundary (Out of Domain 6 Scope)

Deferred strictly to **Domain 7 (`Vox Headless CLI, Honest Benchmark Suite & Self-Improving Harness`)**:
- Standalone `vox-cli` headless binary over `vox_lib::harness`, Terminal-Bench / SWE-bench adapters, `/create-eval` near-miss distribution telemetry, and offline ADAS/RHI scaffolding optimizer.
- Domain 6 cleans up stale v1 `spoken_filler` references in `evals/agentic-tool/main.rs`, `evals/agentic-tool/tools/web_search.rs`, and `probe.rs` tests so the workspace compiles and passes cleanly.

---

## 11. Complete Black-Box Seam Matrix & Mutant Specifications (Pattern A / TDD)

Every test follows `testing-style-guide.md`: `PURPOSE`, `SCENARIO`, `ASSERTS`, `CLASS`, and two-ended `MUTANT` seeds (**Wiring** + **Behavioral**).

### Backend Rust Seam Tests (`app/src-tauri/tests/harness_loop_test.rs` & `remote_security_test.rs`)

1. **`test_d6_01_parallel_batch_executes_concurrently_without_barrier`**
   - *PURPOSE*: Prove `ToolExecutionMode` removal enables true concurrent batch execution via deterministic synchronization (zero wall-clock sleeps).
   - *SCENARIO*: Register 2 test tools (`BarrierA`, `BarrierB`) sharing a `tokio::sync::Barrier::new(2)` plus `read_file`; model emits all 3 in Step 1.
   - *ASSERTS*: Batch completes without deadlock within 2s; all 3 outcomes returned in original declaration order.
   - *CLASS*: Concurrency / Barrier.
   - *MUTANTS*: (Wiring) `execute_batch` loops sequentially (`for call in calls { execute_tool(...) }`) $\to$ deterministic deadlock; (Behavioral) outcome sort removed $\to$ declaration order mismatch.

2. **`test_d6_02_ask_user_pre_scan_halts_trailing_mutations_and_preserves_bijection`**
   - *PURPOSE*: Prove P0-1 pre-scan runs `calls[0..ask_idx]`, stops before `calls[ask_idx+1..]`, and preserves 1:1 `tool_calls` $\leftrightarrow$ `Role::Tool`.
   - *SCENARIO*: Model emits `[read_file("a.txt"), ask_user(...), write_file("forbidden.txt", "x")]`.
   - *ASSERTS*: `read_file` runs; `"forbidden.txt"` is never created on disk; skipped fallback outcome (`is_error: true`) committed for `write_file`; Step $K+1$ LLM request contains valid 3-to-3 `tool_calls`/`Role::Tool` pairing.
   - *CLASS*: Safety / Protocol Bijection.
   - *MUTANTS*: (Wiring) launch all calls in `join_all` before checking `ask_user` $\to$ `"forbidden.txt"` created; (Behavioral) omit fallback outcome synthesis $\to$ history bijection fails.

3. **`test_d6_03_file_lock_registry_prevents_lost_updates_across_symlink_and_direct_path`**
   - *PURPOSE*: Prove `FileLockRegistry` serializes same-file mutations (including symlinks) while keeping memory bounded.
   - *SCENARIO*: File has 10 numbered lines (`L1..L10`); batch emits 10 concurrent `edit_file` calls—5 targeting the real path, 5 targeting a symlink to the same file, each editing a disjoint line.
   - *ASSERTS*: All 10 edits survive on disk (0 lost updates); after completion, `FileLockRegistry::live_lock_count() == 0`.
   - *CLASS*: Concurrency / Resource Lock.
   - *MUTANTS*: (Wiring) `FileLockRegistry` no-op pass-through $\to$ read-modify-write drops edits; (Behavioral) skip `canonicalize` $\to$ symlink and direct path take separate locks and drop edits.

4. **`test_d6_04_write_file_preserves_permissions_symlinks_and_handles_relative_names`**
   - *PURPOSE*: Prove standard `{ path, content }` handles bare filenames, missing nested dirs, symlink targets, and `0755` executable mode preservation.
   - *SCENARIO*: Write to `"bare_rel.txt"`, `"nested/dir/a.txt"`, and a `0755` script symlink target.
   - *ASSERTS*: All succeed; symlink stays a symlink; `0755` mode preserved; returned observation does not echo file body.
   - *CLASS*: Tool Contract.
   - *MUTANTS*: (Wiring) `create_dir_all(parent)` called on empty `Path::new("")` $\to$ errors on `"bare_rel.txt"`; (Behavioral) atomic rename overwrites symlink instead of resolved target.

5. **`test_d6_05_edit_file_multi_hunk_crlf_preservation_and_ambiguity_diagnostics`**
   - *PURPOSE*: Prove multi-hunk `edits`, `prepare_edit_arguments` (`old_string`/`new_string`), CRLF preservation, and overlap/multi-match rejection.
   - *SCENARIO*: CRLF file edited with 3 `edits`; second call uses legacy `{ old_string, new_string }`; third call passes overlapping spans; fourth passes ambiguous `old_text` matching lines 4 & 18.
   - *ASSERTS*: First 2 succeed preserving `\r\n` on untouched lines; third rejects atomically leaving disk untouched; fourth error names lines `4` and `18`.
   - *CLASS*: Tool Contract / Atomicity.
   - *MUTANTS*: (Wiring) skip `prepare_edit_arguments` $\to$ flat `old_string` fails; (Behavioral) unconditional LF writeback $\to$ CRLF corrupted.

6. **`test_d6_06_read_file_limits_self_truncation_directory_and_utf8_guards`**
   - *PURPOSE*: Prove default `limit: 500`, `TruncationPolicy::None` preserving footer, NUL binary guard, directory error, and `offset > total_lines` notice.
   - *SCENARIO*: Read 600-line file (no limit arg), binary file, directory, invalid UTF-8 bytes, and `offset: 9999`.
   - *ASSERTS*: Default returns 500 lines + `(Showing lines 1-500 of 600. Use offset=501 to continue.)`; footer intact; clear errors on binary/dir/UTF-8.
   - *CLASS*: Tool Contract.
   - *MUTANTS*: (Wiring) `TruncationPolicy::HeadTail` truncates pagination footer; (Behavioral) missing NUL check leaks binary bytes.

7. **`test_d6_07_ask_user_same_turn_awaiting_input_voice_draft_and_submit`**
   - *PURPOSE*: Prove P0-2 `AwaitingInput` state, voice STT non-interruption, and same-turn `oneshot` continuation.
   - *SCENARIO*: Turn 1 invokes `ask_user`; router enters `AwaitingInput`; VAD fires `SpeechStart` + `TranscriptFinal("use Turso")`; then `submit_user_answer` fires; Model finishes Turn 1.
   - *ASSERTS*: `SpeechStart` in `AwaitingInput` does NOT cancel `turn_cancel_token` or increment `turn_id`; `turns` table contains ONE clean row (no split Q&A turn); Turn 1 history shows 1:1 `ask_user` $\to$ `Role::Tool` $\to$ final assistant answer.
   - *CLASS*: State Machine / Voice Seam.
   - *MUTANTS*: (Wiring) `on_speech_start` treats `AwaitingInput` like `Working` barge-in $\to$ cancels turn; (Behavioral) `submit_user_answer` drops `oneshot` or pushes `Role::User` mid-tool batch.

8. **`test_d6_08_ask_user_double_submit_and_stop_turn_teardown`**
   - *PURPOSE*: Prove idempotent first-responder `.take()` on `PendingQuestion` and clean cancellation on `StopTurn` / `EndSession` / `PauseSession`.
   - *SCENARIO*: (a) Dispatch two concurrent `submit_user_answer` calls; (b) on a second `AwaitingInput` turn, send `StopTurn`.
   - *ASSERTS*: Second submit is rejected cleanly without double-resuming; `StopTurn` emits `QuestionResolved { status: "dismissed" }`, commits `"Tool execution cancelled"` for `call_id`, and returns to `Ready`.
   - *CLASS*: Concurrency / Teardown.
   - *MUTANTS*: (Wiring) `pending_question` not cleared on `StopTurn` $\to$ dangling `oneshot`; (Behavioral) non-atomic read-then-clear causes double dispatch.

9. **`test_d6_09_realtime_actor_executes_tools_emits_activity_and_hides_ask_user`**
   - *PURPOSE*: Prove P0-4: `RealtimeActor` executes `ToolDomain::All` tools, emits `tool_activity` (`camelCase`), persists `session_tool_calls`, and excludes `ask_user` in `Realtime` mode.
   - *SCENARIO*: Mock Gemini Live WebSocket emits `toolCall` for `write_file` and `artifact`; inspect `setup` frame `functionDeclarations`.
   - *ASSERTS*: `setup` contains 9 tools and excludes `ask_user`; `write_file` & `artifact` execute, emit `CallStarted`/`CallFinished`/`ArtifactReady`, send `toolResponse`, and persist DB rows.
   - *CLASS*: Realtime Wire Parity.
   - *MUTANTS*: (Wiring) `RealtimeActor` drops `tool_activity` emission; (Behavioral) `ask_user` leaks into `PipelineMode::Realtime` `setup` frame.

10. **`test_d6_10_brain_artifacts_db_v20_soft_vs_hard_delete_and_session_hydration`**
    - *PURPOSE*: Prove P0-5 + IPC hydration: `~/.vox/brain/artifacts/`, DB v20 `session_artifacts` + `session_tool_calls` columns, `continue_session`, `get_session_timeline`, `read_artifact`, and soft-delete safety.
    - *SCENARIO*: Run turn creating artifact + parallel tools; wipe `~/.vox/cache/`; soft-delete session; inspect disk; restore; then hard-delete session.
    - *ASSERTS*: Cache wipe leaves Brain `.md` intact; soft-delete preserves Brain `.md`; `continue_session` & `get_session_timeline` hydrate exact `parallel_group_id`, `status`, and artifacts; `read_artifact` returns markdown; hard-delete purges Brain directory.
    - *CLASS*: Persistence / Lifecycle.
    - *MUTANTS*: (Wiring) soft-delete purges `brain/artifacts/<session_id>/`; (Behavioral) v19 $\to$ v20 migration fails on existing v19 DB.

11. **`test_d6_11_ipc_camel_case_and_remote_routing_completeness`**
    - *PURPOSE*: Prove P0-3: all `ToolActivityPayload` JSON fields serialize as `camelCase` (`RULE-IPC-03`) and all 5 new IPC commands pass `remote_security_test` routing completeness.
    - *SCENARIO*: Serialize every `ToolActivityPayload` variant and run `classify_command` on `submit_user_answer`, `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail`.
    - *ASSERTS*: Zero `snake_case` field keys in JSON; all commands resolve to `CommandClass::Remote`.
    - *CLASS*: Contract / Security.
    - *MUTANTS*: (Wiring) omit command from `ROUTING_TABLE` $\to$ static test fails; (Behavioral) omit `rename_all = "camelCase"` on payload struct.

### Frontend Vitest DOM Tests (`app/src/test/`)

12. **`test_d6_12_activity_timeline_live_groups_parallel_clusters_and_frameless_prose`**
    - *ASSERTS*: `StepGroupStarted` $\to$ `CallStarted` $\to$ `CallFinished` updates live; parallel tools render inside concurrent group; user message renders in bubble while `ActivityTimeline` and assistant response render frameless without bubble card borders.
13. **`test_d6_13_ask_user_bottom_drawer_options_voice_draft_skip_and_submit`**
    - *ASSERTS*: `QuestionPrompted` opens bottom `Drawer`; incoming `transcript_partial`/`transcript_final` during `AwaitingInput` populates active question input box; clicking option + Submit invokes `submit_user_answer` with structured `UserQuestionAnswer[]`; Skip sends `skipped: true`.
14. **`test_d6_14_artifact_hyperlink_triggers_two_column_split_desktop_and_drawer_mobile`**
    - *ASSERTS*: Clicking artifact link calls `read_artifact`, compresses `Home.tsx` into 2-column split on desktop (`>= 1024px`) with `ArtifactViewerPanel` + `Escape` dismissal via `overlayStack`, and renders inside `Drawer` on mobile (`< 1024px`).
15. **`test_d6_15_session_hydration_and_task_log_tail_expansion`**
    - *ASSERTS*: `continueSession` and `getSessionTimeline` hydrate historical `ActivityTimeline` + artifact links across reload; expanding a `backgrounded` bash card invokes `get_task_log_tail` on demand.

---

## 12. Human Sign-Off Gate

This Revision 2 specification closes all 5 Tech Lead P0 defects, integrates all User UX/UI requirements (`AwaitingInput` voice-to-input-box, Bottom `Drawer`, `ai-elements`, frameless assistant UI, `continue_session` enrichment), hardens all 10 tool schemas, and specifies 15 two-ended mutant-seeded seam tests.
Upon Lead clearance and User sign-off, copy into `docs/plans/phase14/domain-6-tool-registry.md` and proceed to `domain-6-plan.md` + subagent orchestration.
