# Layer 1 · Phase 2 Plan — Crate Extraction, `VoxRuntime`, Gateway, Bus

> Tool: `/create-plan`. Skeleton: `implementation_plan.md` (Layer 1, Phase 2).
> Checklist: `layer1-phase2-checklist.md`. Pattern B continues (Backend batches
> → Phase 3 tests/lint → clean-room review). Phase 1 gate: PASS at `d56e4d6ae`.

## 1. Target End-State

1. `crates/vox-core` exists in the root workspace and contains every module
   under today's `app/src-tauri/src/{config,core,harness,monitoring,
   persistence,pipeline,services,setup,utils}` (moved with `git mv`, layout
   preserved). Its dependency tree has zero `tauri`, `gtk`, `webkit2gtk`,
   `clap` (RULE-ARCH-01), verified by `cargo tree` at the gate.
2. `app/src-tauri/src` contains only shell: `lib.rs`, `main.rs`, `adapters/`,
   `ipc/` (thin `#[tauri::command]` wrappers), `tray.rs`, `window_main.rs`,
   `window_customizer.rs`, `wizard.rs`, `toast.rs`.
3. Shells boot the core only via `VoxRuntime::boot(profile, host_mode, ports)`
   (RULE-ARCH-04). `AppState::new` is `pub(crate)` inside `vox-core`; no shell
   code constructs core state manually.
4. `HostMode::Exclusive` acquires `vox.pid` `InstanceLock` and owns socket
   sweep/bind; `HostMode::Client` acquires nothing and sweeps nothing
   (RULE-ARCH-10). `RuntimeProfile::{VoiceHost, HeadlessTextAgent}` both exist;
   `HeadlessTextAgent` boots DB + persistence + memory + background tasks with
   zero audio/engine/hotkey threads (RULE-ARCH-05).
5. `paths` singleton is deleted. `VoxPaths` is an owned value built from
   `HostPathsConfig` (3-tier runtime-dir resolution, RULE-ARCH-08A), stored on
   core state. Zero `paths::get()` in `crates/vox-core/src` and shell `src/`.
6. `CoreEventBus` in `vox-core` owns the §9.2 suppress/forward policy;
   `TauriEventSink` is a dumb dispatch adapter (RULE-ARCH-06/07).
7. `vox-core::commands::CommandGateway` owns all domain command logic
   (former `ipc/dispatcher.rs` match + handler bodies). Shell `ipc/*` are
   deserialization wrappers. GUI-only carve-out stays in shell. Remote
   gateway delegates to `CommandGateway` with no handle re-resolution
   (RULE-ARCH-08; completes review M2).
8. Reviewer entry conditions closed: M1 telemetry demand gate uses real
   window-visibility atomics; m1 `TOKIO_HANDLE` global deleted; m3/m4/m5
   minors fixed. No approximation carries into `vox-core`.

Non-goals: no `cli/` crates (Layer 2A), no test migration or `lint-arch.sh`
crate scans (Phase 3), no Windows named-pipe transport (see §7 risk R3),
no frontend changes.

## 2. Evidence Baseline (traced 2026-12-12, Phase 1 HEAD `d56e4d6ae`)

- GTK/WebKit appears only in shell files (`ipc/tray.rs`, `window_customizer.rs`,
  `tray.rs`). Core-bound modules are already GTK-free.
- Menu-item consumers (`hud_menu_item`, `restart_menu_item`) are shell-only:
  `tray.rs`, `ipc/tray.rs`, `lib.rs`. No core consumer exists.
- Exactly one shell-reference leak into moved code: `services/notifications/
  lifecycle.rs:19,77,114,177` calls `crate::toast::{show,update}_replaceable_toast`.
  `toast.rs` itself is shell (used by `adapters/tauri_alert_sink.rs`).
- Remote suppress/forward policy lives in `adapters/tauri_event_sink.rs`:
  `should_suppress_and_forward` (lines 123-135) re-resolves
  `app.try_state::<Arc<AppState>>()`; `event_to_value` + `is_pipeline_event`
  are already core (`core/events.rs`). ToggleTray spawn is at adapter lines
  39-58 (review m3).
- Boot sequence (`lib.rs` setup): TOKIO_HANDLE set (571) → paths init
  (586/592) → migrate/ensure_dirs → Android `ensure_channels` (599) →
  logging init (608) → manifest fetch spawns → DB open + migrations via
  `block_on` (715-733) → persistence worker (735) → adapters + `AppState::new`
  (743-772) → catalog baseline/sync (784-785) → `app.manage` (789) →
  `set_on_remote_event` dynamic callback (791-796) → monitoring spawns
  (799-801) → reconcile/ingestion/scheduler (802-815) → remote listener +
  gateway set + pause fn + hydrate (816-854) → hotkey init (866) → tray/wizard
  ensures (937/1000, shell).
- `vox.sock` bind/sweep: `services/dictation/hotkey.rs:268-281` (remove stale
  socket, then `UnixListener::bind`); legacy sweep at `utils/paths.rs:290-292`.
- `TOKIO_HANDLE` global: `persistence/mod.rs:186-202` (OnceCell +
  `try_current()` + fallback runtime). Set at `lib.rs:571`. Core callers:
  `persistence/worker.rs:42`, `core/engine.rs:508,653`.
- Workspace root today: members `app/src-tauri` + 3 sidecars. Shell
  `Cargo.toml` target tables carry `ort` NNAPI (Android only),
  `sherpa-onnx` (non-Windows / Windows), desktop `enigo`/`arboard`/`libc`
  under `cfg(not(any(android, ios)))`, Linux `gtk`/`webkit2gtk`/`cairo-rs`.
  `enigo`/`arboard` users are core dictation (`services/dictation/{clipboard,input}.rs`).

## 3. Grill Resolutions Carried Into This Phase

| # | Decision | Source |
| :--- | :--- | :--- |
| D1 | No shims, no dual paths at any batch end; layer splits into sequential batches E1–E7 | User correctness directive |
| D2 | Menu fields → shell `ShellState`; `paths` singleton deleted in favor of owned `VoxPaths` via `HostPathsConfig` | Phase 1 Q2 (as revised) |
| D3 | Runtime handle = stored `tokio::runtime::Handle` boot plumbing, not a 5th port | Phase 1 Q3 |
| D4 | Telemetry demand gate (M1) and `TOKIO_HANDLE` removal (m1) are Phase 2 entry batches, not backlog | Clean-room review |
| D5 | Tray ensure/show via `EventSink::tray_window_action` (Phase 1 B4) stays; m5 makes it fire-and-forget `()` | Review m5 |
| D6 | `check_setup_health()` moves out of shell `wizard.rs` into `vox-core` `setup/` (parameterized on `&VoxPaths` from E3); `wizard.rs` keeps only UI window code | User adjustment (Phase 2 approval) |
| D7 | Stale-socket sweep is its own `VoxPaths` operation, separate from `ensure_dirs`/`migrate_legacy_layout`; only `Exclusive` sweeps `run/*.sock` (and legacy root `vox.sock`) after `InstanceLock`; `Client` never touches `run/*.sock` | User adjustment; RULE-ARCH-10 |
| D8 | In E6, `spawn_remote_host_listener` + remote gateway wiring move into `VoiceHost` boot inside `vox-core`; shell keeps only controller-side `set_on_remote_event` dynamic callback | User adjustment |

Inferred this phase (flagged for approval, §7): sync `VoxRuntime::boot`
(blocks via the supplied handle for DB migration, mirroring today's
`lib.rs:729` pattern — specs do not pin async boot); Windows runtime-dir
resolution returns the pid-file location plus a pure pipe-name helper while
the control listener stays `cfg(unix)` as today (no Windows transport in
this phase; not in the verify-targets gate).

## 4. Blast-Radius Reasoning

- **E1 before the move.** M1/m1/m3/m4/m5 and the toast leak are all small,
  in-place fixes. Fixing them pre-move keeps the `git mv` verbatim (move must
  not mix with behavior edits, or blame/archaeology is destroyed).
- **E2 move verbatim, layout preserved.** `vox-core` crate root declares the
  same top-level module names (`core`, `services`, …), so internal
  `crate::…` imports inside moved code compile unchanged. Only shell files
  change imports (`crate::core::…` → `vox_core::core::…`). Dependency split
  mirrors today's target tables exactly (android guide Pitfall 5: `ort`
  features stay Android-scoped in whichever crate declares them).
- **E3 before E4.** `VoxRuntime::boot` needs owned `VoxPaths` to inject;
  threading paths first isolates signature churn from boot restructuring.
- **E4 before E5/E6.** `CoreEventBus` needs the remote manager constructed
  before state (today's adapter re-resolves it via `try_state`); boot owns
  construction order. `CommandGateway` needs `&Arc<AppState>` as the only
  state source; boot must be the sole constructor first.
- **E6 atomic.** Dispatcher + all handler bodies move together. Splitting by
  domain would leave two dispatch paths (shell dispatcher delegating to core
  for some commands) — a dual path the directive forbids at batch end.

Dependency order: E1 → E2 → E3 → E4 → E5 → E6 → E7(gate). No batch starts
on red from a previous batch.

## 5. Batches

### E1 — Reviewer entry fixes, in-place (Backend · GREEN at end)

- **M1:** Core state gains shell-maintained visibility atomics
  (`main_visible`, `wizard_visible` or one combined atomic the shell updates
  on any window show/hide/destroy). Shell window lifecycle (`lib.rs`
  `on_window_event`, `window_main.rs`, tray show paths) maintains them.
  `monitoring_demand_active` = `hud_visible || main_visible || wizard_visible`.
  Delete the `main_window_destroyed` approximation (keep the destroyed flag
  itself if other consumers use it — grep decides; demand gate must not read it).
- **m1:** Delete `TOKIO_HANDLE` static + `get_tokio_handle()` fallback.
  Callers take explicit handles: `worker.rs:42` via spawn signature,
  `engine.rs:508,653` via `state.runtime_handle`, `lib.rs:571,714` shell
  wiring removed/threaded. Zero `TOKIO_HANDLE` in `src/`.
- **m3:** `ToggleTray` emits directly in `TauriEventSink` (delete spawn arms).
- **m5:** `tray_window_action` returns `()`; remove `let _ =` discards at
  callers; adapter logs failures internally (documented fire-and-forget).
- **m4:** Drop `_app_handle` params at `ipc/remote.rs:132,289` + `lib.rs` caller.
- **Toast leak:** Extend `AlertSink` with replaceable-toast show/update
  (server-id semantics per `toast.rs:178-235`); `TauriAlertSink` implements
  via shell `toast.rs`; `notifications/lifecycle.rs` calls the sink. Mock in
  tests/common updated only if compile requires (B5-owned types; report).
  If test-support changes are needed for compilation, they ride this batch
  as a named exception (Test Engineer notified in report).
- **Depends:** Phase 1 PASS. **Done:** lint-arch green; desktop + Android lib
  clippy clean (one sweep each); zero-grep `TOKIO_HANDLE` = 0 in `src/`;
  demand-gate reads visibility atomics only.

### E2 — Workspace + verbatim extraction (Backend · RED→GREEN inside batch)

- Root `Cargo.toml`: add `crates/vox-core` member.
- `crates/vox-core/Cargo.toml`: package `vox-core`; dependencies = today's
  shell deps minus Tauri/plugins/gtk/webkit2gtk/cairo/tauri-plugin-positioner,
  including identical target tables (`ort` Android NNAPI, `sherpa-onnx`,
  desktop `enigo`/`arboard`/`libc`, `jni`/`ndk-context` Android, `libc`
  Android). Versions pinned identically to shell.
- `git mv` the nine module dirs into `crates/vox-core/src/`; create
  `crates/vox-core/src/lib.rs` with `pub mod` declarations only (+ existing
  `#![recursion_limit]`).
- Shell `Cargo.toml`: remove moved deps, add `vox-core = { path = "../../crates/vox-core" }`.
  Keep `extern crate symphonia_core` only if shell code still names it (grep).
- Shell files: delete moved `pub mod` lines in shell `lib.rs`; rewrite
  `crate::<moved>::` imports to `vox_core::<moved>::` in shell files only
  (`lib.rs`, `adapters/`, `ipc/`, `tray.rs`, windows, wizard, toast).
- D6 (move part): `check_setup_health()` + `dir_has_files()` move verbatim
  from shell `wizard.rs` to `crates/vox-core/src/setup/health.rs` (still
  singleton-based until E3 parameterizes `&VoxPaths`); `wizard.rs` keeps
  only `ensure_wizard_window`; `lib.rs:961` call site imports the core fn.
- **Depends:** E1. **Done:** `verify-targets.sh` full run exit 0;
  `cargo tree -p vox-core` shows zero tauri/gtk/webkit2gtk/clap;
  `git log --follow` preserves file history (spot-check one moved file).

### E3 — Owned `VoxPaths` via `HostPathsConfig` (Backend · RED→GREEN)

- D7 (separation): socket cleanup leaves `migrate_legacy_layout` — new
  `VoxPaths::sweep_stale_sockets()` removes `*.sock` in `runtime_dir` plus
  the legacy root `vox.sock`, and is called from boot **only** on the
  Exclusive path after lock acquisition (E4). `ensure_dirs` and
  `migrate_legacy_layout` contain zero socket unlinking after E3.
- D6 (parameterize): `setup/health.rs::check_setup_health(&VoxPaths)`;
  shell call site passes the resolved paths value.
- `utils/paths.rs`: delete `PATHS` static, `get/try_get/init*`. Add
  `HostPathsConfig { root: PathBuf, runtime_dir: Option<PathBuf> }` with
  `from_env()` (desktop; `$VOX_HOME` else `~/.vox`), `from_app_data_dir()`
  (Android shell-supplied), and pure `resolve_runtime_dir()` implementing
  RULE-ARCH-08A 3-tier precedence (`$VOX_RUNTIME_DIR` → `$VOX_HOME/run` →
  `$XDG_RUNTIME_DIR/vox` Linux / `~/.vox/run` macOS; `0700` dir creation on
  Unix in `ensure_dirs`). `VoxPaths` gains `pid` field; `socket` derives from
  `runtime_dir`. `migrate_legacy_layout(root)`/`ensure_dirs` become methods
  or take `&VoxPaths`/`&Path` (already parameterized — keep).
- Threading: `AppState` gains `paths: Arc<VoxPaths>` (via `AppStatePorts`
  replacing `paths_root`). All 49 src `paths::get()` sites rewritten:
  state-holding code via `state.paths`; stateless fns gain `&VoxPaths`
  params (enumerate in checklist; `VoxSettings::load` callers in
  `AppState::new` have paths by construction). Helper fns (`logs_dir()` etc.)
  become methods or take `&VoxPaths`.
- Shell `lib.rs`: construct `HostPathsConfig` (desktop `from_env`, mobile
  `from_app_data_dir(app.path().app_data_dir())`), call
  `VoxPaths::resolve`, pass `Arc<VoxPaths>` into ports; delete singleton init
  calls; ordering constraint (paths before any spawn) preserved — resolution
  is step 0 of setup.
- **Depends:** E2. **Done:** `rg 'paths::get|paths::try_get|static PATHS' crates/vox-core/src app/src-tauri/src` = 0; dual-target verify-targets green.

### E4 — `VoxRuntime::boot`, profiles, `HostMode`, menu-to-shell (Backend · RED→GREEN)

- `vox-core/src/core/runtime.rs` (new): `RuntimeProfile`, `HostMode`,
  `VoxPorts { event_sink, alert_sink, hotkey_driver, runtime_handle, paths }`,
  `BootError` (thiserror; `ExclusiveLockHeld` variant), `InstanceLock`
  (`File::try_lock` on `paths.pid`, held for runtime lifetime; Unix `0700`
  runtime dir ensured before lock), `VoxRuntime { state, _lock, _log_guard }`
  with `state()` accessor.
- `boot(profile, mode, ports)`: ensure_dirs + legacy migrate → Exclusive:
  acquire lock (fail closed) → `sweep_stale_sockets()` (D7, Exclusive-only,
  post-lock; Client path contains no sweep call) → logging init (guard stored) → DB open +
  migrations (`runtime_handle.block_on`, mirroring `lib.rs:715-733`) →
  persistence worker spawn (tx into state) → remote manager build (extracted
  from `AppState::new` into `pub(crate)` builder so E5 can precede state) →
  `AppState::new` (now `pub(crate)`, takes manager + ports) → profile branch:
  - `VoiceHost`: catalog baseline+sync, monitoring spawns, reconcile spawn,
    ingestion sweep, daily-cadence scheduler, remote hydrate spawn,
    pause-session fn (captures `Arc<AppState>` directly), dictation hotkey
    init when enabled, `vox.sock` listener start (inside hotkey init today —
    Exclusive only by construction).
  - `HeadlessTextAgent`: nothing beyond DB/persistence/state/memory/tasks;
    zero spawns from the voice list; engine/harness fields stay `None`;
    document that harness construction is lazy on first turn (existing
    semantics).
- `HostMode::Client` in boot: skip lock, skip socket sweep/bind entirely
  (listener never started), `BEGIN CONCURRENT` connect path is Turso-default
  (note: no code change — MVCC is engine property; assert no sweep calls).
- Shell `lib.rs`: build adapters + `HostPathsConfig`; Android
  `ensure_channels` before boot; `VoxRuntime::boot(VoiceHost, Exclusive, …)`
  mapped to setup error on `ExclusiveLockHeld`; `app.manage(runtime.state())`;
  post-boot shell wiring only: `set_on_remote_event` dynamic callback,
  `set_gateway` (until E6), tray menu sync, wizard/tray ensures.
- Menu fields: delete `hud_menu_item`/`restart_menu_item` from `AppState`;
  new shell `ShellState` (managed in `lib.rs` before tray build; desktop
  `CheckMenuItem`/`MenuItem<Wry>`, non-desktop `()` parity as today).
  `tray.rs` sync fns take `&ShellState`; `ipc/tray.rs` handlers gain
  `State<'_, ShellState>` param. Deadlock discipline comments in `tray.rs`
  preserved.
- **Depends:** E3. **Done:** verify-targets green; `rg 'CheckMenuItem|MenuItem' crates/vox-core/src` = 0;
  `rg 'AppState::new' app/src-tauri/src` = 0; boot error path compiles for both profiles.

### E5 — `CoreEventBus` policy extraction (Backend · RED→GREEN)

- `vox-core/src/core/bus.rs` (new): `CoreEventBus { sink, remote_manager }`
  implementing `EventSink`. `emit`/`emit_to`: if
  `remote_manager.state() == Connected` → `forward_event(name, value)` when
  `event_to_value` is `Some`; pipeline events (`is_pipeline_event`)
  suppress local delivery; all else reads `remote_state_changed`/
  `remote_pairing_state_changed` exceptions exactly as today's adapter
  (RemoteState/Pairing return `None` from `event_to_value` — never forwarded,
  always delivered locally; preserve). `tray_window_action` delegates to sink.
- Boot (E4 code): construct bus with the pre-built manager, pass as
  `event_sink` into state. `AppState.event_sink` type unchanged (`Arc<dyn EventSink>`).
- Shell `TauriEventSink`: delete `should_suppress_and_forward` +
  `event_to_value`; dumb broadcast/targeted dispatch only.
- **Depends:** E4. **Done:** verify-targets green; `rg 'try_state|forward_event' app/src-tauri/src/adapters` = 0;
  policy function exists exactly once, in `vox-core`.

### E6 — `CommandGateway` absorption (Backend · RED→GREEN, atomic)

- `vox-core/src/commands/`: move handler bodies from `app/src-tauri/src/ipc/*.rs`
  (pipeline, settings, memory, catalog, persistence, projects, notifications,
  voices, setup-noncarveout, monitoring, audio, remote) + the
  `ipc/dispatcher.rs` match into `CommandGateway::dispatch(state, command, args)`.
  Handler signatures become state-only (`&Arc<AppState>`, typed args);
  `State`-guard and `AppHandle` params deleted from core bodies.
  Backend enumerates any handler that still needs a shell capability and
  reports it before improvising (expected: none beyond sink-sent actions).
- Shell `ipc/*.rs`: thin `#[tauri::command]` wrappers only — deserialize,
  call core handler/gateway, serialize. GUI carve-out stays shell and is NOT
  routed through the gateway: `show_main_window`, `hide_tray_window`,
  `set_window_click_through` (`ipc/tray.rs`), `reveal_wizard`,
  `complete_setup_wizard` (setup/window shell), window chrome in
  `window_*.rs`/`tray.rs`.
- Remote gateway (D8): the policy guard moves to
  `vox-core/src/services/remote/control/gateway.rs` as a core type holding
  only `Arc<AppState>`, delegating to `CommandGateway::dispatch`;
  `adapters/remote_gateway.rs` is deleted. `VoiceHost` boot constructs the
  gateway and calls `remote_manager.set_gateway(...)`, and calls the
  moved core `spawn_remote_host_listener(state)` (from shell
  `ipc/remote.rs`, signature state-only). Shell `lib.rs` keeps ONLY the
  controller-side `set_on_remote_event` dynamic-name callback (it needs
  the Tauri `AppHandle` to emit into webviews). Shell `dispatch_command`
  fn deleted (M2 closed).
- `lib.rs` invoke handler registrations unchanged (command names stable).
- **Depends:** E5. **Done:** verify-targets green;
  `rg 'dispatch_command|app.state()' app/src-tauri/src crates/vox-core/src` = 0 (command fn names in shell wrappers excepted itemized);
  gateway is the single dispatch implementation.

### E7 — Phase 2 gate (Backend executes, orchestrator evidence)

- `verify-targets.sh` full run once, exit 0. `lint-arch.sh` green (note:
  crate-path scans arrive Phase 3; E7 runs today's script as-is).
- Evidence pack: `cargo tree -p vox-core` zero tauri/gtk/webkit2gtk/clap;
  `cargo tree -p vox-cli` n/a (Phase 2A); `rg 'paths::get|TOKIO_HANDLE|IpcEmitter' crates app/src-tauri/src` = 0;
  `rg 'AppHandle|async_runtime' crates/vox-core/src` = 0;
  `rg 'MenuItem|CheckMenuItem' crates/vox-core/src` = 0.
- Work-log entry by orchestrator. Phase 3 (test migration + lint + review)
  starts only after E7 evidence + user HITL at Layer 1 end … correction:
  Phase 3 is inside Layer 1; HITL gate is at Layer 1 exit after Phase 3.

## 6. Spec Coverage Check

- `architecture-spec.md`: RULE-ARCH-01 (E2 tree proof), 02 (Android compile
  each batch), 03 (ports final; `HostPathsConfig` full injection E3/E4), 04
  (boot sole path E4), 05 (both profiles E4), 06 (bus E5), 07 (adapter audit
  E1/E5), 08 (gateway E6), 08A (E3 resolution + E4 lock), 10 (E4 modes),
  11 (tree/lint parts E2/E7; full lint scans Phase 3).
- Siblings: `remote-control-spec.md` §9.2 (E5 exact policy move),
  `notifications-spec.md` §5.3 (E1 replaceable via sink; persistent writes
  unchanged), `storage-spec.md` RULE-STORAGE-11 (E3/E4 sweep gating),
  `dictation-spec.md` RULE-DICT-04 (lazy STT untouched), `events-spec.md`
  RULE-EVT-01/02 (router untouched; sink stays off router thread).
- Deliberately deferred, named owners: Windows named-pipe transport (§7 R3);
  `lint-arch.sh` crate scans + test migration (Phase 3); CLI shells (2A).

## 7. Risks & Inferred Items

| ID | Item | Handling |
| :--- | :--- | :--- |
| R1 | Dependency split breaks Android (`ort` features/NNAPI, jni pins) | Copy target tables byte-identical; dual-target verify every batch |
| R2 | Boot restructure changes startup ordering (paths→logging→DB→spawns race) | Preserve `lib.rs` order in boot; Android panic-before-logging pitfall noted (guide P6): paths resolve must stay step 0 |
| R3 | Windows named pipes (RULE-ARCH-08A Windows tier) not implemented; listener is unix-only today | Inferred: pid under `$VOX_HOME/run`, pure pipe-name helper in `paths`; transport deferred past Layer 1, flagged to reviewer. Windows is not in verify-targets gate |
| R4 | `vox.sock` path moves from `$VOX_HOME/run/` to `$XDG_RUNTIME_DIR/vox/` on Linux desktop (spec-mandated) | Single SSOT (`VoxPaths.socket`); trigger script + listener + settings all read it; Phase 3 tests re-point fixtures |
| R5 | Handler needing shell capability surfaces during E6 | Stop-and-report rule; expected none (sink covers tray/HUD actions) |
| R6 | `HeadlessTextAgent` harness laziness vs spec "loads Harness" | Keep today's lazy-`Option` semantics; boot constructs tasks/memory eagerly, harness on first turn — reviewer judges |
| R7 | GUI duplicate-launch UX on `ExclusiveLockHeld` | Setup returns Err (fatal log); CLI exit-3 mapping is Layer 2A contract, not Phase 2 |

## 8. Self-Check

No compatibility bridge: dispatcher shell fn, singleton, menu fields, and
TOKIO_HANDLE global are deleted in the batch that replaces them. Every spec
rule lands in a named batch or a named later phase. Batch order respects
structural dependencies (E1→E7). Each batch: expected build state, gate
command, zero-grep done-evidence. Mid-batch red is expected only in E2/E3/E6
(atomic moves) and is marked as such.
