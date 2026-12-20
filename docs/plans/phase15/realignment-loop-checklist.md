# Phase 15B Checklist

## Batch A (Layer 1 Phase 1) — T1-01 + T1-02

Depends on: Layer 0 baseline (green at `ee620a885`).

- [ ] `Cargo.toml` (workspace): add `json` to `tracing-subscriber` features.
- [ ] `crates/vox-core/Cargo.toml`: move `env_logger` from `[dependencies]`
      to `[dev-dependencies]` (tests/benches/evals use it).
- [ ] `crates/vox-core/src/utils/logging.rs`: file layer emits JSON with
      target/thread IDs/span fields; console layer unchanged (stderr, ANSI);
      `try_init`, daily rolling, 5-file cleanup unchanged.
- [ ] `crates/vox-core/src/commands/observability.rs` (new):
      `redact_value`, `is_high_frequency`, `log_dispatch`.
- [ ] `crates/vox-core/src/commands/mod.rs`: register `observability`.
- [ ] `crates/vox-core/src/commands/gateway.rs`: split `dispatch` into a
      timing wrapper + `dispatch_inner`; log command, duration_ms, outcome,
      redacted args; debug for high-frequency commands.
- [ ] `crates/vox-core/src/core/error.rs`: `VoxIpcError::category()`.
- [ ] `app/src-tauri/src/lib.rs`: `route_intercepted_invoke` remote
      rejection paths reject with `VoxIpcError` (no `err.to_string()`).
- [ ] Unit tests: redaction walk, high-frequency classification.
- [ ] Runtime proof: JSONL parse of a real `vox-cli` invocation log file;
      thread ID present; fake secret redacted.
- [ ] Grep proof: `println!`/`eprintln!` in `crates/vox-core/src` = 0.
- [ ] Gate: `./scripts/verify-targets.sh` exit 0.

## Batch B (Layer 1 Phase 2) — T1-03 + T1-04

Coarse until Batch A lands.
