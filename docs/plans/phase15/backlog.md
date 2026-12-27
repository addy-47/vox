# Phase 15 Backlog — Cloud TTS UI/UX, Quota Management & Guide Redesign

Migrated unclosed from `docs/plans/phase14/backlog.md`. Phase 14 §6 (remote-control mDNS) closed as implemented against `remote-control-spec.md` §6.1 and was not migrated.

## 1. Cloud TTS Quota & Usage Transparency (Google Cloud & Azure AI Speech)
- **Problem**: Cloud TTS providers (Google Cloud TTS Chirp 3 HD, Azure AI Speech) have strict monthly free tier limits (e.g., 1,000,000 characters/month for Google Chirp 3 HD, 500,000 characters/month for Azure Speech). Beyond these limits, user accounts with active billing can incur pay-as-you-go charges.
- **Requirements**:
  - **Usage Metrics Tracking**: Track monthly character counts synthesized across cloud providers in the local SQLite database (`~/.vox/vox.db`).
  - **Visual Usage Meter & Transparency**: Display monthly usage progress bars in TTS provider settings, showing consumed characters vs. monthly free limit.
  - **Threshold Warnings & Safeguards**: Provide configurable alert banners and soft/hard budget ceilings in the UI when reaching 80%, 90%, and 100% of the free quota.
  - **Reset Cycle Sync**: Align tracking resets with monthly calendar boundaries or user-configured billing cycles.

## 2. Complete Azure AI Speech Integration & End-to-End User Flow
- **Problem**: Azure TTS preview synthesis is currently paused to prioritize Google Cloud TTS.
- **Requirements**:
  - **Credentials Management**: Support Azure region selection and API subscription keys in the interaction settings desk.
  - **Voice Discovery & Filtering**: Integrate Azure neural voice catalog browsing and filtering by locale, gender, and style.
  - **Streaming Synthesis & Benchmark**: Verify end-to-end low-latency streaming and execute automated TTS benchmarks across top Azure voices (`en-US-AvaMultilingualNeural`, `en-US-AndrewMultilingualNeural`, `en-US-EmmaMultilingualNeural`, `en-US-BrianMultilingualNeural`).
  - **Proactive Health Probing**: Health check verification endpoint validating region and subscription key validity on boot.

## 3. Dedicated Setup & Guide Full Modal Overhaul
- **Problem**: Currently, clicking "Setup and Guide" in the provider modal only replaces the inner grid section with a partial guide view, which is cramped and lacks dedicated navigational depth.
- **Requirements**:
  - **Full Modal State Replacement**: Clicking "Setup and Guide" transforms the modal into a dedicated walkthrough interface.
  - **Dynamic Left Rail Navigation**: The left facet rail replaces filter categories with dedicated guide topics:
    - *Google Cloud TTS*: ADC terminal authentication (`gcloud auth application-default login`), project setup, quota project linking.
    - *Azure AI Speech*: Azure portal resource creation, Speech Services key & region retrieval.
    - *Remote Server Setup*: SSH tunnel setup, remote Python/FastAPI environment, Chatterbox remote daemon configuration.
    - *Local Embedded TTS*: On-device ONNX runtime prerequisites, Kokoro / Supertonic weight management.
  - **Rich Interactive Content Panel**: The main body section displays structured prerequisites, terminal copy-paste snippets with inline copy buttons, diagnostics, and step-by-step troubleshooting.

## 4. Remote Chatterbox Server Provisioning (excluded from the Speech card)
- **Problem**: The Speech card lists the seven engines it can run without extra setup: four on-device (`supertonic`, `kokoro`, `zipvoice`, `chatterbox`) and three cloud (`edge_tts`, `google_tts`, `azure_tts`). The self-hosted Chatterbox engine (`chatterbox_remote`) is excluded because it needs a provisioned GPU host first. The previous `RemoteServerSetup` component was deleted: it was never reachable from the new card and its flow was incomplete.
- **Requirements**:
  - **Reintroduce the engine behind a gate**: show the remote engine in the grid only when at least one server is configured, or always with a `Configure server` action instead of a tier badge.
  - **Provisioning flow**: SSH target entry, codebase sync, GGUF model pull, and daemon start, with progress and failure states. This replaces the deleted component.
  - **Voice level**: the remote engine has its own voice inventory; it must reuse the same per-engine voice level the other engines use.
  - **Health**: per-server reachability and model-load status on the card, with a retry path.

## 5. Cloud TTS Credentials in the Speech Card
- **Problem**: The Speech card renders the three cloud engines as plain cards. Selecting one applies it, but the card offers no place to enter the Google ADC project or the Azure key/region, so a misconfigured cloud engine fails silently at synthesis time.
- **Requirements**:
  - **Configured state**: read the existing configured signal (`Google` = ADC present, `Azure` = stored key + region) and show it on the card without hiding the card.
  - **Credential entry**: a `Configure` action per cloud engine that opens a key/region form; no provider concept in the grid, only per-engine credentials.
  - **Failure surfacing**: a synthesis failure for a cloud engine must name the missing credential and link to the form.

## 6. Remote CommandGateway Parity (reviewer M4, pre-existing at base)

- **Problem**: `RemoteCommandGateway` (remote-control spec surface) is missing 5 command arms present in `CommandGateway`, and collapses all errors to `Denied`. Flagged by the Layer 1 clean-room reviewer (work_log:192) and classified **pre-existing at base `f1de71ec8`** — not introduced by the vox-core extraction. Deferred from Layer 2A by HITL ruling D11 (2026-12-13): `vox.sock` domain dispatch calls `CommandGateway` directly, so the headless CLI does not inherit this gap.
- **Requirements**:
  - Add the 5 missing arms to the remote gateway table with identical `CommandClass` routing per `remote-control-spec.md`.
  - Preserve typed errors (`InvalidState`/`NotFound`/`InvalidArgument`) instead of collapsing to `Denied`, matching `CommandGateway::dispatch` results.
  - Seam: extend the remote_security D6 subtests to drive `RemoteCommandGateway` itself (today D6-16 drives `CommandGateway::dispatch` directly because the wrapper collapse would weaken variant assertions — work_log:160).
- **Target**: Layer 3 (v2.0 remote parity) or earlier if remote-control work resumes.

## 7. Sidecar Download Residuals (from Layer 1 close-out, work_log:212)

- **Manifest URL 404**: the model-manifest URL now fails with an accurate error (fixed in `4a6bcfe`: `error_for_status` + URL/status context), but the live URL itself returns 404. Needs an owner decision: republish the manifest at that URL or repoint the constant. Do not paper over with a fallback URL.
- **`download_sidecar` archive decode**: same missing status-check class as the fixed manifest fetch — a non-2xx body is fed to the archive decoder instead of failing with URL/status context. Was left unfixed by a user scope-stop. Fix mirrors `4a6bcfe` exactly (status check before decode, error carries URL + status).

## 8. Gateway Arg Convention Normalization (found in Layer 2A C1)

- **Problem**: `CommandGateway` arms read mixed arg conventions — most snake_case (`session_id` at `gateway.rs:37`), several camelCase (`required_i64(args, "sessionId")` at `gateway.rs:240,253,263`). Transports cope today by convention knowledge spread across wrappers; the Layer 2A control server carries a per-command translation table for exactly this reason (plan C2).
- **Requirements**: normalize every gateway arm to one internal convention (snake_case), translate camelCase→snake_case once at each transport boundary (Tauri wrapper, remote gateway, control server), update frontend IPC callers if they bypass the wrapper, prove with existing seams (`ipc_command_registration`, `remote_security`, control_protocol) plus a frontend build.
- **Target**: its own ZBC batch after Layer 2A; do not fold into control-server work.

## 9. Engine-Path Persistence Worker Joinable Handle (C6 M-3 residual)

- **Problem**: `VoxRuntime::shutdown()` polls a bounded finish on the boot persistence worker's `JoinHandle`, but the engine path (`core/engine.rs:90-98`, `ensure_persistence_worker`) still uses the detaching wrapper. After an engine stop/restart, the second worker's handle is dropped, so the "drain proven" log can fire while the restarted worker is still draining. Pre-existing shape (not introduced by the F1 fix); unreachable on the normal `vox serve` path where the boot worker is reused. Flagged Major-residual by the fix-verification reviewer.
- **Requirements**: thread a joinable handle through `ensure_persistence_worker` (replace worker atomically on engine restart: signal Shutdown to the old worker, join bounded, then spawn); `shutdown()` must account for the currently-live worker handle, not only the boot one.
- **Target**: before GUI adopts `VoxRuntime::shutdown()` unification (GUI Exit still hand-rolls teardown — carried minor from the same review).

## 10. Dictation Refactor Residuals (Batch 4/5 review, 2026-12-15)

- **M3 bound-expiry tail + unproven SIGSEGV repro**: `join_engine_threads` (`core/engine.rs`) bounded-joins engine threads (5s shared deadline) before native unload, but a thread wedged in blocking native inference past the bound detaches (logged) and unload proceeds concurrently — the original double-cycle SIGSEGV tail survives in that exceptional case only. The Batch 3 repro was not re-proven fixed (blacklist barred a targeted seam). **Requirement**: targeted seam cycling boot/stop with in-flight STT work, asserting no crash and counting bound-expiry detaches.
- ~~**PTT session-None SpeechStart resurrect race**~~ **CLOSED 2026-12-15** by lead-review fix `be1f036d2` (B1): sessionless SpeechStart/SpeechEnd dropped in PTT mode in both speech handlers; fix-verification PASS.
- **Router mid-open CAS window** (pre-existing, self-correcting): dispatch CAS can land while router open path still reads Ready; final state correct via `close_target`, but dispatch side effects (halo destroy/engine stop) can misfire.
- ~~**`on_error` TurnAborted/SessionHalted missing turn guard**~~ **CLOSED 2026-12-15** by `be1f036d2` (M5): turn-mismatch drop before teardown/notify; fix-verification PASS.
- **Post-fix residuals (fix-verification minors)**: dispatch reads `interaction_mode` twice on enabled=true path (narrow TOCTOU; one snapshot read removes it); runtime switch to Passive sends SetOperationalMode but never spawns `start_audio_engine` (idle-unloaded engine waits for another trigger); poisoned-settings defaults differ by site (`unwrap_or(true)` speech/ptt vs `false` dispatch). None block.
- **Closing-session timer rearm**: lagging partials during Thinking rearm idle timer (ignores `closing`), deferring idle-unload to standby path. Cosmetic/resource delay only.
- **Sync finalize router stall**: `StopWindowValidation`+`recv_timeout(500ms)` (`dictation/ptt.rs`) blocks router ≤500ms per finalize — accepted per dictation-spec SSOT (RULE-DICT-04A.3 bans `try_lock`, not the sync channel); revisit only if cancel/takeover latency complaints arise.
- **AEC early-utterance convergence leak (2026-12-27, Batch H0 residual)**: ~1.3 s convergence window leaks at ~5 dB ERLE in the pipeline rig; did not reach VAD onset in the barge-in rig after the pairing-race fix (`9f26e6b77`). If flakiness appears, next causal layer is AEC-output gating during `Speaking` — not a threshold tweak.
- **AEC `delay_median_ms` never populated**: sonora statistics never fill it, so the 50-frame delay adaptation in `process_frame` (`aec.rs`) is inert; the pinned 120 ms default carried all rigs. Wire the estimator statistic or delete the dead adaptation.

## 11. Observability, Structured Logging & IPC Envelope Alignment

- **Problem**: `vox-core` extraction is complete (`logging.rs` already writes to `stderr` with `try_init()`, and `CommandGateway` is unified), but logs are still plain text with unused `env_logger`, `CommandGateway::dispatch` has no timing/redaction middleware, `VoxIpcError` (`error_type`) drifts from `ipc-spec.md`/`cli-spec.md` (`code`), remote-forwarded rejections in `app/src-tauri/src/lib.rs` still return plain strings, and LLM transports drop real provider `usage` token counts (`chat_completions.rs` sends `include_usage: true` without parsing `usage`).
- **Tickets** (under `.scratch/observability-and-ipc-envelope/issues/`):
  - `01-json-file-logging-and-cleanup.md` — Enable `tracing-subscriber` `json` feature for daily rolling file logs, keep `stderr` console layer, drop unused `env_logger`.
  - `02-command-gateway-observability-middleware.md` — Add central timing/logging/redaction wrapper in `CommandGateway::dispatch` and return typed `VoxIpcError` on remote-forwarded rejections in `lib.rs`.
  - `03-align-ipc-error-envelope-contract.md` — Align `ipc-spec.md`, `VoxIpcError`, and frontend consumers on one error discriminator (`code` vs `error_type`) — **blocked on owner decision**.
  - `04-real-llm-token-usage-and-turn-spans.md` — Capture real provider `usage` tokens across LLM transports (`chat_completions`, `responses`, `ollama`, `sidecar`), log provider/model per call, prefer real tokens in `[StepAudit]`/`session_steps`, and attach `session_id`/`turn_id` tracing spans.
- **Cross-references**: Does **not** duplicate §6 (*Remote CommandGateway Parity*) or §8 (*Gateway Arg Convention Normalization*).


