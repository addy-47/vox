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

- [ ] `crates/vox-core/src/core/error.rs`: serde tag `error_type` → `code`
      (content `message` unchanged; ZBC, no alias).
- [ ] `app/src/services/pipelineService.ts`: `VoxIpcError.error_type` → `code`;
      guard `"error_type" in err` → `"code" in err`; InvalidState check on `code`.
- [ ] `app/src/shared/lib/ipcError.ts`: doc comment `{ code, message }`
      (logic already reads only `message`).
- [ ] `app/src/test/pipelineService.regression.test.ts`: 6 seed objects
      `error_type` → `code`; no assertion weakening.
- [ ] Grep proof: `error_type` = 0 in `crates/`, `app/src/`, `docs/specs/`.
- [ ] Gates: `./scripts/verify-targets.sh`; `pnpm --dir app build`,
      `lint:arch`, `test -- --run`.
- Note: no Rust test asserts the wire field (grep proven), so no Test relay.

## Batch C (Layer 1 Phase 3) — T1-04: real token usage + turn spans

Depends on: Batch B (JSON logging from Batch A).

- [ ] `services/llm/provider.rs`: `LlmStreamEvent::Usage { prompt_tokens,
      completion_tokens }`.
- [ ] `services/llm/actor.rs`: forward usage as `LlmResponse::Usage`; log
      provider + model on every generation dispatch.
- [ ] Transports: parse provider `usage` in `chat_completions` (stream final
      chunk), `responses`, `ollama`, sidecar path where supplied.
- [ ] Harness streaming router: accumulate real usage per step.
- [ ] `harness/steps.rs`: `[StepAudit]` + `session_steps` prefer real usage;
      fall back to `ContextBudgetStage` estimates only when absent.
- [ ] `harness/loop.rs`: `info_span!` carrying `session_id` and `turn_id`
      around the turn loop.
- [ ] Unit test: SSE chunk with `usage.prompt_tokens` / `completion_tokens`
      parses into the Usage event.
- [ ] Gates: `./scripts/verify-targets.sh`; `harness_loop_test` whole binary.
