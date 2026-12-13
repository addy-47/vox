# Layer 1 · Phase 3 Plan — Core Test Migration, Lint, Mutation, Review

> Tool: `/create-plan`. Skeleton: `implementation_plan.md` (Layer 1, Phase 3).
> Checklist: `layer1-phase3-checklist.md`. Phase 2 gate: PASS at `572956456`
> (+ E7 evidence). Stop condition: Layer 1 HITL gate after this phase.

## 1. Target End-State

1. Every pure-core seam binary lives in `crates/vox-core/tests/` and imports
   `vox_core::…` only — zero `vox_lib::` imports, zero `tauri::test::mock_app()`
   in migrated files. Shell-bound binaries stay in `app/src-tauri/tests/`:
   `ipc_command_registration_test` (parses shell registrations),
   `remote_connection_test` (drives real `TauriEventSink` adapter),
   `harness_loop_test` (Rig drives shell IPC wrappers via `shell_app`).
2. Test support is single-sourced per location: pure harness rig/ports/paths/
   scripted doubles live in `crates/vox-core/tests/common/`; shell-only
   helpers (`get_test_shell_app`, `ShellState` manage) remain in
   `app/src-tauri/tests/common/`. Transitional duplication during migration
   is deleted seam-by-seam; Layer-1 exit grep: no pure helper fn defined in
   both harness files (itemized exceptions only, if any survive — target zero).
3. New seams exist and are green: `host_lifecycle_test.rs` (Exclusive lock
   contention fails closed with `ExclusiveLockHeld`; `Client` boots beside a
   live `Exclusive` on the same root without sweeping `run/*.sock`;
   `HeadlessTextAgent` spawns no engine/hotkey) and
   `dictation_headless_test.rs` (VoiceHost boot with mock ports + mock
   `HotkeyDriver`: silent press registers, scripted-STT dictation round-trips
   through `EventSink` capture with zero Tauri app).
4. `lint-arch.sh` scans both crate trees: all pre-existing checks run over
   `crates/vox-core/src` AND `app/src-tauri/src` with crate-relative path
   logic; RULE-ARCH-11 adds zero-tauri/gtk/webkit2gtk/clap imports +
   thread-tree check in `vox-core`, zero `println!/eprintln!` in `vox-core`,
   and `cli/vox-cli|vox-trigger` scans when those dirs exist (Layer 2A).
5. Mutation campaign over the new seams' `MUTANT` seeds (remote-first per
   AGENTS.md §3.4) kills its seeds; surviving mutant = phase fails.
6. Clean-room Layer 1 review PASS over the whole `f1de71ec8..HEAD` diff.
7. `verify-targets.sh` exit 0; workspace test suite green per binary-binary
   records (migrated binaries run from `crates/vox-core`, shell binaries from
   `app/src-tauri`, each whole-binary once in its final batch).

Non-goals: no production behavior changes except mutation-survivor fixes
(each its own reviewed batch); no frontend; no Layer 2A code.

## 2. Evidence Baseline (traced 2026-12-13, HEAD `572956456`)

- 27 seam binaries in `app/src-tauri/tests/`; 25 use `mod common`.
  `tests/common/harness.rs` is 2,278 lines mixing pure rig machinery with
  `get_test_shell_app` (harness.rs:457) + `ShellState` manage mirror (466).
  `shell_app`/`get_test_shell_app` consumers: only `harness_loop_test.rs`
  and `remote_connection_test.rs` (grep-verified).
- Direct-import classification (traced per file): pure seams import only
  `vox_lib::{core,harness,services,persistence,setup,utils,config}` (now
  `vox_core` modules via shell re-exports). `stt_turn_identity_test` has no
  `mod common` at all (self-contained doubles) — simplest first migration.
- Shell re-exports (`pub use vox_core::{…}` in shell `lib.rs`, added E2) keep
  `vox_lib::` paths compiling for unmigrated tests; migrated tests import
  `vox_core::` directly and the re-export surface shrinks as seams leave.
  Final disposition: re-exports remaining at Layer-1 exit must be
  shell-surface types only (adapters/ipc/ShellState), itemized.
- `lint-arch.sh` today scans only `app/src-tauri/src` (cwd-relative `src`):
  SQL/paths/thread/harness-tier/remote checks now silently skip all moved
  core code. Workspace `cargo test` from root compiles vox-core tests once
  they exist under `crates/vox-core/tests/`.
- vox-core dev-deps today: `tempfile` only (E3-fix). Migrated tests also need
  what shell dev-deps provided where used: `tokio` `test-util` feature
  (deterministic clock) — add to vox-core `[dev-dependencies]` at identical
  versions when a migrated seam requires it (compiler-enumerated, itemized).

## 3. Blast-Radius Reasoning

- **Lint first (B1).** The dual-tree lint must exist before migration so a
  moved test or leaked import fails loudly during the move batches, not at
  the end. Script surgery is isolated (one file) and independently gated.
- **Harness split before seam moves (B2).** Migrated seams import
  `common::…`; the pure common must exist in `vox-core/tests/` first.
  Split rule: everything moves except `get_test_shell_app` + `ShellState`
  manage + the `shell_app` Rig field/construction (shell-bound). App-side
  `common/` keeps its current files at B2 start (shell seams untouched);
  deletion from app common happens per-seam in B4 as consumers leave.
- **Seam moves are `git mv` + import rewrite only.** No assertion edits.
  Each binary runs once at its new home before the next group moves, so a
  broken group never blocks later groups' diagnosis.
- **New tests last (B5)** on the migrated harness, Pattern A red-proof:
  write seam → run once (expect green against real boot API; any failure is
  a production finding routed to Backend, not a test weakening).
- **Mutation + review close the layer (B6/B7)** in that order: mutation
  survivors get production fixes before the clean-room review sees final tree.

Order: B1 → B2 → B3 (moves by group) → B4 (app-common slimming + re-export
audit) → B5 (new seams) → B6 (mutation) → B7 (review + HITL). B3 groups run
sequentially; within B3 any group may be reordered without structural risk.

## 4. Batches

### B1 — `lint-arch.sh` dual-tree + RULE-ARCH-11 (Backend · GREEN)

- Script scans two src roots (`crates/vox-core/src`, `app/src-tauri/src`)
  with per-root relative-path logic for every existing check (SQL outside
  `persistence/`, path SSOT outside `utils/paths.rs`, bare spawns, audio
  hot-path, protocol purity, RC single-definition, `last_seen_at` single
  writer, tests/common neutrality, harness 4-tier, cancel encapsulation,
  RULE-ARCH-12 dead-public-fn corpus over both crates + tests/benches/evals).
- RULE-ARCH-11 additions: in `crates/vox-core/src` — zero imports of
  `tauri|gtk|webkit2gtk|clap`, zero `println!|eprintln!`; if
  `cli/vox-cli/src` or `cli/vox-trigger/src` exist — zero
  `tauri|gtk|webkit2gtk` imports there (skip silently when absent, Layer 2A
  activates them). Dependency-tree zero-checks stay in E7-style evidence
  (script greps manifests only — no cargo invocation inside lint).
- **Done:** `./scripts/lint-arch.sh` exit 0 from `app/src-tauri`; seeded
  violation spot-check in a scratch copy proves vox-core scan fires
  (report method; no committed probe files).

### B2 — Test-support split (Test Engineer · GREEN)

- Create `crates/vox-core/tests/common/` + `mod.rs`: move pure modules
  (`paths`, `audio`, `archive`, `log_capture`, `scoring`, `wire`,
  `http_server`, `remote_conformance`, `remote_noise`, `remote_samples`)
  and the pure subset of `harness.rs` (TestPorts, rigs minus `shell_app`,
  scripted LLM/STT doubles, scene builders). Imports `vox_lib::` →
  `vox_core::`. Excluded: `get_test_shell_app`, `ShellState` manage,
  `shell_app` field/construction.
- App `tests/common/` unchanged this batch (shell seams keep working).
- Add vox-core dev-dep `tokio` `test-util` only if compile enumerates it.
- **Done:** `cargo test -p vox-core --no-run --release` clean (common compiles
  as part of — initially zero — migrated binaries; add a compile probe via
  first moved seam in B3 same batch if needed, reported honestly).

### B3 — Seam migration by group (Test Engineer · each group GREEN)

Groups (binary: run once whole at new home after its move):
- **G1 self-contained:** `stt_turn_identity_test` (no common).
- **G2 persistence/settings:** `database_persistence_boundary_test`,
  `settings_persistence_test`, `session_lifecycle_test`,
  `personal_memory_test`, `memory_compaction_test`, `memory_ingestion_test`,
  `transcript_ingestion_test`, `notifications_crud_test`.
- **G3 providers/models:** `llm_provider_test`, `model_manager_test`,
  `model_eviction_test`, `tts_catalogue_test` (+ `tts_catalogue/` submod),
  `llm_to_tts_test`, `agentic_tool_loop_test` (harness yes — check
  shell_app: none traced).
- **G4 dictation/audio/playback:** `dictation_output_test`,
  `dictation_ptt_test`, `audio_capture_aec_test` (+ `audio_capture/`),
  `playback_test` (+ `playback/`), `vad_segmentation_test`,
  `e2e_voice_pipeline_test`.
- **G5 remote pure:** `remote_link_test`, `remote_security_test`,
  `realtime_transport_test`.
Per group: `git mv` test file(s) (+ `#[path]` submods move with), rewrite
`vox_lib::` → `vox_core::`, `mod common` resolves to vox-core common,
run binary once, record. Assertion edits forbidden; compile errors from
harness gaps route back to B2 split completion (same batch fixes common).

### B4 — App-common slimming + re-export audit (Test + Backend split GREEN)

- Delete from `app/src-tauri/tests/common/` every helper whose last consumer
  migrated in B3 (per-helper consumer grep recorded in checklist). Remaining
  app common = shell-only: `get_test_shell_app`, `ShellState` manage, any
  helpers used exclusively by the 3 staying binaries.
- Shell `lib.rs` `pub use vox_core::{…}` re-exports: prune entries no longer
  named by staying tests/shell code; itemize survivors (shell-surface only).
- **Done:** both `cargo test --no-run --release` (workspace) clean for app
  targets; staying 3 binaries PASS whole-binary once each;
  duplicate-helper grep between the two harness files itemized (target: none
  for pure helpers).

### B5 — New seams: host lifecycle + headless dictation (Test Engineer · Pattern A)

- `crates/vox-core/tests/host_lifecycle_test.rs` — intent blocks w/ MUTANTs:
  second Exclusive boot on same root → `BootError::ExclusiveLockHeld`;
  Client boot beside live Exclusive succeeds, `run/*.sock` mtime/inode
  untouched, pid file owned by Exclusive boot only; drop Exclusive → Client
  still boots; `HeadlessTextAgent` state has engine `None`, no hotkey
  registration recorded on mock driver. Boots via `spawn_blocking` (boot
  `block_on`s), temp roots per subtest, runtimes dropped before temp delete.
- `crates/vox-core/tests/dictation_headless_test.rs` — VoiceHost+Exclusive
  boot, mock ports: driver records registration; scripted press through the
  driver action channel drives the migrated rig's scripted STT path;
  assert final transcript captured on `MockEventSink`, zero Tauri types
  named anywhere in file (grep in gate), missing-STT-model rig variant
  asserts fail-closed behavior per existing dictation semantics (trace in
  batch; if semantics differ, report — do not invent).
- Run each once whole-binary. Production findings → Backend fix batch.
- **Done:** both binaries PASS; zero `mock_app` in both files.

### B6 — Mutation campaign (Test Engineer, remote-first)

- Seeds: every `MUTANT:` in the two new seams (+ carried Phase-1/2 seam
  mutants only if cheap — scope: new seams mandatory, others opportunistic
  reported as such). Run via `scripts/mutation-runner.py --mode remote`
  when `temp/server.txt` available, else `--mode local` on remote workspace
  per AGENTS.md; never sequential single-mutant loops on this tree.
- Survivors → Backend fix batch (each survivor: production fix + re-run
  owning binary once) → re-mutation of that seed only via runner batch.
- **Done:** all mandatory seeds killed, report attached (path in report).

### B7 — Layer 1 gate: verify + clean-room review + HITL

- Backend (or Test on Backend relay): full `verify-targets.sh` once exit 0;
  evidence pack: tree purity, `rg 'vox_lib' crates/vox-core/tests` = 0,
  `rg 'mock_app' crates/vox-core/tests` = 0, lint green.
- Clean-room Reviewer (fresh session): whole-layer audit
  `f1de71ec8..HEAD`, specs `architecture-spec.md` all rules + this plan;
  findings by severity; PASS required.
- Orchestrator bundles accumulated `work_log.md` into the Layer-1 docs
  commit (no solo work-log commit), then stops at Layer 1 HITL gate.

## 5. Spec Coverage Check

- `architecture-spec.md` §8 verification criteria map: compile isolation
  (B1 lint + tree evidence), dual-target parity (verify-targets each phase),
  static lint (B1), Exclusive/Client concurrency (B5 host_lifecycle),
  non-blocking router (existing seams + Phase 1 sink audit), headless
  conformance with mock ports, zero `mock_app` in core tests (B3/B5 grep).
- Sibling specs: no behavioral changes in Phase 3 except mutation-survivor
  fixes (each spec-checked at dispatch).

## 6. Risks & Inferred Items

| ID | Item | Handling |
| :--- | :--- | :--- |
| R1 | `harness.rs` split reveals hidden shell coupling beyond `shell_app` | B2 compiler-enumerated; stop-and-report per site, orchestrator rules per case |
| R2 | Transitional duplication (app common vs vox-core common) | Deletion tracked per helper in B4; exit grep zero-duplication for pure helpers |
| R3 | `harness_loop_test` staying shell keeps a large pure Rig in app tests via app common copies | Accepted seam-boundary call (drives shell IPC wrappers); reviewer may challenge — fallback is splitting Rig, cost recorded |
| R4 | Second Exclusive boot in same process: `InstanceLock` is `File::try_lock` — same-process second open+try_lock fails (advisory locks conflict across open file descriptions) | Verify in B5 first run; if same-process semantics differ, subtests use separate temp roots + lock held via first runtime and assert error variant from a fresh `File` handle probe instead — report actual behavior, do not force |
| R5 | Dictation headless missing-model semantics | Trace existing dictation rig behavior in batch; assert traced semantics only |
| R6 | Remote mutation runner availability | Fallback `--mode local` on remote workspace per AGENTS.md; never primary-tree loops |

## 7. Self-Check

No dual paths at phase end (duplication is transitional with deletion
gates). Every migrated binary has a named run gate. New seams carry MUTANT
seeds into B6. Layer-1 exit requires reviewer PASS + HITL sign-off before
any Layer 2A planning.
