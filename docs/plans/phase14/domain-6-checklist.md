# Domain 6 Implementation Checklist: Core Tool Registry, Agent Activity Timeline & Vox Brain

---

## Checkpoint A: Backend Chassis, Storage, DB v20, Tools, Router & Realtime

### Phase A.1: Minimal Signatures Stub & Interface Cleanup (Backend Engineer)
*Depends on: None*
*Gate: `./scripts/verify-targets.sh` exits 0*
- [ ] `app/src-tauri/src/core/state.rs`
  - Add `InteractionState::AwaitingInput = 9` to enum, `as_str()`, and `From<u32>`.
- [ ] `app/src-tauri/src/core/events.rs`
  - Add `QuestionOption`, `QuestionItem`, `UserQuestionAnswer`, `UserAnswerResolution`, `ActivityCallStatus`, `ActivityCallSummary`, `SessionArtifactSummary`, `ArtifactDocument`, `SessionTimelineResult`.
  - Add `ToolActivityPayload` (`StepGroupStarted`, `CallStarted`, `CallFinished`, `QuestionPrompted`, `QuestionResolved`, `ArtifactReady`) with `#[serde(rename_all = "camelCase")]` inner structs.
  - Add `VoxEvent::QuestionPrompted`, `VoxEvent::UserAnswerSubmitted`, and `IpcEvent::ToolActivity`.
- [ ] `app/src-tauri/src/utils/paths.rs`
  - Add `pub brain: PathBuf` to `VoxPaths`, `brain_dir()`, and `brain_artifacts_dir(session_id: i64)`.
- [ ] `app/src-tauri/src/harness/tools/file_lock.rs`
  - Create `FileLockRegistry` struct stub with `read_lock` / `write_lock` / `live_lock_count` signatures.
- [ ] `app/src-tauri/src/harness/tools/mod.rs` & `app/src-tauri/src/harness/mod.rs`
  - Delete `ToolExecutionMode` and `ToolControlAction` (`ZBC`); remove `control` field from `ToolResult`; remove `execution_mode()` from `ToolDefinition`.
  - Remove `SetSessionTitleTool` export; declare modules `file_lock`, `read_file`, `write_file`, `edit_file`, `ask_user`, `artifact`.
- [ ] `app/src-tauri/src/harness/tools/{read_file,write_file,edit_file,ask_user,artifact}.rs`
  - Create tool struct stubs (`ReadFileTool`, `WriteFileTool`, `EditFileTool`, `AskUserTool`, `ArtifactTool`).
- [ ] `app/src-tauri/src/harness/tools/{set_title,bash,manage_task,web_search,search_memory,registry,executor}.rs`
  - Remove `execution_mode` impls; delete `SetSessionTitleTool`; remove `suspended_question` return from `ToolExecutor::execute_batch`.
- [ ] `app/src-tauri/src/harness/{steps.rs, loop.rs}`
  - Delete `step7_commit_suspended_question` and `suspended_question` tuple destructuring (`ZBC`).
- [ ] `app/src-tauri/src/pipeline/router.rs`, `monitoring/snapshots.rs`, `services/remote/session/manager.rs`
  - Map `InteractionState::AwaitingInput` in match/serialization arms.
- [ ] `app/src-tauri/src/ipc/{pipeline.rs, persistence.rs, mod.rs}` & `app/src-tauri/src/lib.rs`
  - Enrich `ContinueSessionResult` stub; add command stubs for `submit_user_answer`, `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail` and register in `tauri::generate_handler!`.
- [ ] `app/src-tauri/src/services/remote/control/{routing.rs, guard.rs}`
  - Register all 5 new commands as `CommandClass::Remote` in `ROUTING_TABLE`.
  - Add `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail` to `PERMITTED_DESKTOP_READS` in `guard.rs` (excluding `submit_user_answer`).
- [ ] `app/src-tauri/tests/{common/harness.rs, harness_loop_test.rs}`
  - Remove `ToolExecutionMode` imports/stubs in test helpers so existing suite compiles green.

### Phase A.2: Backend Red Seam Tests (Test Engineer)
*Depends on: Phase A.1*
*Gate: `cargo nextest run --test harness_loop_test --test remote_security_test --release` confirms `test_d6_01`–`test_d6_11` RED*
- [ ] `app/src-tauri/tests/harness_loop_test.rs`
  - Add `test_d6_01_parallel_batch_executes_concurrently_without_barrier`
  - Add `test_d6_02_ask_user_pre_scan_halts_trailing_mutations_and_preserves_bijection`
  - Add `test_d6_03_file_lock_registry_prevents_lost_updates_across_symlink_and_direct_path`
  - Add `test_d6_04_write_file_preserves_permissions_symlinks_and_handles_relative_names`
  - Add `test_d6_05_edit_file_multi_hunk_crlf_preservation_and_ambiguity_diagnostics`
  - Add `test_d6_06_read_file_limits_self_truncation_directory_and_utf8_guards`
  - Add `test_d6_07_ask_user_same_turn_awaiting_input_voice_draft_and_submit`
  - Add `test_d6_08_ask_user_double_submit_and_stop_turn_teardown`
  - Add `test_d6_09_realtime_actor_executes_tools_emits_activity_and_hides_ask_user`
  - Add `test_d6_10_brain_artifacts_db_v20_soft_vs_hard_delete_and_session_hydration`
- [ ] `app/src-tauri/tests/remote_security_test.rs`
  - Add `test_d6_11_ipc_camel_case_and_remote_routing_completeness`

### Batch 1: Vox Brain Paths, DB v20 Migration, `FileLockRegistry` & IPC Layer (Backend Engineer)
*Depends on: Phase A.2*
- [ ] `app/src-tauri/src/utils/paths.rs`
  - Enforce `0700` on `brain/` in `ensure_dirs()`; preserve `brain/artifacts/<session_id>/` during `cache/` wipes and soft-delete; purge only orphan folders in `run_startup_sweeps`.
- [ ] `app/src-tauri/src/persistence/schema.rs`
  - Bump `SCHEMA_VERSION` to `20`; add `session_artifacts` DDL and idempotent `PRAGMA table_info` + `ALTER TABLE session_tool_calls` migration (`parallel_group_id`, `status`, `metadata`).
- [ ] `app/src-tauri/src/persistence/{artifacts.rs, tool_calls.rs, sessions.rs, worker.rs, mod.rs}`
  - Implement `insert_artifact`, `update_artifact`, `fetch_artifact_by_id`, `fetch_session_artifacts`, `fetch_session_tool_calls_timeline`.
  - Update `persist_tool_call` and `PersistenceEvent::ToolCallExecuted` to store `parallel_group_id`, `status`, and `metadata`.
- [ ] `app/src-tauri/src/harness/tools/file_lock.rs`
  - Implement `Weak<tokio::sync::RwLock<()>>` map, `canonical_lock_key` (existing + non-existent parent resolution), and dead-weak pruning when `len > 64`.
- [ ] `app/src-tauri/src/ipc/{pipeline.rs, persistence.rs}`
  - Implement `submit_user_answer` (routes `VoxEvent::UserAnswerSubmitted`), `continue_session` (`{ session, turns, activities, artifacts }`), `get_session_timeline`, `read_artifact`, `list_session_artifacts`, `get_task_log_tail`.
  - Update `delete_session(..., hard=true)` to purge `brain_artifacts_dir(session_id)` while preserving it when `hard=false`.

### Batch 2: 10 Core Tools, Batch Pre-Scan & Step/Loop Wiring (Backend Engineer)
*Depends on: Batch 1*
- [ ] `app/src-tauri/src/core/state.rs`
  - Mount `pub file_locks: Arc<FileLockRegistry>` on `AppState`.
- [ ] `app/src-tauri/src/harness/tools/read_file.rs`
  - Implement `ReadFileTool` (`ToolDomain::All`, `TruncationPolicy::None`, default `limit: 500`, max `2000`, 50 KB cap, 2,000-char line clamp, NUL binary check, dir/UTF-8/offset guards, `FileLockRegistry` read lock, no JSON `"default"`).
- [ ] `app/src-tauri/src/harness/tools/write_file.rs`
  - Implement `WriteFileTool` (`ToolDomain::All`, strictly `{ path, content }`, empty parent guard, symlink resolution, POSIX mode preservation, atomic `.tmp` + rename, `FileLockRegistry` write lock).
- [ ] `app/src-tauri/src/harness/tools/edit_file.rs`
  - Implement `EditFileTool` (`ToolDomain::All`, Pi `edits` array + `prepare_edit_arguments` normalizer for `old_string`/`new_string`/`replace_all`, BOM & CRLF preservation, smart-quote fallback, ambiguity line reporting, atomic overlap rejection, unified diff metadata).
- [ ] `app/src-tauri/src/harness/tools/ask_user.rs`
  - Implement `AskUserTool` (`ToolDomain::Modular`, `handles_own_timeout() == true`, `questions` `maxItems: 3`, `header` `maxLength: 30`, optional `options`, `oneshot` channel + `VoxEvent::QuestionPrompted` raced with `ctx.cancel.cancelled()`).
- [ ] `app/src-tauri/src/harness/tools/artifact.rs`
  - Implement `ArtifactTool` (`ToolDomain::All`, actions `create|update|read|list`, UTF-8 Markdown only, `session_id` ownership check, disk + DB v20 write, `ArtifactReady` emission).
- [ ] `app/src-tauri/src/harness/tools/{set_title,web_search,bash,manage_task,search_memory,registry}.rs`
  - Set `ToolDomain::All` across all 9 tools (all except `ask_user`), remove `"default"` JSON Schema keywords, register all 10 tools in `ToolRegistry::with_default_tools()`.
- [ ] `app/src-tauri/src/harness/tools/executor.rs`
  - Implement pre-scanned `ask_user` partition + unconditional `join_all` on preceding calls + skipped outcomes for trailing calls + `StepGroupStarted`/`CallStarted`/`CallFinished` emission via `IpcEmitter` + cancellation `CallFinished { status: "cancelled" }`.
- [ ] `app/src-tauri/src/harness/{steps.rs, loop.rs, stages/persistence.rs}`
  - Wire `group_id` and tool `status`/`metadata` through `persist_step_and_tools`; ensure `step4_execute_tools` emits `tool_activity` cleanly.

### Batch 3: `AwaitingInput` Router Matrix, Voice Routing & `RealtimeActor` Parity (Backend Engineer)
*Depends on: Batch 2*
*Checkpoint A Gate: `./scripts/verify-targets.sh` exit 0 + full `cargo nextest run --release --test-threads=1 --no-fail-fast` green*
- [ ] `app/src-tauri/src/pipeline/atomics.rs`
  - Include `InteractionState::AwaitingInput` in `update_ingestion_gate` OPEN match (`RULE-EVT-07`).
- [ ] `app/src-tauri/src/pipeline/assistant/mod.rs` & `app/src-tauri/src/pipeline/router.rs`
  - Add `pending_question: Option<PendingQuestion>` to router-owned `PipelineState` and dispatch `VoxEvent::QuestionPrompted` / `VoxEvent::UserAnswerSubmitted`.
- [ ] `app/src-tauri/src/pipeline/assistant/{speech.rs, ptt.rs, transcript.rs, text.rs}`
  - Guard `on_speech_start`, `on_speech_end`, `on_ptt_{start,stop,cancel}`, and `on_transcript_final` in `AwaitingInput` to capture & emit `TranscriptFinal` without interrupting, calling `next_turn()`, or entering `Listening`/`Thinking`.
  - Reject `submit_text_input` with `InvalidState` while `AwaitingInput`.
- [ ] `app/src-tauri/src/pipeline/assistant/playback.rs`
  - Allow `AwaitingInput -> Speaking` in `on_playback_started`.
  - Check `pending_question.is_some()` **before** `current_activity` & `llm_done` in `on_playback_finished` (`Speaking -> AwaitingInput`).
- [ ] `app/src-tauri/src/pipeline/assistant/{session.rs, tasks.rs}` & `app/src-tauri/src/pipeline/lifecycle.rs`
  - Dismiss `pending_question` cleanly in `on_stop_turn`, `on_pause`, and `on_end`.
  - Extend `on_task_finished` to 10 states (`AwaitingInput` pushes to `StepInbox` + toast without proactive turn; `PipelineMode::Realtime` routes via `realtime_actor.send_text`).
  - Verify `spawn_idle_monitor` does not auto-pause/offload while `AwaitingInput`.
- [ ] `app/src-tauri/src/services/realtime/actor.rs`
  - Wire turn/session `CancellationToken` to `ToolExecutionContext`, emit `tool_activity` events, and dispatch `PersistenceEvent::StepCompleted` before `PersistenceEvent::ToolCallExecuted` (`RULE-HARN-11D`).

---

## Checkpoint B: IPC Services & Frontend Vertical

### Phase B.1: Frontend Red Vitest Specs (Test Engineer)
*Depends on: Checkpoint A Gate*
*Gate: `npx vitest run` confirms `test_d6_12`–`test_d6_15` RED*
- [ ] `app/src/test/dom/ActivityTimeline.dom.test.tsx` (`test_d6_12`)
- [ ] `app/src/test/dom/AskUserDrawer.dom.test.tsx` (`test_d6_13`)
- [ ] `app/src/test/dom/HomeArtifactSplit.dom.test.tsx` (`test_d6_14`)
- [ ] `app/src/test/useSessionHydrationTimeline.test.ts` (`test_d6_15`)

### Batch 4: Frontend Transport, Stores & Stream Wiring (Frontend Engineer)
*Depends on: Phase B.1*
- [ ] `app/src/services/eventsService.ts`
  - Add `"AwaitingInput"` to `InteractionState` / `VALID_INTERACTION_STATES`; add `ToolActivityPayload` union and `IpcEventMap["tool_activity"]`.
- [ ] `app/src/services/{pipelineService.ts, persistenceService.ts, artifactService.ts}`
  - Update `ContinueSessionResult`; add `submitUserAnswer`, `getSessionTimeline`, `readArtifact`, `listSessionArtifacts`, `getTaskLogTail`.
- [ ] `app/src/store/{activityTimelineStore.ts, sessionStore.ts, sessionPanelUiStore.ts}`
  - Create `activityTimelineStore` (live step groups, 6 statuses, `pendingQuestion`, voice draft text, turn activity history attachment, `activeArtifact` state).
- [ ] `app/src/shared/lib/activityRegistry.ts`
  - Add `"AwaitingInput"` status badge & orb preset mapping.
- [ ] `app/src/shared/hooks/useVoiceSessionStream.ts` & `app/src/shared/context/VoiceSessionContext.tsx`
  - Listen to `tool_activity`; route `transcript_partial`/`transcript_final` to `activityTimelineStore` voice draft when `interactionState === "AwaitingInput"`; hydrate timeline & artifacts on `continueSession` and `getSessionTimeline`.

### Batch 5: `ai-elements`, Frameless Timeline, `AskUserDrawer` & Two-Column `Home.tsx` (Frontend Engineer)
*Depends on: Batch 4*
*Checkpoint B Gate: `npx tsc --noEmit`, `vite build`, `pnpm lint`, `pnpm lint:arch`, and all Vitest tests green*
- [ ] `app/src/shared/components/ai-elements/*`
  - Pull/adapt `ChainOfThought`, `Tool`, `Artifact`, `Confirmation` via `shadcn` styled with `Liquid Space` tokens (`design-spec.md`).
- [ ] `app/src/shared/components/home/DialogueBubble.tsx` & `app/src/shared/components/home/recall/DetailPanel.tsx`
  - Retain user message bubble; remove assistant bubble card framing (`bg-transparent border-0 shadow-none p-0`) for frameless agent UI.
- [ ] `app/src/shared/components/home/{ActivityTimeline.tsx, ActiveTranscript.tsx}`
  - Render step-grouped parallel clusters, 6 status icons, contextual tool expanders (diffs, line ranges, on-demand `getTaskLogTail`), and clickable artifact document links.
- [ ] `app/src/shared/components/home/AskUserDrawer.tsx`
  - Compose `Drawer.tsx` (`backdrop={false}`, `useOverlay`) with question tabs (`1/N`), option buttons, voice-bound input box, and fixed **Skip** / **Submit** footer.
- [ ] `app/src/shared/components/home/ArtifactViewerPanel.tsx` & `app/src/pages/Home.tsx`
  - Implement `>= 1024px` two-column compression (`flex-row`, left stage + right slide-in `<SmoothScrollArea>` + `<Markdown variant="document" />` with `useOverlay` `Esc` close) and `< 1024px` Tier 2 `Drawer` fallback.

---

## Checkpoint C: Fixture Cleanup, Mutation Proofs & Adversarial Sign-Off

### Batch 6: Stale `spoken_filler` Purge & Mutation Proofs (Backend + Test Engineer)
*Depends on: Checkpoint B Gate*
*Checkpoint C Final Gate: `./scripts/verify-targets.sh`, full `cargo nextest`, Vitest, `lint:arch`, 100% D6 mutants killed, clean-room Review + UI Review + CUJ pass, `work_log.md` updated*
- [ ] `app/src-tauri/evals/agentic-tool/{main.rs, tools/web_search.rs}`
  - Remove legacy `spoken_filler` CLI flags and JSON args from v2 eval runner.
- [ ] `app/src-tauri/src/services/llm/catalog/probe.rs`
  - Remove legacy `spoken_filler` strings from unit test fixtures (`lines 2030, 2104`).
- [ ] `app/src-tauri/tests/assets/mutants.json` & `docs/tests/mutation_report.md`
  - Add two-ended `D6-M01`..`D6-M12` mutants and verify 100% kill rate via `scripts/mutation-runner.py`.
- [ ] `docs/plans/phase14/work_log.md` & `docs/plans/phase14/harness-v2-roadmap.md`
  - Record Domain 6 certification and mark Domain 6 `COMPLETED`.
