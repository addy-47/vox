# Phase 15 Work Log

## 2026-12-12 — Phase 15 opened (migrated from Phase 14 close-out)

- **Scope:** Phase 14 closed at version 0.8.93 (Harness v2 complete). Phase 15 covers: (1) implementation of the `vox-core` / headless CLI architecture specifications recorded below, and (2) full testing, bug fixing, optimization, and evaluation of Harness v2.
- **Backlog:** Unclosed Phase 14 items migrated to `docs/plans/phase15/backlog.md`. Phase 14 backlog §6 (remote-control mDNS) closed as implemented against `remote-control-spec.md` §6.1; native barcode scanner ticket implemented in Phase 14 close-out.

## 2026-12-12 — `vox-core` & Headless CLI Architecture Specifications (Tech Lead Review Remediated)

- **Role:** Principal System Architect (`system-architect.md`, `/create-spec`).
- **Scope:** Authored top-level system architecture and CLI specifications, recorded architectural decisions in `docs/decision-framework.md` (§7 Decisions #12–#15), and aligned all sibling specs and `.agents/rules/` (including P0/P1/P2 Tech Lead review remediations). Zero production `.rs` or `.tsx` code modified.
- **New & Updated Specifications:**
  - `docs/specs/architecture-spec.md`: Defines `crates/vox-core`, `cli/vox-cli`, `cli/vox-trigger`, `app/src-tauri`, `VoxRuntime::boot` (`VoiceHost`, `HeadlessTextAgent`), 4 host ports (`EventSink` replacing `IpcEmitter` under ZBC, `AlertSink`, `HotkeyDriver`, `HostPathsConfig`), `CoreEventBus` (`remote-control-spec.md §9.2` policy), `CommandGateway` (with GUI-only carve-out and `RealCommandGateway` ZBC consolidation), `HostMode::{Exclusive, Client}`, 3-tier runtime socket/lock precedence (`RULE-ARCH-08A`), and `lint-arch.sh` dependency checks.
  - `docs/specs/cli-spec.md`: Defines `clap` v4 + `anstyle` + `anstream` adaptive styling (`NO_COLOR` compliant), bare `vox` banner/help (`v1.0`–`v2.0`) promoting to TUI (`v2.5`), unified `vox serve` (`VoiceHost`), `vox service` detached daemon/handshake/passthrough/`shutdown`, `vox run` (piped stdin / TTY exit `2`), `vox status`, `vox models`, `vox session`, `vox pair`, `vox mcp`, zero-ML `vox-trigger` (`<15 ms`), ZBC `camelCase` JSON-line `vox.sock` protocol (`subscribe_events` reserved), and Sprint 2 pure-Rust D-Bus SNI (`ksni`/`zbus` on Linux) / `tray-icon` (`macOS`/`Windows`) `--tray`.
  - `docs/decision-framework.md` (§7 Decisions #12–#15): Recorded chosen architecture, rationale, phasing, and rejected alternatives (consolidated without standalone `docs/adr/`).
- **Sibling Specs & Rules Aligned:** Updated `sidecar-spec.md`, `storage-spec.md` (renumbered duplicate `RULE-STORAGE-10` → `RULE-STORAGE-15`), `dictation-spec.md` (`dictation.idle_unload_secs` metadata & ephemeral `Stdout`), `events-spec.md` (`RULE-EVT-06` #3 Passive vs PTT alignment), `ownership-spec.md`, `ipc-spec.md` (`RULE-IPC-02` carve-out & `get_runtime_snapshot`), `notifications-spec.md` (§5.3 headless routing), `remote-control-spec.md`, `.agents/rules/architectural-invariants.md`, `.agents/rules/backend-style-guide.md`, and `.agents/rules/backend-engineer.md`. Verified zero stale `AppHandle<R>`/`mock_app()`/`DictationOnly`/`FullVoice`/`--dictation-only` drift via cross-spec `rg`.

## 2026-12-12 — Phase 15A Lead Orchestrator: Loop Skeleton + Layer 1 Phase 1 Plan (pending HITL)

- **Role:** Lead Orchestrator (`/create-loop`, `/create-plan`, `/orchestrate`).
- **Read before planning:** `architecture-spec.md`, `cli-spec.md`, `decision-framework.md` §7 (#12–#15), sibling-spec rules (events/dictation/storage/remote/notifications/ipc/sidecar excerpts), `AGENTS.md`, `.agents/rules/{architectural-invariants,backend-style-guide,testing-style-guide,android-style-guide}.md`, orchestrate skill, work log. Zero production code modified.
- **Confirmed baseline:** Branch `refactor/vox-core` at `f1de71ec8` (0.8.93 + barcode scanner); no `crates/`/`cli/` yet; `AppHandle` in 56 `src/` files (245 refs), `tauri::async_runtime` 67 sites, emit sites 99, `paths::get()` 61 sites (src+tests).
- **Artifacts written:** `docs/plans/phase15/implementation_plan.md` (4-layer loop skeleton, sub-agent/HITL gates, check-ins), `layer1-phase1-plan.md` (Pattern B, batches B0–B6), `layer1-phase1-checklist.md`.
- **Grill resolutions (4):** Phase 1 = seam-only in-place; menu fields leave core in Phase 2; paths singleton does **not** survive Layer 1 (revised per user correctness directive — owned `VoxPaths` via `HostPathsConfig` in Phase 2); spawn seam = stored `tokio::runtime::Handle`, no 5th port.
- **Correctness directive recorded:** No shims/duplication/temporary architecture surviving a layer gate; ~9 sequential batches across Layer 1; layer exit proven by zero-grep evidence pack.
- **Status:** Awaiting user approval of skeleton + Layer 1 Phase 1 plan. No subagents spawned, no cargo run yet.

## 2026-12-12 — Layer 1 Phase 1 Approved; Backend Engineer Spawned (B0+B1)

- **HITL:** User approved skeleton + Layer 1 Phase 1 plan, then directed "continue".
- **Spawn:** Persistent Backend Engineer session `ses_d950f6988ffeOxt621krFjZCHw` (`general` agent, role brief per orchestrate §2 4-anchor protocol). Scope: B0 inventory freeze + B1 EventSink/AlertSink seams only. Blacklist: `tests/**`, `benches/**`, `evals/**`, `crates/**`, `cli/**`, Cargo manifests. Gate: single `cargo clippy --lib --release --no-default-features -D warnings` sweep + `rg IpcEmitter src` = 0 + manifest reconciliation; commit on pass, report, stop.
- **Check-in:** Automation `aut_26af0cbf6001WC0ZgHkBsUnj1j` every 20 min (adversarial; git-diff inspection only, no cargo, never approves). Cancel at B1 gate.
- **Check-in #1 (clean):** No `tests/**` edits; `rg IpcEmitter src` = 0 already at that point; adapters present; 53 `src/` files modified. No corrective message sent.

## 2026-12-12 — B1 Attempt 1: Gate Failed (75→19), Fix Sweep 2 Authorized

- **Backend report:** B0 frozen (56 files/245 refs, 67 async_runtime sites split shell 15/core 52, 99 emit occurrences, `paths::get()` frozen 48 src hits/21 files). Pins: B0-P1 two-method `EventSink` (emit + emit_to; narrowing broadcast to Main would break wizard `model_progress`), B0-P2 `AlertSink` payload `TransientAlert → DeliveryOutcome`, B0-P3 HotkeyDriver, B0-P4 remote-callback circularity solved via pre-built shared slots + `lib.rs` boot wiring, B0-P5 no window-mutating arm in dispatch table.
- **B1 in tree (uncommitted):** `IpcEmitter`/`MockIpcEmitter`/`emit_ipc` = 0 in `src/`; 3 new adapter files; `AppState` gains ports+handle+paths_root. Gate: 10 errors + 9 warnings remain (exact list in Backend report §4: E0308 ×3 in harness/steps, E0507 ×2 state.rs closure, E0521 ×5 dictation spawns, 9 unused `app` params).
- **Orchestrator decision:** Accepted B0-P1/P4 deviations. Authorized exactly one fix sweep (Backend §4 items 1–4) + one gate re-run to the same persistent session. No commit until gate passes. Test targets remain red by design until B5.

## 2026-12-12 — B1 Complete (8486ddc35); B2 Spawn Seam Launched

- **B1 gate pass:** `cargo clippy --lib --release --no-default-features -D warnings` clean, 0 warnings. Evidence: `IpcEmitter`/`MockIpcEmitter`/non-comment `emit_ipc` in `src/` = 0; 68 sink-emit lines outside adapter reconcile with B0 (66 sites + `lib.rs:781` dynamic emit + 1 pre-existing hotkey window emit); `tauri::async_runtime` in `src/` = 68 (67 baseline + 1 new shell `handle()` site in `lib.rs` boot).
- **Commits:** Backend `8486ddc35` (B0+B1, 56 files); orchestrator `19dedca1d` (skeleton, Layer 1 Phase 1 plan, work log).
- **Unverified:** Android target not yet compiled (B6 gate scope); tests red until B5 by design. Watch item: `assistant/llm.rs` turn-metrics emit no longer suppressed when `app` is `None` — B5 must confirm no assertion depended on it.
- **B2 launched:** Same persistent Backend session, upstream relayed (no redundant recompile). Scope: 52 core-bound `tauri::async_runtime` sites → stored `runtime_handle`; explicit `Handle` params where stateless; shell sites untouched. Gate: same single lib clippy command + zero-grep reconciliation. One fix sweep pre-authorized, then report.

## 2026-12-12 — Commit History Correction (plan-before-implementation)

- **Defect (orchestrator, user-flagged):** Docs commit `19dedca1d` was stacked after implementation commit `8486ddc35` (plan-after-code), and both messages violated repo style (conventional lowercase subjects, e.g. `docs(phase14): ...`, `feat: ...`). Backend commit also lacked a type prefix.
- **Fix:** Backend paused, B2 WIP preserved in stash, tree verified clean. History rewritten with identical trees (`git diff` old-head vs new-head = empty): `5edccf99d docs(phase15): add vox-core extraction loop skeleton and layer 1 phase 1 plan` → `229a6b3fb refactor(core): decouple event and alert sinks behind host ports`. Stash popped clean (33 files) onto rewritten HEAD.
- **Standing rule:** Plan/work-log commits land BEFORE the implementation batch they describe. All subagent briefs require conventional lowercase subjects: `type(scope): subject` (types in repo use: feat, fix, refactor, docs, specs, perf, style, chore). No push of this branch has occurred; rewrite is local-only.
- **B2 resume relay:** HEAD at resume = this work-log commit (hash in git log). Backend's pre-pause gate snapshot showed 3 remaining errors (hotkey.rs:116 E0505 clone handle at outer spawn; hotkey.rs:228 E0061 thread handle into settings hotkey-change call; 1 truncated error to enumerate). Fix those, then single gate re-run per B2 brief.

## 2026-12-12 — B2 Complete (262116820); B3 HotkeyDriver Launched

- **B2 gate pass:** Lib clippy `--release -D warnings` clean at `262116820` (`refactor(core): replace tauri async runtime spawns with stored tokio handle`, 33 files). Evidence: `tauri::async_runtime` in `src/` = 16 hits, all shell (`lib.rs` 14, `tray.rs` 1, `adapters/tauri_alert_sink.rs` 1); 0 in B0 core-bound files; no `Handle::try_current()` fallback, no global shim. Explicit handle threading recorded in checklist B2 (incl. `RemoteSetupConfig` bundling for clippy arg limit). Check-in automation rotated: old B0+B1 timer deleted, new timer `aut_26b15a44a0013YvuQvgon6QPNl` for B3–B6.
- **Unverified:** Android target (B3 gate adds Android `--lib` clippy for cfg parity; full dual-target proof stays B6 `verify-targets.sh`); tests red until B5 by design.
- **B3 launched:** Same persistent Backend session. Scope per plan §5 B3 + B0-P3 pins in checklist: `HotkeyDriver` trait in core, dictation hotkey core logic takes `Arc<dyn HotkeyDriver>`, Tauri global-shortcut registration moves to shell adapter (desktop), Android no-op driver parity, `vox.sock` listener stays core. Gate: desktop + Android lib clippy, `rg AppHandle services/dictation` core-bound = 0. Commit subject must be conventional lowercase (orchestrator-prescribed form in brief).

## 2026-12-12 — B3 Complete (ad9388b); B4 AppHandle Eradication Launched

- **B3 gates pass (both):** Desktop lib clippy clean (1m08s) and Android `--lib` clippy clean (59.5s) at `ad9388b` (`refactor(core): move global hotkey registration behind hotkey driver port`, 11 files). Evidence: registration symbols in core dictation/`core` = 0; registration body moved verbatim to `TauriHotkeyDriver` shell adapter; Android no-op parity holds; two pre-existing B1/B2 cfg-stub drifts fixed under the Android gate (desktop code untouched). Residual `AppHandle` in `services/dictation` itemized as B4 scope (listener state resolution, output-router params, stub signature) — none is hotkey registration.
- **B4 launched:** Same persistent Backend session. Scope per plan §5 B4: zero `AppHandle` in B0 core-bound files (`dispatcher` core path, `RealCommandGateway` field, `ModelManager` ctor already ports-based — remaining params/swaps per manifest); shell-bound files keep `AppHandle`. Gate: desktop + Android lib clippy sequential, zero-grep reconciliation list. Prescribed subject: `refactor(core): remove app handle from core-bound modules`.

## 2026-12-12 — B4 Attempt 1: 1 Error Left; Tray Decision Recorded

- **State:** Gate failing after one sweep, no commit (per brief). Remaining: `session.rs:720` E0521 borrowed `state` escapes spawn (exact fix recorded by Backend), 2 unused-import warnings at `session.rs:9`, 1 comment-text `AppHandle` hit at `telemetry.rs:413`. WIP preserved in tree (47 files + `adapters/remote_gateway.rs` moved in).
- **Accepted deviation:** `RealCommandGateway` moved to shell `adapters/remote_gateway.rs` instead of field-dropping — `dispatch_command` must pass real Tauri `State` guards to `#[tauri::command]` fns and guards cannot be fabricated from `&Arc<AppState>` (verified, tauri-2.12.5). Dispatch no longer re-resolves state from the handle.
- **Tray blocker — orchestrator decision:** Residual `AppHandle` in `hotkey.rs` (2), `dictation/mod.rs` stub (1), `config/dispatch.rs` (3) all serve backend-owned tray-window ensure/show in the dictation loop/settings dispatch. Frontend `show()` is animation-only; explicit hide stays in shell `ipc/tray`. Decision: tray visibility becomes an `EventSink` shell action (RULE-ARCH-07 window/tray dispatch), implemented in `TauriEventSink`, called via stored sink from core. No fifth port, no Phase-2 deferral, hide path untouched.
- **Authorized:** Fix sweep 2 = Backend's 3 exact items + tray EventSink action, then desktop gate, then Android gate. Commit on pass with prescribed subject.

## 2026-12-12 — B4 Complete (632bec1); B5 Test Adaptation Launched

- **B4 gates pass (both):** Desktop clippy clean (58.7s) and Android `--lib` clippy clean (41.6s) at `632bec1` (`refactor(core): remove app handle from core-bound modules`, 50 files). Evidence: `AppHandle` in B0 core-bound files = 0 (was 37 files/128 hits); shell survivors = 19 files/102 hits, itemized to the allowed shell set. Tray solved via `EventSink::tray_window_action(TrayWindowAction::{Ensure, ShowAndNotify, Destroy})` in `TauriEventSink` (RULE-ARCH-07 async dispatch); `ipc/tray` hide path untouched.
- **Residuals flagged:** `get_tokio_handle()` ambient resolution at 3 pre-existing sites (no `AppHandle` involvement; Phase 2 cleanup candidate — must not survive Layer 1 silently, reviewer to confirm disposition). Behavior watch items for B5: `llm.rs` inbox dispatch no longer gated on `app.is_some()`; telemetry demand-gate approximation documented in checklist.
- **B5 launched:** Persistent Test Engineer (new session). Scope: adapt `tests/common` harness + seam fixtures + benches/evals helpers to ports-based signatures (`AppStatePorts`, `&Arc<AppState>` handlers, `EventSink` mocks); no assertion weakening, no new `#[ignore]`. Blacklist: `src/**`. Gate: affected seam binaries run once each, whole-binary, `--release`; unrun seams reported unverified. Prescribed subject: `test(phase15): adapt harnesses to host port signatures`.

## 2026-12-12 — B5 Complete (3626f85); Dead Constructor Finding → Backend Fix

- **B5 result:** `3626f85 test(phase15): adapt harnesses to host port signatures` (28 files, whitelist only, zero `src/**` edits, zero new `#[ignore]`, no assertion lines removed). 21 seams PASS whole-binary (incl. `remote_security` 22/22, `session_lifecycle` 20/20, `e2e_voice_pipeline` 4/4); all-targets + bench `--no-run` clean. `harness_loop`: 62 pass / 1 fail — traced to production finding below, not a test defect. Compile-only unverified: `database_persistence_boundary`, `ipc_command_registration`, `model_eviction`, `remote_link`, `stt_turn_identity` (scheduled in B6). Retained `mock_app` uses itemized with shell-seam reasons (checklist B5) — accepted. `llm.rs` None-suppression watch resolved: no test relied on it.
- **Production finding (orchestrator-verified):** `RemoteSessionManager::with_callback` (`src/services/remote/session/manager.rs:207`) has zero call sites in `src/tests/benches/evals` (grep: definition only) and duplicates constructor init. Leftover from B1 circularity wiring. Trips `lint-arch.sh` RULE-ARCH-12; blocks B6.
- **Fix dispatched:** Backend deletes the dead constructor (ZBC; handles any now-unused `StateChangeCallback` fallout per lint), gates: `lint-arch.sh` + desktop lib clippy once each. Prescribed subject: `refactor(remote): remove unused session manager callback constructor`. Then B6 full gate (Test Engineer): `verify-targets.sh` + 5 unverified seams.

## 2026-12-12 — Dead Constructor Removed (ac8969e); B6 Phase Gate Launched

- **Fix verified:** `ac8969e refactor(remote): remove unused session manager callback constructor` (1 file, 26 deletions). `lint-arch.sh` SUCCESS exit 0; desktop lib clippy clean (34.3s); `rg with_callback app/src-tauri` = 0 in src. `StateChangeCallback` remains live via manager field/supervisor/state wiring — no fallout.
- **B6 launched:** Test Engineer executes the Phase 1 gate: (1) full `cd app/src-tauri && ./scripts/verify-targets.sh` once (lint + desktop all-targets clippy + `Vox`/sidecar builds + Android `--lib` clippy); (2) the 5 compile-only seams from B5 (`database_persistence_boundary`, `ipc_command_registration`, `model_eviction`, `remote_link`, `stt_turn_identity`) once each whole-binary; (3) `harness_loop` confirmation run (its 1 failure was the now-fixed lint finding). Then zero-grep evidence pack compiled by orchestrator. Clean-room Reviewer gate follows B6 evidence — no Phase 2 detail until it passes.

## 2026-12-12 — B6 GREEN (22f2b4b); Evidence Pack; Reviewer Gate Launched

- **Verify-targets:** Run 1 failed desktop all-targets clippy on B5 test code (`type_complexity` at `tests/common/harness.rs:224`); test-side fix only (`ValueCaptures` alias, commit `22f2b4b`). Run 2 exit OK (4m48s): lint-arch SUCCESS, desktop clippy `-D warnings` clean, Vox + sidecars built, Android `--lib` clippy clean — `OK: both targets compile with 0 warnings / 0 errors.`
- **Seams (whole-binary, once each):** `database_persistence_boundary` 26/26, `ipc_command_registration` 7/7, `model_eviction` 8/8, `remote_link` 19/19, `stt_turn_identity` 13/13, `harness_loop` confirmation 63/63. Combined with B5's 21 passing seams: every seam binary in `tests/` now has a recorded green run this phase (27 binaries; 2 carry pre-existing skips).
- **Orchestrator zero-grep pack (independent re-run):** `IpcEmitter` in `src/` = 0. `AppHandle` files = shell set only (`adapters/*`, `ipc/*`, `tray.rs`, `window_main.rs`, `wizard.rs`, `toast.rs`; 19 files). `tauri::async_runtime` = 16 hits in `lib.rs`, `tray.rs`, `adapters/tauri_alert_sink.rs` only. `paths::get()/try_get()` = 49 src hits (B0 freeze 48 + 1 anticipated `lib.rs` boot read, B0-P6). `with_callback` = 0.
- **Known residual with disposition:** `persistence::get_tokio_handle()` (`persistence/mod.rs:190`) is an ambient `TOKIO_HANDLE` OnceCell with `try_current()` + fallback-runtime creation — same defect class B2 rejected for spawn sites; pre-existing, no `AppHandle` involvement. Disposition: Phase 2 extraction must delete the global and thread the runtime handle through persistence/engine callers (`worker.rs:42`, `engine.rs:508,653`); Layer 1 exit zero-grep must include `TOKIO_HANDLE`. Flagged to Reviewer for severity judgment.
- **Next:** Clean-room Reviewer gate (fresh session, diff `f1de71ec8..HEAD`). Phase 2 planning starts only on reviewer PASS.
