# Dictation Subsystem & Output Architecture Specification

## 1. Intent & Scope

### 1.1 Lane

Subsystem & Platform Interface Specification. This document specifies the audio capture, low-latency STT pipeline bypass, platform virtual keyboard injection, output routing, and clipboard safety contracts for the Dictation subsystem.

### 1.2 Purpose

Dictation serves as an ambient, operating-system-level speech-to-text utility. It transcribes user speech with sub-200ms processing latency and injects text directly into active desktop applications without invoking LLM reasoning or TTS speech synthesis.

### 1.3 Out of Scope

- Global session ownership and assistant track gating (governed by `ownership-spec.md`).
- Notification toast visual formatting and priority ranking (governed by `notifications-spec.md`).
- Deep neural speech refinement models and cursor-anchored overlay UI (reserved for post-v1 releases).

---

## 2. User Stories

| ID                   | Story                                                                                                                                                                                                                                                                                     |
| :------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **US-DICT-01** | As a user dictating into an active text editor, I want my spoken words typed directly at my cursor position upon releasing the hotkey, so that speech typing is seamless.                                                                                                                 |
| **US-DICT-02** | As a user with existing text on my system clipboard, I want simulated paste to preserve my clipboard content, so that pasting dictation does not destroy my copied data.                                                                                                                  |
| **US-DICT-03** | As a user on a security-restricted Wayland desktop where synthetic keystrokes are blocked, I want the transcript copied to my clipboard with a notification, so that my speech is never lost.                                                                                             |
| **US-DICT-04** | As a user speaking intermittently, I want each pause-separated utterance to finalize and insert while my dictation session stays open, ending only when I press the key again or no speech occurs for the session idle timeout, so that thinking pauses do not force repeated keypresses. |
| **US-DICT-05** | As a user who accidentally pasted over text, I want to retrieve or re-copy my last dictation transcript via a quick command, so that I can recover what I said.                                                                                                                           |
| **US-DICT-06** | As a Push-To-Talk user stepping away from my desk, I want the 5-minute idle timeout to both close any open session and unload idle STT weights and microphone capture, so that memory and microphone hardware are reclaimed automatically without extra configuration knobs.              |
| **US-DICT-07** | As a user dictating across multiple utterances in one session, I want my live Halo pill and OS notification card to stay coherent across every trigger source (toggle hotkey, hold hotkey, or HUD mic button) without wiping prior utterances or hiding an active HUD.                    |

---

## 3. Behavior Rules & Lifecycle Invariants

### 3.1 Pipeline Bypass & Latency Budget

- **RULE-DICT-01 (Zero Cognitive Overhead)**: When the dictation track is active, the event router MUST route audio and transcription events directly to the dictation handler, completely bypassing LLM prompt construction, token generation, and TTS audio synthesis.
- **RULE-DICT-02 (State-Driven Readiness)**: Subsystem readiness MUST be determined strictly by the dictation interaction state (`Ready` vs `Idle`), NEVER by reading raw disk configuration files.

### 3.2 Interaction Modes & Single-Writer Session Lifecycle

- **RULE-DICT-03 (Push-To-Talk Session & Utterance Lifecycle)**: Under Push-To-Talk mode, two timing settings govern cadence: `dictation.silence_auto_stop_ms` (default `1200` ms, `0` disables) for **utterance** boundaries, and `dictation.session_idle_timeout_secs` (default `300` s / 5 minutes, `0` disables) for **session** idle termination and STT resource unload. One activation opens a dictation **session** (identified by the session `turn_id`); speech inside it finalizes per **utterance** (identified by `utterance_id`):
  1. The initial activation (hotkey press/toggle or IPC `ptt_start`) MUST boot the audio/STT engine lazily if offline, transition dictation state to `Listening`, open a router-owned session with a fresh `turn_id` and `utterance_id`, arm the single cancellable session idle timer, and emit the session feedback start (`ShowHalo` + replaceable `Listening` card).
  2. When speech has commenced and no further speech frames are detected for `silence_auto_stop_ms`, VAD MUST emit `SpeechEnd { owner: Dictation }`. The router MUST finalize only that utterance via `StopWindowValidation` (`Listening` $\to$ `Thinking` through STT inference and output routing) while keeping the session open (`closing = false`).
  3. Dictation MUST remain in `Thinking` until `DictationOutputComplete { turn_id }` arrives after output routing completes (including clipboard safety windows or initial `uinput` device registration), ensuring overlapping hotkey presses are gated cleanly (`ownership-spec.md RULE-OWN-08`). Upon `DictationOutputComplete` with `closing == false`, the router MUST allocate a fresh `utterance_id`, re-arm VAD for the same session `turn_id`, and transition `Thinking` $\to$ `Listening`.
  4. The session MUST close (`Ready`, or `Idle` if `dictation.enabled` was turned off during the session) on the earliest of:
     - Explicit user end (`PttStop` on hold release / IPC stop, or second `PttToggle`);
     - Explicit cancellation (`PttCancel` / Escape / hiding Halo);
     - Assistant takeover (`SessionStart`); or
     - Rolling `dictation.session_idle_timeout_secs` elapsed since the last speech activity (`DictationIdleTimeout { turn_id }`).
     When a close trigger arrives during `Listening`, the router cancels (`PttCancel` / `SessionStart`) or finalizes any pending speech (`PttStop` / `DictationIdleTimeout`) and closes to `Ready` (or `Idle` if disabled). When a close trigger arrives during `Thinking`, the router MUST mark the session closing so `DictationOutputComplete` lands at `Ready` (or `Idle` if disabled) without re-arming VAD. `DictationIdleTimeout` on an empty window MUST close silently without emitting a `"No Speech Detected"` warning, and stale timers whose `turn_id` does not match the active session MUST be ignored.
  5. `Passive` mode is unaffected: continuous VAD segmentation already finalizes per utterance continuously; session open/close semantics apply only to Push-To-Talk activations. If `dictation.enabled` is toggled `false` in settings while no session is open, settings dispatch transitions `Ready` $\to$ `Idle` directly; if a session is open, it runs out and lands in `Idle` at close, preventing any future session.
- **RULE-DICT-04 (Unified Lazy Resource Allocation & 5-Minute Idle Unload)**: Under Push-To-Talk mode, speech-to-text inference weights and audio capture resources MUST be loaded lazily on initial PTT activation and governed by the single `dictation.session_idle_timeout_secs` setting (default `300` s / 5 minutes; reload policy: `Hot`; `0` disables):
  1. When an active PTT session ends due to `session_idle_timeout_secs` while the Assistant track is inactive (`Idle` or `Sleeping`), idle STT weights and audio capture resources MUST be unloaded immediately upon returning to `Ready`.
  2. When a PTT session ends manually while the Assistant track is inactive (`Idle` or `Sleeping`), STT and capture remain warm for instant re-activation until `session_idle_timeout_secs` elapses with total inactivity in standby (`Ready`), at which point idle STT weights and audio capture resources MUST be unloaded.
  3. Unloading idle STT/capture MUST keep Dictation state in `Ready`, preserve Assistant `Sleeping` state (if `Sleeping`), and keep `HotkeyDriver` and `vox.sock` armed. Subsequent PTT activation or Assistant `ResumeSession` / `TextInput` auto-resume MUST re-boot the audio/STT engine transparently.
- **RULE-DICT-04A (Single-Writer Router Authority & Non-Blocking Channel Handles)**:
  1. The central event router MUST be the sole writer of Dictation `InteractionState` during active sessions and router-private session state (`turn_id`, `utterance_id`, `closing`, single cancellable `idle_timer`). Shared pipeline atomics MUST NOT expose shadow or event-memory booleans (`session_open`, `end_pending`, `ended_by_idle`) or cross-thread activity clocks.
  2. Dictation reuses existing `VoxEvent`s (`PttStart`, `PttStop`, `PttCancel`, `SpeechEnd`, `SessionStart`) plus exactly three new events: `PttToggle { owner }`, `DictationOutputComplete { turn_id }`, and `DictationIdleTimeout { turn_id }`. Hotkey listeners MUST NOT resolve toggles or mutate dictation state outside the router thread.
  3. The router MUST access non-blocking channel handles (`vad_tx`, `stt_tx`) directly without calling `try_lock` on an async engine mutex. VAD `StartWindowValidation` receives explicit `(turn_id, utterance_id)`, and STT partial callbacks carry the utterance's own `InteractionOwner` rather than reading global `owner` state.

### 3.3 Output Routing & Clipboard Safety

- **RULE-DICT-05 (Destinations & Feedback Separation)**: Dictation output MUST be dispatched to exactly one configured delivery destination: `Paste`, `Clipboard`, or `Stdout`.
  - `Stdout` is strictly an ephemeral CLI runtime override (`--output stdout`) and MUST NOT be persisted to `settings.jsonc`.
  - Legacy persisted value `tray` MUST migrate to `Paste` on settings load and MUST never be written back. (Pre-amendment `Tray` was a delivery destination; it is now a feedback surface, below.)
  - User feedback (lifecycle notifications, live partial preview, Halo HUD pill) is a feedback surface orthogonal to delivery: it MUST be driven by router state transitions in every destination and trigger mode (toggle hotkey, hold hotkey, IPC/HUD mic button) and MUST NOT itself receive the transcript as its destination.
  - Lifecycle OS notification cards MUST be serialized by a runtime-owned FIFO feedback actor (`DictationFeedbackActor`) owning the resident notification ID and partial change gate locally — zero global static mutexes or generation counters.
- **RULE-DICT-06 (Clipboard Preservation Contract)**: When using `Paste` output mode:
  1. The system MUST back up existing clipboard text before writing the transcript.
  2. The system MUST dispatch the synthetic paste keystroke (`Ctrl+V` or `Cmd+V`).
  3. On successful keystroke simulation, the system MUST wait 350ms before restoring original clipboard contents.
  4. On simulation failure or on Wayland compositors that swallow synthetic input, the system MUST NOT restore the clipboard. It MUST retain the transcript on the clipboard for 30 seconds and emit a user notification instructing manual paste (`Ctrl+V`).
- **RULE-DICT-07 (Transcript Recovery Cache)**: The system MUST maintain the finalized transcript of the most recent dictation turn in memory. The user MUST be able to query or re-copy this transcript via IPC.

---

## 4. End-to-End Pipeline & Clipboard Safety Architecture

### 4.1 End-to-End Dictation Pipeline Flow

```mermaid
flowchart TD
    HK(["PttStart / PttToggle / ptt_start"]) --> Gating{"Dictation Ready & Assistant Idle/Paused/Sleeping & Remote Off?"}
    Gating -- "No" --> Reject(["Gating Rejection Toast"])
    Gating -- Yes --> Open["Router opens Session (turn_id, utterance_id=1, closing=false)<br/>Emit ShowHalo + Listening Card"]
    Open --> Capture["Listening: Capture Audio Frames via Lock-Free Gate"]
  
    Capture --> StopCond{"SpeechEnd (1.2s) / PttStop / PttToggle / DictationIdleTimeout?"}
    StopCond -- No --> Capture
    StopCond -- "Triggered" --> Win["Sync-Channel VAD StopWindowValidation"]
    Win -- "Empty & DictationIdleTimeout" --> End(["Router closes Session -> Ready/Idle (Silent)"])
    Win -- "Empty & PttStop/PttToggle" --> WarnEmpty["Emit No Speech Detected"] --> End
    Win -- "Speech Present" --> STT["Thinking: STT Inference Engine < 200ms Bypass"]
  
    STT --> Trans["Finalized Utterance Transcript"]
    Trans --> Cache["Store in Memory Recovery Cache"]
    Trans --> Route{"Configured Output Mode?"}
  
    Route -- Stdout --> StdOut["Write transcript line to stdout (CLI mode)"]
    Route -- Clipboard --> ClipOnly["Copy to System Clipboard + 3s Toast"]
    Route -- Paste --> PasteFlow["Paste Output Pipeline"]
  
    PasteFlow --> Backup["Backup Active System Clipboard"]
    Backup --> Inject{"Simulate Paste Keystroke"}
  
    Inject -- Success --> Wait350["Wait 350ms Application Ingestion Delay"]
    Wait350 --> Restore["Restore Original Clipboard Payload"]
  
    Inject -- "Wayland Block / Fail" --> Keeper["Retain Transcript on Clipboard for 30s"]
    Keeper --> WarnToast["Emit Notification: Manual Ctrl+V Required"]
  
    Restore --> OutDone["DictationOutputComplete -> Router"]
    ClipOnly --> OutDone
    StdOut --> OutDone
    WarnToast --> OutDone
    OutDone --> Cont{"Session closing == false?"}
    Cont -- "Yes (same turn_id, next utterance_id)" --> Capture
    Cont -- "No (PttStop / PttToggle / Idle / Takeover)" --> End
    End -. "5m idle while Ready & Assistant Idle/Sleeping" .-> Unload(["Unload STT + Capture Hardware (stays Ready)"])
```

### 4.2 Clipboard Safety State Machine

```mermaid
stateDiagram-v2
    [*] --> Idle: No Active Dictation
    Idle --> BackingUp: Output Mode = Paste & STT Complete
    BackingUp --> Injecting: Previous Clipboard Saved
  
    Injecting --> AwaitingIngestion: Keystroke Dispatched (Ctrl+V / Cmd+V)
    Injecting --> RetainingFallback: Injection Failed / Wayland Drop
  
    state AwaitingIngestion {
        [*] --> IngestionTimer: Start 350ms Guard Timer
        IngestionTimer --> ReadyToRestore: 350ms Elapsed
    }
  
    ReadyToRestore --> Restoring: Write Saved Content
    Restoring --> Idle: Original Clipboard Restored
  
    state RetainingFallback {
        [*] --> KeeperThread: Spawn 30s Retention Timer
        KeeperThread --> ShowToast: Emit "Clipboard Retained — press Ctrl+V"
        ShowToast --> FallbackDone: 30s Elapsed / Next Dictation
    }
  
    FallbackDone --> Idle: Reset State
```

### 4.3 Platform Virtual Input Injection Matrix

| Platform                | Injection Mechanism                                                                                                                                                                     | Simulated Keystroke     | Fallback Tier                  |
| :---------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :---------------------- | :----------------------------- |
| **Linux Wayland** | Clipboard+Ctrl+V via AT-SPI bus where the compositor exposes a data-control clipboard; direct typing via `/dev/uinput` virtual keyboard on GNOME/Mutter (auto-detected, RULE-DICT-08) | `Ctrl+V` / typed text | Clipboard retention with toast |
| **Linux X11**     | Direct X11 keyboard event simulation                                                                                                                                                    | `Ctrl+V`              | Clipboard retention with toast |
| **macOS**         | Native Accessibility Event simulation (`CGEvent`)                                                                                                                                     | `Cmd+V`               | Clipboard retention with toast |
| **Windows**       | Win32 Synthetic Input (`SendInput`)                                                                                                                                                   | `Ctrl+V`              | Clipboard retention with toast |

### 4.4 Wayland Input Loader Contract

- **RULE-DICT-08 (Auto-Detected Paste Transport)**: On Linux Wayland the paste transport MUST be selected automatically per process from session evidence (session type, desktop/compositor identity, clipboard-backend reality), never from user configuration:
  1. Compositors exposing a data-control clipboard (wlroots-family, KDE): clipboard write + synthetic `Ctrl+V` through the AT-SPI bus loader.
  2. GNOME/Mutter (no data-control clipboard, AT-SPI fake keys do not reach Wayland-native clients): direct typing through a persistent `/dev/uinput` virtual keyboard. The device is created lazily on first use, registered with a settle delay, and reused for the process lifetime; creation failure is retried on the next paste.
  3. Typing MUST preflight the whole utterance against the US-layout key map before emitting any event; unmappable characters fail the transport with zero partial output.
  4. Permission denial on `/dev/uinput` MUST degrade to clipboard retention with a notification naming the one-time setup (`sudo usermod -aG input $USER`, re-login). Success MUST NOT be claimed for events merely dispatched to a bus; only the transport's own completion reports success.
     Under Wayland desktop compositors that block synthetic keystrokes for focused non-X11 clients, execution cleanly downgrades to Clipboard retention with immediate user notification (RULE-DICT-06.4).

---

## 5. Output Modes

### 5.1 Mode 1: Simulated Paste (`Paste`)

Directly inputs text into the current focused window. Follows the Clipboard Safety Contract (RULE-DICT-06).

### 5.2 Mode 2: System Clipboard Only (`Clipboard`)

Copies the transcript to the system clipboard without generating synthetic keystrokes. Retains the clipboard payload for 30 seconds. Emits an ephemeral receipt toast.

### 5.3 Feedback Surface (not a destination)

Session state feedback is always-on and orthogonal to delivery (RULE-DICT-05):

- **GUI shell (Halo HUD)**: floating HUD pill (top-center, minimal) showing Listening/Thinking/Pasted state, a level waveform only until the first word arrives, then streaming transcript text (newest words in the primary accent, settling to plain ink; auto-scrolling; copy action; recent-transcript navigation). Buffered in an in-memory ring buffer (up to 15 utterances); wiped on exit.
  - **Discrete Visibility Verbs**: Session activation dispatches `HaloWindowAction::Show` which emits `ShowHalo` (`show_halo`), NEVER `ToggleHalo`. An already-visible or fading Halo HUD MUST remain open and cancel its fade when a session starts or re-arms. Discrete `ShowHalo` / `HideHalo` events govern both automatic session reveals and explicit tray menu visibility changes.
  - **Session Text Continuity**: Halo clears accumulated session text ONLY when `turn_id` changes (new dictation session), preserving prior utterances across `Listening` $\to$ `Thinking` $\to$ `Listening` re-arms within the same session.
- **CLI & Desktop OS Card**: OS-native notifications (Linux `notify-send` with `--print-id`/`--replace-id` single morphing card, macOS `osascript`, Windows toast) showing the same state sequence plus the live partial preview, alongside stderr lines, driven by the runtime-owned FIFO `DictationFeedbackActor` (subprocess calls execute off the audio/STT/router hot paths with child reaping). A native tray icon for `vox serve` is Layer 3 (`cli-spec.md` v2.0); it is a presence/menu surface, not this feedback card.

### 5.4 Mode 3: Standard Output (`Stdout` — Ephemeral CLI Override)

Writes the finalized transcript line directly to `stdout` for headless CLI sessions and shell pipelines (`cli-spec.md RULE-CLI-02`). Available strictly via ephemeral CLI `--output stdout` (never persisted to `settings.jsonc`). Does not inject keystrokes or alter system clipboard contents.

---

## 6. Architectural Decisions & Alternatives

| Decision                                             | Choice                                                                                                                                                            | Rationale                                                                                                                                  | Rejected Alternative                                                                                                                    |
| :--------------------------------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------- |
| **Pipeline Bypass**                            | Zero-latency event fast-path                                                                                                                                      | Eliminates 1–3s LLM reasoning and TTS audio synthesis delays for pure transcription tasks.                                                | Routing dictation through a simplified LLM prompt (unacceptable latency and high resource usage).                                       |
| **Wayland Input Injection**                    | Auto-detected transport (RULE-DICT-08): AT-SPI clipboard keystroke where data-control exists; persistent `/dev/uinput` typing on GNOME/Mutter                   | AT-SPI fake keys proven not to reach Wayland-native clients on Mutter (HITL evidence); uinput is the only kernel-level route under Mutter. | AT-SPI-only injection (silent no-op on Wayland-native apps) or `wtype` (Mutter lacks `zwp_virtual_keyboard_v1`).                    |
| **Clipboard Safety Window**                    | 350ms delay with fallback keeper thread                                                                                                                           | Gives target desktop apps sufficient time to ingest the paste event before clipboard text is restored.                                     | Instant clipboard restoration (causes race condition where original text is pasted instead of the transcript).                          |
| **Silence Auto-Stop**                          | 1200ms per-utterance silence finalizes the utterance; the session continues                                                                                       | Thinking pauses insert chunk-by-chunk without ending the session.                                                                          | Ending the whole turn at the first pause (forces repeated keypresses mid-thought).                                                      |
| **Single-Writer Router & Minimal 3-Event Surface** | All dictation state, `closing` latch, and single idle timer live strictly inside `vox-router`; reuses `PttStart`/`PttStop`/`PttCancel`/`SpeechEnd`/`SessionStart` + 3 new events (`PttToggle`, `DictationOutputComplete`, `DictationIdleTimeout`) | Eliminates 6-writer TOCTOU races, 4 shadow atomics, and `engine.try_lock()` drops without bloating `VoxEvent`. | Shared `AtomicBool` flags (`session_open`, `end_pending`, `ended_by_idle`) mutated across hotkey, IPC, and spawned tokio tasks. |
| **Unified 5m Idle Constant**                   | One `dictation.session_idle_timeout_secs` (300s) governs both open-session expiry and idle STT/capture unload                                                   | Removes duplicate configuration knobs and guarantees STT RAM + mic LED reclaim after 5m inactivity.                                        | Separate `idle_unload_secs` setting alongside `session_idle_timeout_secs`.                                                          |
| **FIFO Feedback Actor**                        | Runtime-owned sequential `DictationFeedbackActor` manages one replaceable OS card ID per runtime                                                                | Eliminates process-global `static Mutex`, `generation` hacks, and out-of-order `Listening`/`Pasted` overwrites.                    | Fire-and-forget `tokio::spawn` card updates racing on a global static mutex.                                                          |
| **Discrete Halo Verbs**                        | `ShowHalo` / `HideHalo` discrete IPC events + `turn_id`-keyed HUD reset                                                                                     | Prevents hotkey presses from accidentally toggling Halo closed and preserves multi-utterance text in the pill.                             | Overloading `ToggleHalo` on session start and wiping HUD text on every `Listening` transition.                                      |

---

## 7. Verification Criteria

- **Bypass Latency Verification**: Benchmarks confirm that from speech boundary detection to transcript delivery, total processing latency is $<200\text{ ms}$ with 0 LLM tokens generated and 0 audio samples synthesized.
- **Clipboard Restoration Check**: Copy `"Original Clip"` to clipboard. Dictate `"Test speech"` in `Paste` mode. Verify that `"Test speech"` is pasted and clipboard contents revert to `"Original Clip"` after 350ms.
- **Wayland Fallback Verification**: In an environment where synthetic input is blocked, trigger dictation. Verify that the transcript remains on the clipboard and an explanatory notification is displayed.
- **Silence Auto-Stop Test**: In PTT mode, trigger speech capture, speak for 2 seconds, and remain silent. Verify that after `silence_auto_stop_ms` (1200ms) of silence, the utterance finalizes and inserts while the session remains in `Listening` with the same `turn_id` and an incremented `utterance_id` streamed to STT.
- **Thinking-Time Close & Takeover Test**: Trigger toggle-off, hold-release, or Assistant `SessionStart` while Dictation is in `Thinking` (either during STT or during output routing). Verify the in-flight utterance finishes cleanly and transitions to `Ready` without re-arming VAD or emitting a late partial under the wrong owner.
- **Unified 5m Session End & Idle Unload Test**: (a) Open a session, speak, then remain silent with mocked/short `session_idle_timeout_secs`; verify the session closes silently at deadline (no `"No Speech Detected"` card) and unloads STT/capture when Assistant is `Idle` or `Sleeping`. (b) End a session manually and remain idle for `session_idle_timeout_secs`; verify STT/capture unloads while `dictation_state` remains `Ready` (preserving Assistant `Sleeping` if `Sleeping`) and the next hotkey press re-boots transparently.
- **Non-Blocking Engine Lock Test**: Hold the async engine bundle lock (`state.engine.lock().await`) while issuing `PttStop`; verify `vox-router` reads `SyncEngineChannels` directly and does not drop the utterance.
- **Feedback Ordering & Halo Continuity Test**: Run multi-utterance dictation across two concurrent `VoxRuntime` instances or across toggle/hold/IPC triggers; verify strict FIFO card ordering (`Listening` $\to$ `Transcribing` $\to$ terminal $\to$ `Listening`) with zero static state leakage, `ShowHalo` never hiding an already-visible Halo, and Halo retaining utterance 1 when utterance 2 begins under the same `turn_id`.
- **Transcript Cache Retrieval**: Dictate a sentence. Invoke the recovery command and verify that the exact transcript string is returned from memory.
