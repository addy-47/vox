# Layer 1 · Phase 3 Checklist

> Checklist only — rationale in `layer1-phase3-plan.md`.

## B1 — lint-arch dual-tree + RULE-ARCH-11 (Backend · GREEN)

- Depends on: E7 PASS.
- `app/src-tauri/scripts/lint-arch.sh`
  - dual-root scan (`crates/vox-core/src`, `app/src-tauri/src`) with per-root relative logic for all existing checks
  - RULE-ARCH-11: vox-core zero tauri/gtk/webkit2gtk/clap imports, zero println!/eprintln!; cli dirs scanned when present
  - RULE-ARCH-12 corpus includes both crates + tests/benches/evals trees
- Done: `lint-arch.sh` exit 0; scratch-copy probe proves vox-core scan fires.
- Record (B1-fix, Backend): `logging::init` captures the `create_dir_all` error and emits it via `log::error!` after the subscriber install attempt (no `eprintln!`); dead `device_key_path()` accessor deleted (field `device_key` retained, used at `services/remote/security/key_store.rs:47`). Gate: `lint-arch.sh` exit 0; `cargo clippy -p vox-core --lib --release -- -D warnings -D clippy::disallowed_methods` exit 0. Commits: `fix(core): route logging bootstrap error through tracing and drop dead device key accessor`, then `refactor(scripts): scan vox-core in architectural lint`.

## B2 — Test-support split (Test Engineer · GREEN)

- Depends on: B1.
- `crates/vox-core/tests/common/mod.rs` — NEW module decls (pure set)
- `crates/vox-core/tests/common/{paths,audio,archive,log_capture,scoring,wire,http_server,remote_conformance,remote_noise,remote_samples}.rs` — moved, imports `vox_core::…`
- `crates/vox-core/tests/common/harness.rs` — pure subset (TestPorts, rigs minus shell_app, scripted doubles, scene builders); NO `get_test_shell_app`/`ShellState`
- `crates/vox-core/Cargo.toml` — dev-dep `tokio` test-util only if compiler-enumerated (itemize)
- App `tests/common/**` unchanged this batch.
- Done: `cargo test -p vox-core --no-run --release` clean.

## B3 — Seam migration G1–G5 (Test Engineer · per-group GREEN)

- Depends on: B2. Per group: `git mv` file(s), `vox_lib::` → `vox_core::`, run binary once whole, record.
- G1: `app/src-tauri/tests/stt_turn_identity_test.rs` → `crates/vox-core/tests/stt_turn_identity_test.rs`
- G2: `database_persistence_boundary_test`, `settings_persistence_test`, `session_lifecycle_test`, `personal_memory_test`, `memory_compaction_test`, `memory_ingestion_test`, `transcript_ingestion_test`, `notifications_crud_test` → `crates/vox-core/tests/`
- G3: `llm_provider_test`, `model_manager_test`, `model_eviction_test`, `tts_catalogue_test` (+`tts_catalogue/`), `llm_to_tts_test`, `agentic_tool_loop_test` → `crates/vox-core/tests/`
- G4: `dictation_output_test`, `dictation_ptt_test`, `audio_capture_aec_test` (+`audio_capture/`), `playback_test` (+`playback/`), `vad_segmentation_test`, `e2e_voice_pipeline_test` → `crates/vox-core/tests/`
- G5: `remote_link_test`, `remote_security_test`, `realtime_transport_test` → `crates/vox-core/tests/`
- Staying shell binaries (no move): `ipc_command_registration_test`, `remote_connection_test`, `harness_loop_test`.

## B4 — App-common slimming + re-export audit (Test + Backend · GREEN)

- Depends on: B3.
- `app/src-tauri/tests/common/harness.rs` — delete pure helpers whose last consumer migrated (per-helper grep recorded); shell-only remainder (`get_test_shell_app`, ShellState manage) stays
- `app/src-tauri/tests/common/{paths,audio,…}.rs` — delete modules fully migrated and now unused by staying binaries (listed per module)
- `app/src-tauri/src/lib.rs` — prune `pub use vox_core::{…}` re-exports to shell-surface survivors (itemized)
- Done: staying 3 binaries PASS once each; workspace `cargo test --no-run --release` clean; duplicate pure-helper grep itemized (target none).
- Record (B4b Backend): lint RULE-ARCH-12 corpus now includes `crates/vox-core/tests` (+ VERIFY-RC-15 scans both tests/common trees) — `fix(scripts): include vox-core tests in dead-code corpus` (`afb5fef94`). Shell re-exports pruned to `config, core, harness, persistence, pipeline, services, utils` (`monitoring`/`setup` removed: zero `vox_lib::` consumers) — `refactor(shell): prune vox-core re-exports to shell surface` (`04e755bdb`). Gates: lint exit 0; desktop + Android clippy clean.

## B5 — New seams (Test Engineer · Pattern A)

- Depends on: B3 (+B4 harness final shape preferred).
- `crates/vox-core/tests/host_lifecycle_test.rs` — NEW: Exclusive contention error, Client beside Exclusive (sock untouched), Headless zero-voice spawns; MUTANTs in intent blocks
- `crates/vox-core/tests/dictation_headless_test.rs` — NEW: VoiceHost boot, mock driver press → scripted STT → sink transcript capture; zero Tauri types
- Done: both PASS whole-binary once each; `rg mock_app` in both = 0.

## B6 — Mutation campaign (Test Engineer, remote-first)

- Depends on: B5.
- Seeds: all `MUTANT:` in host_lifecycle + dictation_headless (mandatory) via `scripts/mutation-runner.py` remote-first
- Survivors → Backend fix batch(es) → owning binary re-run once each
- Done: mandatory seeds killed; report path recorded.

## B7 — Layer 1 gate (verify + review + HITL)

- Depends on: B6.
- `verify-targets.sh` full exit 0 (Backend executes once on relay)
- Evidence: vox-core tree purity; `rg vox_lib crates/vox-core/tests` = 0; `rg mock_app crates/vox-core/tests` = 0; lint green
- Clean-room reviewer PASS over `f1de71ec8..HEAD`
- Bundled docs commit (plan/checklist/work_log accumulated) by orchestrator; STOP at Layer 1 HITL.
