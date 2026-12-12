# Layer 1 · Phase 1 Plan — In-Place Seam Decoupling

> Tool: `/create-plan`. Skeleton: `implementation_plan.md` (Layer 1, Phase 1).
> Checklist (files/symbols only): `layer1-phase1-checklist.md`.
> Pattern: B (sequential implementation first). Roles: Backend Engineer →
> Test Engineer → clean-room Reviewer. No code in this phase until HITL approval
> of this plan.

## 1. Target End-State (Phase 1 only, stated plainly)

Inside `app/src-tauri` (no crate moves yet), every core-bound module talks to
its host only through final-form seams that will move verbatim into
`crates/vox-core` in Phase 2:

1. `IpcEmitter` is deleted (ZBC). `EventSink` replaces it; the Tauri
   implementation lives in a new shell `adapters/` module. No alias, no dual
   trait, no duplicate emit path.
2. `tauri::async_runtime::{spawn, spawn_blocking}` is gone from core-bound
   files. Core code spawns only via a stored `tokio::runtime::Handle` field on
   core state (approved decision, §3 Q3).
3. `AppHandle<R>` is gone from core-bound files. Remaining `AppHandle` uses
   exist only in shell files: `lib.rs` boot/tray wiring, `tray.rs`,
   `window_main.rs`, `window_customizer.rs`, `wizard.rs`, `toast.rs`, and
   `ipc/*` `#[tauri::command]` wrappers.
4. `AlertSink` and `HotkeyDriver` traits exist in core with their signatures
   taken from today's call sites (B0 trace pins payloads; nothing is invented).
   Tauri implementations live in `adapters/`.
5. `AppState::new` no longer takes `&AppHandle<R>`. It takes the injected
   ports + runtime handle + paths root. Shell boot (`lib.rs`) adapts.
6. Desktop + Android compile green: `verify-targets.sh` exit 0. Current
   `lint-arch.sh` still passes (crate-path checks arrive in Phase 3).

Explicit non-goals for Phase 1: no file moves to `crates/`, no `VoxRuntime::boot`,
no `HostMode`/`InstanceLock`, no `CommandGateway` move, no `paths` singleton
removal, no menu-field relocation. Those are Phase 2 batches with their own
gates. Phase 1 types are final-form so Phase 2 is `git mv` + import fixes,
not redesign. Sequencing is not a compatibility shim: no old seam survives
Phase 1 in core-bound files, and nothing in Phase 1 is written to be thrown away.

## 2. Evidence Baseline (confirmed by direct read/grep, 2026-12-12)

- Branch `refactor/vox-core` at `f1de71ec8`; no `crates/` or `cli/` exists yet.
- `AppHandle`: 56 `src/` files, 245 references. `tauri::async_runtime`: 67
  sites in `src/` (13 in shell `lib.rs` alone). `emit_ipc`/`emit_ipc_to`: 99 sites.
- `IpcEmitter` trait + `AppHandle` impl + `MockIpcEmitter`:
  `src/core/events.rs:682-700`. `emit_ipc_to` dispatch table: same file.
- `AppState::new<R: Runtime>(&AppHandle<R>, …)` at `src/core/state.rs:227`;
  builds `ModelManager(Some(app_handle))`, remote-manager callbacks capturing
  `AppHandle` (incl. `tauri::async_runtime::spawn` + `app.try_state()` inside
  the callback, `state.rs:260`), and holds Tauri menu fields
  `hud_menu_item`/`restart_menu_item` (`state.rs:180-186`).
- `dispatch_command<R>` (`src/ipc/dispatcher.rs:19`) re-resolves
  `State<Arc<AppState>>` from the handle on every call;
  `RealCommandGateway` (`src/services/remote/control/gateway.rs:20`) holds
  `AppHandle<Wry>` + `Arc<AppState>` and calls it.
- `paths::get()/try_get()`: 61 call sites (`src/` + `tests/`). Singleton at
  `src/utils/paths.rs:38`. Android-safe init exists:
  `init_from_app_data_dir` (`paths.rs:101`).
- Installed Tauri is 2.12.5 (`Cargo.lock`); `tauri::async_runtime::handle()`
  returns a handle wrapping the tokio handle (registry source confirmed).
- Root workspace (`Cargo.toml`): members `app/src-tauri` + 3 sidecars.
  `verify-targets.sh` runs `lint-arch.sh`, then clippy `-D warnings`
  `--no-default-features` (desktop, all-targets), builds `Vox` + sidecars,
  then Android clippy `--lib`. Test binaries therefore compile inside the gate.

## 3. Grill Questions — Asked and Resolved (no open assumptions)

| # | Question | Resolution (HITL) |
| :--- | :--- | :--- |
| Q1 | Phase 1 scope: seam-only in-place, or whole Layer 1 in one phase? | **Seam-only in-place.** Phase 1 = this plan. Extraction = Phase 2. Test migration + lint = Phase 3. |
| Q2 | Fate of Tauri menu fields in `AppState`, and of the `paths` singleton? | **Menu fields definitive:** they leave core state in Phase 2 (shell tray owns them; `tray.rs` is shell per spec §3). **Paths, revised by the 2026-12-12 correctness directive:** the singleton does not survive Layer 1. Phase 2 replaces it with owned `VoxPaths` supplied via `HostPathsConfig` at `VoxRuntime::boot`; Phase 1 only stops new core-bound code from adding `paths::get()` sites (B0 manifest freezes the list). Convenience is not a reason to keep a global. |
| Q3 | Spawn seam: stored `tokio::runtime::Handle`, or a 5th `SpawnDriver` port? | **Stored `tokio::runtime::Handle` on core state.** The spec fixes exactly 4 host ports; a runtime handle is boot plumbing, not a host port. Shell passes Tauri's handle; the CLI shell (Layer 2A) passes its own runtime's handle. |
| Q4 | Correctness directive (user, 2026-12-12): may sequencing leave wrong architecture in place to save work? | **No.** No shims, no duplicate seams, no dual code paths at any gate. Layer splits into sequential batches (Phase 1 = B0–B6 below; Layer 1 total ≈ 9 batches across its 3 phases). Each batch ends on its stated evidence; layer exit is proven by zero-grep, not by compile alone. |

## 4. Blast-Radius Reasoning (why these batches, in this order)

- **Event seam first (B1).** 99 emit sites and the `AppState` sink field are
  the widest shared surface. Every later batch (remote callbacks, model
  downloads, telemetry) emits through it. Renaming here is atomic: trait,
  impl, mock, and all call sites move together or nothing compiles — that is
  exactly why it is one batch, marked red-until-complete.
- **Spawn seam second (B2).** 67 sites split by the B0 manifest into
  core-bound (must switch to the stored handle from B1) and shell-bound
  (lib/tray/windows keep `tauri::async_runtime`; they are the shell forever).
  Doing spawns before the sink exists would force two handle-threading passes.
- **Hotkey port third (B3).** Small, well-bounded surface
  (`services/dictation/hotkey.rs`, `mod.rs`): the `vox.sock` listener is
  already core-owned logic; only OS registration is shell. Isolating it after
  B1/B2 means its callback can use `EventSink`/`Handle` immediately.
- **`AppHandle` eradication last (B4).** What remains after B1–B3 is the
  non-emit, non-spawn residue: `app.state()` re-resolution, `app.path()`,
  `ModelManager`'s optional handle, remote callbacks. Each has a different
  replacement, so B4 is per-file against the B0 manifest, not a blanket edit.
- **Test adaptation after production (B5).** Pattern B: tests cannot compile
  against new signatures until they land. B1–B4 are expected to leave test
  targets red (marked per batch); B5 restores all-targets green. Splitting
  test edits into Backend batches would violate the `tests/**` blacklist.

Dependencies: B0 → B1 → B2 → B3 → B4 → B5 → B6. B2/B3 could swap without
structural breakage, but sequential order is kept so each compile fixes one
seam's errors, not three seams' errors interleaved.

## 5. Batches

Build-state key: **RED→GREEN** = expected not to compile until the batch is
fully applied. **GREEN** = must hold a compiling build at every commit inside
the batch. "Done" = the batch's evidence line, produced verbatim in the
commit/report.

### B0 — Inventory & classification freeze (research; no production code)

- Re-derive the §2 counts; classify every `AppHandle`/`async_runtime` file as
  core-bound or shell-bound with the per-file reason (emit / spawn / state /
  path / window / plugin). Pin `AlertSink` payload and `HotkeyDriver`
  signatures from existing call sites (`services/notifications/transient.rs`,
  `services/dictation/hotkey.rs`, `toast.rs`). Resolve the remote-callback
  circularity used in `state.rs:249-296` (callback needs state being built:
  weak/once-lock capture vs. two-step wiring) and record the choice.
- Freeze the frozen `paths::get()` site list (no additions after B0).
- **Depends on:** nothing. **State:** GREEN (docs only).
- **Done when:** manifest tables appended to `layer1-phase1-checklist.md`
  (replacing PRELIMINARY marks); orchestrator spot-check reproduces counts
  56 files / 67 sites / 99 emits from the manifest.

### B1 — EventSink + AlertSink seams (Backend)

- `core/events.rs`: replace `IpcEmitter` with `EventSink`
  (`emit(&self, target: AppWindow, event: IpcEvent)` — signature kept from
  today; `AppWindow` is a logical enum, stays in core). Delete the
  `AppHandle` impl and `MockIpcEmitter` from `src/` (mock moves to test
  support in B5; if `src/` needs a no-op for headless paths, it is
  `MockEventSink` in `tests/common`, never a second production impl).
- New `src/adapters/` (shell): `TauriEventSink` (wraps today's
  `emit_ipc_to` table) and `TauriAlertSink` (today's toast/notification
  dispatch). RULE-ARCH-07 audit: any emit arm that constructs/resizes a window
  dispatches asynchronously via the runtime handle — never blocks the caller
  (router thread) on WebKitGTK work.
- New `AlertSink` trait in core; transient-alert call sites
  (`services/notifications/{transient,service,lifecycle,actions}.rs`) route
  through it. Persistent drawer writes stay in core persistence (spec
  notifications §5.3 unchanged).
- `core/state.rs`: `AppState` gains `event_sink: Arc<dyn EventSink>`,
  `alert_sink: Arc<dyn AlertSink>`, `runtime_handle: tokio::runtime::Handle`.
  `AppState::new` signature: ports + handle + paths root + log guard +
  telemetry + db (no `AppHandle`). ModelManager and remote-manager wiring
  inside `new` switch to the injected ports (remote callback uses the B0
  circularity resolution; its spawn uses `runtime_handle`).
- `lib.rs` boot: construct Tauri adapters + handle
  (`tauri::async_runtime::handle()` → inner tokio handle), pass into
  `AppState::new`. Shell files keep using Tauri APIs freely.
- **Depends on:** B0. **State:** RED→GREEN (atomic trait swap; lib+bins green
  at batch end, test targets red until B5 — expected, not a failure).
- **Done when:** `rg IpcEmitter app/src-tauri/src` = 0; one
  `cargo clippy --lib --release --no-default-features -D warnings` sweep
  (inside the single B1 compile) clean for lib; emit-site count through
  `EventSink` equals the B0 manifest count.

### B2 — Spawn seam: `tauri::async_runtime` → stored handle (Backend)

- Every core-bound site from the B0 manifest switches to
  `state.runtime_handle.spawn(...)` / `spawn_blocking(...)`. Sites without
  state access gain an explicit `Handle` parameter (named in the manifest;
  no globals, no `Handle::try_current()` fallback — deterministic routing,
  backend guide §6).
- Shell-bound sites (`lib.rs`, `tray.rs`, window modules) untouched.
- **Depends on:** B1 (handle field exists). **State:** RED→GREEN per file
  group; GREEN at batch end (lib+bins).
- **Done when:** `rg 'tauri::async_runtime' <core-bound manifest files>` = 0;
  single compile sweep clean; spawn-site count reconciles with B0 (67 split
  core/shell adds up).

### B3 — HotkeyDriver port (Backend)

- Core trait `HotkeyDriver` (register/unregister shortcut; action delivery
  reuses existing `HotkeyAction` channel semantics). `services/dictation/
  hotkey.rs` core logic takes `Arc<dyn HotkeyDriver>`; the `vox.sock`
  listener logic stays core unchanged.
- Shell adapter (`adapters/`, desktop-gated): wraps today's
  `tauri-plugin-global-shortcut` registration. `lib.rs` constructs the driver
  and passes it at boot. Android: driver is a no-op/test double type in shell
  (no registration exists on mobile today — preserve, do not invent).
- **Depends on:** B1, B2. **State:** RED→GREEN; GREEN at batch end (lib+bins,
  desktop + Android cfg arms both completed in the same batch).
- **Done when:** `rg 'AppHandle' services/dictation/` = 0 in core-bound
  files; one compile sweep clean on desktop and Android lib clippy.

### B4 — `AppHandle` eradication in core-bound files (Backend)

Per-file against the B0 manifest; typical replacements:

- `app.state::<Arc<AppState>>()` → direct `&AppState`/`Arc<AppState>` param
  (incl. `ipc/dispatcher.rs` service path and
  `services/remote/control/gateway.rs`: `RealCommandGateway` drops its
  `AppHandle<Wry>` field, keeps `Arc<AppState>`; callers in `lib.rs` updated).
- `app.path().app_data_dir()` → paths root already injected at boot
  (`HostPathsConfig` precursor value; no new `paths::get()` sites).
- `ModelManager::new(Option<AppHandle<R>>)` → ctor takes
  `Arc<dyn EventSink>` + `Arc<dyn AlertSink>` + `Handle` (download progress
  emits through the sink; `spawn_blocking` through the handle).
- `monitoring/telemetry.rs` spawns (`spawn_system_monitor` /
  `spawn_telemetry_emitter`) take `Arc<AppState>`/sink instead of `AppHandle`.
- `setup/{manager_ops,remote_server,mod}.rs`, `config/dispatch.rs`
  (core-bound parts): same treatment per manifest. Shell-bound `ipc/*`
  `#[tauri::command]` signatures keep `AppHandle` where Tauri requires it —
  they are thin wrappers by spec, but their *logic* calls lose handle
  re-resolution (pass `State` they already receive).
- **Depends on:** B1–B3. **State:** RED→GREEN; GREEN at batch end (lib+bins).
- **Done when:** `rg AppHandle <core-bound manifest files>` = 0; the only
  remaining `AppHandle` files are the shell list in §1.3; counts reported.

### B5 — Test/harness adaptation (Test Engineer; no `src/**` edits)

- `tests/common/harness.rs`: `get_test_app_handle()` and `AppState::new`
  call sites switch to mock ports (`MockEventSink` capturing mock,
  mock alert sink, no-op hotkey driver, test `Handle` via a dedicated test
  runtime). `CapturingEmitter` in `llm_provider_test.rs` → `EventSink`.
  `benches/common/*` and `evals/agentic-tool/harness_ctx.rs` helpers adapt
  the same way (Backend/Test boundary: these trees follow `tests/` ownership
  for this phase — orchestrator confirms whitelist in the brief).
- No assertion weakened, no `#[ignore]` added (testing guide §8). Every
  adapted subtest keeps its intent block; signature-only changes recorded.
- **Depends on:** B4 relay (commit hash + file manifest; upstream compile
  state relayed, no redundant full re-run before editing).
  **State:** GREEN at batch end (all-targets).
- **Done when:** affected seam binaries run once each, whole-binary, results
  reported verbatim; any seam not run is reported **unverified**, never passing.

### B6 — Phase gate (orchestrator-relayed; Test Engineer executes)

- `cd app/src-tauri && ./scripts/verify-targets.sh` — exit 0 (desktop +
  Android, 0 warnings). `./scripts/lint-arch.sh` folded into the script run.
- Zero-grep evidence pack: `IpcEmitter` in `src/` = 0; `AppHandle` only in
  the §1.3 shell list; `tauri::async_runtime` only in shell files;
  `paths::get()` site count unchanged vs. B0 freeze.
- Work log entry in `docs/plans/phase15/work_log.md`.
- **Depends on:** B5. **State:** GREEN required.
- **Done when:** gate output + zero-grep pack reported; then clean-room
  Reviewer gate (skeleton §6) before Phase 2.

## 6. Risks and Inferred Items

| Item | Status | Handling |
| :--- | :--- | :--- |
| Remote callback needs the `AppState` under construction (`state.rs:249-296`) | **Risk** | B0 must resolve before B1 code; candidate patterns recorded, one chosen, no `AppHandle` fallback kept. |
| Sites with no state access needing a `Handle` param | Inferred: threading explicit `Handle` is correct; `try_current()` fallback rejected (hidden coupling) | B0 enumerates each site; B2 applies. |
| `EventSink` signature keeps `AppWindow` target | Inferred from today's trait; CLI/TTY sinks ignore target in Layer 2A | Kept final-form for Phase 2 move; target is a logical enum, not a Tauri type. |
| `AlertSink` payload type | Not stated in specs | B0 pins it from `transient.rs`/`toast.rs` call sites; no new payload invented. |
| `config/dispatch.rs` core-vs-shell classification | Genuine ambiguity (holds logic + handle use) | B0 decides with reason recorded; default core-bound. |
| Android `--lib` clippy cannot catch link errors | Confirmed (android guide Pitfall 3) | Phase 1 gate is `verify-targets.sh` default mode; `link` mode reserved for Phase 3/layer gate if the Reviewer demands it. |
| Test-target redness during B1–B4 mistaken for failure | Process risk | Marked per batch above; B5 is the restore point; orchestrator relays this explicitly in briefs. |

## 7. Spec Coverage Check (Phase 1 slice)

- `architecture-spec.md`: RULE-ARCH-01 (core-bound isolation, completed in
  Phase 2 extraction), RULE-ARCH-03 (4 ports introduced; `HostPathsConfig`
  precursor value only — full injection is Phase 2), RULE-ARCH-07
  (non-blocking sink audit in B1). RULE-ARCH-02/04/05/06/08/08A/10/11:
  Phase 2–3, listed in skeleton Layer 1; **not** claimed by Phase 1.
- Sibling specs touched: `events-spec.md` RULE-EVT-01/02 (router unchanged;
  sink stays off the router thread), `remote-control-spec.md` §9.2 (fanout
  policy unchanged this phase; `CoreEventBus` enforcement is Phase 2),
  `notifications-spec.md` §5.3 (transient → `AlertSink`, persistent writes
  unchanged), `dictation-spec.md` (hotkey action semantics unchanged),
  `storage-spec.md` (path freeze; ownership change is Phase 2).
- Deliberately dropped from Phase 1: nothing. Deferred ≠ dropped — every
  deferred item names its phase above and its layer-exit zero-grep.

## 8. Self-Check (create-plan)

- No compatibility bridge anywhere: old trait/impl/names are deleted in the
  batch that replaces them. No spec requirement orphaned: Phase 2/3 items are
  named, not silently omitted. Dependency order B0→B6 respected above.
  Each batch has its own done-evidence. Build expectations (RED→GREEN vs
  GREEN) are marked per batch so mid-batch red is not mistaken for failure.
