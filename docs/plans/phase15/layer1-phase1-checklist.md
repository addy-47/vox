# Layer 1 · Phase 1 Checklist

> Checklist only — rationale lives in `layer1-phase1-plan.md`.
> Every batch: depends-on + build expectation + done evidence.
> B0 replaces every PRELIMINARY mark below with the frozen manifest.

## B0 — Inventory & classification freeze (docs only · GREEN)

- Depends on: nothing.
- Status: FROZEN 2026-12-12 by Backend Engineer. Counts reproduce from the
  tables below: AppHandle 56 files / 245 line hits; `tauri::async_runtime`
  67 line hits; emit 99 occurrences (`rg -o 'emit_ipc(_to)?'`). No
  preliminary marks remain in B0 (B2 section still carries preliminary
  per-file lists; B2 re-derives from B0-M2).
- Classification rule: shell = `lib.rs`, `tray.rs`, `window_main.rs`,
  `window_customizer.rs`, `wizard.rs`, `toast.rs`, `ipc/*` command wrappers,
  `adapters/*` (new). Every other `src/` file is core-bound. `config/dispatch.rs`
  is core-bound (logic + handle use; default per plan §6 confirmed).

### B0-P1. EventSink signature pin (CORRECTS plan assumption — evidence below)

Plan assumed one targeted method `emit(target, event)`. Call sites prove two
distinct semantics that must both survive B1 or behavior changes silently:

- Broadcast free fn `emit_ipc(app, event)` (`app.emit(...)`, all webviews):
  46 call lines. Windows that depend on broadcast include the wizard window
  (`model_progress` from ModelManager), tray HUD, and main.
- Targeted free fn `emit_ipc_to(app, target, event)` (`app.emit_to(...)`):
  15 external call lines (+1 internal in core/events.rs).
- Trait method `IpcEmitter::emit_ipc(target, event)` (`emit_ipc_to`):
  5 call lines (pipeline/router.rs, harness steps/tools/streaming).

Pinned final-form trait (core/events.rs):

- `fn emit(&self, event: IpcEvent) -> Result<(), String>` — broadcast.
- `fn emit_to(&self, target: AppWindow, event: IpcEvent) -> Result<(), String>` — targeted.

Both keep today's remote suppress/forward policy (RULE-ARCH-06, §9.2) inside
the Tauri adapter. Narrowing broadcast sites to `AppWindow::Main` would break
wizard `model_progress` delivery; that narrowing is rejected with evidence.

### B0-P2. AlertSink payload pin (from transient.rs / toast.rs call sites)

- Payload: `TransientAlert { title: &str, message: &str, severity: Severity, duration_ms: Option<u64> }`
  (today `services/notifications/transient.rs:11-16`).
- Outcome: `DeliveryOutcome::{Shown, Failed}` (today transient.rs:20-26);
  failure elevates to persistent drawer in `notify()` (notifications-spec §5.3, unchanged).
- Pinned trait (core/events.rs):
  `fn deliver_transient(&self, alert: &TransientAlert) -> DeliveryOutcome`.
- Payload/outcome types move to core/events.rs beside the trait (Phase-2
  final form); `services::notifications::{TransientAlert, DeliveryOutcome}`
  re-export paths preserved for existing importers.
- Platform delivery implementations move to `adapters/tauri_alert_sink.rs`:
  desktop via `toast::show_toast` (notify-send/osascript/WinRT), Android via
  `tauri-plugin-notification` channels + scheduled dismissal (shell spawn).
  `PermissionStatus` + permission query fns + `ensure_channels` also move to
  the adapter (shell platform queries); `PermissionStatus` type stays
  re-exported from `services::notifications::transient`.
- `notify(event_sink, alert_sink, db, params)` signature: callers with
  `&AppState` pass `&state.event_sink` / `&state.alert_sink`. Persistent
  drawer writes stay in core persistence unchanged.

### B0-P3. HotkeyDriver pin (for B3; recorded, not implemented in B1)

From `services/dictation/hotkey.rs:35-99`: registration = unregister-all,
parse shortcut string, bind press/release to `UnboundedSender<HotkeyAction>`,
errors as `DictationError::HotkeyRegistrationFailed{message}`. Pinned trait
shape for B3: `register(&self, shortcut: &str, tx: UnboundedSender<HotkeyAction>) -> Result<(), DictationError>`
(deterministic unregister-then-bind semantics preserved).

### B0-P4. Remote-callback circularity resolution (state.rs:249-296)

Choice: **two-step wiring with pre-built shared slots** (no AppHandle, no
`try_state`, no OnceLock cell):

1. `engine` slot pre-built as `Arc<TokioMutex<Option<VoxEngine>>>` before
   `Self` construction; the same Arc becomes `AppState.engine` (field type
   changes to the Arc; `.lock()` call sites unchanged via Deref) and is
   cloned into the `on_state_change` callback.
2. `RemoteSessionManager` built via `new(role)` + `set_db(..)`; its
   `audio_link_slot()` Arc is cloned into the callback BEFORE the callback
   is assigned to the manager's `on_state_change` field (pub(crate), same
   crate) and the manager is wrapped in `Arc`. No state-change can fire
   before wiring completes (manager not yet shared; `set_state(Disabled)`
   runs after wiring).
3. Callback emits `RemoteStateChanged` via injected `event_sink.emit(..)`
   (broadcast, as today) and spawns via injected `runtime_handle.spawn(..)`.
4. `set_on_remote_event` callback receives dynamic `(name, Value)` pairs
   (incl. `remote_attach_snapshot`, which has no `IpcEvent` variant) and
   re-emits them by name. A typed `EventSink` cannot carry it without an
   untyped name-based method cemented into the final-form trait. Resolution:
   that wiring moves to `lib.rs` boot (shell), capturing `AppHandle` there;
   `AppState::new` no longer wires it. Phase 2 CoreEventBus reworks this path.

### B0-P5. RULE-ARCH-07 pre-audit (dispatch table in core/events.rs:604-679)

Every arm of `emit_ipc` / `emit_ipc_to` is a plain `app.emit` /
`app.emit_to` — no window construction, resize, or monitor query on the
caller (router) thread. The only window-adjacent arm is `ToggleTray`, which
today only emits the `toggle_tray` event name; window show/hide happens in
shell tray handling. B1 adapter: `ToggleTray` arm dispatches via stored
tokio `Handle::spawn` (async hop to runtime); all other arms remain direct
non-blocking emits. No other arm changes threading.

### B0-P6. paths freeze

Source of `paths_root` for `AppState::new` in B1: `paths::get().root`
(already-initialized singleton at boot; precursor value only, Phase 2 owns
`VoxPaths` injection). No new `paths::get()` sites after B0 — B1 adds the
single boot read in lib.rs (counted in the freeze list below as the lib.rs
site already present there; boot passes the already-resolved root).

### B0-M1. AppHandle inventory — 56 files / 245 line hits (`rg -n AppHandle app/src-tauri/src | wc -l` = 245)

| File | Hits | Class | Reason (dominant AppHandle uses) |
| :--- | ---: | :--- | :--- |
| `src/config/dispatch.rs` | 7 | core | emit, spawn, state re-resolve |
| `src/core/engine.rs` | 3 | core | emit, spawn, state re-resolve, path |
| `src/core/events.rs` | 5 | core | emit, state re-resolve |
| `src/core/state.rs` | 2 | core | emit, spawn, state re-resolve, window/tray/plugin |
| `src/ipc/catalog.rs` | 3 | shell | state re-resolve, path |
| `src/ipc/dispatcher.rs` | 2 | shell | state re-resolve |
| `src/ipc/memory.rs` | 8 | shell | emit, path |
| `src/ipc/monitoring.rs` | 1 | shell | window/tray/plugin |
| `src/ipc/notifications.rs` | 5 | shell | path |
| `src/ipc/persistence.rs` | 4 | shell | emit, path |
| `src/ipc/pipeline.rs` | 16 | shell | state re-resolve |
| `src/ipc/remote.rs` | 3 | shell | emit |
| `src/ipc/settings.rs` | 6 | shell | emit, state re-resolve, path |
| `src/ipc/setup.rs` | 4 | shell | spawn, window/tray/plugin |
| `src/ipc/tray.rs` | 10 | shell | emit, state re-resolve, window/tray/plugin |
| `src/monitoring/telemetry.rs` | 5 | core | emit, spawn, state re-resolve, window/tray/plugin |
| `src/pipeline/assistant/error.rs` | 3 | core | spawn |
| `src/pipeline/assistant/interrupt.rs` | 2 | core | state re-resolve |
| `src/pipeline/assistant/llm.rs` | 3 | core | emit, state re-resolve |
| `src/pipeline/assistant/mod.rs` | 5 | core | emit, state re-resolve |
| `src/pipeline/assistant/playback.rs` | 3 | core | emit, state re-resolve |
| `src/pipeline/assistant/ptt.rs` | 8 | core | state re-resolve |
| `src/pipeline/assistant/session.rs` | 10 | core | state re-resolve, path |
| `src/pipeline/assistant/speech.rs` | 3 | core | state re-resolve |
| `src/pipeline/assistant/tasks.rs` | 3 | core | spawn, state re-resolve |
| `src/pipeline/assistant/text.rs` | 2 | core | emit, state re-resolve |
| `src/pipeline/assistant/transcript.rs` | 4 | core | emit, spawn, state re-resolve |
| `src/pipeline/dictation/error.rs` | 3 | core | spawn |
| `src/pipeline/dictation/mod.rs` | 4 | core | emit |
| `src/pipeline/dictation/ptt.rs` | 5 | core | spawn, state re-resolve |
| `src/pipeline/dictation/speech.rs` | 3 | core | handle threading |
| `src/pipeline/dictation/transcript.rs` | 2 | core | emit, spawn, path, window/tray/plugin |
| `src/pipeline/lifecycle.rs` | 3 | core | emit, spawn, state re-resolve |
| `src/pipeline/router.rs` | 3 | core | emit, state re-resolve |
| `src/services/dictation/hotkey.rs` | 3 | core | spawn, state re-resolve, path, window/tray/plugin |
| `src/services/dictation/mod.rs` | 1 | core | handle threading |
| `src/services/dictation/output_router.rs` | 5 | core | handle threading |
| `src/services/memory/compaction/coordinator.rs` | 5 | core | emit, state re-resolve, path |
| `src/services/memory/compaction/mod.rs` | 2 | core | spawn |
| `src/services/memory/ingestion/sweep.rs` | 2 | core | emit |
| `src/services/memory/scheduler.rs` | 5 | core | emit, spawn, state re-resolve, path |
| `src/services/notifications/actions.rs` | 2 | core | emit, spawn |
| `src/services/notifications/lifecycle.rs` | 7 | core | state re-resolve |
| `src/services/notifications/service.rs` | 7 | core | emit |
| `src/services/notifications/transient.rs` | 10 | core | spawn, window/tray/plugin |
| `src/services/realtime/actor.rs` | 3 | core | emit, state re-resolve, path |
| `src/services/remote/control/gateway.rs` | 2 | core | state re-resolve |
| `src/services/remote/session/listener.rs` | 7 | core | emit, spawn, state re-resolve |
| `src/setup/manager_ops.rs` | 3 | core | spawn, path |
| `src/setup/mod.rs` | 1 | core | handle threading |
| `src/setup/model_manager.rs` | 4 | core | emit, spawn, path |
| `src/setup/remote_server.rs` | 3 | core | emit, spawn, path |
| `src/toast.rs` | 2 | shell | path |
| `src/tray.rs` | 14 | shell | spawn, state re-resolve, window/tray/plugin |
| `src/window_main.rs` | 2 | shell | state re-resolve, window/tray/plugin |
| `src/wizard.rs` | 2 | shell | path, window/tray/plugin |

Shell AppHandle files: ['src/ipc/catalog.rs', 'src/ipc/dispatcher.rs', 'src/ipc/memory.rs', 'src/ipc/monitoring.rs', 'src/ipc/notifications.rs', 'src/ipc/persistence.rs', 'src/ipc/pipeline.rs', 'src/ipc/remote.rs', 'src/ipc/settings.rs', 'src/ipc/setup.rs', 'src/ipc/tray.rs', 'src/toast.rs', 'src/tray.rs', 'src/window_main.rs', 'src/wizard.rs']

### B0-M2. `tauri::async_runtime` inventory — 67 line hits / 28 files

| File | Hits | Class |
| :--- | ---: | :--- |
| `src/config/dispatch.rs` | 7 | core |
| `src/core/engine.rs` | 2 | core |
| `src/core/state.rs` | 1 | core |
| `src/harness/stages/compaction.rs` | 3 | core |
| `src/ipc/setup.rs` | 1 | shell |
| `src/lib.rs` | 13 | shell |
| `src/monitoring/telemetry.rs` | 2 | core |
| `src/pipeline/assistant/error.rs` | 1 | core |
| `src/pipeline/assistant/tasks.rs` | 4 | core |
| `src/pipeline/assistant/transcript.rs` | 3 | core |
| `src/pipeline/dictation/error.rs` | 1 | core |
| `src/pipeline/dictation/ptt.rs` | 5 | core |
| `src/pipeline/dictation/transcript.rs` | 3 | core |
| `src/pipeline/lifecycle.rs` | 1 | core |
| `src/services/audio/playback.rs` | 1 | core |
| `src/services/dictation/hotkey.rs` | 3 | core |
| `src/services/llm/catalog/sync.rs` | 1 | core |
| `src/services/memory/compaction/mod.rs` | 1 | core |
| `src/services/memory/mod.rs` | 1 | core |
| `src/services/memory/scheduler.rs` | 1 | core |
| `src/services/notifications/actions.rs` | 2 | core |
| `src/services/notifications/transient.rs` | 1 | core |
| `src/services/remote/session/listener.rs` | 2 | core |
| `src/services/tasks/manager.rs` | 2 | core |
| `src/setup/manager_ops.rs` | 2 | core |
| `src/setup/model_manager.rs` | 1 | core |
| `src/setup/remote_server.rs` | 1 | core |
| `src/tray.rs` | 1 | shell |

Split: shell=15 sites, core=52 sites.

### B0-M3. Emit inventory — 99 occurrences (`rg -o 'emit_ipc(_to)?' app/src-tauri/src | wc -l` = 99)

Split of the 99 occurrences: broadcast free-fn `emit_ipc(` call lines=46, targeted free-fn `emit_ipc_to(` call lines=16 (incl. 1 internal adapter-bound call in core/events.rs:688), trait-method `.emit_ipc(` call lines=5, remaining occurrences are imports + the 2 free-fn definitions + trait declaration/impl/mock definitions in core/events.rs.

| File | Occurrence lines | Class |
| :--- | ---: | :--- |
| `src/config/dispatch.rs` | 4 | core |
| `src/core/engine.rs` | 2 | core |
| `src/core/events.rs` | 6 | core |
| `src/core/state.rs` | 2 | core |
| `src/harness/stages/streaming/router.rs` | 1 | core |
| `src/harness/steps.rs` | 1 | core |
| `src/harness/tools/artifact.rs` | 1 | core |
| `src/harness/tools/executor.rs` | 1 | core |
| `src/ipc/memory.rs` | 3 | shell |
| `src/ipc/persistence.rs` | 3 | shell |
| `src/ipc/remote.rs` | 4 | shell |
| `src/ipc/settings.rs` | 6 | shell |
| `src/ipc/tray.rs` | 3 | shell |
| `src/monitoring/telemetry.rs` | 3 | core |
| `src/pipeline/assistant/llm.rs` | 2 | core |
| `src/pipeline/assistant/mod.rs` | 2 | core |
| `src/pipeline/assistant/playback.rs` | 2 | core |
| `src/pipeline/assistant/text.rs` | 2 | core |
| `src/pipeline/assistant/transcript.rs` | 5 | core |
| `src/pipeline/dictation/mod.rs` | 2 | core |
| `src/pipeline/dictation/transcript.rs` | 2 | core |
| `src/pipeline/lifecycle.rs` | 2 | core |
| `src/pipeline/router.rs` | 1 | core |
| `src/services/memory/compaction/coordinator.rs` | 4 | core |
| `src/services/memory/ingestion/sweep.rs` | 3 | core |
| `src/services/memory/scheduler.rs` | 2 | core |
| `src/services/notifications/actions.rs` | 5 | core |
| `src/services/notifications/service.rs` | 4 | core |
| `src/services/realtime/actor.rs` | 5 | core |
| `src/services/remote/session/listener.rs` | 4 | core |
| `src/setup/model_manager.rs` | 2 | core |
| `src/setup/remote_server.rs` | 9 | core |

### B0-M4. Frozen `paths::get()/try_get()` site list (no additions after B0)

| File (src/) | Sites |
| :--- | ---: |
| `app/src-tauri/src/core/engine.rs` | 4 |
| `app/src-tauri/src/ipc/catalog.rs` | 1 |
| `app/src-tauri/src/ipc/memory.rs` | 1 |
| `app/src-tauri/src/ipc/notifications.rs` | 2 |
| `app/src-tauri/src/ipc/settings.rs` | 2 |
| `app/src-tauri/src/lib.rs` | 4 |
| `app/src-tauri/src/persistence/voices.rs` | 2 |
| `app/src-tauri/src/services/dictation/hotkey.rs` | 1 |
| `app/src-tauri/src/services/health.rs` | 6 |
| `app/src-tauri/src/services/llm/catalog/probe.rs` | 5 |
| `app/src-tauri/src/services/llm/catalog/sync.rs` | 1 |
| `app/src-tauri/src/services/memory/scheduler.rs` | 1 |
| `app/src-tauri/src/services/remote/audio/controller_runtime.rs` | 1 |
| `app/src-tauri/src/services/remote/security/key_store.rs` | 1 |
| `app/src-tauri/src/services/vad/actor.rs` | 1 |
| `app/src-tauri/src/setup/manager_ops.rs` | 5 |
| `app/src-tauri/src/setup/runtime_check.rs` | 1 |
| `app/src-tauri/src/setup/update_check.rs` | 4 |
| `app/src-tauri/src/utils/crash.rs` | 2 |
| `app/src-tauri/src/utils/paths.rs` | 2 |
| `app/src-tauri/src/wizard.rs` | 1 |

Total src line hits=48 in 21 files (recount: `rg -n 'paths::(try_)?get\(\)' app/src-tauri/src`). Tests/benches sites exist (B5 territory) and are likewise frozen.

## B1 — EventSink + AlertSink seams (Backend · RED→GREEN, lib+bins green at end)

- Depends on: B0.
- `app/src-tauri/src/core/events.rs`
  - `trait IpcEmitter` → deleted; replaced by `trait EventSink { fn emit(&self, target: AppWindow, event: IpcEvent) }`
  - `impl IpcEmitter for AppHandle<R>` → deleted (moves to adapters)
  - `struct MockIpcEmitter` → deleted from `src/` (test mock reborn as `MockEventSink` in B5)
  - `emit_ipc_to` free fn → shell-side dispatch table used by `TauriEventSink`
- `app/src-tauri/src/adapters/mod.rs` — NEW: module declaration + re-exports only
- `app/src-tauri/src/adapters/tauri_event_sink.rs` — NEW
  - `struct TauriEventSink` — `EventSink` impl over `AppHandle`; window-mutating arms dispatch async via runtime handle (RULE-ARCH-07)
- `app/src-tauri/src/adapters/tauri_alert_sink.rs` — NEW
  - `struct TauriAlertSink` — `AlertSink` impl over today's toast/notification dispatch
- `app/src-tauri/src/core/mod.rs` — declare/export `EventSink`, `AlertSink` traits (signatures per B0)
- `app/src-tauri/src/core/state.rs`
  - `AppState` fields +`event_sink: Arc<dyn EventSink>`, +`alert_sink: Arc<dyn AlertSink>`, +`runtime_handle: tokio::runtime::Handle`
  - `AppState::new<R>(app_handle, …)` → `new(event_sink, alert_sink, runtime_handle, paths_root, log_guard, telemetry, db)`
  - `ModelManager::new(Some(app_handle.clone()))` call → ports-based ctor (impl change in B4; call adapts here)
  - `RemoteSessionManager` callbacks (`on_state_change`, `set_on_remote_event`) → sink + `runtime_handle.spawn` (B0 circularity resolution); `app.try_state()` lookup deleted
- `app/src-tauri/src/services/notifications/transient.rs` — transient dispatch → `AlertSink`
- `app/src-tauri/src/services/notifications/service.rs` — transient dispatch → `AlertSink`
- `app/src-tauri/src/services/notifications/lifecycle.rs` — transient dispatch → `AlertSink`
- `app/src-tauri/src/services/notifications/actions.rs` — transient dispatch → `AlertSink`
- `app/src-tauri/src/lib.rs` — boot wiring: build `TauriEventSink`/`TauriAlertSink` + handle from `tauri::async_runtime::handle()`; pass to `AppState::new`; declare `mod adapters`
- All remaining `emit_ipc(...)` call sites in core-bound files (99 total per B0) → `event_sink.emit(target, event)`
- Done: `rg IpcEmitter app/src-tauri/src` = 0; single lib clippy sweep clean.
- Deviation (accepted by orchestrator, evidence in B0-P1): `EventSink` has
  two methods (`emit` broadcast + `emit_to` targeted), not the single
  targeted method assumed in the plan text above. Narrowing broadcast
  sites to one window would break wizard `model_progress` delivery.
- Deviation (accepted by orchestrator, evidence in B0-P4): the dynamic-name
  `set_on_remote_event` wiring lives in `lib.rs` boot (shell), not in
  `AppState::new`; a typed `IpcEvent` cannot carry `remote_attach_snapshot`.

## B2 — Spawn seam (Backend · RED→GREEN, lib+bins green at end)

- Depends on: B1.
- Status: DONE (see commit). Every `tauri::async_runtime::{spawn,spawn_blocking}`
  site in B0 core-bound files now spawns via an explicit
  `tokio::runtime::Handle`. No `Handle::try_current()` fallback introduced
  by B2 conversions. CORRECTION (review m1): the pre-existing ambient
  `TOKIO_HANDLE` global in `persistence/mod.rs` (with its own
  `try_current()`/fallback runtime) was out of B2 scope and remains —
  Phase 2 entry gate removes it. Shell sites untouched: `lib.rs` (14 hits incl. the
  boot `handle()` read), `tray.rs` (1), `adapters/tauri_alert_sink.rs` (1,
  Android dismissal — shell adapter).
- Conversion pattern where `state` is in scope: `state.runtime_handle.clone().spawn[_blocking](...)`
  (owned temp handle; semantics identical — same runtime, same ordering).
- Signature changes (explicit Handle threading, recorded per plan):
  - `core/engine.rs::ensure_memory_embedder(settings, runtime_handle: &Handle)`
    — callers: `config/dispatch.rs`, `core/engine.rs` warmup, `pipeline/assistant/session.rs` (all pass `&state.runtime_handle`).
  - `services/llm/catalog/sync.rs::spawn_catalog_sync(runtime_handle: Handle)`
    — caller: `lib.rs` boot passes `app_state.runtime_handle.clone()`.
  - `services/dictation/hotkey.rs::init_dictation_hotkey_listener(app, shortcut_str, runtime_handle: Handle)`
    and `init_linux_wayland_hotkey_daemon(shortcut_str, &Handle)` (linux cfg)
    — callers: `lib.rs` boot passes `state_arc.runtime_handle.clone()`;
    `config/dispatch.rs` hotkey-change re-registration passes
    `state.runtime_handle.clone()`. The `#[cfg(not(desktop))]` stub in
    `services/dictation/mod.rs` gains the same (underscore) parameter.
  - `services/tasks/manager.rs::spawn_supervised_task(&self, runtime_handle: &Handle, …)`,
    `kill_all(&self, runtime_handle: &Handle, …)`
    — callers: `harness/tools/bash.rs`, `harness/tools/manage_task.rs`, `pipeline/assistant/session.rs` (pass `&…app_state/state.runtime_handle`).
  - `setup/remote_server.rs::start_remote_setup(app, event_sink, runtime_handle: Handle, config: RemoteSetupConfig)`
    — the five setup parameters are bundled into `RemoteSetupConfig`
    (backend guide argument bundling; the added handle would otherwise
    exceed clippy's argument limit). Caller: `ipc/catalog.rs` passes
    `state.runtime_handle.clone()` and builds the config.
- Stored-handle fields (boot plumbing, not per-call threading):
  - `setup/model_manager.rs`: `ModelManager` gains `runtime_handle` field;
    `new(event_sink, Handle)` / `with_emitter(event_sink, emitter, Handle)`;
    `core/state.rs` passes `runtime_handle.clone()`. Extraction uses
    `self.runtime_handle.spawn_blocking`.
  - `services/audio/playback.rs`: `PlaybackEngine` gains `runtime_handle`
    field (hot-path ingest/cancel spawn through `self`); `new(…, Handle)`
    (sole caller `core/engine.rs` passes `state.runtime_handle.clone()`) and
    `from_parts(…, Handle)` (sole caller is the `#[cfg(test)]` module in
    `services/tts/providers/edge_tts.rs`, updated with a dedicated test
    runtime handle).
- JoinHandle types (zero-grep completeness): `core/state.rs::save_debounce`,
  `services/memory/mod.rs::scheduler_handle` → `tokio::task::JoinHandle<()>`;
  dead `tauri::async_runtime::JoinHandle` import in
  `harness/stages/compaction.rs` deleted (locals are inferred).
- `harness/stages/compaction.rs`: preliminary checklist feared a Handle
  param; both spawn sites already had `state` in scope — no signature change.
- `ipc/setup.rs::complete_setup_wizard` converted via its `State` param per
  plan §5 B2 bullet, although B0 classified `ipc/*` wrappers as shell.
- Reconciliation (baseline `rg tauri::async_runtime app/src-tauri/src` = 68):
  core converted = 50 spawn/blocking sites (48 full-path + 2 alias
  `async_runtime::spawn` in `services/audio/playback.rs`) + 4 type/import
  lines (2 JoinHandle types + 2 imports) + `ipc/setup.rs` 1 (shell-classified
  in B0, converted per plan) → remaining shell = 16
  (`lib.rs` 14, `tray.rs` 1, `adapters/tauri_alert_sink.rs` 1).
  Check: 50 + 4 + 1 + 16 = 71 line-changes against 68 baseline lines
  because the 2 alias spawns were not baseline line hits (only their
  `use tauri::async_runtime;` import was). Post-B2 `rg` = 16, all shell.
- Done: `rg 'tauri::async_runtime'` = 0 in all B0 core-bound files (verified
  post-gate); single clippy sweep clean; counts reconcile above.

## B3 — HotkeyDriver port (Backend · RED→GREEN, desktop + Android green at end)

- Depends on: B1, B2.
- Status: DONE (see commit).
- `core/events.rs` — `trait HotkeyDriver { fn register(&self, shortcut_str: &str, hotkey_tx: UnboundedSender<HotkeyAction>) -> Result<(), DictationError> }`
  (B0-P3 pin); `HotkeyAction` enum moves here beside the trait and is
  re-exported from `services/dictation/hotkey.rs` (existing paths preserved).
  Re-exported from `core/mod.rs`.
- `app/src-tauri/src/services/dictation/hotkey.rs`
  - `register_global_hotkey` deleted from core (body moved verbatim to the
    shell adapter, including unregister-all-then-bind semantics, parse and
    bind error mapping to `DictationError::HotkeyRegistrationFailed`, and
    press/release channel delivery).
  - `init_dictation_hotkey_listener(app, shortcut_str, runtime_handle, hotkey_driver: Arc<dyn HotkeyDriver>)`;
    tail call is now `hotkey_driver.register(shortcut_str, tx)`. The
    `vox.sock` Wayland listener (linux cfg) and the listener loop are
    unchanged core logic.
- `app/src-tauri/src/adapters/tauri_hotkey_driver.rs` — NEW:
  `TauriHotkeyDriver<R>` (`#[cfg(desktop)]`) wraps
  `tauri-plugin-global-shortcut`; `NoopHotkeyDriver` (`#[cfg(not(desktop))]`)
  registers nothing (Android has no registration today — preserved, not
  invented). The no-op type lives in this file's cfg arm rather than in
  `adapters/mod.rs` so `mod.rs` stays declarations/re-exports only.
- `app/src-tauri/src/adapters/mod.rs` — declares module; cfg-gated re-exports.
- `app/src-tauri/src/core/state.rs` — `AppState` gains
  `hotkey_driver: Arc<dyn HotkeyDriver>`; the five boot ports are bundled
  into `AppStatePorts` (argument bundling per backend guide; `new` would
  otherwise exceed clippy's argument limit).
- `app/src-tauri/src/lib.rs` — boot constructs the platform driver
  (desktop: `TauriHotkeyDriver::new(app.handle().clone())`; non-desktop:
  `NoopHotkeyDriver`), passes it to `AppState::new` and to
  `init_dictation_hotkey_listener`. `config/dispatch.rs` hotkey-change
  re-registration passes `state.runtime_handle.clone()` +
  `Arc::clone(&state.hotkey_driver)`.
- Evidence: `rg 'global_shortcut|register_global_hotkey' services/dictation core`
  = 0; `rg AppHandle services/dictation` residual = hotkey.rs (listener-loop
  state resolution + tray window — B4 items), output_router.rs (app/db params
  — B4), dictation/mod.rs (non-desktop stub signature — B4/cfg parity).
  No registration-path AppHandle remains in core.
- Done: desktop lib clippy clean + Android lib clippy clean in one batch
  (gate outputs in commit report).

## B4 — AppHandle eradication, core-bound files (Backend · RED→GREEN, lib+bins green at end)

- Depends on: B1–B3.
- Status: DONE (see commit; two itemized residuals below).
- Method per file against the B0 manifest: every removed `AppHandle` param
  is replaced by its real owner — `&Arc<AppState>`/`Arc<AppState>` param,
  stored `runtime_handle`, injected ports, settings Arc, or shell-resolved
  `resource_dir`. No `Option<AppHandle>` fallbacks, no duplicated accessors.
- Pipeline: handlers lose the `app` param (incl. B1 `_app` residues);
  handler `state` params become `&Arc<AppState>` so spawn closures clone
  the Arc directly (`spawn_harness_turn_task`, task dispatch, realtime
  actor start). `spawn_router` takes `Arc<AppState>` from shell boot
  (via `start_audio_engine`) instead of resolving state from a handle on
  the router thread. `transition_dictation` drops its unused handle param.
  Dictation transcript window-existence queries were log-only and are
  deleted (emit target was already unconditional).
- Engine/dispatch/lifecycle: `start_audio_engine(state:&Arc<AppState>)`;
  partial-transcript closure captures owner/sink Arcs. Notifications
  lifecycle takes the settings Arc instead of a handle (tray-mode and
  auto-stop read settings directly). `output_router` threads settings.
- Services residue per manifest: telemetry spawns take `Arc<AppState>`
  (demand gate now keys off shell-maintained atomics
  `hud_visible`/`main_window_destroyed` — errs toward emitting);
  compaction coordinator/mod, scheduler, ingestion sweep, remote listener
  chain, realtime actor, notification actions drop handle params.
  Alias `async_runtime::spawn` sites missed by B2's full-path pattern
  (session `spawn_task`, sweep) are converted here.
- Setup: `manager_ops` drops handle params; `resolve_setup_script` takes
  the shell-resolved `resource_dir` (the Tauri resource dir is not the
  data-root `paths_root`); non-desktop stub in `setup/mod.rs` mirrors.
- Remote gateway: **deviation (evidence-based)** — `RealCommandGateway`
  moved from `services/remote/control/gateway.rs` to
  `adapters/remote_gateway.rs` (shell). Its `app_handle` field remains
  because `ipc::dispatcher::dispatch_command` must pass `State` guards
  and handles to `#[tauri::command]` fns directly, and Tauri `State`
  guards cannot be fabricated from `&Arc<AppState>` (private field, no
  constructor — verified in tauri-2.12.5 `state.rs`). CORRECTION
  (clean-room review M2, 2026-12-12): the adapter passes `&self.state`
  but `dispatch_command` currently ignores it (`_state`) and still
  re-resolves `app.state()` at `ipc/dispatcher.rs:25` — the earlier
  "uses `self.state` directly" claim was false. Behavior unchanged
  (same managed `Arc<AppState>`); retiring the vestigial field /
  re-resolution is Phase 2 `CommandGateway` scope (RULE-ARCH-08).
- **Tray resolution (orchestrator decision):** tray-window ensure/show is
  a shell action dispatched through `EventSink` (RULE-ARCH-07), not a
  fifth port: `EventSink::tray_window_action(TrayWindowAction)` with
  `Ensure` / `ShowAndNotify` / `Destroy` arms mirroring today's call-site
  semantics (hotkey press: ensure + Linux virtual layer + show + emit
  `ToggleTray`, all inside one runtime-spawned task in `TauriEventSink`;
  settings enable/disable: ensure/destroy). Callers: hotkey listener loop
  and `config/dispatch.rs` via `state.event_sink`. The explicit hide path
  in `ipc/tray` is untouched. After this, `rg AppHandle` in core-bound
  files is zero with no exceptions.
- Shell remainder (unchanged `AppHandle` holders): `lib.rs`, `tray.rs`,
  `window_main.rs`, `wizard.rs`, `toast.rs`, `adapters/*` (incl. moved
  `remote_gateway.rs`), `ipc/*` wrapper signatures and their internal
  `app.state()` resolutions where the wrapper receives no `State`.
- Done: `rg AppHandle` = 0 in all B0 core-bound files except the two
  itemized tray residuals above; desktop + Android lib clippy clean.

## B5 — Test/harness adaptation (Test Engineer · GREEN at end, all-targets)

- Depends on: B4 (relayed commit + file manifest; no redundant upstream recompile before edits).
- `app/src-tauri/tests/common/harness.rs`
  - `get_test_app_handle()` → mock-ports factory (`MockEventSink` capture, mock `AlertSink`, no-op `HotkeyDriver`, dedicated test runtime `Handle`)
  - `AppState::new` test call sites → ports-based signature
  - `MockApp` type aliases → deleted/replaced per file
- `app/src-tauri/tests/llm_provider_test.rs` — `impl IpcEmitter for CapturingEmitter` → `impl EventSink for CapturingEmitter` (rename only; assertions unchanged)
- `app/src-tauri/tests/dictation_output_test.rs`, `tests/dictation_ptt_test.rs`, `tests/llm_to_tts_test.rs`, `tests/e2e_voice_pipeline_test.rs`, `tests/harness_loop_test.rs`, `tests/remote_security_test.rs` — `AppHandle<MockRuntime>` fixtures → mock ports (per B0 manifest; shell-only helpers that truly need a Tauri app stay and are named as such)
- `app/src-tauri/benches/common/stt_harness.rs`, `benches/common/pipeline_harness.rs`, `evals/agentic-tool/harness_ctx.rs` — same fixture adaptation (whitelist confirmed in orchestrator brief)
- Done: each adapted seam binary run once, whole-binary, `--release`; results reported verbatim; unrun seams stated as unverified.
- Status: DONE (see commit `test(phase15): adapt harnesses to host port signatures`).
  - `tests/common/harness.rs`: `get_test_app_handle()` deleted. New mock-ports
    factory `make_test_ports()` / `TestPorts` (capturing `MockEventSink` with
    broadcast/targeted/tray records + named serialized-payload captures,
    recording `MockAlertSink`, recording no-op `MockHotkeyDriver`, shared
    leaked multi-thread test-runtime `Handle`). `get_test_app_and_state`,
    `get_test_app_and_state_sync`, `setup_isolated_app_state(_sync)` now return
    `(TestPorts, Arc<AppState>)`; `AppState::new` receives
    `ports.to_app_state_ports(paths::get().root)`. `attach_*` helpers and
    `setup_stt_worker` drop their dead app parameter; `AudioSceneRig` /
    `E2eVoiceRig` / `HarnessRig` drop the app parameter/field (`HarnessRig`
    exposes `sink` + retained `shell_app`, see below). `PlaybackEngine::from_parts`
    call sites pass `test_runtime_handle()`.
  - Retained `mock_app` uses (itemized, each a genuine shell seam):
    1. `harness.rs::get_test_shell_app(state)` — helper building a managed
       MockRuntime app; the only sanctioned source of `tauri::State` guards.
    2. `dictation_ptt_test.rs` Rig `shell_app` — drives shell
       `ipc::pipeline::ptt_start/ptt_stop` command wrappers (State guard).
    3. `remote_security_test.rs` D6-16 — `ipc::dispatcher::dispatch_command`
       takes `&AppHandle` and resolves `app.state()` (`ipc/dispatcher.rs:19-25`).
    4. `harness_loop_test.rs` `Rig.shell_app` — `submit_user_answer`,
       `continue_session`, `get_session_timeline`, `read_artifact` command
       wrappers require `State` guards.
    5. `tts_catalogue/transition.rs` + `settings_persistence_test.rs` —
       `ipc::settings::update_setting` command wrapper (`AppHandle` + `State`).
    6. `remote_connection_test.rs` fanout subtest — drives the real shell
       `TauriEventSink` (suppress-and-forward policy lives in the adapter,
       B0-P1; a mock sink would bypass the policy under test) with a mock
       webview listener; replaces the deleted `emit_ipc` free fn.
  - Compiler-enumerated signature adaptations beyond the named seams (no
    assertion changed): `llm_provider_test` `CapturingEmitter` → `EventSink`;
    `spawn_router(Arc<AppState>, rx)` everywhere; `transition_dictation` /
    assistant+dictation PTT wrappers / `on_transcript_final` (assistant +
    dictation) drop the app argument; `route_transcript(settings, event_sink,
    alert_sink, …)`; `RealtimeActor::start(…, state, event_sink)`;
    `spawn_idle_monitor_with_timeouts(state, …)`; `tasks.kill_all(&handle, id)`;
    `CompactionCoordinator` (`run_compaction_slice(&state,…)`,
    `notify_uncompacted_session(&event_sink, &alert_sink, …)`);
    `notifications::notify(&event_sink, &alert_sink, …)` +
    `execute_notification_action(&state, …)`; `ModelManager::new(sink, handle)` /
    `with_emitter(None, Some(emitter), handle)`; bench PTT helpers.
  - `benches/common/*` (`stt_harness` bench-local `get_test_app_handle`
    deleted as unused; `pipeline_harness` bench-local capturing sink ports;
    `tts_harness` handle threading) and `evals/agentic-tool/*` (`harness_ctx`
    eval-local ports, `tts_capture` handle) adapted the same way. Bench/eval
    binaries compile clean (`cargo bench --no-run`); eval runs themselves are
    out of B5 scope (unverified runtime).
  - Webview-listener captures (`notification_created`, `tool_activity`,
    draft `transcript_final`) moved to `MockEventSink` named payload captures
    with the adapter's `serde_json::to_value` serialization; assertions and
    payload shapes unchanged. Capture now spans emit + emit_to targets
    (previously main-webview listener); no assertion depended on the narrower
    target filter.
  - Behavior watch (assistant/llm.rs inbox dispatch): pre-B1 code gated
    `check_and_dispatch_inbox_tasks` on `app.is_some()` (`llm.rs` pre-229a6b3fb
    line 147). No test in `tests/` asserted suppression on `None` (grep:
    no `handle_llm_finished` call sites, no None-suppression intent blocks;
    every fixture always supplied a real app). Fixtures now always inject a
    sink by construction, so no assertion was weakened or silently adapted.
  - Seam results (whole-binary, `--release`, `--test-threads=1`, run once
    each after final adaptation; re-runs only where a compile fix or a
    semantics-neutral `_app` rename intervened):
    `dictation_output_test` 10/10 PASS · `llm_provider_test` 13/13 PASS ·
    `dictation_ptt_test` 3/3 PASS · `llm_to_tts_test` 4/4 PASS ·
    `remote_security_test` 22/22 PASS · `harness_loop_test` 62 passed,
    1 failed (`lint_arch_script_blocks_forbidden_actor_commands` — production
    finding below) · `vad_segmentation_test` 3/3 PASS ·
    `session_lifecycle_test` 20/20 PASS · `transcript_ingestion_test` 12/12
    PASS · `playback_test` 10/10 PASS · `agentic_tool_loop_test` 11/11 PASS ·
    `memory_compaction_test` 12/12 PASS (1 pre-existing skip) ·
    `memory_ingestion_test` 11/11 PASS · `notifications_crud_test` 15/15 PASS ·
    `personal_memory_test` 17/17 PASS · `realtime_transport_test` 8/8 PASS
    (1 pre-existing skip) · `tts_catalogue_test` 11/11 PASS ·
    `audio_capture_aec_test` 7/7 PASS · `e2e_voice_pipeline_test` 4/4 PASS ·
    `remote_connection_test` 18/18 PASS · `model_manager_test` 15/15 PASS ·
    `settings_persistence_test` 17/17 PASS.
  - Unverified (compiled clean via one all-targets `cargo test --no-run
    --release`, not run): `database_persistence_boundary_test`,
    `ipc_command_registration_test`, `model_eviction_test`, `remote_link_test`,
    `stt_turn_identity_test` (untouched by B5; compile-verified only).
  - Production finding (not patched, testing guide §11):
    `lint-arch.sh` RULE-ARCH-12 fails on dead public
    `RemoteSessionManager::with_callback`
    (`src/services/remote/session/manager.rs:207`, zero call sites in `src/`
    or `tests/`). This fails the `lint_arch_script_blocks_forbidden_actor_commands`
    subtest and will fail the B6 gate until Backend removes or wires the fn.
- Done-evidence: all-targets `cargo test --no-run --release` clean (0 errors,
  0 warnings); `cargo bench --no-run` clean; per-seam results above.

## B6 — Phase gate (Test Engineer executes · GREEN required)

- Depends on: B5.
- `app/src-tauri/scripts/verify-targets.sh` — full run exit 0 (includes `lint-arch.sh`, desktop clippy+build, Android clippy)
- Evidence pack (zero-grep): `IpcEmitter` in `src/` = 0 · `AppHandle` only in shell list · `tauri::async_runtime` only in shell files · `paths::get()` count unchanged vs B0 freeze
- `docs/plans/phase15/work_log.md` — Phase 1 entry (commit, gate output summary, evidence pack)
- Done: gate green + evidence pack reported → clean-room Reviewer gate (skeleton §6) before Layer 1 Phase 2.
- Status: DONE (executed by Test Engineer; commit
  `test(phase15): fix b6 gate compile issues` carries the one test-side fix
  plus this record).
  - `verify-targets.sh`: first run FAILED at desktop all-targets clippy —
    `clippy::type_complexity` on `MockEventSink.captures`
    (`tests/common/harness.rs:224`, B5 test code). Test-side fix only: named
    type alias `ValueCaptures`. Re-run (the one permitted re-run) exit OK:
    lint-arch SUCCESS; desktop clippy `--all-targets -D warnings` clean;
    Vox + sidecars built; Android `--lib` clippy clean; script tail
    `OK: both targets compile with 0 warnings / 0 errors.`
  - Zero-grep evidence (verbatim counts at gate time):
    `IpcEmitter` in `src/` = 0 files ·
    `AppHandle` only in shell files (`tray.rs`, `window_main.rs`, `wizard.rs`,
    `toast.rs`, `ipc/*` wrappers, `adapters/*` incl. `remote_gateway.rs`
    per B4 deviation) ·
    `tauri::async_runtime` only in `lib.rs`, `tray.rs`,
    `adapters/tauri_alert_sink.rs` (shell, 3 files) ·
    `paths::get()/try_get()` src line hits = 49 (B0 freeze recorded 48;
    +1 delta flagged for orchestrator — B0-P6 anticipated the single lib.rs
    boot read; no new site added in B5/B6 test work).
  - The 5 B5-compile-only seams, whole-binary, PASS:
    `database_persistence_boundary_test` 26/26 ·
    `ipc_command_registration_test` 7/7 · `model_eviction_test` 8/8 ·
    `remote_link_test` 19/19 · `stt_turn_identity_test` 13/13.
  - `harness_loop_test` confirmation: 63/63 PASS (the B5 lint-arg failure is
    resolved by the upstream dead-constructor fix `ac8969e43`).
  - B5's 21 passed seams were not re-run (relay instruction).
  - Total B6 wall time ≈ 9m53s (verify-targets 47.9s failed run + 4m48s
    green run + six seam runs ≈ 4m17s incl. one cold compile).
  - Nothing in B6 scope left unverified.
