# Phase 15A — Loop Skeleton (`vox-core` extraction + `vox-cli` / `vox-trigger`)

> Tool: `/create-loop`. This file is the skeleton only. Detail is added by
> `/create-plan` for the active phase only. Later layers stay coarse on purpose.
> Runtime steering: `/orchestrate`. Specs are the source of truth at every gate.

## 0. Overall Goal

Ship the `architecture-spec.md` + `cli-spec.md` runtime (v1.0 → v2.0) on
refactor branch `refactor/vox-core` (branched from `dev`, 0.8.93):

Extract one pure-Rust runtime crate `crates/vox-core` (`VoxRuntime`,
4 host ports, `CoreEventBus`, `CommandGateway`, `HostMode::{Exclusive, Client}`,
`InstanceLock`), then add headless shells `cli/vox-cli` (`vox`) and zero-ML
`cli/vox-trigger` on top of it, without forking core logic per surface.

## 1. Scope Boundary (strict)

- **In:** `architecture-spec.md` (all rules) and `cli-spec.md` v1.0–v2.0 only.
- **Out (do not plan or touch):** Harness v2 evals (Phase 15B), Skills, MCP
  server, v2.5 TUI / `vox tui`, `vox mcp` stubs beyond spec reservation.

## 2. Correctness Directive (HITL, 2026-12-12)

Correctness beats speed. No lazy shortcuts, no duplicated seams, no
compatibility shims, no "temporary" architecture that survives its layer.
A layer may split into 5–10 sequential batches; each batch ends green on its
stated gate before the next batch starts. Duplication and leftover legacy
seams are defects, not acceptable intermediate state at a layer gate.
Zero Backward Compatibility (ZBC) applies inside every batch: replace the old
seam atomically, delete the old name, update every consumer in the same batch.

Layer-exit proof is grep-based, not impression-based. Each layer gate runs the
zero-grep checks listed for that layer. If a banned symbol remains in scope,
the layer is not done, regardless of compile status.

## 3. Complexity Assessment

- 4 layers. Layer 1 is a foundational overhaul (Pattern B): existing tests
  cannot compile against new signatures until production types land, so
  red-seam TDD does not apply there.
- Layers 2A/2B/3 are behavioral additions on a stable core (Pattern A):
  minimal stubs → red seam tests → green implementation.
- Long unattended run (multiple cargo `--release` gates). Scheduled
  check-ins are warranted during implementation phases (§8).

## 4. Layers

### Layer 1 — `vox-core` Extraction (Pattern B: sequential implementation first)

- **Goal:** Decouple `AppHandle<R>` + `tauri::async_runtime` in-place inside
  `app/src-tauri`, verify Desktop + Android compile, then extract
  `crates/vox-core` with `VoxRuntime`, the 4 host ports, `CoreEventBus`,
  `CommandGateway`, `HostMode::{Exclusive, Client}`, `InstanceLock`; migrate
  pure core seam tests to `crates/vox-core/tests/` (add
  `host_lifecycle_test.rs`, `dictation_headless_test.rs`); update
  `app/src-tauri/scripts/lint-arch.sh`.
- **Hands to Layer 2A:** A compiling `vox-core` with mock-port boot, plus a
  Tauri shell that contains only adapters + thin IPC wrappers.
- **Gate:** `verify-targets.sh` green (Desktop + `aarch64-linux-android`),
  `lint-arch.sh` green (incl. RULE-ARCH-11 crate checks), core tests green in
  one run each. Zero-grep: no `AppHandle`, `tauri::async_runtime`,
  `IpcEmitter`, `paths::get()` singleton access, Tauri menu types in
  `crates/vox-core/src`.

Phases (detail only via `/create-plan` when reached):

- **Phase 1 — In-place seam decoupling.** Ports + tokio `Handle` injection
  inside `app/src-tauri`; `AppState` name and file layout unchanged.
  Type: implementation → test pass → sub-agent review. Detailed now:
  `layer1-phase1-plan.md` + `layer1-phase1-checklist.md`.
- **Phase 2 — Crate extraction.** `git mv` core modules to
  `crates/vox-core`; `VoxRuntime::boot(profile, host_mode, adapters)` becomes
  the only boot path; `CommandGateway` absorbs `ipc/dispatcher.rs` logic;
  `GlobalHotkeyDriver`/tray adapters in the shell; `InstanceLock` +
  `HostMode` enforced; `paths` singleton replaced by owned `VoxPaths` from
  `HostPathsConfig`; menu-item fields leave core state for shell tray state.
  Type: implementation. Depends on Phase 1 review pass.
- **Phase 3 — Core test migration + lint.** Pure seam tests move to
  `crates/vox-core/tests/`; new `host_lifecycle_test.rs`,
  `dictation_headless_test.rs`; `lint-arch.sh` gains RULE-ARCH-11 scans over
  `crates/vox-core/src`, `cli/vox-cli/src`, `cli/vox-trigger/src`.
  Type: implementation (tests) → test pass → sub-agent review.
  Depends on Phase 2.

### Layer 2A — v1.0 Headless Dictation CLI (Pattern A: red-seam TDD)

- **Goal:** `cli/vox-cli` (clap v4 + `anstyle` + `anstream`; zero
  gtk/webkit2gtk/tauri) + zero-ML `cli/vox-trigger` (<15 ms Wayland dispatch
  over JSON-line `vox.sock`); ships bare `vox` adaptive banner, `vox serve`,
  `vox service`, `vox status`, `vox models`.
- **Hands to Layer 2B:** A live `Exclusive` headless host with a stable
  `vox.sock` JSON-line protocol (`camelCase` args, RULE-CLI-05).
- **Gate:** `cli_e2e_test.rs` green + `cargo tree` checks (zero
  gtk/webkit2gtk/tauri in `vox-cli`; zero `vox-core`/`ort`/`sherpa-onnx`/
  `turso`/`tokio` in `vox-trigger`) + real headless dictation verified
  (hotkey → transcript → paste/clipboard/stdout, missing-model exit `4`,
  duplicate-host exit `3`).

Phases (names only until Layer 1 HITL passes):

- **Phase 1 — Stubs + red seams.** Public CLI/core stub signatures compile;
  `cli_e2e_test.rs` proven red. Type: implementation → test pass.
- **Phase 2 — `vox-cli` v1.0 surface.** Banner, `serve`, `service`,
  `status`, `models` green against the red seams. Type: implementation.
- **Phase 3 — `vox-trigger` + latency proof.** Zero-ML binary, <15 ms
  spawn+round-trip measured against live `vox.sock`. Type: implementation →
  test pass.

### Layer 2B — v1.1 Text Harness CLI (Pattern A: red-seam TDD)

- **Goal:** `vox run` + `vox session <list|show|delete>` over
  `HeadlessTextAgent` + `HostMode::Client`, concurrently with a live
  `Exclusive` host (Turso MVCC, no socket sweep, no sidecar kill).
- **Hands to Layer 3:** Client-mode admission proven under a live host.
- **Gate:** `cli_harness_test.rs` green alongside a live `Exclusive` host;
  stream purity proven (`stdout` machine-parseable under `RUST_LOG=debug`);
  TTY-no-prompt exit `2`; `--non-interactive` `ask_user` skip proven.

Phases (names only):

- **Phase 1 — Stubs + red seams** for `run`/`session`. Type: implementation → test pass.
- **Phase 2 — Client wiring.** `HeadlessTextAgent` boot, MVCC attach,
  format/stream handling. Type: implementation.

### Layer 3 — v2.0 Headless Voice Tray & Remote (Pattern A: red-seam TDD)

- **Goal:** `vox serve --tray` (pure-Rust D-Bus SNI `ksni`/`zbus` on Linux;
  `tray-icon`/`muda` on macOS/Windows), `vox session
  <start|pause|resume|end|stop-turn>`, `vox pair`.
- **Hands to user:** v2.0 surface complete per `cli-spec.md` §4.2.
- **Gate:** `cli_daemon_test.rs` green, `/mutate` campaign kills its seeds,
  clean-room `/review` passes. Zero gtk in `vox-cli` on Linux re-proven.

Phases (names only):

- **Phase 1 — Stubs + red seams** for tray/session-control/pair.
  Type: implementation → test pass.
- **Phase 2 — Tray + session controls + pair.** Type: implementation.
- **Phase 3 — Mutation + adversarial review.** Type: test pass →
  sub-agent review. Mutation owned by Test Engineer, remote-first per
  AGENTS.md §3.4.

## 5. Persistent Sub-Agents

One persistent identity per role for the whole loop. Same thread every phase;
prior findings carry forward. The Reviewer is the one exception to context
carry-over: each layer gate uses a fresh clean-room instance with zero prior
conversation (orchestrate §6), because independence is its pass condition.

| Role | Grades against | Must report back | Feeds |
| :--- | :--- | :--- | :--- |
| **Backend Engineer** (`backend-engineer.md`, `/implement`, `backend-style-guide.md`, `android-style-guide.md`) | `architecture-spec.md`, `cli-spec.md`, active plan/checklist | Commit hash, files changed, exact gate command + result, zero-grep evidence | Sub-agent gates (impl correctness) |
| **Test Engineer** (`testing-style-guide.md`, `/create-test`, `/mutate`) | Specs + seam intent blocks; upstream commit relayed by orchestrator (no redundant recompile) | Red/green evidence per seam binary (single run each), `MUTANT` kill results, unverified items named as unverified | Sub-agent gates (test validity) |
| **Reviewer** (clean-room, `/review`, fresh per layer) | Full diff vs specs + rules; every changed file read in full + upstream callers + downstream consumers | Pass/fail + findings by severity with `file:line`; no recompile unless validating a named defect | Layer sub-agent gate (blocking) |

Briefs use the 4-anchor anti-spoon-feeding protocol (orchestrate §2): role +
skill, spec/plan pointers, file whitelist/blacklist
(Backend: no `tests/**`. Test: no `src/**`.), binary completion gate +
"commit on pass, report, stop".

## 6. Sub-Agent Gates (blocking, mid-layer)

| Gate | Pass condition | On pass | On fail |
| :--- | :--- | :--- | :--- |
| L1 Phase 1 review | Reviewer pass on seam decoupling; `verify-targets.sh` green at relayed commit | L1 Phase 2 starts | Repeat L1 Phase 1 via `/modify-plan` with reviewer findings entered into the plan; no blind retry |
| L1 final review | Reviewer pass; zero-greps clean; core tests + both lints green | Layer 1 HITL gate | Repeat the failing L1 phase (2 or 3) via `/modify-plan` |
| L2A red-proof | Test Engineer proves seams red against stubs (one run) | L2A Phase 2 | Fix stubs/seams; do not start implementation |
| L2B/L3 red-proof | Same, per layer | Next phase | Same |
| L3 final (`/mutate` + `/review`) | All seeds killed; reviewer pass | Layer 3 HITL gate | Repeat L3 Phase 2/3 via `/modify-plan` on surviving mutants |

## 7. HITL Gates (end of layer, human sign-off required)

| Gate | Human verifies | On approval | On rejection |
| :--- | :--- | :--- | :--- |
| After Layer 1 | Desktop GUI + Android still boot; `vox-core` tree has zero Tauri deps; zero-grep evidence | Layer 2A detailed via `/create-plan` | Repeat named L1 phase with changes recorded in plan |
| After Layer 2A | Real headless dictation on this machine (hotkey, paste, exit codes 3/4, <15 ms trigger) | Layer 2B detailed | Repeat L2A phase 2 or 3 |
| After Layer 2B | `vox run` beside live GUI/`vox serve` without disruption | Layer 3 detailed | Repeat L2B Phase 2 |
| After Layer 3 | Tray controls + session commands + pair on a real desktop session | Phase 15A done; work log closed | Repeat L3 Phase 2 |

No layer starts detail or implementation past its HITL gate without approval.

## 8. Scheduled Check-Ins

Long phases (30 min+) use the harness schedule/cron equivalent — never shell
`sleep`, never busy polling, never `cargo nextest list`.

- **Interval:** every 20 min during Backend/Test implementation phases;
  none during short gate runs.
- **Each check-in asks:** Is any agent recompiling per-file instead of
  batch-first? Any hung interactive command? Two failed hypotheses without
  escalation? Any new duplicate seam or shim introduced? Is progress real
  gate evidence, or repeated unverified claims?
- Check-ins never approve. Only sub-agent gates and HITL gates approve.
  Cancel the schedule when the phase gate passes (orchestrate §3.2).

## 9. Tool Economy (applies to every layer)

Batch first, compile once, test once, always `--release`. Compile gate:
`cd app/src-tauri && ./scripts/verify-targets.sh`. No serial single-subtest
loops. No `cargo nextest list`. Test binaries run once, whole.
Milestones logged in `docs/plans/phase15/work_log.md` after every phase.
