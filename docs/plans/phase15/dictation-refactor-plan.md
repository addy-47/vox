# Dictation Architecture Refactor Plan (Phase 15)

> **Governing Specs (Locked):** `docs/specs/dictation-spec.md` (`RULE-DICT-01..09`), `docs/specs/events-spec.md` (`RULE-EVT-01`, `RULE-EVT-06`), `docs/specs/ownership-spec.md` (`RULE-OWN-07/08/13`), `docs/specs/ipc-spec.md`, `docs/specs/cli-spec.md`, `docs/specs/notifications-spec.md` (`RULE-NOTIF-08`).  
> **Governing Rules:** `.agents/rules/architectural-invariants.md`, `.agents/rules/backend-style-guide.md`, `.agents/rules/system-architect.md`.

---

## 1. Target End-State

Replace the fragmented multi-writer dictation implementation (4 shared atomics in `PipelineAtomics`, 6 external mutating call sites, overloaded `PttStop`, global `static LIFECYCLE_CARD` mutex with `generation` hacks, `tokio::sync::Mutex::try_lock` drops, and `ToggleHalo` mis-toggling) with a clean single-writer architecture using **exactly 3 new `VoxEvent` variants**:

1. **Router-Owned Dictation Session (`RULE-DICT-04A`):**
   - `PipelineAtomics` drops `dictation_session_open`, `dictation_session_end_pending`, `dictation_ended_by_idle`, and `dictation_last_activity_ms`.
   - `PipelineAtomics::dictation_state_atomic` + a new `dictation_state_tx/rx` (`tokio::sync::watch`) remain the sole external read projection, written by `vox-router` (and by `config/dispatch.rs` strictly when no dictation session is active).
   - `vox-router` owns a private `DictationSession` struct (`turn_id`, `utterance_id`, `closing: bool`, and a single cancellable `idle_timer: Option<AbortHandle>`).
2. **Minimal `VoxEvent` Surface (Reuse Existing + 3 New Variants Only):**
   - **Reused existing variants:**
     - `PttStart { owner: Dictation }` — hold-key press / IPC `ptt_start`.
     - `PttStop { owner: Dictation }` — hold-key release / IPC `ptt_stop`.
     - `PttCancel { owner: Dictation }` — Esc / `hide_halo_window` / `ptt_cancel`.
     - `SpeechEnd { owner: Dictation }` — VAD `1200ms` utterance silence auto-stop in PTT mode (finalizes utterance, keeps `closing = false`).
     - `SessionStart { owner: Assistant, .. }` — Assistant takeover inside `vox-router`.
   - **3 new variants only:**
     1. `PttToggle { owner: InteractionOwner }` — stateless Wayland `vox-trigger toggle` resolved atomically inside `vox-router` (`Ready` $\to$ start, `Listening` $\to$ stop, `Thinking` $\to$ `closing = true`).
     2. `DictationOutputComplete { turn_id: u32 }` — async `output_router` completion back to `vox-router` (mirrors `LlmFinished` / `PlaybackFinished`).
     3. `DictationIdleTimeout { turn_id: u32 }` — epoch-guarded 5-minute open-session timeout (silent close on empty window + `turn_id` guard against racing a new session).
   - **Zero `SetDictationEnabled` event:** When `dictation.enabled` turns `false` with no active session (`Ready`), `config/dispatch.rs` sets `Idle` directly. If a session is currently open (`Listening`/`Thinking`), it runs out normally and `vox-router` checks `settings.dictation.enabled` at session close to land in `Idle` instead of `Ready`.
3. **Lock-Free Engine Channels & Explicit VAD/STT Attribution:**
   - `AppState` holds a synchronous `SyncEngineChannels` (`ParkingMutex<Option<SyncEngineChannels>>` carrying cloned `vad_tx`, `stt_tx`) so `vox-router` never calls `state.engine.try_lock()` on `tokio::sync::Mutex<Option<VoxEngine>>`.
   - `VadCommand::StartWindowValidation` receives explicit `turn_id` and `utterance_id`. `VadCommand::StopWindowValidation` stays intact for both Assistant and Dictation.
   - `SttCommand::StreamChunk` / `Partial` / `SttActor` partial callbacks carry the utterance's explicit `InteractionOwner` rather than reading global `state.owner`.
4. **Unified 5-Minute Timeout (`RULE-DICT-03` & `RULE-DICT-04`):**
   - One setting `dictation.session_idle_timeout_secs` (default `300`, `0` disables) drives both:
     - Open PTT session expiry via `DictationIdleTimeout { turn_id }` (silent close + immediate STT/capture unload if Assistant is `Idle` or `Sleeping`); and
     - Standby PTT `Ready` timeout via a single `spawn_dictation_idle_monitor` in `pipeline/lifecycle.rs` (unloading idle STT + capture after 5 minutes while Assistant is `Idle` or `Sleeping`, preserving Assistant `Sleeping` state and keeping `Dictation = Ready`, `HotkeyDriver`, and `vox.sock` armed — zero `VoxEvent` needed for standby teardown, mirroring Assistant's `Paused -> Sleeping`).
   - `commands::ptt_start`, `commands::resume_session`, `commands::submit_text_input`, and `commands::end_session` handle `engine == None` transparently when Assistant is `Sleeping` or Dictation is `Ready`.
5. **Instance-Owned FIFO `DictationFeedbackActor` (`RULE-DICT-05`, `RULE-NOTIF-08`):**
   - Delete `static LIFECYCLE_CARD`, `static LIFECYCLE_LAST_PARTIAL`, `current_card_generation()`, and `terminal_is_stale()` from `services/notifications/lifecycle.rs`.
   - Replace with `DictationFeedbackActor` owned on `AppState` (one `mpsc::UnboundedSender<FeedbackCmd>` processed sequentially by one tokio task; subprocess `notify-send` runs in `tokio::task::spawn_blocking` and reaps children).
   - Router transitions emit `ShowListening` / `ShowTranscribing` / `ShowTerminal` uniformly for toggle hotkey, hold hotkey, and IPC `ptt_start`. Partial callbacks forward `UpdatePartial` through the actor's channel (never spawning `notify-send` on the STT thread).
6. **Discrete Halo Window & HUD Session Continuity (`§5.3`):**
   - Replace `HaloWindowAction::ShowAndNotify` + `IpcEvent::ToggleHalo` with `HaloWindowAction::Show` emitting `IpcEvent::ShowHalo` (`"show_halo"`) and discrete `IpcEvent::HideHalo` (`"hide_halo"`).
   - `HaloApp.tsx` resets accumulated session text only when `payload.turn_id` changes on `Listening` (preserving utterance 1 when utterance 2 re-arms).

---

## 2. Resolved Grill-Me Decisions (Zero Open Assumptions)

| Question | Resolution (Locked) |
| :--- | :--- |
| **Single 5m constant vs separate `idle_unload_secs`?** | Single constant `dictation.session_idle_timeout_secs` (default `300`s, `0` disables). Governs both open-session expiry and standby STT/capture unload. No `idle_unload_secs` field or setting. |
| **How many new `VoxEvent` variants?** | **3 only:** `PttToggle { owner }`, `DictationOutputComplete { turn_id }`, `DictationIdleTimeout { turn_id }`. Everything else reuses `PttStart`, `PttStop`, `PttCancel`, `SpeechEnd`, and `SessionStart`. |
| **Why not `EndSession` for idle timeout or `SetDictationEnabled` for settings?** | `EndSession { force }` has no `owner` and tears down Assistant (DB + harness + tasks) even when Dictation runs during Assistant `Paused`/`Sleeping`. For `dictation.enabled = false`, an active session finishes normally and closes to `Idle`, while an idle `Ready` state transitions directly in `dispatch.rs` — zero `SetDictationEnabled` needed. |
| **State during output routing (`350ms` paste / `uinput` init)?** | Keep `InteractionState::Thinking` until `DictationOutputComplete` returns (`RULE-OWN-08`). Toggle-off / release / takeover during `Thinking` sets `closing = true` inside `vox-router`. |
| **`ShowHalo` vs `ToggleHalo`?** | Replace `HaloWindowAction::ShowAndNotify` with `HaloWindowAction::Show`, and split `IpcEvent::ToggleHalo` into discrete `ShowHalo` / `HideHalo` (`architectural-invariants.md` §2.5). |
| **Assistant `StopWindowValidation` compatibility?** | Keep `VadCommand::StopWindowValidation` for both Assistant and Dictation (zero lock contention via `SyncEngineChannels`); add `(turn_id, utterance_id)` to `StartWindowValidation` so STT receives the real `utterance_id`. |
| **Engine shutdown while Assistant is `Sleeping`?** | `stop_audio_engine` checks current `state.pipeline.state()`: if `Sleeping`, preserves `Sleeping` instead of overwriting with `Idle`. `commands::resume_session` / `submit_text_input` re-boot `start_audio_engine` if `event_tx` is `None`; `commands::end_session` handles `Sleeping` with `event_tx == None`. |

---

## 3. Test Impact & Workflow Verdict (For Orchestrator)

### 3.1 Do Tests Need a Rewrite?
**No.** Existing tests do **not** need to be rewritten to use stubs or mocks. All integration tests continue exercising the real `vox-router`, real `VadActor`, real `AppState`, and real `VoxRuntime::boot`. Only **narrow, mechanical updates** are required where existing test files directly reached into deleted internal atomics or old enum variants:
- **Zero changes:** `dictation_output_test.rs`, `control_protocol_test.rs`, `cli_e2e_test.rs`, `settings_persistence_test`, `playback_test.rs`, `harness_loop_test` (`d6_tools.rs` stays untouched because `StopWindowValidation` is kept and `d6_tools.rs` only inspects the `"StartWindowValidation"` variant name).
- **Mechanical updates only (no assertion weakening):**
  1. `crates/vox-core/tests/dictation_ptt_test.rs`: 6 asserts on deleted `dictation_session_open` swap to `dictation_state()` / release-close checks; `lifecycle_card_reshow_targets_newest_id_across_utterances` switches from calling deleted `lifecycle::dictation_listening` / `dictation_live_update` to observing `DictationFeedbackActor` via `state.dictation_feedback` / `AlertSink` directly; `drive_utterance` sends `SpeechEnd { owner: Dictation }` (or `PttStop` where appropriate) and `DictationOutputComplete` where Stdout/rig doesn't spawn it.
  2. `crates/vox-core/tests/dictation_headless_test.rs`: 2 asserts on `HaloWindowAction::ShowAndNotify` update to `HaloWindowAction::Show`.
  3. `crates/vox-core/tests/assets/mutants.json`: retarget entries pointing at deleted `after_utterance_finalized(state)` / `dictation_session_open` symbols.
  4. `app/src/test/haloPill.test.tsx`: add unit coverage for `ShowHalo`/`HideHalo` and same-`turn_id` text retention.
- **Additive contract tests (new behavior):** Cover 5m standby STT/capture unload (`Ready` + Assistant `Idle` and `Sleeping`), `Thinking`-time takeover (`SessionStart`) & toggle-off closing, contended `state.engine.lock().await` during `PttStop`, explicit `utterance_id` streamed to STT, `enabled=false` mid-session closing to `Idle`, and `ShowHalo` preserving an active/fading Halo.

### 3.2 Recommended Execution Workflow (Single Linear Flow)
Use a **single sequential implementation-first pipeline** (NOT TDD red-first and NOT repeated `backend -> test -> review` loops):

```
[Batch 1: Backend Core + Shell] ─▶ [Batch 2: Halo Frontend] ─▶ [Batch 3: Test Engineer (Adapt + Add + Verify)] ─▶ [Batch 4: Clean-Room Reviewer (Static Only)] ─▶ [Batch 5: Backend Single Fix Pass (if needed)] ─▶ [Batch 6: Orchestrator Final Sign-Off]
```

**Mandatory Tool-Economy Rules (Enforce in Every Subagent Brief):**
1. **HARD BAN:** Never run `cargo nextest list`.
2. **Batch First, Compile Once:** Do NOT run `cargo check` / `cargo clippy` per file or per sub-step.
   - **Backend (Batches 1+2):** Edit all Rust and TypeScript files first, then run **one** `cargo clippy -p vox-core -p Vox -p vox-cli --lib --bins --release -- -D warnings` (skipping test targets since Batch 3 owns test updates), plus frontend `pnpm build && pnpm lint:arch && pnpm test`.
   - **Test Engineer (Batch 3):** Update affected test files + add new contract tests, then run **one** `./scripts/verify-targets.sh`, followed by **one** whole-binary run per affected test (`dictation_ptt_test`, `dictation_headless_test`, `dictation_output_test`, `control_protocol_test`, `harness_loop_test`, `cli_e2e_test`). Never loop single subtests (`-E 'test(...)'`).
   - **Reviewer (Batch 4):** Static audit only (`git diff` + full-file read + caller/consumer grep). **Zero `cargo` runs.**
   - **Backend Fix Pass (Batch 5):** Address all Reviewer findings in one batch, then **one** `./scripts/verify-targets.sh` + affected test binary re-run.

---

## 4. Blast-Radius & Dependency Sequencing

| Dependency Edge | Why This Order Is Mandatory |
| :--- | :--- |
| `events.rs` / `atomics.rs` / `SyncEngineChannels` $\to$ `dictation/*` / `router.rs` / `assistant/session.rs` | Router handlers cannot compile without `PttToggle`, `DictationOutputComplete`, `DictationIdleTimeout`, removed shadow atomics, and `SyncEngineChannels`. |
| `DictationFeedbackActor` (`services/notifications/lifecycle.rs` + `state.rs`) $\to$ `pipeline/dictation/*` & `core/engine.rs` | Router transitions and STT partial callbacks dispatch into `state.dictation_feedback` instead of global statics. |
| `VadCommand::StartWindowValidation(turn_id, utterance_id)` + `SttCommand` owner $\to$ `pipeline/dictation/ptt.rs` & `pipeline/assistant/ptt.rs` | Dictation PTT, Assistant PTT, and VAD segmenter share `StartWindowValidation`. |
| `HaloWindowAction::Show` + `IpcEvent::{ShowHalo, HideHalo}` (`events.rs`) $\to$ `bus.rs`, `tauri_event_sink.rs`, `ipc/halo.rs`, `eventsService.ts`, `HaloApp.tsx` | ZBC wire contract change; backend and frontend must match atomically. |
| All Rust `src/` changes complete $\to$ Test adaptation & new seams (Batch 3) | Eliminating `dictation_session_open` and `ShowAndNotify` breaks `--all-targets` until Batch 3 updates those test lines in one sweep. |

---

## 5. Batch Breakdown

### Batch 1 — Core Dictation Refactor, Feedback Actor, Engine/VAD/STT Seams, & Shell EventSink (Backend Engineer)
- **Expected build health:** Red during edits; **green at batch close** on `--lib --bins` clippy (desktop and Android `--lib` targets) and `lint-arch.sh`. (`--all-targets` remains red until Batch 3 updates test references to deleted symbols — expected and intentional.)
- **Scope:**
  1. **Core Events, Atomics & Sync Handles:**
     - `core/events.rs`: Add only `VoxEvent::PttToggle { owner }`, `VoxEvent::DictationOutputComplete { turn_id }`, and `VoxEvent::DictationIdleTimeout { turn_id }`. Replace `HaloWindowAction::ShowAndNotify` with `HaloWindowAction::Show`, and `IpcEvent::ToggleHalo` with `IpcEvent::{ShowHalo, HideHalo}`.
     - `pipeline/atomics.rs`: Delete `dictation_session_open`, `dictation_session_end_pending`, `dictation_ended_by_idle`, `dictation_last_activity_ms`. Add `dictation_state_tx` / `dictation_state_rx` (`watch`) and `subscribe_dictation_state()`.
     - `core/state.rs` & `core/engine.rs`: Add `SyncEngineChannels { vad_tx, stt_tx }` on `AppState` (populated on `start_audio_engine`, cleared on `stop_audio_engine`). Preserve `InteractionState::Sleeping` in `stop_audio_engine` when Assistant is `Sleeping`.
  2. **Router-Owned `DictationSession` & Unified 5m Unload:**
     - `pipeline/router.rs`: Hold `DictationSession` locally inside `spawn_router` and pass `&mut Option<DictationSession>` into `dictation::handle_event` and `assistant::session::on_start_session`. Dispatch `PttStart`/`PttStop`/`PttCancel`/`PttToggle` strictly by `owner` (never matching `dictation_state() == Listening` to hijack `Assistant` events). Route `DictationOutputComplete`, `DictationIdleTimeout`, and Dictation `SpeechEnd` to dictation.
     - `pipeline/dictation/{mod,ptt,transcript,error,speech}.rs`: Implement single-writer `DictationSession` (`turn_id`, `utterance_id`, `closing: bool`, single cancellable `idle_timer: Option<AbortHandle>` reset on session open / speech activity / finalize). `SpeechEnd` (in PTT mode) finalizes the utterance via `StopWindowValidation` keeping `closing = false`; `PttStop` sets `closing = true` and finalizes if `Listening`; `PttToggle` resolves `Ready` $\to$ start, `Listening` $\to$ stop, `Thinking` $\to$ `closing = true`; `DictationIdleTimeout { turn_id }` checks `turn_id` match and closes silently (triggering immediate `stop_audio_engine` if Assistant is `Idle | Sleeping` in PTT mode). On close, land in `Idle` if `!settings.dictation.enabled`, else `Ready`. Enforce `AwaitingInput`, exact `RULE-OWN-07` message, and `RemoteLinkState::Connected` (`RULE-OWN-13`). Read `vad_tx`/`stt_tx` from `SyncEngineChannels` (never `engine.try_lock()`). Async `output_router` task sends `DictationOutputComplete { turn_id }` back to router.
     - `pipeline/lifecycle.rs` & `core/runtime.rs`: Add `spawn_dictation_idle_monitor` watching `subscribe_dictation_state()` + `subscribe_state()` so PTT `Ready` with Assistant `Idle | Sleeping` for `session_idle_timeout_secs` calls `stop_audio_engine` cleanly (no `VoxEvent` needed).
  3. **VAD/STT Explicit Attribution:**
     - `services/vad/{actor,segmenter}.rs`: Add `turn_id: u32, utterance_id: u32` to `VadCommand::StartWindowValidation` (updating `state.current_turn_id` and `state.bound_utterance_id`). In `check_window_autostop`, emit `VoxEvent::SpeechEnd { owner: state.window_owner }` for Dictation (`PttStop` for Assistant). Update the 2 `StartWindowValidation` calls in `pipeline/assistant/ptt.rs`.
     - `services/stt/actor.rs` & `core/engine.rs`: Pass utterance `owner: InteractionOwner` into `SttCommand::StreamChunk` / `Partial` / `partial_emitter` so partials never read global `state.owner`. Forward Dictation partials into `state.dictation_feedback` (`UpdatePartial`) + router idle timer reset without spawning `notify-send` on the STT thread.
  4. **FIFO `DictationFeedbackActor` & Reaped Desktop Toasts:**
     - `services/notifications/lifecycle.rs` & `desktop_toast.rs`: Delete `LIFECYCLE_CARD`, `LIFECYCLE_LAST_PARTIAL`, `current_card_generation`, `terminal_is_stale`. Implement `DictationFeedbackActor` on `AppState` (`UnboundedSender<FeedbackCmd>` + sequential worker owning `active_session_turn_id`, `resident_id`, `last_partial`). Run `notify-send` in `tokio::task::spawn_blocking` and reap child handles cleanly.
  5. **Ingress & Shell Simplification:**
     - `services/dictation/hotkey.rs`: Delete state-sniffing, `dictation_listening` spawn, `dictation_session_end_pending` writes, and `ShowAndNotify`. Forward `PttStart { owner: Dictation }`, `PttStop { owner: Dictation }`, or `PttToggle { owner: Dictation }` to `vox-router` (booting `start_audio_engine` lazily on `Press`/`Toggle` when `event_tx` is `None` and `dictation_state == Ready`).
     - `commands/pipeline.rs`: Remove `end_session_for_assistant_takeover` and `dictation_session_end_pending` writes. `ptt_start` lazy-boots `start_audio_engine` if `event_tx` is `None` and `dictation_state == Ready`; `resume_session`, `submit_text_input`, and `end_session` handle `Sleeping` with `event_tx == None`.
     - `config/dispatch.rs`: On `dictation.enabled`, transition `Ready` $\leftrightarrow$ `Idle` directly only when no dictation session is active (`Listening`/`Thinking`); if active, let the session run out and close to `Idle`.
     - `core/bus.rs`, `app/src-tauri/src/adapters/tauri_event_sink.rs`, `app/src-tauri/src/ipc/halo.rs`: Map `HaloWindowAction::Show` and discrete `IpcEvent::{ShowHalo, HideHalo}`; `ShowHalo` never hides an already visible window.
- **Done gate:** `scripts/lint-arch.sh` passes + single `cargo clippy -p vox-core -p Vox -p vox-cli --lib --bins --release -- -D warnings` + `cargo clippy --manifest-path app/src-tauri/Cargo.toml --target aarch64-linux-android --lib --release -- -D warnings` pass with 0 warnings.

### Batch 2 — Halo HUD Frontend Alignment (Frontend Engineer)
- **Depends on:** Batch 1 (`show_halo`, `hide_halo` contracts).
- **Expected build health:** Green throughout (`pnpm build`, `pnpm lint:arch`, `pnpm test`).
- **Scope:**
  - `app/src/services/eventsService.ts`: Replace `toggle_halo` / `onToggleHalo` with `show_halo` / `onShowHalo` and `hide_halo` / `onHideHalo`.
  - `app/src/halo/HaloApp.tsx`: Subscribe to `onShowHalo` (cancels fade + calls `show()`) and `onHideHalo` (calls `hideImmediately()`). Track `activeSessionTurnIdRef`; on `StateChanged` for Dictation `Listening`, reset `useInteraction` only when `payload.turn_id !== activeSessionTurnIdRef.current`.
  - `app/src/test/haloPill.test.tsx`: Add unit test verifying `ShowHalo` preserves open state and same-`turn_id` `Listening` preserves accumulated text while new-`turn_id` resets.
- **Done gate:** `pnpm --dir app build && pnpm --dir app lint:arch && pnpm --dir app test` pass cleanly.

### Batch 3 — Test Adaptation & Contract Verification (Test Engineer)
- **Depends on:** Batches 1 & 2 complete.
- **Expected build health:** Turns workspace `--all-targets` green and verifies all behaviors in a single sweep.
- **Scope:**
  - Update the 6 `dictation_session_open` assertions and `lifecycle_card_reshow_targets_newest_id_across_utterances` in `crates/vox-core/tests/dictation_ptt_test.rs` (plus `drive_utterance` for `SpeechEnd` / `DictationOutputComplete`).
  - Update the 2 `HaloWindowAction::ShowAndNotify` assertions in `crates/vox-core/tests/dictation_headless_test.rs` to `HaloWindowAction::Show`.
  - Update `crates/vox-core/tests/assets/mutants.json` stale dictation targets.
  - Add new contract seams in `dictation_ptt_test.rs` / `dictation_headless_test.rs`:
    1. `utterance_id` incremented and passed through `StartWindowValidation` $\to$ `SttCommand::StreamChunk` across multi-utterance session.
    2. Contended `state.engine.lock().await` does not drop `PttStop`.
    3. `Thinking`-time `PttToggle` / `PttStop`, Assistant `SessionStart` takeover, and `dictation.enabled = false` mid-session close cleanly to `Ready`/`Idle` without re-arming VAD and without misattributing late STT partials.
    4. `AwaitingInput` + `RemoteLinkState::Connected` gating on `ptt_start` (`RULE-OWN-07` exact message + `RULE-OWN-13`).
    5. Unified 5m standby STT/capture unload in `Ready` (with Assistant `Idle` and `Sleeping`), preserving `Ready` and `Sleeping`, followed by lazy re-boot on next press.
    6. FIFO `DictationFeedbackActor` ordering across two utterances without globals.
- **Done gate:** Single `./scripts/verify-targets.sh` exit 0, then single whole-binary runs of `dictation_ptt_test`, `dictation_headless_test`, `dictation_output_test`, `control_protocol_test`, `harness_loop_test`, `cli_e2e_test`, and `ipc_command_registration_test`.

### Batch 4 — Clean-Room Architectural Review (Reviewer)
- **Depends on:** Batch 3 green.
- **Scope:** Static diff + full-file audit against `dictation-spec.md`, `events-spec.md`, `ownership-spec.md`, `ipc-spec.md`, `notifications-spec.md`, `architectural-invariants.md`, and `backend-style-guide.md`. Confirm zero shadow atomics, zero `static LIFECYCLE_CARD`, only the 3 new `VoxEvent`s, zero `engine.try_lock()` in dictation, and zero `ToggleHalo` leaks. **Zero `cargo` invocations.**

### Batch 5 — Single Fix Pass (Backend Engineer, conditional on Batch 4 findings)
- **Depends on:** Batch 4 findings (skip directly to Batch 6 if PASS).
- **Scope:** Resolve all Batch 4 findings in one commit, followed by **one** `./scripts/verify-targets.sh` + affected binary re-run.

### Batch 6 — Orchestrator Final Sign-Off
- **Scope:** Verify diff vs `dictation-spec.md` §7, record completion in `docs/plans/phase15/work_log.md`, and close.

---

## 6. Spec-to-Plan Completeness Audit

| Spec Rule | Batch Coverage |
| :--- | :--- |
| `RULE-DICT-01`, `RULE-DICT-02` | Preserved in Batch 1 (`pipeline/dictation/*`). |
| `RULE-DICT-03` (1.2s `SpeechEnd` utterance, 5m `DictationIdleTimeout`, `Thinking` during output, active session runs out to `Idle` on disable) | Batch 1 (`router.rs`, `dictation/ptt.rs`, `dictation/transcript.rs`, `vad/segmenter.rs`, `config/dispatch.rs`). |
| `RULE-DICT-04` (unified `session_idle_timeout_secs`, lazy boot, 5m STT/capture unload in `Idle`/`Sleeping`) | Batch 1 (`lifecycle.rs`, `engine.rs`, `commands/pipeline.rs`, `hotkey.rs`). |
| `RULE-DICT-04A` (single-writer router, zero shadow atomics, 3 new `VoxEvent`s only, `SyncEngineChannels`, owner-scoped STT partials) | Batch 1 (`atomics.rs`, `state.rs`, `router.rs`, `vad/actor.rs`, `stt/actor.rs`). |
| `RULE-DICT-05` & `RULE-NOTIF-08` (FIFO `DictationFeedbackActor`, child-reaping `notify-send`, uniform feedback across toggle/hold/IPC) | Batch 1 (`notifications/lifecycle.rs`, `desktop_toast.rs`, `engine.rs`). |
| `dictation-spec.md` §5.3 & `ipc-spec.md` (`ShowHalo`/`HideHalo`, `turn_id`-keyed HUD retention) | Batches 1 & 2 (`events.rs`, `tauri_event_sink.rs`, `ipc/halo.rs`, `eventsService.ts`, `HaloApp.tsx`). |
| `RULE-OWN-07`, `RULE-OWN-08`, `RULE-OWN-13` (`AwaitingInput`, exact message, remote gating on IPC, `SessionStart` takeover) | Batch 1 (`dictation/ptt.rs`, `assistant/session.rs`, `commands/pipeline.rs`). |
| `dictation-spec.md` §7 Verification Criteria | Batch 3 (`dictation_ptt_test`, `dictation_headless_test`, `haloPill.test.tsx`). |
