# Layer 2A · Phase 1+2+3 Plan — v1.0 Headless Dictation CLI

> Tools: `/create-plan` + `/create-loop` skeleton (`implementation_plan.md`
> Layer 2A). Checklist: `layer2a-phase1-checklist.md`.
> Specs: `architecture-spec.md`, `cli-spec.md` v1.0 rows only.
> Batch IDs C0–C6 map to skeleton phases: Phase 1 (stubs+red) = C0–C1,
> Phase 2 (v1.0 surface) = C2–C3, Phase 3 (trigger+latency) = C3–C4.

## 0. HITL Rulings (2026-12-13, architect takeover)

- **D9:** Layer 1 Step-0 close-out review **skipped by user overrule**.
  Orchestrator objection recorded once: Layer 1 has no reviewer PASS at HEAD
  and no HITL record (work_log:192 FAIL never re-verified). Mitigation:
  C6 clean-room review covers `f1de71ec8..HEAD` (all of Layer 1 + 2A).
  Risk accepted by user; do not re-litigate.
- **D10:** CLI `HotkeyDriver` on Linux Wayland = **no-op registration**
  (shortcut → `vox-trigger` → `vox.sock`, per RULE-ARCH-03 note).
  `global-hotkey` crate (upstream, X11-only on Linux — verified via
  docs.rs/crates.io 2026-12-13) used on X11/macOS/Windows only.
  The 1-release `wayclip-global-hotkey` Wayland fork is rejected:
  unproven, 131 downloads.
- **D11:** Reviewer M4 (remote gateway missing 5 arms + error collapse,
  pre-existing at base `f1de71ec8`) → Layer 3 backlog, documented in
  `backlog.md` §6. `vox.sock` domain dispatch hits `CommandGateway`
  directly, so 2A does not inherit the gap.

## 1. Target End-State (v1.0)

1. `crates/vox-core` owns a JSON-line control server on `vox.sock`
   (RULE-CLI-04/05): `ControlRequest{id,command,args(camelCase)}` →
   `ControlResponse{id,ok,payload|error{code,message}}`, one line each.
   Transport-local `hotkey` (press/release/toggle), `shutdown`,
   reserved `subscribe_events`; domain commands → `CommandGateway::dispatch`.
   Plaintext `trigger` protocol and the generated nc/python script are
   **deleted** (ZBC). Server binds in `VoiceHost`+`Exclusive` boot
   independent of `settings.dictation.enabled` (status/shutdown must work
   while dictation is Idle per RULE-CLI-08).
2. `VoxRuntime::shutdown()` performs RULE-CLI-11 teardown: flush settings,
   stop capture/engine, sidecar `shutdown_all`, drain persistence, unlink
   `vox.sock`, release lock (drop order explicit, not drop-only).
3. Boot accepts an **ephemeral dictation override** (arm + interaction
   mode + output mode, applied in-memory only, never persisted,
   RULE-CLI-07): GUI shell passes none; all existing boot callers updated
   in the same batch. RULE-CLI-07 Tray-output fallback (headless + Tray +
   no `--output` → warn on stderr via AlertSink + effective Clipboard)
   is computed by the CLI shell and passed through the override.
4. `check_dictation_models(&VoxPaths)` in core `setup/health.rs`:
   VAD + STT only (STT = Nemotron encoder **or** Qwen ASR, mirroring
   `health.rs:19-27`). `check_setup_health` (LLM+TTS included) is **not**
   reused — RULE-CLI-08 forbids requiring LLM/TTS at `serve` boot, and
   the GUI wizard must not fail boot on missing models.
5. `cli/vox-cli` crate (`vox` binary): clap v4 derive + anstyle/anstream;
   v1.0 surface only (bare banner exit 0, `serve`, `service
   start|stop|status|restart`, `status`, `models list|pull`). `run` /
   `session` / `pair` / `--tray` do **not** exist in v1.0 (unknown-arg
   exit 2 is correct behavior). Zero tauri/gtk/webkit2gtk in tree.
   CLI ports: `CliEventSink` (JSONL to stderr; `transcript_final` text to
   stdout when `--output stdout`; `tray_window_action` no-op),
   `CliAlertSink` (stderr), `CliHotkeyDriver` (D10).
   Exit codes: lock conflict 3, missing dictation models 4 (check before
   wait loop, `vox models pull` instructions on stderr), usage 2 (clap).
6. `cli/vox-trigger` crate: std-only zero-ML binary; resolves endpoint by
   RULE-CLI-04 precedence (duplicated std-only logic by spec design —
   it must not link vox-core), sends one `hotkey` request, bounded
   timeout, exits; <15 ms spawn+round-trip proven on this machine (C4).
   GNOME binding points at the resolved installed trigger binary
   (exe-sibling → `run/bin/vox-trigger`), never a generated script.
   `vox serve` (CLI shell only) copies a sibling `vox-trigger` into
   `run/bin/` when present so Wayland/GNOME works after install.
7. `vox models`: `list` → `get_model_catalog`, `pull <id>` →
   `manage_models` (both already gateway arms, `gateway.rs:432/:521`).
   Boot shape **decided by C0 trace (accepted 2026-12-13): Client
   `HeadlessTextAgent` boot.** Direct `ModelManager` lacks manifest group
   resolution, exists/delete, and the setup-running guard — a direct path
   would duplicate `manager_ops` (CSG-05). Control server translates
   camelCase wire args → snake_case gateway args (C2).
8. Gates: `cli_e2e_test` green; `cargo tree` purity both crates;
   `verify-targets.sh` exit 0 (extended to build `vox-cli` in C5);
   `lint-arch` cli scans activate automatically (B1 conditional).

Non-goals: v1.1 `run`/`session`, v2.0 tray/pair/session-control,
`subscribe_events` implementation (reserved token only), M4 fixes,
manifest-URL 404 republish (backlog §7).

## 2. Blast Radius (traced 2026-12-13)

- **Protocol replacement touches GUI Wayland too.** `hotkey.rs` listener
  + `ensure_trigger_script` (`hotkey.rs:240-246`, writes
  `paths.trigger_script` = `run/bin/vox-trigger`, `paths.rs:224`) are
  shared by Tauri shell and future CLI. Deleting the script breaks
  existing GNOME bindings until `vox-trigger` binary is installed at
  the resolved path — spec-mandated (RULE-CLI-05/06), documented risk.
  `VoxPaths.trigger_script` field is renamed/repurposed in C2 (traced
  consumers updated same batch).
- **Hotkey channel:** `init_dictation_hotkey_listener` creates the
  channel, stores tx in `HOTKEY_SENDER` static, registers driver. The
  control server needs that tx. C2 refactors: listener init accepts /
  returns the sender so core control server feeds the same channel.
  `dictation_headless_test` (mock driver channel) must stay green —
  it is the regression seam.
- **Boot signature change:** override param touches every `VoxRuntime::boot`
  caller (shell `lib.rs`, `tests/common/harness.rs` rigs, benches/evals
  if they boot). C0 enumerates callers; C0 is stubs-only if signature
  lands there, all callers updated atomically, build green at C0 gate.
- **`shutdown()`:** no existing teardown exists (drop-only). Traced
  pieces: settings flush (persistence queue), `shutdown_all`
  (`supervisor.rs:209`), persistence worker drain, sock unlink
  (`paths.socket`), lock release by drop. Order is C2 Backend's traced
  design, proven by C1 seam (shutdown RPC → sock gone → re-boot binds).
- **Windows/macOS:** UnixListener path serves Linux+macOS; Windows uses
  Named Pipe via existing `windows_pipe_name` helper (`paths.rs`,
  E3-fix). Compile-checked via cfg only on this machine; functional
  Windows proof is out of this layer's gate (Linux machine).

## 3. Batches

### C0 — Stubs + traces (Backend · green throughout)

- Public protocol types in new `crates/vox-core/src/core/control.rs`:
  `ControlRequest`, `ControlResponse`, error-code mapping from
  `VoxIpcError`; server fn signature (binds real socket, replies
  `ok:false`/`InvalidState` "unimplemented" — behavior absent by design).
- `BootOverride` (dictation ephemeral) on `VoxRuntime::boot`; shutdown
  signature `VoxRuntime::shutdown(self)` no-op stub;
  `check_dictation_models` stub returning `Ok` (typed missing-variant).
- Trace report in commit body: boot callers enumerated; models boot
  shape decision; OutputRouter `Stdout` mode path (how transcripts
  reach EventSink today); `manage_models` payload actions for `pull`.
- **Done:** desktop+Android lib clippy clean; lint exit 0; commit
  `refactor(core): add control protocol and boot override stubs`.

### C1 — Red seams (Test Engineer · RED expected)

- `crates/vox-core/tests/control_protocol_test.rs`: boot VoiceHost+
  Exclusive (temp root, mock ports); connect `paths.socket`; assert:
  hotkey toggle → `ok:true`; `get_runtime_snapshot` → ok + snapshot key;
  unknown command → `ok:false` + code; malformed JSON → `ok:false`;
  plaintext `trigger\n` → error (no ok); `shutdown` → ok then socket
  unlinked after `shutdown()`; override arms dictation with settings
  disabled (no settings-file mutation on disk); `check_dictation_models`
  fails on empty temp root, passes with VAD+STT files present.
- Intent blocks + `MUTANT:` seeds mandatory (feeds Layer 3 mutation).
- **Done:** binary compiles; one whole-binary run, behavioral failures
  enumerated in report (red proof). No assertion weakening to pass.

### C2 — Core green (Backend · green at batch end)

- Real JSON-line server (Unix; Windows pipe cfg), replaces
  `run_unix_socket_listener`; delete `ensure_trigger_script` + plaintext
  handling; GNOME sync → resolved trigger binary path; channel refactor
  per §2; server spawn in runtime Exclusive arm (dictation-independent).
- Real `shutdown()` teardown order per §2.
- Override applied in-memory pre-spawn; `check_dictation_models` real.
- Add `DictationOutputMode::Stdout` variant + router arm (no injection,
  transcript via EventSink only) — C0 trace (c): no Stdout variant exists
  today, so `--output stdout` would otherwise still paste. Pre-existing
  spec/code drift vs `dictation-spec RULE-DICT-05`, fixed here.
- **Done:** lib clippy dual-target + lint clean; `dictation_headless` +
  `host_lifecycle` still green (relayed to Test engineer for C2b run
  if Backend gate cannot run tests — Backend runs clippy only).

### C3 — CLI crates (Backend · green at batch end)

- Workspace: add `cli/vox-cli`, `cli/vox-trigger` members; workspace dep
  pins (clap, anstyle, anstream, global-hotkey) — identical-version rule.
- `vox-cli`: clap tree, banner (anstream `AutoStream`, anstyle tokens,
  zero raw ANSI), `CliEventSink`/`CliAlertSink`/`CliHotkeyDriver` (D10),
  `serve` (tokio runtime + `spawn_blocking` boot; exit 3/4 mapping;
  ctrl_c + shutdown-RPC wait; sibling-trigger install into `run/bin`),
  `service` (detached `setsid` pre_exec spawn, 5 s ready poll,
  early-exit code propagation, stop via RPC + pid-release wait),
  `status` (sock query bounded 2 s; absent → stopped + model health),
  `models` (per C0 trace decision).
- `vox-trigger`: std-only per §1.6; runtime-dir resolution duplicated
  std-only (env precedence); one-line JSON write, bounded read, exit.
- **Done:** `cargo build --release` both; tree purity greps;
  `cargo tree -p vox-trigger` zero vox-core/tokio/ort/sherpa/turso.

### C4 — E2E seams + latency (Test Engineer · GREEN)

- `cli/vox-cli/tests/cli_e2e_test.rs` (binaries via `CARGO_BIN_EXE_vox`):
  bare banner exit 0 + stdout; `NO_COLOR=1` piped → zero ANSI bytes;
  second `serve` on same root → exit 3; `serve` with armed dictation +
  empty models root → exit 4 + stderr mentions `vox models pull`;
  `service start|status|stop` round-trip (temp `VOX_HOME`); `status`
  against live host and against stopped host; `models list` on temp home.
- `vox.sock` shutdown RPC → serve exits 0, sock removed.
- Trigger latency: `vox-trigger toggle` ×N vs live host, spawn+round-trip
  measured, assert budget <15 ms (report p50/max; flake margin ruling
  by orchestrator if machine noise — do not weaken silently).
- **Done:** whole-binary run green; latency numbers in report.

### C5 — Verify extension (Backend · GREEN)

- `scripts/verify-targets.sh`: build `vox-cli`+`vox-trigger` release;
  evidence greps (tree purity, plaintext protocol = 0 in core,
  script-generation = 0).
- **Done:** full `./scripts/verify-targets.sh` exit 0 once.

### C6 — Layer 2A gate (Reviewer fresh · HITL stop)

- Clean-room review `f1de71ec8..HEAD` (Layer 1 debt included per D9):
  specs `architecture-spec.md` + `cli-spec.md` v1.0, this plan.
- PASS → orchestrator bundles docs commit → **STOP at Layer 2A HITL**:
  user verifies real headless dictation on this machine.

## 4. Risks & Inferred Items

| ID | Item | Handling |
| :--- | :--- | :--- |
| R1 | GUI Wayland breaks until trigger binary installed | Spec-mandated ZBC; serve installs sibling copy; note in work_log/HITL |
| R2 | `global-hotkey` macOS main-thread loop | Linux-first gate; macOS cfg compile-only this layer |
| R3 | Boot-override signature churn in test rigs | C0 enumerates callers; atomic update same batch |
| R4 | `<15 ms` trigger budget vs loaded machine | C4 reports distribution; orchestrator rules on noise, no silent weakening |
| R5 | Windows pipe functional proof impossible here | cfg compile + pure helper tests only; functional = future Windows gate |
| R6 | `service` setsid via libc pre_exec unsafe | Traced in C3; alternative `setsid` binary spawn if trace rejects unsafe |
