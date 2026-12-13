# Layer 1 · Phase 2 Checklist

> Checklist only — rationale in `layer1-phase2-plan.md`.
> Pattern: Backend batches E1–E7 sequential. Tests/lint rewrite = Phase 3.

## E1 — Reviewer entry fixes, in-place (GREEN at end)

- Depends on: Phase 1 review PASS (`d56e4d6ae`).
- Status: DONE (see commit). M1 visibility atomics maintained at shell
  show/hide call sites (Tauri emits no Show/Hide window events; the
  `on_window_event` handler clears them on Destroyed) plus the
  `window_main` creation-path seed; demand gate reads
  `hud_visible || main_visible || wizard_visible` only. m1: `TOKIO_HANDLE`
  deleted, `spawn_persistence_worker` takes an explicit handle, engine
  sync wrappers use `state.runtime_handle`. m3: ToggleTray emits directly
  (spawn arms deleted). m5: `tray_window_action` returns `()`.
  Toast leak: `AlertSink::{show_replaceable,update_replaceable}` implemented
  via shell `toast.rs`; lifecycle routes through the sink (including
  `dictation_live_update`, now sink-parameterized).
  Named exception exercised: `tests/common/harness.rs` mock signatures
  adapted only (`MockEventSink::tray_window_action -> ()`, `MockAlertSink`
  replaceable methods). Known follow-up outside whitelist:
  `tests/session_lifecycle_test.rs` still sets the deleted `TOKIO_HANDLE`
  (3 sites) — Test Engineer (Phase 3) removes.
- `app/src-tauri/src/core/state.rs`
  - `AppState` +`main_visible: Arc<AtomicBool>`, +`wizard_visible: Arc<AtomicBool>` (shell-maintained; init false)
- `app/src-tauri/src/lib.rs`
  - `on_window_event` / lifecycle handlers: maintain `main_visible`/`wizard_visible` on Show/Hide/Destroyed for main + wizard windows
- `app/src-tauri/src/window_main.rs` — visibility updates on ensure/show/hide paths (per trace)
- `app/src-tauri/src/monitoring/telemetry.rs`
  - `monitoring_demand_active` → `hud_visible || main_visible || wizard_visible`; delete `main_window_destroyed` read
- `app/src-tauri/src/persistence/mod.rs`
  - delete `TOKIO_HANDLE` static + `get_tokio_handle()` fn (incl. fallback runtime)
- `app/src-tauri/src/persistence/worker.rs` — `spawn_persistence_worker` takes explicit `Handle` (callers updated)
- `app/src-tauri/src/core/engine.rs` — two `get_tokio_handle()` sites → `state.runtime_handle`
- `app/src-tauri/src/lib.rs` — delete `TOKIO_HANDLE.set` spawn (571) and `get_tokio_handle()` read (714); thread handle
- `app/src-tauri/src/adapters/tauri_event_sink.rs` — ToggleTray arms emit directly (spawn deleted)
- `app/src-tauri/src/core/events.rs` — `EventSink::tray_window_action(...) -> ()` (Result removed)
- `app/src-tauri/src/adapters/tauri_event_sink.rs` — `tray_window_action` returns `()`, failures logged in-task
- `app/src-tauri/src/config/dispatch.rs` — callers drop `let _ =`
- `app/src-tauri/src/ipc/remote.rs` — drop `_app_handle` params (`pair_device`, `spawn_remote_host_listener`)
- `app/src-tauri/src/lib.rs` — `spawn_remote_host_listener(state)` caller updated
- `app/src-tauri/src/services/notifications/lifecycle.rs` — replaceable-toast calls → `alert_sink` methods
- `app/src-tauri/src/core/events.rs` — `AlertSink` +replaceable show/update (server-id semantics pinned from `toast.rs`)
- `app/src-tauri/src/adapters/tauri_alert_sink.rs` — implement replaceable via shell `toast.rs`
- `app/src-tauri/tests/common/harness.rs` — mock `AlertSink` second impl for trait extension (named exception, compile-only)
- Done: lint-arch green; desktop + Android lib clippy clean; `rg TOKIO_HANDLE app/src-tauri/src` = 0.

## E2 — Verbatim extraction to `crates/vox-core` (RED→GREEN)

- Depends on: E1.
- Status: DONE (see commit). `verify-targets.sh` exit 0 (lint + desktop
  all-targets + builds + Android); `cargo tree -p vox-core` zero
  tauri/gtk/webkit2gtk/clap. Deviations forced by the zero-tauri gate,
  recorded here: (a) menu fields relocated from core `AppState` to shell
  `ShellState` in `lib.rs` (D2; consumers in tray.rs/ipc/tray.rs updated,
  `update_tray_menu_state` trigger moved from core dispatch to shell
  settings wrappers); (b) `restart_engine_inner` relocated from shell
  `ipc/pipeline.rs` into `core/engine.rs` (core dispatch imported it);
  (c) `From<VoiceEntry> for UnifiedVoiceDto` relocated into vox-core
  beside the DTO (orphan rule); (d) vox-core `build.rs` emits the
  `desktop`/`mobile` cfg aliases tauri-build used to provide;
  (e) notification-icon `include_bytes!` path repointed at the shell
  icons dir. Shell retains re-exports of moved modules so tests/benches
  paths (`vox_lib::core::…`) keep compiling unchanged this batch;
  test-direct crates restored as shell dev-deps (identical versions).
- `Cargo.toml` (root) — members +`crates/vox-core`
- `crates/vox-core/Cargo.toml` — NEW: deps/target-tables mirrored from shell (minus tauri/plugins/gtk/webkit/cairo/positioner)
- `crates/vox-core/src/lib.rs` — NEW: `#![recursion_limit]`, `pub mod` for moved dirs
- `git mv app/src-tauri/src/{config,core,harness,monitoring,persistence,pipeline,services,setup,utils}` → `crates/vox-core/src/`
- `app/src-tauri/Cargo.toml` — remove moved deps; +`vox-core = { path = "../../crates/vox-core" }`
- `app/src-tauri/src/lib.rs` — delete moved `pub mod` lines; imports → `vox_core::…`
- `app/src-tauri/src/adapters/*.rs`, `ipc/*.rs`, `tray.rs`, `window_main.rs`, `window_customizer.rs`, `wizard.rs`, `toast.rs` — imports → `vox_core::…`
- D6: `app/src-tauri/src/wizard.rs` — delete `check_setup_health()` + `dir_has_files()` (UI window code only remains)
- `crates/vox-core/src/setup/health.rs` — NEW: moved `check_setup_health()` + `dir_has_files()` verbatim; registered in setup mod; `lib.rs` call site → `vox_core::setup::check_setup_health()`
- Done: `verify-targets.sh` exit 0; `cargo tree -p vox-core` zero tauri/gtk/webkit2gtk/clap; `git log --follow` spot-check ok.

## E3 — Owned `VoxPaths` (RED→GREEN)

- Depends on: E2.
- Status: DONE (see commit). Singleton deleted; `HostPathsConfig::from_env/from_app_data_dir`
  + pure `resolve_runtime_dir` (RULE-ARCH-08A tiers; Windows pipe-name helper
  compiled cfg(windows) only, transport deferred per R3). `sweep_stale_sockets`
  defined, uncalled (E4 Exclusive boot). All frozen sites threaded via
  `state.paths` / explicit `&VoxPaths` / stored `Arc<VoxPaths>`; helpers are
  `VoxPaths` methods. Panic hook installs inside setup step 0 with the
  resolved paths captured; native crash handler keeps its paths in a
  `OnceLock` registration cell. `VoxEmbedder` and TTS sidecar providers store
  `Arc<VoxPaths>`; `AzureSynthesizeRequest` bundling added for the new
  argument limit. Header note: lib.rs:579 comment mentioning the old
  accessor was rewritten with step 0.
- `crates/vox-core/src/utils/paths.rs`
  - delete `static PATHS`, `get`, `try_get`, `init`, `init_from_app_data_dir`, `init_with_root` (test helper replaced by resolve-with-config in Phase 3)
  - +`HostPathsConfig { root, runtime_dir: Option<PathBuf> }`, `from_env()`, `from_app_data_dir(PathBuf)`, `resolve()` → `VoxPaths`
  - +`VoxPaths.runtime_dir`, `VoxPaths.pid` fields; `socket` from `runtime_dir`
  - +`resolve_runtime_dir()` — RULE-ARCH-08A 3-tier (unix full; Android sandbox; Windows pid-dir + pipe-name helper, transport deferred R3)
  - `ensure_dirs` (unix `0700` runtime dir), `migrate_legacy_layout` — method/param forms, **zero socket unlinking in either** (D7)
  - +`VoxPaths::sweep_stale_sockets()` — removes `*.sock` in `runtime_dir` + legacy root `vox.sock`; called only from Exclusive boot post-lock (E4)
  - `crates/vox-core/src/setup/health.rs` — `check_setup_health(&VoxPaths)` parameterized (D6); shell caller passes resolved paths
  - free helpers (`logs_dir`, `cache_dir`, …) → `&VoxPaths` params or methods
- `crates/vox-core/src/core/state.rs` — `AppStatePorts.paths_root: PathBuf` → `paths: Arc<VoxPaths>`; `AppState.paths` field
- All 49 `paths::get()/try_get()` sites (enumerate per file in batch record) → `state.paths` or explicit `&VoxPaths` param:
  `lib.rs` (shell), `core/engine.rs`, `setup/manager_ops.rs` (5), `ipc/settings.rs`→(moves E6; interim shell `vox_core` Paths methods), `services/memory/scheduler.rs`, `setup/model_manager.rs` users, settings load paths in `config/`, voice/model/setup dirs (full list frozen at batch start from grep, appended here verbatim before edits)
- `VoxSettings::load` — gains `&VoxPaths` (callers: `AppState::new` via ports)
- `app/src-tauri/src/lib.rs` — step 0: build `HostPathsConfig` (desktop `from_env`; mobile `from_app_data_dir(app.path().app_data_dir())`), `VoxPaths::resolve`, pass `Arc<VoxPaths>`; delete singleton init calls
- Done: `rg 'paths::get|paths::try_get|static PATHS' crates/vox-core/src app/src-tauri/src` = 0; lib+bins clippy clean desktop + Android.
- E3-fix (post-E3b, user-directed): `resolve_runtime_dir_with` pure tiering
  (programmatic roots never fall into the live `$XDG_RUNTIME_DIR/vox`);
  `from_app_data_dir` pins `runtime_dir = <root>/run`;
  `windows_pipe_name(name, Option<&Path>)` unscoped/scoped forms (zero
  pre-existing callers). Unit tests in `paths.rs` pin all tiers. NOTE: `app/src-tauri/tests/**` still calls deleted init fns (`common/paths.rs` TempPathsGuard, `common/harness.rs`, 3 seam files) — all-targets red until E3b (named, next item), same pattern as E1b.
- Frozen site list (grep at batch start; `paths::get()` 44 + `paths::try_get()` 5 = 49):
  core `paths::get()`: setup/health.rs 1, services/health.rs 6, setup/manager_ops.rs 5,
  setup/runtime_check.rs 1, setup/update_check.rs 4, utils/paths.rs 2 (internal),
  utils/crash.rs 1, core/engine.rs 4, services/memory/scheduler.rs 1,
  services/dictation/hotkey.rs 1, services/llm/catalog/sync.rs 1,
  services/llm/catalog/probe.rs 5, services/remote/audio/controller_runtime.rs 1.
  core `paths::try_get()`: services/remote/security/key_store.rs 1, services/vad/actor.rs 1,
  utils/crash.rs 1, persistence/voices.rs 2.
  shell `paths::get()`: lib.rs 5, ipc/notifications.rs 2, ipc/memory.rs 1,
  ipc/settings.rs 2, ipc/catalog.rs 1.
  Helper-fn call sites (`paths::models_dir|db_path|…|notification_icon`): core 20
  (harness artifact/manage_task/truncation, tts kokoro/zipvoice/voice/preview/factory,
  translit, realtime actor, tasks manager, dictation transcript, config persistence 6),
  shell 9 (lib.rs 3, toast.rs 3, ipc/voices.rs 1, ipc/persistence.rs 2).
  All reconcile to 0 at gate (helpers become `VoxPaths` methods; internal
  paths.rs helper bodies are deleted with the singleton).

## E3b — Test paths adaptation (Test Engineer · GREEN at end)

- Depends on: E3.
- `app/src-tauri/tests/common/paths.rs` — TempPathsGuard/resolve helpers rebuilt on owned `VoxPaths` (no singleton): guard holds resolved `Arc<VoxPaths>`; read-only helpers resolve from config/env per call
- `app/src-tauri/tests/common/harness.rs` — ports factory passes resolved `Arc<VoxPaths>` into `AppStatePorts.paths`; `paths::get()` reads → guard/state paths
- `app/src-tauri/tests/remote_security_test.rs`, `remote_connection_test.rs` (+ compiler-enumerated same-pattern sites) — `init_with_root` sites → resolve-and-pass
- Done: affected seams (`settings_persistence`, `session_lifecycle`, `database_persistence_boundary`) PASS whole-binary once each; `cargo test --no-run --release` clean. No assertion changes.

## E4 — `VoxRuntime::boot` + modes + menu-to-shell (RED→GREEN)

- Depends on: E3.
- Status: DONE (see commit; lib+bins gates per brief, full
  `verify-targets.sh` is the E7 gate). Boot order preserved from the
  shell trace; `AppState::new` is `pub(crate)` taking the pre-built
  remote manager (`build_remote_manager` extracted); logging guard
  lives in `VoxRuntime` (`AppState::_log_guard` stays `None` from boot).
  Client mode contains no sweep/lock/socket-bind call (hotkey init is
  Exclusive-gated in boot); HeadlessTextAgent skips every voice spawn.
- `crates/vox-core/src/core/runtime.rs` — NEW: `RuntimeProfile`, `HostMode`, `VoxPorts`, `BootError::ExclusiveLockHeld`, `InstanceLock` (`File::try_lock`), `VoxRuntime { state(), .. }`, `VoxRuntime::boot(profile, mode, ports)`
- `crates/vox-core/src/core/state.rs`
  - `AppState::new` → `pub(crate)`; +manager-builder extraction (`build_remote_manager` pub(crate) for E5 ordering)
  - delete `hud_menu_item`, `restart_menu_item` fields
- Boot steps (from `lib.rs` trace): ensure_dirs/migrate → lock (Exclusive) → `sweep_stale_sockets()` (Exclusive-only, post-lock, D7) → logging init → DB open/migrations (`handle.block_on`) → persistence worker → state construct → profile branch spawns (VoiceHost list in plan §E4; HeadlessTextAgent skips all voice spawns AND contains no sweep call) → remote hydrate/pause-fn (core captures `Arc<AppState>`)
- `app/src-tauri/src/lib.rs`
  - `ShellState { hud_menu_item, restart_menu_item }` struct (desktop types / `()` non-desktop)
  - boot: adapters → `HostPathsConfig` → Android `ensure_channels` → `VoxRuntime::boot(VoiceHost, Exclusive, ports)` → `app.manage(state)` + `app.manage(ShellState)` → post-boot shell wiring only (`set_on_remote_event`, `set_gateway`, tray sync, wizard/tray ensures)
  - delete inlined boot sequence (paths/DB/worker/state/spawns moved to runtime.rs)
- `app/src-tauri/src/tray.rs` — `sync_live_menu_item`/`sync_restart_menu_item`/`refresh_tray_menu` take `&ShellState`
- `app/src-tauri/src/ipc/tray.rs` — handlers +`State<'_, ShellState>` param (hud lock access moved off `AppState`)
- Done: verify-targets exit 0; `rg 'CheckMenuItem|MenuItem|AppState::new' crates/vox-core/src app/src-tauri/src/lib.rs` itemized = 0 in core/lib (tray.rs/shell-state definitions excepted, listed). NOTE: menu fields already moved in E2 (deviation) — E4 verifies tray consumers fully on `ShellState`. `AppState::new` → `pub(crate)` breaks `tests/common/harness.rs` direct construction — lib+bins gates only in E4; test adaptation is E4b below (named, not debt).

## E4b — Test harness boots via `VoxRuntime` (Test Engineer · GREEN at end)

- Depends on: E4.
- `app/src-tauri/tests/common/harness.rs` — rigs construct state via `VoxRuntime::boot` (mock ports, `HeadlessTextAgent`+`Client` or `VoiceHost` per rig needs, temp `HostPathsConfig`); direct `AppState::new` calls deleted; runtime kept alive with rig (lock/log-guard lifetime)
- Compiler-enumerated same-class sites (benches/evals harness helpers) — itemized in report
- Done: affected seams (`session_lifecycle`, `settings_persistence`, `harness_loop`, `e2e_voice_pipeline`) PASS whole-binary once each; `cargo test --no-run --release` clean. No assertion changes.

## E5 — `CoreEventBus` (RED→GREEN)

- Depends on: E4.
- Status: DONE (see commit). Policy (`should_suppress_and_forward` +
  `event_to_value`) lives exactly once in `core/bus.rs`; boot wraps the
  shell sink with the pre-built remote manager before state construction;
  `TauriEventSink` is dumb dispatch + tray action only. The remote
  state-change callback in `build_remote_manager` still emits through the
  raw sink clone — outcome-identical under the bus (§9.2 `None` rule).
- `crates/vox-core/src/core/bus.rs` — NEW: `CoreEventBus { sink: Arc<dyn EventSink>, remote_manager: Arc<RemoteSessionManager> }`
  - `emit`/`emit_to` — §9.2 policy (forward when Connected via `forward_event`; pipeline suppress; RemoteState/Pairing local-only per `event_to_value` None rule)
  - `tray_window_action` — delegate to inner sink
- `crates/vox-core/src/core/runtime.rs` — boot wraps ports sink in `CoreEventBus` (manager built before state)
- `app/src-tauri/src/adapters/tauri_event_sink.rs` — delete `should_suppress_and_forward`, `event_to_value`; dumb dispatch remains
- Done: verify-targets exit 0; `rg 'try_state|forward_event' app/src-tauri/src/adapters` = 0; policy exists once in `vox-core`.

## E6 — `CommandGateway` absorption (RED→GREEN, atomic)

- Depends on: E5.
- Status: DONE (see commit). Handler bodies moved to
  `crates/vox-core/src/commands/*` state-only (git-mv preserved);
  `commands/gateway.rs` holds the former dispatcher match;
  `services/remote/control/gateway.rs` is the core remote gateway
  (holds `Arc<AppState>` only); shell `ipc/*` are thin
  `#[tauri::command]` wrappers with unchanged names/signatures.
  Carve-outs verified absent from the former dispatcher match
  (grep = 0) and kept shell-side: `show_main_window`,
  `hide_tray_window`, `set_window_click_through` (tray.rs untouched),
  `reveal_wizard`, `complete_setup_wizard` (shell setup.rs).
  Shell-capability sites resolved without handler AppHandle params:
  tray menu refresh via new `TrayWindowAction::UpdateMenu` sink
  action; notification permission via defaulted `AlertSink`
  permission methods (shell overrides); profiler window-existence
  flags passed as typed bools by the wrapper (gateway passes
  visibility atomics — remote-path diagnostic approximation);
  `setup_remote_server` resource dir resolved by its wrapper and
  passed as a `PathBuf` arg. VoiceHost boot now sets the core
  gateway and spawns the host listener (Exclusive-gated); shell
  post-boot keeps only `set_on_remote_event`. Tests RED until E6b.
- `crates/vox-core/src/commands/mod.rs` — NEW: module decls + re-exports
- `crates/vox-core/src/commands/gateway.rs` — NEW: `CommandGateway::dispatch(&Arc<AppState>, &str, &Value) -> Result<Value, VoxIpcError>` (former dispatcher match)
- `crates/vox-core/src/commands/{pipeline,settings,memory,catalog,persistence,projects,notifications,voices,setup,monitoring,audio,remote}.rs` — handler bodies moved from shell `ipc/*.rs`, signatures state-only (no `AppHandle`/`State` params)
- `app/src-tauri/src/ipc/*.rs` — thin `#[tauri::command]` wrappers (deserialize → core fn/gateway → serialize); GUI carve-out fns remain shell implementations (`show_main_window`, `hide_tray_window`, `set_window_click_through`, `reveal_wizard`, `complete_setup_wizard`)
- `app/src-tauri/src/ipc/dispatcher.rs` — DELETED
- `crates/vox-core/src/services/remote/control/gateway.rs` — core policy gateway (from shell adapter): holds `Arc<AppState>` only, classify/redact → `CommandGateway::dispatch` (M2 closed)
- `app/src-tauri/src/adapters/remote_gateway.rs` — DELETED (D8)
- `crates/vox-core/src/services/remote/session/listener.rs` — core `spawn_remote_host_listener(state)` moved from shell `ipc/remote.rs` (state-only signature, `_app_handle` gone)
- `crates/vox-core/src/core/runtime.rs` — `VoiceHost` boot: construct core gateway + `set_gateway`, call `spawn_remote_host_listener` (removed from shell `lib.rs` post-boot wiring)
- `app/src-tauri/src/lib.rs` — keeps ONLY controller-side `set_on_remote_event` dynamic callback post-boot; invoke registrations unchanged
- Done: verify-targets exit 0; `rg 'fn dispatch_command' app/src-tauri/src crates/vox-core/src` = exactly the core gateway fn; no `app.state()` re-resolution on dispatch paths (itemized exceptions = shell wrapper State params only).

## E7 — Phase 2 gate (evidence only)

- Depends on: E6.
- `verify-targets.sh` full run, exit 0 (Backend executes once)
- Evidence: `cargo tree -p vox-core` zero tauri/gtk/webkit2gtk/clap; `rg 'paths::get|TOKIO_HANDLE|IpcEmitter' crates app/src-tauri/src` = 0; `rg 'AppHandle|async_runtime' crates/vox-core/src` = 0; `rg 'MenuItem|CheckMenuItem' crates/vox-core/src` = 0
- `docs/plans/phase15/work_log.md` — orchestrator entry (separate docs commit)
- Done: evidence pack reported; Phase 3 starts after user HITL at Layer 1 exit planning checkpoint.
