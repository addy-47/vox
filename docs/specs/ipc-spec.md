# IPC Command & Event Specification

## 1. Intent & Scope

### 1.1 Lane
Boundary & Interface Specification. This document specifies the frontend-to-backend command interfaces, backend-to-frontend event contracts, serialization schemas, and error conventions for Vox.

### 1.2 Purpose
Vox separates the pure-Rust core runtime (`vox-core`) from its hosting shells (Tauri GUI, headless `vox` CLI, future Vox Cloud API, and future MCP server). This specification defines the canonical command contracts on `vox-core::commands::CommandGateway` and outbound `CoreEventBus` event schemas, ensuring every transport adapter wraps one single source of truth.

### 1.3 Out of Scope
- Workspace boundaries, `VoxRuntime`, and the four host adapter ports (governed by `architecture-spec.md`).
- CLI command syntax, terminal styling, and `vox.sock` JSON-line framing (governed by `cli-spec.md`).
- Database table schemas and SQL execution (governed by `db-spec.md`).
- Memory consolidation algorithms and semantic embeddings (governed by `memory-spec.md`).
- Real-time internal pipeline audio buffers and actor channels (governed by `events-spec.md`).

---

## 2. User Stories

| ID | Story |
| :--- | :--- |
| **US-IPC-01** | As a user browsing past sessions, I want fast, paginated session queries with turn counts and previews, so that I can quickly resume past context. |
| **US-IPC-02** | As a user editing my personal memory profile, I want markdown edits saved with optimistic concurrency validation, so that concurrent background merges do not overwrite my changes. |
| **US-IPC-03** | As a user reviewing proposed memory changes, I want to approve or reject batches of revisions in a single transaction, so that review is fast and atomic. |
| **US-IPC-04** | As a user speaking into the microphone, I want streaming transcripts and turn latencies delivered via real-time events, so that the UI reflects assistant state instantly. |
| **US-IPC-05** | As a user tuning settings, I want invalid inputs rejected with clear errors, and settings requiring hardware rebuilds to trigger coalesced restarts, so that settings always match runtime behavior. |
| **US-IPC-06** | As a user observing assistant tool calls, I want an activity indicator describing what the assistant is doing, so that long-running operations are visible. |

---

## 3. Boundary Invariants & Protocol Rules

### 3.1 Service Boundary
- **RULE-IPC-01 (Strict Boundary)**: Presentation components and thin shell wrappers MUST NEVER invoke raw transport primitives directly. Frontend calls route through typed service modules; backend transport adapters (Tauri `#[tauri::command]`, CLI `vox.sock`, Remote `RealCommandGateway`, and future Cloud/MCP adapters) MUST delegate directly to `vox-core`'s `CommandGateway`.
- **RULE-IPC-02 (Adapter Only)**: Shell IPC handlers (`app/src-tauri/src/ipc/`) MUST act strictly as thin parameter-deserialization wrappers over `CommandGateway` (with an explicit carve-out for strictly GUI/webview-only UI commands such as window/halo chrome and wizard reveal per `architecture-spec.md RULE-ARCH-08`). All domain logic, validation, and reload policy resolution live inside `vox-core` with zero raw queries outside `persistence/`.
- **RULE-IPC-03 (Case Serialization)**: Parameter contracts MUST accept parameters in `camelCase` from the frontend and serialize output payloads to `camelCase` JSON.

### 3.2 Error & Response Contracts
- **RULE-IPC-04 (Explicit Error Categories & Wire Envelope)**: All commands MUST return strongly-typed results. Failures MUST serialize strictly as `{ "code": "<Category>", "message": "<string>" }` (`ZBC` — zero `error_type` compatibility alias), where `code` is one of the closed `VoxIpcError` categories:
  - `Internal`: Unexpected internal failure.
  - `InvalidArgument`: Malformed input, unrecognised keys, or validation failure.
  - `InvalidState`: Operation forbidden in the current lifecycle/interaction state.
  - `NotFound`: Target resource ID or file does not exist.
  - `Database`: Underlying persistence engine error.
  - `Engine`: Audio engine, VAD, or model runtime failure.
  - `Network`: Network or remote-peer communication failure.
  - `Conflict`: Optimistic concurrency version mismatch.
  - `Pipeline`: Pipeline coordination or turn execution failure.
- **RULE-IPC-05 (Unknown Setting Rejection)**: Submitting an unrecognised setting key MUST return `InvalidArgument`. It MUST NOT return a success response with an unapplied flag.
- **RULE-IPC-06 (Backend-Owned Reload Policy)**: Setting mutation responses MUST return the determined reload policy (`Hot`, `WorkerCommand`, or `Restart`) and indicate whether a restart was scheduled. Restarts MUST be coalesced across concurrent mutations.

### 3.3 Protocol Flow & Boundary Sequencing

```mermaid
sequenceDiagram
    autonumber
    actor User
    participant UI as Shell / Frontend (GUI / CLI / Remote)
    participant SVC as Shell Service / Transport Wrapper
    participant IPC as CommandGateway (vox-core)
    participant DOM as Domain Service (vox-core)
    participant DB as Turso Persistence
    participant EVT as CoreEventBus & EventSink

    Note over User,EVT: Command & Query Invocations
    User->>UI: Action (e.g. Pause Session / Update Setting)
    UI->>SVC: Strongly-Typed Call
    SVC->>IPC: invoke("command_name", camelCaseArgs)
    IPC->>DOM: Validate & Route
    alt Success Path
        DOM->>DB: Atomic Read/Write
        DOM-->>IPC: Result Payload (camelCase)
        IPC-->>SVC: Resolve Promise<T>
        SVC-->>UI: Update Local UI State
    else Error Path
        DOM-->>IPC: Domain Error
        IPC-->>SVC: Reject { code: "InvalidArgument"|"Conflict"|..., message }
        SVC-->>UI: Display User Feedback
    end

    Note over DOM,UI: Asynchronous Event Broadcasting
    DOM->>EVT: Emit Internal Event
    EVT->>IPC: Broadcast Event Payload
    IPC-->>UI: emit("state_changed" | "turn_metrics" | ...)
```

---

## 4. Frontend-to-Backend Commands

### 4.1 Projects Domain
| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `get_projects` | None | `Array<ProjectRecord>` | Returns all projects ordered newest first. Always includes the default project (`'default'`). |
| `create_project` | `name: string` | `ProjectRecord` | Validates non-empty name, mints unique slug/ID, creates project record. |
| `rename_project` | `projectId: string`, `newName: string` | `void` | Validates non-empty name, updates display name. Returns `NotFound` if missing. |
| `delete_project` | `projectId: string` | `void` | Hard deletes project. Rejects `'default'` and projects with active sessions with `InvalidArgument`. |

### 4.2 History & Persistence Domain
| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `get_sessions` | `projectId?: string` | `Array<SessionRecord>` | Returns sessions where `deletedAt` is null, ordered pinned first then newest. Includes `turnCount` and `firstMessage`. |
| `get_turns` | `sessionId: number` | `Array<TurnRecord>` | Returns finalized turns in sequential order (`turnId ASC`). |
| `get_session_timeline` | `sessionId: number` | `{ activities, activityGroups, artifacts }` | Read-only hydration of persisted tool activities (`parallelGroupId`, `status`, `metadata`), pre-grouped `activityGroups` (each carrying real `turnId`/`stepIndex`), and session artifacts for History `DetailPanel` and refresh hydration where `continue_session` cannot engage audio. |
| `read_artifact` | `sessionId: number, filename: string` | `ArtifactDocument` | Reads a durable Markdown file strictly inside `brain/artifacts/<session_id>/` using canonical path-traversal containment (`storage-spec.md RULE-STORAGE-14`). |
| `list_session_artifacts` | `sessionId: number` | `Array<SessionArtifactSummary>` | Scans `*.md` files in `brain/artifacts/<session_id>/` on disk ordered newest first (title from first `# H1` or filename stem). No DB table dependency (`ZBC`). |
| `update_session` | `sessionId: number`, `title?: string`, `isPinned?: boolean`, `projectId?: string` | `void` | Updates specified session fields. If any field changed, emits `sessions_changed` event. |
| `delete_session` | `sessionId: number`, `hard?: boolean` | `void` | If `hard=true`, permanently deletes session and cascades to turns/compactions. If `hard=false`/omitted, soft-deletes via `deletedAt`. Emits `sessions_changed`. |
| `get_transcript_history`| None | `Array<TranscriptTurn>`| Returns transient in-memory transcript deque for halo display without disk I/O. |

### 4.3 Personal Memory Domain
*The canonical personal memory representation is structured JSON. All IPC wire formats transmit rendered Markdown; canonical JSON never leaves the backend.*

| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `get_personal_memory` | `projectId?: string` | `PersonalMemoryRecord` | Returns active memory rendered to Markdown with version and last consolidated timestamp. |
| `save_personal_memory` | `content: string`, `expectedVersion: number`, `projectId?: string` | `PersonalMemoryRecord` | Converts rendered Markdown back to canonical semantic model, validates structure, and saves under optimistic concurrency check (`version == expectedVersion`). Emits `personal_memory_updated`. |
| `consolidate_personal_memory` | `comments?: Array<string>`, `projectId?: string`, `forced?: boolean` | `ConsolidationOutcome` | Integrates personal observations or stages comment edits into revisions. If compaction is running, returns `ConfirmationRequired(CompactionInProgress)`. If queue has pending items and `forced!=true`, returns `ConfirmationRequired(PendingQueueItems)`. Emits `personal_memory_updated` on completion. |
| `regenerate_personal_memory` | `projectId?: string` | `PersonalMemoryRecord` | Resynthesizes memory from all integrated facts, mints fresh semantic IDs, rejects superseded revisions, bumps version. Emits `personal_memory_updated`. |
| `get_personal_memory_versions`| `projectId?: string` | `Array<PersonalMemoryRecord>` | Returns historical versions rendered to Markdown ordered newest first. |
| `set_active_personal_memory_version`| `version: number`, `projectId?: string` | `PersonalMemoryRecord` | Activates selected historical version, marks other versions inactive. Emits `personal_memory_updated`. |
| `get_memory_revisions` | `projectId?: string` | `Array<MemoryRevisionView>` | Lists pending semantic operations (`create_section`, `create_block`, `update_block`, `delete_block`) with resolved human-readable previews. |
| `resolve_memory_revisions` | `decisions: Array<{id, action}>`, `projectId?: string` | `PersonalMemoryRecord` | Applies accepted operations to semantic model and rejects others in a single atomic transaction. Bumps document version and emits `personal_memory_updated`. |
| `get_observations` | `projectId?: string`, `status?: string`, `limit?: number`, `offset?: number` | `Array<ObservationRecord>` | Returns paginated raw observations extracted from sessions (`type = 'personal'`). |

### 4.4 Notifications Domain
| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `get_notifications` | None | `Array<NotificationRecord>` | Returns all non-dismissed notifications ordered newest first. |
| `mark_notifications_read` | `filter?: NotificationFilter` | `void` | Marks matching unread notifications as read. |
| `dismiss_notifications` | `filter?: NotificationFilter` | `void` | Marks matching notifications as dismissed. |
| `execute_notification_action` | `id: string`, `action?: string` | `void` | Polymorphic executor; triggers corresponding task (compaction rerun, consolidation, or error recovery) and updates notification in place. |

### 4.5 Pipeline & Audio Domain
| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `launch_engine` | None | `void` | Initializes audio capture, VAD, and pipeline actors in `Idle` state. |
| `stop_engine` | None | `void` | Cleanly stops workers and releases microphone devices. |
| `start_session` | `sessionId?: number` | `void` | Mounts session harness. If `sessionId` is provided (`Some(id)`), restores session continuation state; if omitted (`None`), initializes fresh conversation. Warms models and enters `Ready` state. |
| `create_session` | `projectId?: string` | `void` | Resets in-memory conversation context and unmounts active session to prepare for a fresh session. |
| `continue_session` | `sessionId: number` | `{ session, turns, activities, activityGroups, artifacts }` | Fetches historical turns, tool activities, pre-grouped `activityGroups` (each carrying real `turnId`/`stepIndex`), artifacts, and session details from database and loads context into in-memory state for immediate resumption. |
| `submit_user_answer` | `sessionId: number, turnId: number, callId: string, answers: Array<UserQuestionAnswer>, skipped: boolean` | `void` | Resolves an active `ask_user` prompt in `AwaitingInput` or `Speaking`, mutes prompt TTS if active, emits `QuestionResolved`, and resumes the same turn. |
| `get_task_log_tail` | `taskId: string, lines?: number` | `string` | Reads the last `N` lines of a background task log file on demand when a timeline card is expanded. |
| `pause_session` | None | `void` | Pauses active assistant session; flushes audio buffers while keeping hardware warm. |
| `resume_session` | None | `void` | Resumes paused assistant session; re-arms VAD without device reinitialization. |
| `end_session` | None | `void` | Fire-and-forget router enqueue (`RULE-EVT-01`, matching `start_session`/`pause_session`/`resume_session`/`stop_turn`): returns once `EndSession` is accepted; async teardown finalizes the session, records completion metrics, tears down hardware if dictation is idle, and projects `state_changed` -> `Idle` (~72ms observed). Callers requiring settlement observe `state_changed` or poll `get_runtime_snapshot`. |
| `stop_turn` | None | `void` | Aborts active conversational turn (`Thinking`, `Working`, `Speaking`, `Listening`), cancels in-flight LLM/tool/playback futures, and returns pipeline to `Ready`. Retains engaged session and warm models. |
| `ptt_start` | None | `void` | Opens push-to-talk dictation session (booting audio/STT engine lazily if offline) or assistant recording window. |
| `ptt_stop` | None | `void` | Ends active push-to-talk dictation session (closing after any pending utterance completes) or closes assistant recording window. |
| `ptt_cancel` | None | `void` | Cancels push-to-talk recording window and drops audio frames. |
| `submit_text_input` | `query: string` | `void` | Injects text directly into dialogue pipeline; auto-resumes if paused, interrupts active playback if engaged. |
| `set_playback_muted`| `muted: boolean` | `void` | Toggles speaker muting at audio output sink. |
| `set_mic_muted` | `muted: boolean` | `void` | Gates microphone audio ingestion before VAD. |
| `set_session_private_mode`| `enabled: boolean` | `void` | Enables incognito mode; suppresses database logging for current session. |
| `list_audio_devices` | None | `Array<AudioDevice>` | Enumerates available host microphones and sample rates. |
| `get_runtime_snapshot` | None | `RuntimeSnapshot \| null` | Returns current engine/pipeline runtime status, active states, and telemetry snapshot (shared by GUI monitoring and `vox status` over `vox.sock`). |
| `get_dictation_pill_status` | None | `DictationPillStatusDto` | Returns the injected pill surface and, for GNOME Wayland, the canonical `GnomeHaloStatus` (`NotGnomeWayland`, `UnsupportedShell`, `NotInstalled`, `InstalledDisabled`, `PendingRestart`, `Active`, `Error`). `Active` requires both the extension active marker and a live `halo.sock` bridge connection; a marker without a live connection reports `PendingRestart`. Read-only; drives the Settings status card. |
| `install_gnome_pill` | None | `DictationPillStatusDto` | Idempotently copies the bundled GNOME Shell extension into the per-user extensions directory (staged outside that directory, then swapped into place by remove-then-rename — the swap is not atomic) and enables it. Returns the resulting status. First install reports `PendingRestart`. When no live pill surface exists (`PendingRestart`, not connected, or not installed), dictation toggle feedback MUST reach the user via the existing alert/toast sink instead of silence. |

### 4.6 Settings & Model Management Domain
Settings mutations trigger one of three reload policies returned to the frontend:
- `Hot`: In-memory atomic configuration update; zero worker restarts or audio interruption.
- `WorkerCommand`: Dispatches a targeted actor command to active workers (e.g. updating VAD sensitivity or changing LLM model identifier) without full reinitialization.
- `Restart`: Requires a hardware engine rebuild (e.g. audio device or sample rate change). Concurrent restart mutations are coalesced into a single engine restart cycle.

| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `get_settings` | None | `BootState` | Returns full application settings object, directory health, and active configuration paths. |
| `get_settings_contract` | None | `SettingsContract` | Returns canonical settings classification contract: supported keys by domain, reload policies, secret keys, cloud providers, TTS providers, and numeric defaults. |
| `update_setting` | `domain: string`, `key: string`, `value: unknown` | `{ applied, reloadPolicy, message, restartScheduled }` | Polymorphic setting mutator. Handles domain selections (`active`, `last_selected`), custom server list (`servers`), active voice (`active_voice_id`), and sparse model parameters (`model_parameters`). Applies hot, worker command, or schedules coalesced restart. |
| `reset_settings` | None | `{ settings, reloadPolicy, message, restartScheduled }` | Resets settings to system defaults. |
| `get_model_catalog` | None | `ModelCatalog` | Returns verified model weights manifest. |
| `list_favorite_models` | None | `Array<string>` | Queries `models` table in Turso SQLite for models with `is_favorite = 1`, ordered newest first. |
| `toggle_model_favorite` | `modelId: string` | `boolean` | Atomically toggles `is_favorite` flag for model in `models` table. Returns new favorite boolean. |
| `get_provider_caps` | `providerId: string` | `ProviderCaps` | Returns dynamic capabilities (supported voices, cloning support). Rejects unknown providers with `InvalidArgument`. |
| `manage_models` | `action: string`, `modelId?: string`, `selectedIds?: string[]` | `ManageModelsResult` | Downloads, verifies SHA-256, presence checks, or deletes model weights. In remote sessions: VAD models execute locally on the controller, pipeline models forward to the host. Emits `model_progress`. |

### 4.7 Voice Catalog & Synthesis Domain
Unified voice management backed by the local Turso `voices` table, serving bundled profiles, custom user clones, and remote provider voices.

| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `list_voices` | `provider?: string` | `Array<UnifiedVoiceDto>` | Queries unified voice entries from Turso. Filters by provider slug when provided. Seeds manifest voices automatically if the table is empty. |
| `toggle_voice_favorite` | `voiceId: string` | `boolean` | Toggles favorite status in Turso `voices` table. Returns the new favorite state. |
| `record_voice_used` | `voiceId: string` | `void` | Updates the `last_used_at` millisecond epoch timestamp in the `voices` table for recents sorting. |
| `set_active_voice` | `voiceId: string` | `void` | Persists `tts.voice_id` into `settings.jsonc` and updates the usage timestamp in the database. |
| `synthesize_voice_preview` | `voiceId: string`, `prompt?: string`, `engine?: string` | `VoicePreviewResult` | Resolves the voice's owning provider from the Turso `voices` table (`engine` selects the modal context when the row is absent). Catalog providers (supertonic, kokoro) synthesize locally on a blocking thread; reference-clip families (chatterbox, zipvoice, custom) copy their reference audio; Edge voices synthesize online. Aborts previous in-flight synthesis. Enforces a 120-character prompt ceiling. |
| `sync_remote_voices` | None | `number` | Spawns a background task to fetch remote provider voices (e.g. Edge TTS) and bulk-upserts them into Turso in a single transaction. |
| `start_backend_recording` | None | `void` | Initiates CPAL microphone capture on a dedicated thread for custom voice cloning. |
| `stop_backend_recording` | None | `[Array<number>, number]` | Terminates CPAL capture and returns audio PCM f32 samples with the native sample rate. |
| `add_voice_from_file` | `name: string`, `filePath: string` | `UnifiedVoiceDto` | Validates WAV audio, writes reference sample, pre-bakes speaker embedding tensors, and inserts a custom clone record. |
| `add_voice_from_recording` | `name: string`, `pcmF32: Array<number>`, `sampleRate: number` | `UnifiedVoiceDto` | Encodes PCM samples to WAV, pre-bakes speaker embedding tensors, and inserts a custom clone record. |
| `delete_voice` | `voiceId: string` | `void` | Permanently deletes a custom voice record and its associated directory files. Rejects deletion of bundled or remote voices. |

### 4.8 Remote Control Domain
Remote control commands exist on both roles of the pair. **Host** commands are called by the laptop's frontend. **Controller** commands are called by the phone's frontend. The behavioural contracts are governed by [`remote-control-spec.md`](remote-control-spec.md); this section fixes the IPC surface only.

**Host commands**

| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `pair_new_device` | None | `{ payload: string, qrDataUrl: string, expiresAt: number, expiresAtMs: number }` | Mints a single-use pairing token (≥128 bits, 2-minute TTL, memory-only) and returns the encoded pairing payload plus a rendered QR. `expiresAtMs` provides standardized Unix epoch milliseconds. The token MUST be marked consumed before any approval is sent. |
| `approve_pairing` | `decision: "Approve" \| "Reject"` | `void` | Answers the host pairing prompt modal when a phone completes the Noise handshake after scanning the QR code. On "Approve", the peer is saved to `paired_devices`. |
| `list_paired_devices` | None | `Array<PairedDeviceDto>` | Returns the host's `paired_devices` rows (device id, display name, role, paired-at, last-seen-at, address hints) from Turso DB. |
| `revoke_device` | `deviceId: string` | `void` | Permanently removes the pairing: deletes the row from Turso DB and closes any open link from that device. The device can never connect again. |
| `disconnect_device` | `deviceId: string` | `void` | Ends the current link with reason `host_disconnected` and pauses the session. **Keeps** the pairing in Turso DB, so the device may reconnect later. Distinct from `revoke_device`. |

**Controller commands**

| Command | Arguments | Return Shape | Behavioral Contract |
| :--- | :--- | :--- | :--- |
| `pair_device` | `address: string, token: string, hostDeviceId: string, hostPublicKey: string` | `void` | Triggered by QR Scanner during first-time pairing. Connects to host, sends `PairRequest`, awaits host user authorization, saves host to `paired_devices` upon `PairApproved`, and cleanly closes socket to transition into `Paired`. Emits `remote_state_changed`. |
| `connect_host` | `deviceId?: string, address?: string` | `void` | Triggered by Rocket Button 🚀 to dial a previously paired host (Tier 2 connection). Connects socket, executes Noise session handshake, and attaches audio/control streaming. Emits `remote_state_changed`. |
| `disconnect_host` | None | `void` | Triggered by Rocket Button 🚀 to send an intentional `Disconnect`. The host pauses the session and keeps it; both sides return to `Paired`. |
| `get_link_state` | None | `RemoteStateDto` | Returns the current `RemoteLinkState` plus the paired/connected peer identity. Exists so the controller's frontend can hydrate its initial render; the controller auto-reconnects, so its state can already be non-idle before the UI mounts. |
| `get_command_routing` | None | `Record<string, CommandClass>` | Returns the static command-routing table: the classification of every IPC command and every `update_setting` domain/key as `Remote`, `Local`, `Split`, or `Denied`. The controller's frontend consults it to decide whether an action travels over the link or is handled locally. |
| `remote_call` | `command: string`, `args?: Record<string, unknown>` | `unknown` | The carrier. Sends a `Req` over the link and resolves with the host's `Res` payload or rejects with the host's `Err` code and message. Only `Remote` and `Split` commands are dispatchable; `Local` and `Denied` are rejected before a request is sent. |

**Shared types**

| Type | Shape | Description |
| :--- | :--- | :--- |
| `RemoteStateDto` | `{ link: string, failure?: string, failureKind?: string, deviceId?: string, displayName?: string }` | The canonical remote link state. `link` is one of `Disabled`, `Unpaired`, `Paired`, `Connecting`, `Connected`, `Reconnecting`, `Failed`. `failure` and `failureKind` (`"timeout"` \| `"unreachable"` \| `"rejected_by_host"` \| `"invalid_token"` \| `"version_mismatch"` \| `"unknown"`) are present only when `link === "Failed"`. When `link === "Paired"` or `link === "Connected"`, `deviceId` and `displayName` identify the peer. When `link === "Unpaired"`, peer fields are null. |
| `PairingStateDto` | `{ state: string, deviceId?: string, displayName?: string, expiresAtMs?: number, failureReason?: string }` | The ephemeral pairing state. `state` is one of `Idle`, `AwaitingApproval`, `Approved`, `Denied`. Drives setup modals (`<AuthorizeDeviceModal>` and `<QrScannerModal>`). |
| `PairedDeviceDto` | `{ deviceId: string, displayName: string, role: string, pairedAt: number, lastSeenAt?: number, hints: Array<unknown> }` | A row of `paired_devices`. |
| `CommandClass` | `"Remote" \| "Local" \| "Split" \| "Denied"` | The routing classification of a command or settings key. |

---

## 5. Backend-to-Frontend Events

All backend events broadcast over the IPC bridge carry the following contracts:

| Event Name | Payload Shape | Description |
| :--- | :--- | :--- |
| `state_changed` | `{ owner, state, turnId, activity? }` | Primary state machine event (`Idle`, `Ready`, `Listening`, `Thinking`, `Speaking`, `Paused`, `Error`, `Sleeping`, `Working`, `AwaitingInput`). |
| `tool_activity` | `ToolActivityPayload` (`camelCase`) | Granular step-group and tool execution events (`step_group_started`, `call_started`, `call_finished`, `question_prompted`, `question_resolved`). `artifact_ready` is removed under ZBC disk-only artifacts. |
| `transcript_partial` | `{ turnId, text, owner? }` | Real-time streaming subtitle updates. |
| `transcript_final` | `{ turnId, text, owner? }` | Finalized STT transcript. |
| `llm_token` | `{ turnId, token }` | High-frequency assistant generation token stream. |
| `model_progress` | `{ modelId, step, progress, bytesDownloaded, totalBytes, error? }` | Model download/unpacking progress. |
| `telemetry` | `{ energy, vadProb, low, mid, high }` | 60Hz audio frequency visualizer data. |
| `system_stats` | `{ systemCpu, systemRamPct, voxCpu, voxRamMb, threads }` | Rolling 1-second system resource usage. |
| `notification_created` | `NotificationRecord` | Fired when an actionable notification is issued. |
| `notification_updated` | `NotificationRecord` | Fired when notification status or resolution updates. |
| `personal_memory_updated`| `PersonalMemoryRecord` | Fired when personal memory is modified, consolidated, or regenerated. |
| `turn_metrics` | `{ turnId, ttftMs, ttfaMs, totalVoiceLatencyMs, contextTokensUsed, contextWindow }` | Milestone latencies and token usage for assistant turns. |
| `sessions_changed` | `void` | Signals asynchronous session updates (e.g. title auto-generation). |
| `settings_updated` | `void` | Signals settings hot-reload completion. |
| `show_halo` | `void` | Discrete verb instructing the Halo HUD window to reveal itself (cancels any active fade; never hides). |
| `hide_halo` | `void` | Discrete verb instructing the Halo pill surface (webview or GNOME Shell extension) to dismiss itself immediately. |
| `dictation_feedback` | `{ phase, level?, tailText?, terminal? }` | Canonical dictation lifecycle feedback pushed to the GUI pill only. `phase` is `Listening`, `Speaking`, `Finalizing`, or `Idle`. `telemetry` (`{ energy, low, mid, high }`) drives the collapsed seven-bar waveform continuously, while `tailText` carries the untruncated live partial for the expanded streaming view and `terminal` flashes a brief receipt or error. |
| `remote_state_changed` | `{ link: string, failure?: string, failureKind?: string, deviceId?: string, displayName?: string }` | The canonical remote link state changed. Emitted on every transition, on both the host and the controller. The single source of truth for remote pairing and transport state. When `link` is `Paired` or `Connected`, carries peer identity; when `Unpaired`, peer fields are null. |
| `remote_pairing_state_changed` | `PairingStateDto` | Ephemeral pairing workflow state changed (`Idle`, `AwaitingApproval`, `Approved`, `Denied`). Drives setup and authorization modals on Host and Controller. Carries `deviceId`, `displayName`, and `expiresAtMs` when `AwaitingApproval`. |

### 5.1 The `activity` Envelope Contract
When `state_changed` has `state === "Working"`, it MUST include an `activity` envelope:
- `kind`: Closed discriminator (`"tool"` or `"compaction"`).
- `name`: Operation identifier (e.g., tool name `'web_search'` or `'compaction'`).
- `callId`: Originating model tool invocation ID (present only when `kind === "tool"`).

*Invariants:*
- `activity` is present if and only if `state === "Working"`.
- Dictation state transitions NEVER enter `Working` and NEVER carry an `activity` envelope.
- Consumers MUST NOT branch on `name` alone; unknown names MUST fall back gracefully to the `kind` handler.

---

## 6. Architectural Decisions & Alternatives

| Decision | Choice | Rationale | Rejected Alternative |
| :--- | :--- | :--- | :--- |
| **Transport Boundary** | Transport-agnostic `CommandGateway` + `CoreEventBus` in `vox-core` (wrapped by Tauri IPC, `vox.sock`, Remote Control, future Cloud/MCP) | Keeps command logic in one place across GUI, headless CLI, and future API/MCP transports without duplicating handlers. | Keeping command logic inside `app/src-tauri/src/ipc/` (forced CLI and Remote gateways to depend on `AppHandle` or duplicate logic). |
| **Memory IPC Format** | Rendered Markdown on Wire, Canonical JSON in DB | Keeps the frontend editor simple while maintaining structured semantic blocks in the database. | Transmitting raw JSON trees to frontend (forces complex AST manipulation into UI components). |
| **Batch Revision Resolution** | Atomic batch array in single IPC call | Eliminates race conditions and reduces N IPC roundtrips when reviewing suggestions. | Single-item resolution endpoints (causes multi-turn UI lag and partial commit states). |
| **Activity Envelope Polymorphism** | Generic `{ kind, name, callId }` structure | Uniformly represents non-terminal operations (tool executions and harness compactions) without schema bloat. | Separate top-level fields for every potential operation type. |
| **Remote State Delivery** | One `remote_state_changed` event, plus a controller-only `get_remote_link_state` read | The backend owns state and pushes it. The read command exists solely because the controller auto-reconnects and its state can predate the UI mount; the host never needs it because a freshly booted host cannot have a controller attached. | Polling. A separate connected/disconnected event pair, which would force the frontend to rebuild a state machine from two edges. |
| **Remote Dispatch Surface** | A single `remote_call` command carrying `(command, args)` | One carrier keeps the controller's transport layer small and keeps the wire protocol independent of the IPC surface. The routing table is fetched, not hard-coded in the frontend. | A bespoke IPC command per remote action. |

---

## 7. Verification Criteria

- **IPC Parameter Deserialization**: Automated tests verify that camelCase parameters sent from TypeScript map to backend arguments without missing fields.
- **Error Mapping Conformity**: Unit tests confirm that invalid arguments, missing records, and concurrency conflicts return the exact expected error categories (`InvalidArgument`, `NotFound`, `Conflict`).
- **Activity Envelope Delivery**: Triggering an agentic tool call verifies that `state_changed` emits with `state: "Working"` and a populated `activity` object, clearing it upon transition to `Speaking`.
- **Coalesced Settings Restart**: Simultaneously mutating two settings classified as `Restart` verifies that exactly one engine restart cycle executes.
- **Optimistic Memory Conflict**: Submitting `save_personal_memory` with an outdated `expectedVersion` returns `Conflict` without modifying persistent records.
- **Voice Preview Cancellation**: Issuing a second `synthesize_voice_preview` before the first completes verifies immediate cancellation of the previous synthesis worker via `AbortHandle`.
- **Remote Routing Completeness**: A static test enumerates every registered IPC command and every `update_setting` domain/key, and fails if any is missing from the routing table returned by `get_command_routing`. The `model_parameters` pseudo-domain is included.
- **Remote Guard Scope**: While a controller is attached, every command not in the `remote-control-spec.md` §8.2.1 permitted list is rejected for a desktop-origin call and accepted for a controller-origin call. Every command in the permitted list — every read, the appearance domain, and the remote-control administration commands — remains callable from the desktop.
- **Remote State Delivery**: A `remote_state_changed` event is emitted on every remote link state transition, and `get_remote_link_state` returns the controller's current value. The host exposes no equivalent read command.
- **Revocation vs. Host Disconnect**: After `remote_revoke_device` the row is gone and a reconnect is refused terminally; after `remote_disconnect_device` the row survives and a reconnect succeeds.