# Phase 15B — `0.8.94` Realignment Loop (Phase One)

> Tool: `/create-loop`. This is the loop skeleton plus the detail for the active
> phase only. Later layers stay coarse on purpose. Runtime steering:
> `/orchestrate`. Specs are the source of truth at every gate.

## 0. Overall Goal

Resolve the 10 tickets across three tracks:

- **Track 1 (Observability):** JSON file logging, gateway observability
  middleware, IPC error envelope alignment, real LLM token usage + turn spans.
- **Track 2 (CLI v1.1):** `vox run`, `vox session`.
- **Track 3 (Harness realignment + UI):** tool pruning + `bash` contract,
  skill catalog + `load_skill`, disk-only artifacts + TTS link stripping,
  enriched wakeups + `ask_user` / timeline polish.

Every gate stays green. At least two independent sub-agents run
`/review-ui` themselves. The orchestrator also captures the real GUI and
reviews screenshots. The loop ends at HITL-2, where the user tests basic
functionality through the UI.

**Phase Two (evals, hill climbing, full UI optimization) is out of scope.**
It opens as a new loop after HITL-2 approval.

## 1. Scope Boundary (strict)

- **In:** the 10 tickets listed in the user brief, and only the spec rules
  they name.
- **Out:** Phase Two evals and harness scoring; UI redesign beyond review
  findings; `vox serve --tray`, `vox pair`, `vox tui`, `vox mcp`;
  `backlog.md` §6 (remote gateway parity) and §8 (gateway arg
  normalization); any v2.0 live-session verbs.

## 2. HITL Decisions (2026-12-20)

| Decision | Choice |
| :--- | :--- |
| Topology | Everything serial in the main tree. No worktree. Order: Track 1 → Track 2 → Track 3. |
| GUI capture | Real Tauri GUI + `grim` (installed during execution). Headless Chrome only for `/review-ui` scripts that already use it. |
| Mid-loop smoke gate | None. HITL-2 is the only gate after HITL-1. |
| Track 1/3 dependency | Serialized. They share `harness/**`, `commands/gateway.rs`, `core/events.rs`, `core/state.rs`. |

Baseline at HITL-1 (HEAD `ee620a885`, clean tree):

- `./scripts/verify-targets.sh` → `OK: both targets compile with 0 warnings / 0 errors.`
- `pnpm --dir app build && pnpm --dir app lint:arch && pnpm --dir app test -- --run`
  → build OK, lint-arch OK, 292/292 tests pass.

The ticket text says `cd app/src-tauri && ./scripts/verify-targets.sh`.
That path is stale after `285c392`; the root `./scripts/verify-targets.sh`
is the gate.

## 3. Correctness Directive

Correctness beats speed. No compatibility shims, no duplicate seams, no
"temporary" architecture that survives a batch. Each batch ends green on
its stated gate before the next starts. Spec drift is a stop condition,
not a silent adaptation. A sub-agent that cannot meet its gate reports the
blocker; it never weakens the gate.

## 4. Complexity Assessment

- 10 tickets, three tracks, one shared workspace.
- 6 persistent sub-agent roles plus 3 clean-room reviewers.
- Long run (multiple `--release` gates). Scheduled check-ins every 30
  minutes while implementation runs.
- UI review needs a running GUI and browser scripts, not just unit tests.
- Skeleton depth: full (6 layers, 2 HITL gates).

## 5. Layers

### Layer 0 — Recon & Contract Lock
**Goal:** Freeze the baseline and lock file ownership.

- Phase 0.1 — Baseline gate. **Done:** verify-targets OK; frontend
  build/lint/test 292/292 at `ee620a885`.
- Phase 0.2 — Ownership matrix + this plan/checklist. Type: research.

### Layer 1 — Track 1: Observability
**Goal:** Land tickets 01–04 in `vox-core`, the shell, and the frontend
error surface.

- Phase 1.1 — Batch A: T1-01 + T1-02. **Complete:** `04277dad0`, `197e17648`.
- Phase 1.2 — Batch B: T1-03. **Detailed in §10.**
- Phase 1.3 — Batch C: T1-04. Coarse in §11 until Batch B lands. Split from
  Batch B because it changes the provider event contract, the actor, the
  streaming router, step auditing, and the turn loop.
- Phase 1.4 — Track 1 evidence: `verify-targets.sh`; `ipc_command_registration`,
  `remote_security`, `harness_loop`; JSONL boot proof; redaction proof.
- **SG1:** Test Engineer. Fail → repeat the owning batch.

### Layer 2 — Track 2: CLI v1.1
**Goal:** Land `vox run` and `vox session` in `cli/vox-cli`.

- Phase 2.1 — T2-01 `vox run`.
- Phase 2.2 — T2-02 `vox session`.
- Phase 2.3 — Merge evidence: `verify-targets.sh`, `cli_e2e_test` once.
- **SG2:** Test Engineer. Fail → repeat the owning ticket phase.

### Layer 3 — Track 3: Harness Realignment & UI
**Goal:** Land tickets 01–04 and reach `0.8.94`.

- Phase 3.1 — T3-01 prune tools, `bash` contract, async titling.
- Phase 3.2 — T3-02 skill catalog, `workspace_root`, `load_skill`.
- Phase 3.3 — T3-03 disk artifacts, link interception, TTS stripping.
- Phase 3.4 — T3-04 enriched wakeups, `ask_user` / timeline polish.
- Phase 3.5 — Version bump + full frontend suite.
- Phase 3.6 — Track 3 evidence: `verify-targets.sh`; `harness_loop`,
  `database_persistence_boundary`, `remote_security`.
- **SG3:** Test Engineer. Fail → repeat the owning ticket phase.

### Layer 4 — UI Deep Review & Fix Loop
**Goal:** Two independent UI reviews plus the orchestrator visual pass.

- Phase 4.1 — Capture harness: install `grim`, build and launch the GUI,
  seed data, script inputs, capture screenshots.
- Phase 4.2 — UI Reviewer A runs `/review-ui` (clean-room, contract focus).
- Phase 4.3 — UI Reviewer B runs `/review-ui` independently (clean-room,
  `AskUserDrawer` / `ActivityTimeline` / artifacts / perf focus).
- Phase 4.4 — Triage + fix batch.
- Phase 4.5 — Re-review in the same persistent reviewer threads.
- **SG4:** Reviewer A and Reviewer B both PASS. Fail → repeat 4.4.

### Layer 5 — Phase One Acceptance
**Goal:** Prove the whole thing, then hand it to the user.

- Phase 5.1 — Clean-room backend review of the full diff.
- Phase 5.2 — Full verification: `verify-targets.sh`, `scripts/test.sh`
  tier `all`, frontend build/lint/test.
- Phase 5.3 — Close-out: work log, checklists, version bump commit bundle.
- **SG5:** Backend Reviewer PASS.
- **HITL-2:** User tests the UI. Approval closes Phase One.

## 6. Sub-Agents (persistent identities)

| Name | Persists across | Grades against | Must report |
| :--- | :--- | :--- | :--- |
| Backend Engineer (Core/Harness) | Layers 1 & 3 | specs, plan, backend rules | Diff, gate output, deviations, unverified items |
| Backend Engineer (CLI) | Layer 2 | `cli-spec.md` v1.1 | Diff, e2e output, deviations |
| Frontend Engineer | Layers 3 & 4 | `DESIGN.md`, `/impeccable`, frontend rules | Diff, script results, UX trade-offs |
| Test Engineer | Layers 1–3, 5 | `/create-test`, testing style guide | Per-binary pass/fail, root causes, no weakened assertions |
| UI Reviewer A | Layer 4 rounds | `/review-ui`, `DESIGN.md`, `/impeccable` | Full tiered report + Backend Asks |
| UI Reviewer B | Layer 4 rounds | Same, different focus | Full tiered report + screenshots |
| Backend Reviewer | Layer 5 | `/review`, specs, rules | PASS/FAIL + blocking findings |

Implementation agents never write tests. The Test Engineer never edits
`src/**`. Reviewers never fix code.

## 7. Gates

| Gate | Owner | Pass condition | On fail |
| :--- | :--- | :--- | :--- |
| SG1 | Test Engineer | Track 1 named binaries green; JSONL + redaction proof | Repeat 1.1/1.2 |
| SG2 | Test Engineer | `cli_e2e_test` green | Repeat 2.1/2.2 |
| SG3 | Test Engineer | Track 3 seams + frontend suite green | Repeat owning ticket |
| SG4 | UI Reviewer A + B | Both PASS; no unresolved 🔴 or unsigned T3 | Repeat 4.4 |
| SG5 | Backend Reviewer | PASS, no blockers | Repeat owning track phase |

Gates never approve scope. They approve only their named condition.

## 8. Scheduled Check-Ins

Every 30 minutes while Layers 1–3 run. Cancel at SG3. Adversarial prompt:
"Did every ticket get a real compile/test, or is a gate assumed green? Is
the current batch coasting on vague scope? Has any agent repeated a failed
attempt without a new hypothesis? Is a cargo command running twice at
once?" Check-ins never approve.

---

## 9. Layer 1 Phase 1 Detail — Batch A (T1-01 + T1-02)

### 9.1 Target end-state

- The daily rolling file log emits one valid JSON object per line, with
  timestamp, level, target, thread ID, message, and span fields. The
  console layer still writes ANSI text to `stderr`.
- `env_logger` is no longer a normal dependency of `vox-core`. It stays
  available to dev targets that use it.
- Every `CommandGateway::dispatch` call logs command, duration, outcome,
  and redacted args. High-frequency read-only commands log at `debug`.
- Remote-forward rejection paths in the shell reject with a structured
  `VoxIpcError`.

### 9.2 Grill resolutions

1. **Stale gate path.** Use root `./scripts/verify-targets.sh`. Ticket text
   is stale. Do not edit the ticket; record it in the work log.
2. **`env_logger` is not unused.** `rg` finds real users in
   `crates/vox-core/tests/e2e_voice_pipeline_test.rs`,
   `crates/vox-core/benches/pipeline_bench.rs`, and
   `crates/vox-core/evals/agentic-tool/main.rs`. It is declared under
   `[dependencies]`. Resolution: move it to `[dev-dependencies]`, do not
   delete it. Deleting it breaks those targets.
3. **Tauri IPC does not pass through `dispatch`.** Shell `#[tauri::command]`
   wrappers call domain functions directly (example:
   `ipc/pipeline.rs:29` → `vox_core::commands::pipeline::start_session`).
   Only `vox.sock` (`core/control.rs:287`), the remote gateway
   (`services/remote/control/gateway.rs:66`), and `vox-cli` (`models.rs`)
   call `CommandGateway::dispatch`. Routing all Tauri commands through the
   gateway is a large architectural change and a non-goal here.
   **Decision:** the middleware covers every `dispatch` caller. The Tauri
   wrapper surface remains unlogged at the gateway layer. This coverage
   limit is recorded in the work log, not hidden.
4. **Caller surface.** Keep the `dispatch` signature unchanged. The ticket
   says "when available"; it is not available without touching every
   caller and test. YAGNI. Revisit if a real need appears.
5. **High-frequency commands.** Explicit const list, not a prefix
   heuristic: `get_runtime_snapshot`, `get_settings`, `get_active_tasks_count`,
   `list_tasks`, `get_sessions`, `get_turns`, `get_session_timeline`.
   Unit-tested.
6. **Redaction.** Recursive JSON walk. Redact a value when its key
   (lowercased) contains any of: `api_key`, `apikey`, `token`, `secret`,
   `password`, `authorization`, `credential`. Also redact all values under a
   `cloud_keys` object. Replacement string is a fixed marker, never a
   prefix of the secret.
7. **JSON feature.** Workspace `tracing-subscriber` gains the `json`
   feature. The installed 0.3 API is checked before writing (thread IDs in
   JSON output must be proven, not assumed).
8. **File naming.** Keep the existing `vox.log` rolling prefix. The spec's
   `*.jsonl` wording describes content format; renaming is out of ticket
   scope.

### 9.3 Blast radius and batching

Shared surface: logging initialization and the gateway dispatch entry
point. Both tickets touch observability, so they ship as one batch with
one compile gate. Each ticket still gets its own commit.

**Batch A:** depends on Layer 0 baseline.

- Expected build state: green throughout. The two changes are independent
  and small.
- Done means:
  - `./scripts/verify-targets.sh` exit 0.
  - A real `vox-cli` invocation with `VOX_HOME` in a temp dir writes
    parseable JSONL with a thread ID.
  - A dispatch with a fake secret logs the redaction marker, not the
    secret.
  - `rg 'println!|eprintln!' crates/vox-core/src` = 0.
  - Redaction and high-frequency classification unit tests pass.

### 9.4 Risks / inferred

- JSON thread-ID support is version-dependent. Prove with the installed
  crate source or a runtime sample.
- `tracing-subscriber` `json` feature changes the dependency graph
  (`serde_json` is already present). Lockfile may change.
- The Tauri wrapper coverage gap (item 3) needs a work-log entry and a
  reviewer note.
- The shell rejection mapping uses `VoxIpcError::Network` for `LinkError`;
  precise category mapping is deferred to the remote-parity backlog item.

### 9.5 Requirement coverage

- T1-01: all checklist items land in Batch A. `env_logger` removal is
  re-read as "remove from the normal dependency set".
- T1-02: all checklist items land in Batch A except the Tauri surface
  breadth, which is resolved as a recorded coverage limit (item 3).

---

## 10. Layer 1 Phase 2 Detail — Batch B (T1-03)

### 10.1 Target end-state

One wire discriminator: `{ "code": "<VoxIpcError category>", "message": "..." }`.
Rust serde, the TypeScript guard, and the regression seeds agree. Docs are
already aligned (`RULE-IPC-04`). No compatibility alias.

### 10.2 Grill resolutions

1. **Who consumes the discriminator?** Exactly one production TS site:
   `app/src/services/pipelineService.ts` (`VoxIpcError` shape, the `in` guard,
   and the `InvalidState` check). `ipcError.ts` reads only `message`; its
   comment is stale. No other `error_type` reference exists outside docs.
2. **Do Rust tests assert the wire field?** No. `rg error_type` at HEAD shows
   only the serde attribute in `core/error.rs`. No Test Engineer relay.
3. **Keep `content = "message"`.** Only the tag changes. This yields the exact
   spec shape for all 9 newtype variants.
4. **Frontend test seeds are mechanical.** Six literal seed objects in
   `pipelineService.regression.test.ts` rename the field; assertions stay.

### 10.3 Blast radius and batching

- Backend: `crates/vox-core/src/core/error.rs` (one attribute line).
- Frontend: `app/src/services/pipelineService.ts`,
  `app/src/shared/lib/ipcError.ts`,
  `app/src/test/pipelineService.regression.test.ts`.
- Expected build state: green throughout. The Rust and TS trees do not share a
  compile unit.
- Done means:
  - `./scripts/verify-targets.sh` exit 0.
  - `pnpm --dir app build && pnpm --dir app lint:arch && pnpm --dir app test -- --run`
    green.
  - `rg error_type crates app/src docs/specs` = 0.

### 10.4 Risks

- A runtime rejection shape mismatch would surface only in the GUI. The Tauri
  `InvokeError` serializes the `VoxIpcError` value, so the tag change is the
  whole wire change. UI review in Layer 4 covers it.

---

## 11. Layer 1 Phase 3 Detail — Batch C (T1-04)

### 11.1 Target end-state

- Provider streams carry real token usage. The actor forwards it. The router
  accumulates it per step. `[StepAudit]` and `session_steps` prefer it and fall
  back to `ContextBudgetStage` estimates only when it is absent.
- Every generation dispatch logs provider kind and model id.
- Each turn runs inside an `assistant_turn` span carrying `session_id` and
  `turn_id`.

### 11.2 Traced anchors (orchestrator, HEAD `673849ec`)

- `LlmStreamEvent` at `provider.rs:203`; `LlmResponse` mirrors it at
  `actor.rs:26`; the router consumes it at `streaming/router.rs:260-320`.
- `StreamRoutingHandles` (`router.rs:56`) already carries
  `accumulator: Arc<Mutex<TurnAccumulator>>`; `steps.rs` reads
  `ctx.stream_handles` at `:780`. Usage rides this path, not a new global.
- `steps.rs:716-732` computes completion/prompt estimates; `[StepAudit]` at
  `:755`; persistence at `:766-780`.
- `chat_completions.rs` sends `include_usage` at `:180`, but the chunk struct
  (`:20`) has no `usage` field and the stream loop (`:370`) never reads one.
- `responses.rs` has no usage parsing. `ollama.rs` chunk has only `done`
  (`:37`) and ignores `prompt_eval_count` / `eval_count`.
- `actor.rs handle_generate` has the provider `Arc` and request, but the
  provider trait exposes `kind()` only, not the model id.
- `loop.rs execute_turn` (`:33`) has `req.turn_id` and
  `req.app_state.conversation_id`; `run_cognitive_loop` starts at `:57`.

### 11.3 Grill resolutions

1. **Usage carrier:** extend the existing `TurnAccumulator` /
   `StreamRoutingHandles` path. No new static or global.
2. **Fallback:** `Option<TokenUsage>`. Steps uses estimates only when `None`;
   never mix real and estimated halves.
3. **Provider/model identity:** extend the provider trait with a model
   identifier accessor (single source) or pass the resolved id in
   `LlmCommand::Generate`. Choose the narrower after tracing and report it.
4. **Ordering:** the final usage chunk can arrive before `Finished`.
   Accumulate last-wins.
5. **Sidecar:** if it rides `chat_completions`, it is covered. Else parse only
   where the upstream supplies usage. Never invent numbers.
6. **Span:** wrap `execute_turn` in `assistant_turn` with `session_id` from
   `conversation_id` and `turn_id`. Use `tracing::Instrument`; no manual
   enter/exit across awaits. Fields must be recorded, not only in message text,
   so they appear in JSONL.

### 11.4 Blast radius and batching

- Wide and atomic: provider event → actor → router → steps share enum
  exhaustiveness. Expected build state: red until all arms land. Marked
  accordingly.
- Files (compiler may enumerate more): `provider.rs`, `actor.rs`,
  `transport/{chat_completions,responses,ollama,mod}.rs`, `router.rs`,
  `steps.rs`, `loop.rs`, and the provider implementations for the model id.
- Done means:
  - `./scripts/verify-targets.sh` exit 0.
  - `harness_loop_test` whole binary once, green.
  - New usage-parsing unit test passes in one filtered run.
  - A run log shows a usage line with real numbers and the turn span fields.

### 11.5 Risks

- Enum exhaustiveness forces the batch to be atomic.
- Some providers omit usage; the fallback must be proven, not assumed.
- The model-id accessor must not duplicate model resolution.
- The span must not be entered manually across awaits.

---

## 12. Layer 2 Phase 1 Detail — Batch D (T2-02 `vox session`)

### 12.1 Target end-state

`vox session list|show|delete` works in `cli/vox-cli`. It boots Client
`HeadlessTextAgent` (same pattern as `vox models`, C0 ruling b), prints primary
output on `stdout` (text table or `--format json`), errors on `stderr`, and
exits `0`/`1`/`2`. Soft delete by default; `--hard` keeps existing core cascade
and artifact-dir purge behavior.

### 12.2 Grill resolutions (traced)

1. The gateway is the only domain entry (RULE-ARCH-08). Commands:
   `get_sessions {projectId?}`, `get_turns {sessionId}`,
   `get_session_timeline {sessionId}`, `delete_session {sessionId, hard?}`.
   The CLI calls the gateway directly, so it uses the gateway's snake_case arg
   keys, exactly like `models.rs` (`model_id`).
2. `models.rs` owns `with_client_state` privately. It now has two consumers →
   move it to a shared CLI module. Do not duplicate boot code (ZBC, CSG-05).
3. `session show` prints session metadata + turns. Use the timeline only if the
   turn list lacks the needed fields. Trace first; never double-fetch.
4. `--format` defaults to text. `json` prints one machine-readable object on
   `stdout`. Logs stay off `stdout` (RULE-CLI-02).
5. Exit codes: `0` success, `1` runtime/DB failure, `2` clap usage (automatic).
6. Session CRUD needs no models. No model gate.

### 12.3 Blast radius

- `cli/vox-cli/src/main.rs`: `Session` subcommand + format enum.
- `cli/vox-cli/src/session.rs` (new): list/show/delete.
- `cli/vox-cli/src/models.rs`: extract the shared boot helper (move only).
- `cli/vox-cli/src/client.rs` or a new `boot.rs`: shared `with_client_state`.
- Tests: Test Engineer extends `cli_e2e_test` in a relay. The Backend Engineer
  must not edit tests.

Expected build state: green throughout.

### 12.4 Done means

- `./scripts/verify-targets.sh` exit 0.
- Manual run against a temp `VOX_HOME`: create a session through the gateway,
  then `list`, `show`, soft `delete`, `--hard` delete; correct output and exit
  codes.
- No incremental cargo loops.

---

## 13. Layer 2 Phase 2 Detail — Batch E (T2-01 `vox run`, coarse)

- **Gap found during scoping:** `HeadlessTextAgent` has no production path to
  execute a harness turn. `TurnExecutionRequest` is only constructed inside
  `pipeline/assistant/transcript.rs`, and `submit_text_input` requires the
  router, which the headless profile does not start.
- **Resolution direction:** add the narrowest core entry point for a headless
  text turn (core owns provider, LLM actor, and harness mount), then let the CLI
  consume events and handle `ask_user` on `stderr`/`stdin`. Never duplicate
  harness wiring in `vox-cli`.
- Detailed only after Batch D lands.

---

## 14. Layer 2 Phase 2 Detail — Batch E (T2-01 `vox run`)

### 14.1 Target end-state

`vox run [-c|--continue] [-s|--session <id>] [-m|--model <id>]
[--format text|json|stream-json] [--non-interactive] [<message...>]`
executes one or more harness turns in Client `HeadlessTextAgent` mode:

- Prompt from `<message...>` or piped `stdin`; interactive TTY with no prompt
  exits `2` (RULE-CLI-09).
- Assistant tokens and tool activity go to `stdout` in the requested format.
  Diagnostics and `ask_user` prompts go to `stderr` only (RULE-CLI-02).
- `ask_user`: interactive TTY prints questions on `stderr`, reads `stdin`, then
  dispatches `submit_user_answer` through the gateway. `--non-interactive` or
  closed `stdin` submits `{ skipped: true }` immediately.
- Exit codes `0` success, `1` runtime/provider/DB failure, `2` usage.

### 14.2 Traced anchors (orchestrator, HEAD `6a858b3e5`)

- `TurnExecutionRequest` is built only at
  `pipeline/assistant/transcript.rs:51`; `Harness::execute_turn` at
  `harness/chassis.rs:537`.
- `submit_text_input` (`commands/pipeline.rs:301`) needs an engaged pipeline and
  the router; `HeadlessTextAgent` starts no router. It cannot drive `vox run`.
- `dispatch_llm_generation` (`harness/stages/dispatch.rs:13`) errors without an
  `LlmCommand` sender. `spawn_llm_worker(rx, provider)` (`actor.rs:129`) is the
  reusable worker.
- `PendingQuestion` is stored in `PipelineAtomics`
  (`pipeline/assistant/mod.rs:284-294`) and resolved by
  `submit_user_answer` (`commands/pipeline.rs:430`), which validates the active
  session id.
- `with_client_state` now lives in `cli/vox-cli/src/boot.rs` (Batch D).
- `HeadlessTextAgent` keeps the harness `None` until the first turn
  (`runtime.rs:34-39`).

### 14.3 Design

1. **Core entry point** in `crates/vox-core/src/harness/headless.rs`:
   `run_text_turn(state, query, session: SessionSelection, model_override)`
   returns the outcome plus the resolved session id.
   - Resolve session: `-s`/`-c` → `continue_session`; otherwise create a session
     row through the existing persistence/command path and set
     `conversation_id`.
   - Ensure a provider: create it from settings, with an ephemeral model
     override applied to a clone (never persisted). Store it in
     `state.llm_provider`.
   - Spawn one `spawn_llm_worker` for the turn; send `Shutdown` after.
   - Build the request with `tts_tx = None`, `pipeline_tx = None`, fresh
     pending-job counter, the existing accumulator and cancel tokens,
     `routing_ctx` for the Assistant owner, and `state.event_sink` as emitter.
   - Execute `Harness::execute_turn`, then clean up.
2. **CLI** in `cli/vox-cli/src/run.rs`: a `RunEventSink` that forwards events to
   a main-thread channel. The turn runs on the tokio runtime; the main thread
   consumes events, formats output, and answers questions by dispatching
   `submit_user_answer`.
3. **No harness wiring in the CLI.** All request construction stays in core.

### 14.4 Blast radius

- `crates/vox-core/src/harness/headless.rs` (new) + `harness/mod.rs`.
- Possibly `services/llm/**` if the provider factory needs an ephemeral
  override path (report first if so).
- `cli/vox-cli/src/{main,run,ports}.rs`.
- Test relay: `cli/vox-cli/tests/cli_e2e_test.rs` (Test Engineer), with a local
  fake OpenAI-compatible SSE server for deterministic turns and a scripted
  `ask_user` call.

Expected build state: red until core + CLI land together (shared entry point).
Marked atomic.

### 14.5 Done means

- `./scripts/verify-targets.sh` exit 0.
- Manual proof on a temp `VOX_HOME` with a fake local provider:
  piped prompt executes; TTY-no-prompt exits `2`; `--format stream-json`
  yields parseable lines with zero log contamination under `RUST_LOG=debug`;
  `--non-interactive` never hangs on `ask_user`.
- Test relay green (`cli_e2e_test`).

### 14.6 Risks

- Session creation and model override are the least-traced parts; the Backend
  must stop and report if the narrowest path would mutate persisted settings.
- `ask_user` resolution depends on the active session id matching.
- A fake provider server is new test infrastructure; the Test Engineer owns it.

---

## 15. Layer 3 Phase 1 Detail — Batch F (T3-01)

### 15.1 Target end-state

- The core tool surface is pruned: `read_file`, `write_file`, `edit_file`,
  `artifact`, and `set_title` are deleted with `file_lock.rs`, `file_ops.rs`,
  and `AppState.file_locks` (ZBC).
- `bash` requires `description` (2–5 words) and `async_after_ms` (default
  `5000`, range `200..=120_000`), has no `run_in_background` and no hard kill
  timeout after promotion. Windows shell precedence is
  `pwsh` → `powershell.exe` → `cmd /C`. `bash` is hidden on Android/iOS.
- Session titling runs as a background async task per RULE-HARN-21. The `tools`
  array stays constant across the session.
- `ToolActivityPayload` carries the `bash` description so the timeline shows a
  human label.

### 15.2 Traced anchors (orchestrator, HEAD `3183ab2fa`)

- `with_default_tools` registers 10 tools (`registry.rs:34-47`); the filter
  drops `set_title` at `:66`.
- Title gates: `chassis.rs:233`; `steps.rs:289,494,503,613,706,738`.
- `file_locks` consumers: `state.rs:247,370`; `persistence.rs:226` (read
  guard); `read_file.rs:112` and `artifact.rs:177` (both deleted);
  `file_ops.rs:27` (deleted).
- `CallStartedPayload` (`events.rs:473`) has no description; `CallFinished`
  has an optional summary.
- `bash.rs` schema currently exposes `run_in_background` (schema, parse,
  timeout branch).
- `PromptBuilderStage` reads process cwd directly (`stages/prompt.rs:187`);
  there is no `workspace_root` field (T3-02 concern).

### 15.3 Grill resolutions

1. `file_locks` cannot be deleted while `persistence.rs:226` holds a read
   guard. The artifact tool is the only writer and is deleted in this batch, so
   the guard is removed in the same atomic batch. T3-03 rewrites that function
   later.
2. The `title_is_unset` filter field and every gate are removed with the tool.
   The existing CAS title write and private-mode guard are reused by the
   background helper.
3. The `description` payload field is additive and `#[serde(default)]`, so
   persisted old `CallStarted` rows still deserialize. The frontend treats
   absent as today's behavior.
4. `bash` stays registered on all targets but is filtered out on
   Android/iOS by `cfg`, per tools-spec §4 ("hidden"), not by deleting the
   module.
5. Background-task promotion keeps the existing manager path; only the
   timeout arm changes.
6. Titling triggers when a session has no title and private mode is off.
   Cloud (Tier 2B) fires in parallel on Turn 0; Local/Server (1A/1B/2A)
   defers to `Ready` and reuses the session prefix. Reuse the CAS write.

### 15.4 Blast radius and batching

- **F1 backend** (`crates/vox-core/src/**`, shell only if a title gate crosses):
  delete 5 tool modules + 2 support modules, registry, `AppState`, events
  payload, chassis/steps gates, task-manager timeout and Windows shell, new
  titling helper.
- **F2 frontend** (`app/src/**`): timeline `bash` description label.
- **F3 test relay** (`crates/vox-core/tests/**`): `harness_loop` drops scripted
  file/artifact tools; unit tests for `async_after_ms` bounds, Android `cfg`
  exclusion, description payload, and titling deferral.
- Expected build state: red until F1 lands (module deletions).
- Done means: `./scripts/verify-targets.sh` exit 0; `harness_loop_test` whole
  binary; frontend build/lint/test; zero grep for deleted tool names in
  `crates/vox-core/src`.

### 15.5 Risks

- Deleting `file_locks` reaches into persistence.
- The tools array must stay constant across the session (KV-cache).
- The Android `cfg` gate must not change the desktop tool set.
- Background titling must never affect the active turn.

---

## 16. Layer 3 Phase 2 Detail — Batch G (T3-02)

### 16.1 Target end-state

- No process-wide CWD `OnceLock`. `workspace_root` is an explicit
  `Option<PathBuf>` on the turn request.
- `SkillCatalog` discovers `$VOX_HOME/skills/<name>/SKILL.md` and
  `<workspace_root>/.agents/skills/<name>/SKILL.md`. Workspace overrides global.
  Order is deterministic and alphabetical.
- Message 0 carries `<available_skills>` (frontmatter only, Tier 1) before
  `<user_identity>`, capped at 5% of `usable_budget()`.
- `load_skill(name)` is the 6th core tool (`ToolDomain::All`,
  `TruncationPolicy::None`). It validates against the catalog, strips
  frontmatter, and returns `<skill_content name="...">...</skill_content>` plus
  sibling `references/`/`scripts/` paths. It never mutates Message 0.
- Android excludes desktop-only skills.

### 16.2 Traced anchors (HEAD `eb6dd0103`)

- `prompt.rs:184-187`: `OnceLock<String>` filled from `current_dir()`.
- `VoxPaths` has no skills-dir helper (brain dir at `paths.rs:41`).
- `ToolExecutionContext` (`tools/mod.rs:61-72`) has app state, session, turn,
  cancel, budget, emitter. No workspace root and no catalog.
- No YAML dependency. Repo `SKILL.md` frontmatter is simple `--- key: value ---`.
- `ToolRegistry` registers 5 tools after Batch F. `load_skill` makes 6.

### 16.3 Grill resolutions

1. **Platform filtering mechanism was undefined.** Decision: optional
   frontmatter key `platforms` (comma list or YAML list; `desktop`, `android`;
   omitted = both). `harness-spec.md` RULE-HARN-19 is amended first.
2. **Frontmatter parser:** minimal in-crate parser, no new dependency. Handles
   `key: value`, quoted values, `[a, b]`, and comma form; ignores unknown keys.
3. **`workspace_root` placement:** on `TurnExecutionRequest` (session/turn
   request per the ticket). `load_skill` receives it through
   `ToolExecutionContext` (added field) or through a shared per-turn catalog.
   The Backend picks one, keeps discovery single-source, and reports it.
4. **GUI passes `None`** unless a real project root exists. `vox run` passes
   `current_dir()`. `None` means global skills only, never a cwd fallback.
5. **Budget cap:** estimate the serialized XML with the existing budget
   estimator; if over 5%, drop skills from the end until it fits
   (deterministic). `None` budget means no cap.
6. **`load_skill` returns a `Role::Tool` observation.** Message 0 is untouched.
7. **Registry-count assertions** (6 desktop / 5 Android) belong to the test
   relay, after `load_skill` exists.

### 16.4 Blast radius and batching

- **G1 backend** (`crates/vox-core/src/**`): new `harness/skills.rs`,
  `tools/load_skill.rs`; edits to `prompt.rs`, `tools/mod.rs`,
  `tools/registry.rs`, `harness/mod.rs`, `TurnExecutionRequest` and its src
  constructors (`headless.rs`, `transcript.rs`), `ToolExecutionContext`
  construction.
- **G2 spec:** RULE-HARN-19 `platforms` clause. Done by the orchestrator.
- **G3 test relay** (`tests/**`, `benches/**`, `evals/**`): request
  constructors, registry count, catalog unit tests (frontmatter, override,
  sort, Android filter, budget), `load_skill` integrity.
- Expected build state: red on test targets until G3. Backend gate is
  lib+bins clippy desktop and Android, plus lint.
- Done after G3: `./scripts/verify-targets.sh` exit 0 and `harness_loop_test`
  whole binary.

### 16.5 Risks

- A new `TurnExecutionRequest` field fans out to every rig.
- The `platforms` key is a new contract and must be documented before code.
- Budget estimation must not panic when the budget is `None`.

---

## 17. Resume Decisions (2026-12-27) + Batch H0: AEC False Barge-In Fix

### 17.1 HITL decisions (2026-12-27)

1. **Live smoke already done by user** (basic dictation) — Step-0 gate discharged; full journey re-checked at HITL-2.
2. **AEC false barge-in is fixed before 0.8.94** — inserted as Batch H0, ahead of Batch H.
3. **`session_artifacts` table drop confirmed** (ZBC per amended specs); `.md` files remain disk-discoverable.
4. **Backlog §1–5 stays out of 0.8.94** (own later loop).

### 17.2 Batch H0 target end-state

Echo-only playback during `Speaking` never reaches the interrupt path: no
`SpeechStart` allocation, no STT commands, state stays `Speaking` for the full
>6.5 s utterance at 120 ms hardware skew. Double-talk barge-in and AEC-bypass
interrupt behavior stay intact (both seams are the regression fence).

### 17.3 Traced anchors (orchestrator, HEAD `4692afdf7`)

- Failing seam: `crates/vox-core/tests/audio_capture/barge_in.rs:143`
  `solo_playback_over_six_seconds_never_interrupts_with_pipewire_delay`
  (turn 1201, `edgetts_01_en_briefing.wav`, 120 ms skew, trailing 2 s silence).
- 2026-12-22 probe verdict (work_log RCA): 352 `StreamChunk` + 2 `Final`,
  utterance ids 1 and 2, owner Assistant, 109,824 samples — the router
  interrupt path genuinely runs during `Speaking`; verdict is real false
  barge-in from residual echo, not a test-oracle defect.
- Production surface: AEC actor + playback reference tap
  (`services/audio/{aec,sink,playback,device}.rs`, `core/engine.rs`), VAD
  segmenter onset, `pipeline/assistant/{speech,interrupt}.rs` SpeechStart
  handling during `Speaking`.

### 17.4 Hypotheses the Backend Engineer must discriminate with evidence

H1 AEC convergence decays / diverges over a long utterance (residual grows
late). H2 Reference skew drifts past the AEC filter span over 6.5 s. H3
Reference-tap decimation aliasing corrupts cancellation (ticket
`aec-integration/06` closed a prior instance — verify it still holds at new
homes). H4 Residual echo passes VAD onset threshold with no double-talk
suppression during `Speaking`. H5 AEC is bypassed/rebuilt mid-stream
(engine restart, device switch). The fix targets the proven hypothesis at its
own layer (CSG-03); a threshold tweak without traced cause is a stop-and-report.

### 17.5 Gates and sequencing

1. Backend: RCA evidence + production fix; gate = lint + desktop/Android
   clippy + vox-core lib units. Commit
   `fix(audio): stop residual echo from barging in during playback`.
2. Test Engineer relay: `audio_capture_aec_test` whole-binary once (all three
   barge-in seams), then `./scripts/verify-targets.sh` once. Red with a proven
   production cause = stop-and-report, never a test edit.
3. Batch H detail is written only after H0 lands (skeleton rule).

### 17.6 Locked batches

Batch H = T3-03, Batch I = T3-04 per §5 Layer 3; Layers 4–5 unchanged.
Version bump stays in Layer 5 after SG5.

### 17.7 Batch H0 evidence (2026-12-27, complete)

Root cause proven: render/capture pairing race — silence fed to APM whenever
the render queue held <160 samples shifted every later render frame 10 ms
against capture; delay estimator relearned; post-pause echo leaked at −4 dB
ERLE for ~1 s and barged in. Fix `9f26e6b77` (`aec.rs` only): bounded 10 ms
wait for the paired frame before silence fallback + underrun counting.
Hypotheses H1/H3/H5 rejected, H2 refined-confirmed, H4 partial-not-root
(AGC experiments reverted). Independent relay PASS: `audio_capture_aec_test`
7/7 unchanged + `verify-targets.sh` exit 0, zero edits, model hashes intact.
Residuals to backlog §10: early-utterance convergence leak (~1.3 s),
inert `delay_median_ms` adaptation.

---

## 18. Batch H Detail — T3-03 Disk-Only Artifacts (H1 Backend → H2 Frontend → H3 Test)

Specs are already amended (SSOT, no spec work): `storage-spec.md:158-162`
(RULE-STORAGE-14), `ipc-spec.md:107-108,239`, `db-spec.md:105`,
`harness-spec.md` RULE-HARN-20 + `:140`.

### 18.1 Target end-state

- No `session_artifacts` table, no `ArtifactReady` event (ZBC; user-confirmed
  2026-12-27). `*.md` files under `brain/artifacts/<session_id>/` are the sole
  source of truth.
- `list_session_artifacts(sessionId)` scans the directory (newest first,
  title from first `# H1`, fallback filename stem).
- `read_artifact(sessionId, filename)` canonicalizes dir + target and rejects
  escapes (traversal, symlink out of the session dir). Wire signature changes
  from `artifact_id` to `(sessionId, filename)` per `ipc-spec.md:107`.
- `get_session_timeline` keeps its `artifacts` field, fed by the same scan.
- Soft delete preserves the directory; hard delete purges it (existing
  `sessions.rs` purge via `brain_artifacts_dir` stays).
- TTS funnel strips Markdown link targets and raw local paths/URLs before
  synthesis (RULE-HARN-20): `[Title](/home/.../x.md)` speaks as `Title`.

### 18.2 Traced anchors (orchestrator, HEAD `9f26e6b77`)

22 files reference the DB-backed surface. Production blast radius:
`persistence/{schema.rs:232,245, artifacts.rs, mod.rs, sessions.rs:437}`
(note: `sessions.rs:437` queries `session_artifacts` — must be reworked when
the table drops); `commands/{persistence.rs:208,232, pipeline.rs, gateway.rs}`;
`core/{events.rs:428,446,529,544, control.rs}` (DTOs `SessionArtifactSummary`/
`ArtifactDocument` carry DB-only fields — `artifact_id`, `turn_id`, `call_id`,
`version` — with no disk equivalent; prune or derive atomically with frontend
consumers, Backend decides and reports); shell `ipc/persistence.rs`, `lib.rs`;
remote `guard.rs`/`routing.rs` references (command names unchanged).
Frontend: `artifactService.ts`, `eventsService.ts`, `pipelineService.ts`,
`ActivityTimeline.tsx`, `VoiceSessionContext.tsx`, `activityTimelineStore.ts`,
`shared/ui/Markdown.tsx` (`:285` link renderer). TTS funnel:
`services/tts/actor.rs` entry (single-source strip before provider dispatch).

### 18.3 Sequencing (strict, collision-free)

1. **H1 Backend** (`crates/vox-core/src/**` + `app/src-tauri/src/**`):
   schema/DAL/event/DTO deletion, disk scan + contained read, timeline
   rewire, shell wrapper signature, TTS strip. Gate: lint + desktop/Android
   lib+bins clippy + vox-core lib units. Commit
   `refactor(artifacts): serve session artifacts from disk only`.
2. **H2 Frontend** (`app/src/**`): `artifactService` signature, timeline/store
   `artifact_ready` removal, `Markdown.tsx` local-link interception →
   `ArtifactViewerPanel` (external `http(s)` keeps `target="_blank"`). Gate:
   `pnpm build && lint:arch`. Commit
   `feat(artifacts): open disk artifact links in viewer panel`.
3. **H3 Test relay:** `database_persistence_boundary_test` (table gone; hard
   purge / soft preserve), traversal + symlink-escape seam, TTS-strip unit
   seam, `remote_security`, `HomeArtifactSplit.dom.test.tsx`,
   `useSessionHydrationTimeline`. Gate: `verify-targets.sh` + frontend suite.
   **SG3.**

### 18.4 Risks

- DTO field pruning fans out to frontend types — H1/H2 must land as a matched
  pair; intermediate frontend red is expected, never papered over.
- Timeline hydration (`VoiceSessionContext`, hydration test) consumes
  `artifacts` — disk-scan ordering must stay newest-first per spec.
- Windows path canonicalization (`\\?\` prefixes) — containment compare must
  normalize; Linux-verified here, Windows compile-only.

### 18.5 Batch H evidence (2026-12-27, complete)

`0016e79c1` H1 Backend: `session_artifacts` table/index removed, `SCHEMA_VERSION`
20→21 with `DROP TABLE IF EXISTS` on init for existing DBs; disk scan
(mtime-desc, `# H1` title else filename stem, non-`.md` ignored, symlink-escape
skipped) + contained `read_artifact(sessionId, filename)` (plain filename,
canonical dir+target, parent equality). `sessions.rs` zero-turn cleanup now
preserves artifact-only sessions (prevents orphan sweep loss). DTO pruned to
disk-derivable fields; `ArtifactReady` event deleted (ZBC). TTS link/path
stripping at the single `TtsCommand::Generate` funnel (RULE-HARN-20) with unit
tests. `567bec73f` H1-fix: dead CLI `ArtifactReady` arm removed (H1 gate missed
`vox-cli`) + clippy mechanical boxing. H2 `736e6df0b`: frontend migrated
(read by sessionId+filename, filename keys, `artifact_ready` handling deleted),
`Markdown.tsx` intercepts local `brain/artifacts/<session>/<file>.md` links to
`ArtifactViewerPanel`, external links keep `_blank`; build+lint:arch+293/293.
H3 `14a0a515e` (tests-only): DB→disk migration, DROP/schema seam, traversal+
symlink-escape typed outcomes, disk-scan/timeline-from-scan seam, TTS actor
fake-provider strip seam; whole binaries 28+23+15+63+12 + 11 playback PASS.
SG3: `./scripts/verify-targets.sh` exit 0 after H1-fix (lint, desktop
all-targets clippy, Vox/sidecars/CLI builds, test pre-warm, Android clippy, 0
warnings/errors).

---

## 19. Batch I Detail — T3-04 Enriched Wakeups + `ask_user` / Timeline Polish

Ticket: `.scratch/harness-realignment-0-8-94/issues/04-enriched-wakeups-and-ui-polish.md`.
Blocked by Batch H (done). Specs/refs: `events-spec.md`, `harness-spec.md
RULE-HARN-19` (state-safe wakeup matrix), `notifications-spec.md`, `DESIGN.md`.

### 19.1 Target end-state

- `on_task_finished` wakeup carries the task `description` and a bounded log
  tail (no wasted `manage_task` round-trips for the common case). State-safe
  matrix unchanged: `Ready` speaks wakeup, mid-turn queues in `StepInbox`,
  `Idle` emits OS toast. No `InteractionState` enum changes, no
  `EscalationQueue`.
- `ActivityTimeline` renders clean `bash` description labels, `load_skill`
  rows, expandable task log tail, and disk artifact cards (post-H2 contract)
  without raw command clutter.
- `AskUserDrawer` multi-question flow is polished: option selection, free-text
  input, skip path, minimize/reopen — no contract drift.

### 19.2 Traced anchors (orchestrator, HEAD `567bec73f`)

- `pipeline/assistant/tasks.rs:18` `on_task_finished(task_id, session_id,
  status, state, ctx)` — message today names only task id + status; no
  description/tail. Task lookup may be needed (manager owns
  `read_log_tail(&Path, max_lines)` at `services/tasks/manager.rs:490`).
- Frontend: `app/src/shared/components/home/{AskUserDrawer,ActivityTimeline}.tsx`
  + existing DOM tests `AskUserDrawer.dom.test.tsx`,
  `ActivityTimeline.dom.test.tsx`, `HomeArtifactSplit.dom.test.tsx`.

### 19.3 Sequencing

1. **I1 Backend** (`crates/vox-core/src/**`, shell only if event payload shape
   forces): thread description + bounded tail into the wakeup payload/message;
   preserve matrix and `InteractionState`. Gate: lint + dual-target lib+bins
   clippy + lib units. Commit
   `feat(harness): enrich task wakeup with description and log tail`.
2. **I2 Frontend** (`app/src/**`): drawer/timeline polish per §19.1. Gate:
   `pnpm --dir app build && lint:arch && test -- --run`.
   Commit `feat(ui): polish ask-user drawer and activity timeline`.
3. **I3 Test relay**: affected Rust seams + frontend DOM suite; one
   `verify-targets.sh`. SG3 re-check. No assertion weakening.

### 19.4 Risks

- Tail must be bounded (size/line cap) — an unbounded tail becomes a prompt/
  notification bomb; cap is a contract choice, report it.
- Wakeup enrichment must not block the task-finished path on slow I/O; read is
  already async-capable (`read_log_tail`).
- I2 is polish over existing behavior — avoid inventing new UX flows; trace
  current drawer/timeline contracts first.

