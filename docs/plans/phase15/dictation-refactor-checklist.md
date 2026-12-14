# Dictation Architecture Refactor Checklist (Phase 15)

## Batch 1 — Core Dictation Refactor, Feedback Actor, Engine/VAD/STT Seams, & Shell EventSink
**Depends on:** None (specs locked)

- [ ] `crates/vox-core/src/core/events.rs`: Add `DictationEndReason`, `VoxEvent::{DictationTrigger, DictationUtteranceSilence, DictationSessionEnd, DictationWindowReady, DictationOutputComplete, SetDictationEnabled}`; replace `HaloWindowAction::ShowAndNotify` with `HaloWindowAction::Show`; replace `IpcEvent::ToggleHalo` with `IpcEvent::{ShowHalo, HideHalo}`.
- [ ] `crates/vox-core/src/pipeline/atomics.rs`: Remove `dictation_session_open`, `dictation_session_end_pending`, `dictation_ended_by_idle`, `dictation_last_activity_ms`; add `dictation_state_tx` / `dictation_state_rx` watch channel and `subscribe_dictation_state()`.
- [ ] `crates/vox-core/src/core/state.rs`: Add `SyncEngineChannels` (`vad_tx`, `stt_tx`) and `dictation_feedback: Arc<DictationFeedbackActor>` handle on `AppState`.
- [ ] `crates/vox-core/src/services/notifications/lifecycle.rs`: Delete `LIFECYCLE_CARD`, `LIFECYCLE_LAST_PARTIAL`, `current_card_generation`, `terminal_is_stale`; implement `DictationFeedbackActor` (per-instance FIFO tokio worker owning `active_session_turn_id`, `resident_id`, `last_partial`).
- [ ] `crates/vox-core/src/services/notifications/desktop_toast.rs`: Reap `notify-send` child handles cleanly and execute replaceable show/update via `spawn_blocking` inside the feedback worker.
- [ ] `crates/vox-core/src/services/vad/actor.rs`: Add `turn_id` and `utterance_id` to `VadCommand::StartWindowValidation` (bind `state.current_turn_id` and `state.bound_utterance_id`); add `VadCommand::FinalizeWindow { turn_id, utterance_id, owner }` emitting `VoxEvent::DictationWindowReady`.
- [ ] `crates/vox-core/src/services/vad/segmenter.rs`: Pass `owner` + `turn_id` + `utterance_id` cleanly on `check_window_autostop` (`DictationUtteranceSilence` for Dictation, `PttStop` for Assistant).
- [ ] `crates/vox-core/src/services/stt/actor.rs`: Carry utterance `InteractionOwner` through `SttCommand::StreamChunk` / `Partial` into `partial_emitter` (removing global `state.owner` read on partials).
- [ ] `crates/vox-core/src/core/engine.rs`: Populate/clear `SyncEngineChannels` on `start_audio_engine` / `stop_audio_engine`; preserve `InteractionState::Sleeping` in `stop_audio_engine`; route Dictation partials to `DictationFeedbackActor` and `VoxEvent` activity heartbeat instead of global `state.owner` / direct `notify-send`.
- [ ] `crates/vox-core/src/pipeline/router.rs`: Own `Option<DictationSession>` inside `spawn_router`; dispatch `PttStart/Stop/Cancel` strictly by `owner`; route `DictationTrigger`, `DictationUtteranceSilence`, `DictationSessionEnd`, `DictationWindowReady`, `DictationOutputComplete`, `SetDictationEnabled`, and `SessionStart` takeover through dictation handler.
- [ ] `crates/vox-core/src/pipeline/dictation/mod.rs`: Update `handle_event` for new `VoxEvent` variants and `&mut Option<DictationSession>`; keep `transition_dictation` router-only.
- [ ] `crates/vox-core/src/pipeline/dictation/ptt.rs`: Replace multi-writer atomic logic with router-owned `DictationSession` (`Open` vs `Closing(DictationEndReason)`, single `AbortHandle` idle timer); enforce `AwaitingInput` + exact `RULE-OWN-07` message + `RemoteLinkState::Connected` (`RULE-OWN-13`); dispatch `VadCommand::FinalizeWindow` without `try_lock` or `recv_timeout`; unload idle STT/capture when `IdleTimeout` closes while Assistant is `Idle | Sleeping`.
- [ ] `crates/vox-core/src/pipeline/dictation/transcript.rs`: Remove off-router `after_utterance_finalized` call; spawn `output_router` task that emits `VoxEvent::DictationOutputComplete { turn_id, utterance_id }` back to `vox-router`.
- [ ] `crates/vox-core/src/pipeline/dictation/error.rs`: Route error/cancel session cleanup through `&mut Option<DictationSession>` and `DictationFeedbackActor`.
- [ ] `crates/vox-core/src/services/dictation/output_router.rs`: Send terminal cards via `DictationFeedbackActor` (remove `current_card_generation()`).
- [ ] `crates/vox-core/src/pipeline/lifecycle.rs` & `crates/vox-core/src/core/runtime.rs`: Add `spawn_dictation_idle_monitor` unloading idle PTT STT/capture after `session_idle_timeout_secs` while Assistant is `Idle | Sleeping` and Dictation is `Ready`.
- [ ] `crates/vox-core/src/pipeline/assistant/session.rs` & `crates/vox-core/src/pipeline/assistant/ptt.rs`: Handle `SessionStart` dictation takeover inside router; pass `(turn_id, utterance_id)` to `VadCommand::StartWindowValidation` in assistant PTT.
- [ ] `crates/vox-core/src/services/dictation/hotkey.rs`: Remove state reading, `dictation_session_end_pending`, `dictation_listening` spawn, and `ShowAndNotify`; forward `VoxEvent::DictationTrigger` directly after lazy `start_audio_engine` if offline.
- [ ] `crates/vox-core/src/commands/pipeline.rs`: Remove `end_session_for_assistant_takeover` and `dictation_session_end_pending` writes; lazy-boot `start_audio_engine` on `ptt_start` (Dictation `Ready`), `resume_session` (`Sleeping`), and `submit_text_input` (`Sleeping`); handle `end_session` while `Sleeping` with engine offline; emit `DictationTrigger`/`EndDictationSession`.
- [ ] `crates/vox-core/src/config/dispatch.rs`: Dispatch `VoxEvent::SetDictationEnabled` via `event_tx` when router is online (fallback only when engine offline).
- [ ] `crates/vox-core/src/core/bus.rs`, `app/src-tauri/src/adapters/tauri_event_sink.rs`, `app/src-tauri/src/ipc/halo.rs`: Map `HaloWindowAction::Show` and discrete `IpcEvent::{ShowHalo, HideHalo}`; update `toggle_halo_visibility_internal` to emit discrete `ShowHalo`/`HideHalo`.
- [ ] `cli/vox-cli/src/ports.rs`, `crates/vox-core/benches/common/pipeline_harness.rs`, `crates/vox-core/evals/agentic-tool/harness_ctx.rs`: Update `HaloWindowAction` / `EventSink` signature match if exhaustive.

## Batch 2 — Halo HUD Frontend Alignment
**Depends on:** Batch 1 (`show_halo`, `hide_halo` contracts)

- [ ] `app/src/services/eventsService.ts`: Replace `toggle_halo` / `onToggleHalo` with `show_halo` / `onShowHalo` and `hide_halo` / `onHideHalo`.
- [ ] `app/src/halo/HaloApp.tsx`: Replace `onToggleHalo` with discrete `onShowHalo` and `onHideHalo`; track `activeSessionTurnIdRef` and call `reset()` on `Listening` only when `payload.turn_id` changes.
- [ ] `app/src/test/haloPill.test.tsx`: Add unit test verifying same-`turn_id` utterance continuity and `ShowHalo` non-toggle behavior.

## Batch 3 — Test Adaptation & Contract Verification
**Depends on:** Batches 1 & 2

- [ ] `crates/vox-core/tests/dictation_ptt_test.rs`: Replace 6 `dictation_session_open` assertions with canonical state/event checks; update `lifecycle_card_reshow_targets_newest_id_across_utterances` to use `DictationFeedbackActor`; adapt `drive_utterance` for `FinalizeWindow`; add seams for `utterance_id` propagation, contended `engine` lock, `Thinking`-time toggle/takeover, and `AwaitingInput` + `RemoteLinkState::Connected` gating.
- [ ] `crates/vox-core/tests/dictation_headless_test.rs`: Update 2 `HaloWindowAction::ShowAndNotify` assertions to `HaloWindowAction::Show`; add 5m standby STT/capture unload + lazy re-boot seam (under Assistant `Idle` and `Sleeping`).
- [ ] `crates/vox-core/tests/assets/mutants.json`: Retarget stale `after_utterance_finalized` / `dictation_session_open` mutant targets.
- [ ] Run single `./scripts/verify-targets.sh` + single whole-binary execution of `dictation_ptt_test`, `dictation_headless_test`, `dictation_output_test`, `control_protocol_test`, `harness_loop_test`, `cli_e2e_test`, `ipc_command_registration_test`.

## Batch 4 — Clean-Room Architectural Review
**Depends on:** Batch 3

- [ ] Static diff + full-file audit against `dictation-spec.md`, `events-spec.md`, `ownership-spec.md`, `ipc-spec.md`, `notifications-spec.md`, `architectural-invariants.md`, and `backend-style-guide.md` (zero `cargo` commands).

## Batch 5 — Single Fix Pass (Conditional on Batch 4)
**Depends on:** Batch 4

- [ ] Apply any Reviewer-flagged fixes in one commit; run `./scripts/verify-targets.sh` and affected test binaries once.

## Batch 6 — Orchestrator Final Sign-Off
**Depends on:** Batch 4 (or Batch 5)

- [ ] Verify every `VERIFY-*` criterion against `docs/specs/dictation-spec.md`, record completion in `docs/plans/phase15/work_log.md`, and close.
