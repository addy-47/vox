---
trigger: manual
description: Rust backend coding standards, module boundaries, constant hierarchies, and concurrency invariants for Vox (`crates/vox-core/src/`, `cli/`, `app/src-tauri/src/`).
---

# Vox — Backend Code Style Guide & Engineering Standards

Durable engineering standards for the Vox native Rust backend (`crates/vox-core/src/`, `cli/`, `app/src-tauri/src/`). Read before creating or editing Rust backend source files.

System Invariants & Spec Index: Always enforce `.agents/rules/architectural-invariants.md` and the authoritative specifications in `docs/specs/`.

---

## 1. Module Organization & Grammar Order

- **Domain organization:** Group files by functional domain (`services/memory/nli.rs`), never by language construct (`models.rs`).
- **Single responsibility:** One distinct domain responsibility per file.
- **Module files:** `mod.rs` contains module declarations, re-exports, and domain constants only. No business logic. `lib.rs` contains Tauri plugin registrations and app setup only.
- **Visibility:** Use `pub(crate)` by default. Reserve `pub` strictly for IPC commands and integration test crate exports.

### 2 File Grammar Order

All Rust files strictly follow this top-to-bottom sequence:
1. **Imports:** Grouped: `std::`, external crates, internal `crate::`, `super::`. Use function-level doc comments (`///`); do not write crate header blocks (`//!`) in `lib.rs` or `main.rs`. A `mod.rs` MAY carry a `//!` module-ownership block — that is a *module* header, not a crate header, and it is the only way Rust lets a module document its own ownership contract.
2. **Constants & Type Aliases:** `const ...`, `pub(crate) type ...`.
3. **Data Structures:** `struct` and `enum` declarations with derived traits.
4. **Trait Implementations:** `impl Trait for Struct { ... }`.
5. **Inherent Implementations:** `impl Struct { ... }` (constructors first, public methods, then private methods).
6. **Helper Functions:** Private utility functions (`fn ...`).

---

## 3. Constant Placement Hierarchy

Avoid magic numbers. Place constants into one of three tiers:

1. **User Defaults ([`core/defaults.rs`](file:///home/addy/projects/apps/vox/app/src-tauri/src/core/defaults.rs)):** User-facing default configurations and fallback parameters.
2. **Subsystem Constants (`services/<domain>/mod.rs`):** Shared sample rates, chunk sizes, buffer capacities, and model directories within a domain.
3. **File-Local Constants (Top of file):** Values private to a single file, declared directly below imports.

---

## 4. State Representation & Flag Discipline

- **Derive lifecycle from state enums:** Never introduce boolean flags that shadow state transitions (e.g. `is_connected`, `is_idle`, `is_recording`). Query the canonical state enum or settings directly.
- **Model readiness via Options:** Represent model availability via `Option<Engine>` or explicit status enums rather than loose boolean bags (`is_llm_loaded`).
- **Permitted booleans:** Hardware signal states (`mic_muted: bool`), persistent config flags (`echo_cancellation: bool`), local function loop state (`let mut seen_token = false;`), and atomic cancellation tokens (`CancellationToken`).
- **Ban struct-level "event memory" booleans:** Structs (`Harness`, `PipelineAtomics`, `PlaybackEngine`) must not store `was_*_this_turn`, `is_*_this_turn`, or `has_*_occurred` flags. Turn-scoped lifecycle state is either a coordinated router latch (`llm_done`) or a relational audit record in Turso DB.
- **API hardening (no leaked mutable primitives):** Never expose raw mutable handles (`state.pipeline.turn_cancel_token().cancel()`) when compound invariants are required (e.g. updating `hardware_cancel_flag`). Wrap compound operations into named methods on the owner struct (`cancel_active_turn()`).

---

## 5. Function Standards & Hygiene

- **Function size:** Keep functions under 50 lines. Extract complex sequences into named private helpers.
- **Discrete operations:** Avoid toggle functions (`fn toggle(...)`). Use distinct functions (`fn engage(...)`, `fn disengage(...)`).
- **Argument bundling:** Group parameter lists exceeding 5 arguments into dedicated typed config structs (`VadActorConfig`).
- **Lint policy:** Zero `#[allow(...)]` attributes. Delete unused variables and functions. Prefix with `_` strictly for genuine RAII drop guards (`_stream: Option<cpal::Stream>`).

---

## 6. Error Handling

- **No `unwrap()` in `src/`:** Allowed only on poisoned mutex locks.
- **Propagation:** Use `?` with context (`anyhow::Context`) in services.
- **IPC boundary:** Return typed `thiserror` error enums across Tauri IPC commands.
- **No silent error swallowing:** Channel sends and fallible calls must propagate errors or log warnings on failure.
- **Deterministic routing:** Avoid chained fallbacks (`try A, then B, then C`). Execute one deterministic path; report failure if it errors.

---

## 7. Concurrency & Hot Path

- **Actor-Engine separation:** The actor manages OS thread lifecycle and state; the engine executes inference logic. Never combine both into a single struct.
- **Thread placement:**
  - Dedicated OS threads for inference models (VAD, STT, LLM, TTS).
  - Tokio async workers for IPC, network I/O, and disk operations.
- **Audio hot path:** Zero allocations and zero lock acquisitions in the active audio loop. Workers operate on snapshotted settings.
- **Explicit input sample-rate negotiation:** Never call bare `.default_input_config()` for audio capture streams; negotiate an explicit rate (e.g. `48000 Hz` matching playback) via `supported_input_configs()`. Enforced by `scripts/lint-arch.sh` (`RULE-AUDIO-01`).
- **Lock ordering:** Acquire `state.engine` before `state.realtime_engine`. Never invert lock order.
- **Event-driven communication:** Emit `VoxEvent` on state transitions instead of polling atomics.

---

## 8. Logging & Telemetry

- **Structured domain tags:** Format log messages with subsystem tags: `log::info!("[Domain::Subsystem] Operation completed status=ok")`. Never use `println!` in `src/`.
- **Dropped packet telemetry:** Channel sends encountering backpressure must increment atomic dropped counters and emit warnings.
- **Audio/STT boundary diagnostics:** Log non-hot-path per-utterance/per-stream metrics (negotiated sample rate, channels, duration, RMS/peak, active-stream discard/drop counts) at stage boundaries so empty transcripts (`""`) are diagnosable from logs without reproducing live.

---

## 9. Testability Seams & Host Port Mocking

- **Host Port Trait Injection (`vox-core`):** Core actors, pipelines, and `VoxRuntime` MUST NEVER depend on `tauri::Runtime` or `AppHandle<R>`. Isolate UI/OS boundaries behind the four `vox-core` host ports (`EventSink`, `AlertSink`, `HotkeyDriver`, `HostPathsConfig`) so tests run headlessly with deterministic mocks (`MockEventSink`, `MockAlertSink`, `MockHotkeyDriver`) instead of `tauri::test::mock_app()` (`ZBC`).
- **Decoupled input seams:** Avoid isolated module-level statics. Expose entry functions (`ingest_audio(&[f32])`) allowing test harnesses to feed synthetic data without physical hardware.
- **Hardware decoupling:** High-level orchestrators must accept optional channel overrides for headless test environments where hardware audio devices are absent.