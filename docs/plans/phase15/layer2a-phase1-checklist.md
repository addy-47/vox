# Layer 2A · Phase 1 Checklist

> Checklist only — rationale in `layer2a-phase1-plan.md`.

## C0 — Stubs + traces (Backend · GREEN)

- Depends on: Layer 1 HEAD `1ea0d837c` (D9 waiver recorded).
- NEW `crates/vox-core/src/core/control.rs` — `ControlRequest`/`ControlResponse` types, `VoxIpcError`→code mapping, bind+accept stub (replies InvalidState)
- `crates/vox-core/src/core/runtime.rs` — `boot()` gains `BootOverride` param (dictation ephemeral: arm/mode/output); `VoxRuntime::shutdown(self)` stub; all boot callers updated atomically (enumerate in report)
- `crates/vox-core/src/setup/health.rs` — `check_dictation_models(&VoxPaths)` stub (typed missing result)
- Commit-body trace: boot callers; models boot shape; OutputRouter Stdout path; `manage_models` pull actions
- Done: desktop+Android `--lib` clippy clean; `lint-arch.sh` exit 0
- Subject: `refactor(core): add control protocol and boot override stubs`

## C1 — Red seams (Test Engineer · RED)

- Depends on: C0.
- NEW `crates/vox-core/tests/control_protocol_test.rs` — socket-level seams per plan §C1 (hotkey ok, snapshot ok, unknown/malformed/plaintext errors, shutdown unlink, override arm w/o settings mutation, dictation-model gate); intent blocks + MUTANTs
- Done: compiles; one whole-binary red run, failures enumerated
- Subject: `test(phase15): add control protocol red seams`

## C2 — Core green (Backend · GREEN at end)

- Depends on: C1 red proof.
- `core/control.rs` — real JSON-line server (Unix + Windows pipe cfg); camelCase args enforced
- `services/dictation/hotkey.rs` — DELETE `run_unix_socket_listener` plaintext path + `ensure_trigger_script`; channel handoff to control server; GNOME sync → resolved trigger binary
- `utils/paths.rs` — `trigger_script` field renamed/repurposed (`trigger_bin`), consumers updated
- `core/runtime.rs` — server spawn Exclusive-only, dictation-independent; real `shutdown()` teardown; override applied in-memory
- `setup/health.rs` — `check_dictation_models` real (VAD+STT only)
- `pipeline/dictation` output router — NEW `DictationOutputMode::Stdout` variant + arm (event-only, no injection); camelCase→snake_case arg translation in control server
- Done: lib clippy dual-target + lint clean; C1 green via Test relay (C2b)

## C3 — CLI crates (Backend · GREEN at end)

- Depends on: C2.
- `Cargo.toml` (workspace) — members `cli/vox-cli`, `cli/vox-trigger`; pins clap/anstyle/anstream/global-hotkey
- NEW `cli/vox-cli/` — `vox` binary: banner, `serve`, `service`, `status`, `models`; `CliEventSink`, `CliAlertSink`, `CliHotkeyDriver` (D10)
- NEW `cli/vox-trigger/` — std-only binary, RULE-CLI-04 resolution, one-line JSON, bounded timeout
- Done: release build both; tree purity (vox-cli zero tauri/gtk/webkit; trigger zero vox-core/tokio/ort/sherpa/turso)

## C4 — E2E seams + latency (Test Engineer · GREEN)

- Depends on: C3.
- NEW `cli/vox-cli/tests/cli_e2e_test.rs` — banner/NO_COLOR, exit 3, exit 4, service round-trip, status live/stopped, models list, shutdown-RPC teardown
- Trigger latency measurement vs live host (<15 ms budget, distribution reported)
- Done: whole-binary green once; latency numbers in report

## C5 — Verify extension (Backend · GREEN)

- Depends on: C4.
- `scripts/verify-targets.sh` — build vox-cli + vox-trigger; evidence greps
- Done: `./scripts/verify-targets.sh` exit 0 once

## C6 — Layer 2A gate (Reviewer fresh · HITL stop)

- Depends on: C5.
- Clean-room review `f1de71ec8..HEAD` vs architecture/cli specs + this plan
- Bundled docs commit by orchestrator; STOP at Layer 2A HITL (real headless dictation on this machine)
