# Phase 15B Checklist

## Batch A (Layer 1 Phase 1) — T1-01 + T1-02

Depends on: Layer 0 baseline (green at `ee620a885`).

- [x] `Cargo.toml` (workspace): add `json` to `tracing-subscriber` features.
- [x] `crates/vox-core/Cargo.toml`: move `env_logger` from `[dependencies]`
      to `[dev-dependencies]` (tests/benches/evals use it).
- [x] `crates/vox-core/src/utils/logging.rs`: file layer emits JSON with
      target/thread IDs/span fields; console layer unchanged (stderr, ANSI);
      `try_init`, daily rolling, 5-file cleanup unchanged.
- [x] `crates/vox-core/src/commands/observability.rs` (new):
      `redact_value`, `is_high_frequency`, `log_dispatch`.
- [x] `crates/vox-core/src/commands/mod.rs`: register `observability`.
- [x] `crates/vox-core/src/commands/gateway.rs`: split `dispatch` into a
      timing wrapper + `dispatch_inner`; log command, duration_ms, outcome,
      redacted args; debug for high-frequency commands.
- [x] `crates/vox-core/src/core/error.rs`: `VoxIpcError::category()`.
- [x] `app/src-tauri/src/lib.rs`: `route_intercepted_invoke` remote
      rejection paths reject with `VoxIpcError` (no `err.to_string()`).
- [x] Unit tests: redaction walk, high-frequency classification.
- [x] Runtime proof: JSONL parse of a real `vox-cli` invocation log file;
      thread ID present. Secret redaction proven by unit test only (no CLI
      surface passes a secret through `dispatch` in this batch).
- [x] Grep proof: `println!`/`eprintln!` in `crates/vox-core/src` outside
      `#[test]` regions = 0 (2 pre-existing test-only hits; lint exempts them).
- [x] Gate: `./scripts/verify-targets.sh` exit 0.
- [x] Commits: `04277dad0`, `197e17648`.
- Note: lib unit binary has 3 pre-existing VAD failures (recorded 2026-12-16);
      zero new failures, all 4 new observability tests pass.

## Batch B (Layer 1 Phase 2) — T1-03: IPC error envelope

Depends on: Batch A.

- [x] `crates/vox-core/src/core/error.rs`: serde tag `error_type` → `code`
      (content `message` unchanged; ZBC, no alias).
- [x] `app/src/services/pipelineService.ts`: `VoxIpcError.error_type` → `code`;
      guard `"error_type" in err` → `"code" in err`; InvalidState check on `code`.
- [x] `app/src/shared/lib/ipcError.ts`: doc comment `{ code, message }`
      (logic already reads only `message`).
- [x] `app/src/test/pipelineService.regression.test.ts`: 6 seed objects
      `error_type` → `code`; no assertion weakening.
- [x] Grep proof: `error_type` = 0 in `crates/`, `app/src/`, `docs/specs/`.
- [x] Gates: `./scripts/verify-targets.sh` exit 0; `pnpm --dir app build`,
      `lint:arch`, `test -- --run` 292/292.
- [x] Commits: `fb98bd160` (core), `673849ec` (frontend).
- Note: no Rust test asserted the wire field, so no Test relay was needed.

## Batch C (Layer 1 Phase 3) — T1-04: real token usage + turn spans

Depends on: Batch B (JSON logging from Batch A).

- [x] `services/llm/provider.rs`: `LlmStreamEvent::Usage { prompt_tokens,
      completion_tokens }` (+ shared `TokenUsage` type if warranted).
- [x] `services/llm/provider.rs`: provider model identifier accessor, OR the
      narrower equivalent chosen after tracing (must name the model per dispatch).
- [x] `services/llm/actor.rs`: forward `LlmResponse::Usage`; log provider +
      model on every generation dispatch.
- [x] `transport/chat_completions.rs`: chunk `usage` field parsed; final
      usage-only chunk (empty choices) emits Usage.
- [x] `transport/responses.rs`: parse provider usage where present.
- [x] `transport/ollama.rs`: `prompt_eval_count` / `eval_count` on done.
- [x] Sidecar path: parse only if its upstream supplies usage (traced).
- [x] `harness/stages/streaming/router.rs`: `LlmResponse::Usage` arm stores
      last-wins in the existing accumulator/handle path (no new global).
- [x] `harness/steps.rs`: `[StepAudit]` and `persist_step_and_tools` prefer
      real usage; estimates only when absent (never mixed).
- [x] `harness/loop.rs`: `assistant_turn` span with `session_id` + `turn_id`
      (recording fields, `tracing::Instrument`).
- [x] Unit test: SSE chunk with usage parses into the Usage event.
- [x] Gates: `./scripts/verify-targets.sh` exit 0; `harness_loop_test` whole
      binary once; new unit test once.
- [x] Commits: usage plumbing, then harness preference + span.

## Batch D (Layer 2 Phase 1) — T2-02: `vox session`

Depends on: Track 1 closed.

- [x] `cli/vox-cli/src/main.rs`: `Session` subcommand
      (`list`, `show { id }`, `delete { id, hard }`) + `--format text|json`.
- [x] `cli/vox-cli/src/session.rs` (new): gateway dispatch to `get_sessions`,
      `get_turns` (+ timeline only if needed), `delete_session`.
- [x] Shared `with_client_state` boot helper extracted from `models.rs`
      into a shared CLI module (move only, no duplication).
- [x] `stdout` clean (RULE-CLI-02); errors on `stderr`; exit `0`/`1`/`2`.
- [x] Gate: `./scripts/verify-targets.sh` exit 0 + manual temp-`VOX_HOME`
      run proving list/show/soft-delete/hard-delete output and codes.
- [x] Test relay (Test Engineer): extend `cli_e2e_test`.

## Batch E (Layer 2 Phase 2) — T2-01: `vox run`

Depends on: Batch D. Plan §14.

- [x] `harness/headless.rs` (new) + `harness/mod.rs`: core `run_text_turn`
      entry point (session resolve/create, provider ensure, one LLM worker,
      request construction, execute, shutdown). No harness wiring in the CLI.
- [x] Ephemeral `-m|--model` override applied to a settings clone; never
      persisted. Stop and report if the narrow path cannot avoid persistence.
- [x] `cli/vox-cli/src/run.rs` (new): flags, piped stdin, TTY exit `2`,
      `text|json|stream-json` formatting, `RunEventSink` forwarding to the
      main thread.
- [x] `ask_user`: prompt on stderr, read stdin, dispatch gateway
      `submit_user_answer`; `--non-interactive`/closed stdin submits skipped.
- [x] `cli/vox-cli/src/main.rs`: `Run` subcommand wiring.
- [x] Manual proof (temp `VOX_HOME`, fake local provider): piped prompt,
      TTY exit 2, stream purity under `RUST_LOG=debug`, non-interactive skip.
- [x] Test relay (Test Engineer): `cli_e2e_test` with a deterministic fake
      OpenAI-compatible SSE server and a scripted `ask_user` call.

## Batch F (Layer 3 Phase 1) — T3-01: prune tools, `bash` contract, async titling

Depends on: Track 1 closed. Plan §15.

- [x] Delete `harness/tools/{read_file,write_file,edit_file,artifact,set_title}.rs`,
      `file_lock.rs`, `file_ops.rs`, and their `mod.rs` exports.
- [x] `registry.rs`: drop the 5 tools; gate `bash` out on Android/iOS.
- [x] `core/state.rs`: remove `file_locks` field/init; remove the
      `persistence.rs:226` read guard (only writer deleted in this batch).
- [x] Remove every title gate (`chassis.rs:233`;
      `steps.rs:289,494,503,613,706,738`).
- [x] Background async titling per RULE-HARN-21, reusing the CAS write and
      private-mode guard (Cloud parallel on Turn 0; Local/Server deferred to
      `Ready`).
- [x] `bash.rs`: required `description` (2–5 words), `async_after_ms`
      (default 5000, `200..=120_000`), `run_in_background` removed, no hard
      kill timeout after promotion.
- [x] `tasks/manager.rs`: Windows `pwsh` → `powershell.exe` → `cmd /C`.
- [x] `core/events.rs`: `CallStartedPayload.description` (`serde(default)`),
      populated from `bash` args.
- [x] Frontend (F2): `ActivityTimeline` renders the `bash` description label.
- [x] Test relay (F3): `harness_loop` drops scripted file/artifact calls;
      unit tests for bounds, Android cfg, description payload, titling
      deferral.
- [x] Gate: `./scripts/verify-targets.sh` exit 0; `harness_loop_test`;
      `pnpm --dir app build && lint:arch && test`.

## Batch G (Layer 3 Phase 2) — T3-02: SkillCatalog, `workspace_root`, `load_skill`

Depends on: Batch F. Plan §16.

- [x] Spec first: `harness-spec.md` RULE-HARN-19 `platforms` clause
      (orchestrator).
- [x] `harness/skills.rs` (new): frontmatter parse (no new dependency),
      global + workspace discovery, workspace override, alphabetical order,
      Android platform filter, 5% budget cap.
- [x] `prompt.rs`: delete the CWD `OnceLock`; inject `<available_skills>`
      before `<user_identity>` from the explicit `workspace_root`.
- [x] `TurnExecutionRequest.workspace_root: Option<PathBuf>`; `vox run` passes
      `current_dir()`, GUI passes `None` unless a real project root is traced.
- [x] `tools/load_skill.rs` (new): `ToolDomain::All`,
      `TruncationPolicy::None`, catalog validation, frontmatter strip,
      `<skill_content>` + sibling `references/`/`scripts/` paths.
- [x] `tools/registry.rs`: register `load_skill` (6 desktop, 5 on Android).
- [x] `ToolExecutionContext`: workspace root or shared catalog, single source.
- [x] Gate: lint + desktop/Android lib+bins clippy (test targets are red until
      the relay).
- [x] Test relay G3: request constructors in tests/benches/evals, registry
      count seams, catalog unit tests, `load_skill` integrity; then full
      `verify-targets` + `harness_loop`.

## Batch H0 (pre-Batch H, inserted 2026-12-27) — AEC false barge-in fix

Depends on: Batch G. Detail: loop plan §17.

- [x] Backend RCA: discriminate hypotheses H1–H5 with probe evidence;
      production fix at the proven layer only (no test edits, no threshold
      bandaid without traced cause). Root cause: render/capture pairing race
      (`9f26e6b77`, `aec.rs` only).
- [x] Backend gate: `lint-arch.sh` + desktop/Android clippy + vox-core lib
      units; commit `fix(audio): stop residual echo from barging in during playback`.
- [x] Test relay: `audio_capture_aec_test` whole-binary once (echo-only,
      double-talk, bypass seams all green unchanged). 7/7 PASS.
- [x] `./scripts/verify-targets.sh` exit 0 once. RELAY PASS, zero edits.

## Batch H (detail: loop §18) — T3-03 disk artifacts

- [x] H1 Backend: drop `session_artifacts` + `ArtifactReady` (ZBC, user-confirmed
      2026-12-27); disk scan + contained `read_artifact(sessionId, filename)`;
      timeline rewire (incl. `sessions.rs:437` query); TTS link stripping
      (RULE-HARN-20). Gate: lint + dual-target clippy + lib units. `0016e79c1`.
- [x] H2 Frontend: `Markdown.tsx` interception → `ArtifactViewerPanel`;
      artifact service/timeline/store updates. Gate: build + lint:arch. `736e6df0b`.
- [x] H3 Test relay: persistence boundary, traversal/symlink seam, TTS-strip
      seam, remote_security, DOM tests. Gate: verify-targets + frontend
      suite. SG3. `14a0a515e` (tests), H1-fix `567bec73f` (CLI arm + clippy),
      verify-targets exit 0 2026-12-27.

## Batch I (detail: loop §19) — T3-04 wakeups + UI polish

- [x] I1 Backend: enrich `on_task_finished` with task `description` + bounded
      log tail (state-safe matrix unchanged: Ready speaks / mid-turn inbox /
      Idle OS toast). Gate: lint + dual-target clippy + lib units. `b50c57d2d`.
- [x] I2 Frontend: `AskUserDrawer` + `ActivityTimeline` polish per §19.2.
      Gate: `pnpm build && lint:arch && test -- --run`. `b4f87de67`.
- [x] I3 Test relay + SG3 re-check. `d9fa73501` (tests-only), `harness_loop_test`
      63/63, `verify-targets.sh` exit 0.

## Layer 4 (next) — UI deep review

- [ ] Capture real GUI screenshots (`grim`) for home/chat, ask-user, timeline,
      artifact panel states.
- [ ] UI Reviewer A (/review-ui, clean-room contract focus) PASS.
- [ ] UI Reviewer B (/review-ui, clean-room UX/perf focus) PASS.
- [ ] Fix batch + re-review if needed.

## Layer 5 (after SG4) — Phase One acceptance

- [ ] Backend Reviewer clean-room PASS (SG5).
- [ ] Full `verify-targets.sh` + frontend suite green.
- [ ] Version bump 0.8.93→0.8.94 (app/package.json + tauri.conf.json).
- [ ] HITL-2 user UI acceptance.
