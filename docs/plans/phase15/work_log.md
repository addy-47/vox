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
