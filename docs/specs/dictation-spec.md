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

| ID | Story |
| :--- | :--- |
| **US-DICT-01** | As a user dictating into an active text editor, I want my spoken words typed directly at my cursor position upon releasing the hotkey, so that speech typing is seamless. |
| **US-DICT-02** | As a user with existing text on my system clipboard, I want simulated paste to preserve my clipboard content, so that pasting dictation does not destroy my copied data. |
| **US-DICT-03** | As a user on a security-restricted Wayland desktop where synthetic keystrokes are blocked, I want the transcript copied to my clipboard with a notification, so that my speech is never lost. |
| **US-DICT-04** | As a user speaking intermittently, I want each pause-separated utterance to finalize and insert while my dictation session stays open, ending only when I press the key again or no speech occurs for the session idle timeout, so that thinking pauses do not force repeated keypresses. |
| **US-DICT-05** | As a user who accidentally pasted over text, I want to retrieve or re-copy my last dictation transcript via a quick command, so that I can recover what I said. |

---

## 3. Behavior Rules & Lifecycle Invariants

### 3.1 Pipeline Bypass & Latency Budget
- **RULE-DICT-01 (Zero Cognitive Overhead)**: When the dictation track is active, the event router MUST route audio and transcription events directly to the dictation handler, completely bypassing LLM prompt construction, token generation, and TTS audio synthesis.
- **RULE-DICT-02 (State-Driven Readiness)**: Subsystem readiness MUST be determined strictly by the dictation interaction state (`Ready` vs `Idle`), NEVER by reading raw disk configuration files.

### 3.2 Interaction Modes
- **RULE-DICT-03 (Push-To-Talk Session Lifecycle)**: Under Push-To-Talk mode, one hotkey activation opens a dictation **session** (the dictation `turn_id`); speech inside it is finalized per **utterance** (the pipeline `utterance_id`):
  1. The initial hotkey trigger MUST transition dictation state to `Listening` and begin speech capture for the session.
  2. When speech has commenced and no further speech frames are detected for `silence_auto_stop_ms` (default 1200ms), the system MUST finalize only the current utterance (transcription + output dispatch) and MUST return to `Listening` with the session still open for the next utterance.
  3. The session MUST end (finalizing any pending utterance, then returning to `Ready`) on the earliest of: a secondary hotkey trigger (toggle bindings) or hotkey release (hold-style bindings); or a rolling idle timeout — `dictation.session_idle_timeout_secs` (default 300s, `0` disables) elapsed since the last speech activity (utterance start or end), reset by every new speech segment. There is no total-duration cap.
  4. `Passive` mode is unaffected: segmentation already finalizes per utterance continuously; session start/end semantics apply only to Push-To-Talk activations.
- **RULE-DICT-04 (Lazy Resource Allocation & Idle Unload)**: Under Push-To-Talk mode, speech-to-text inference weights MUST be loaded on-demand on initial activation. Following `dictation.idle_unload_secs` (default `300`s / 5 minutes; reload policy: `Hot`; valid range: `0` to disable eviction or `30..=3600` seconds) of total inactivity while both Dictation and Assistant tracks are inactive (`Idle` or `Sleeping`), idle STT and audio capture resources MUST be evicted from memory to reclaim RAM while keeping `HotkeyDriver` and `vox.sock` armed.

### 3.3 Output Routing & Clipboard Safety
- **RULE-DICT-05 (Destinations & Feedback Separation)**: Dictation output MUST be dispatched to exactly one configured delivery destination: `Paste`, `Clipboard`, or `Stdout`.
  - `Stdout` is strictly an ephemeral CLI runtime override (`--output stdout`) and MUST NOT be persisted to `settings.jsonc`.
  - Legacy persisted value `tray` MUST migrate to `Paste` on settings load and MUST never be written back. (Pre-amendment `Tray` was a delivery destination; it is now a feedback surface, below.)
  - User feedback (lifecycle notifications, live partial preview, HUD pill) is a feedback surface orthogonal to delivery: it MUST be driven by session state in every destination mode and MUST NOT itself receive the transcript as its destination.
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
    HK([Hotkey Press]) --> Gating{"Dictation Active & Idle?"}
    Gating -- "No (Assistant Active)" --> Reject([Gating Rejection Toast])
    Gating -- Yes --> Capture["Capture Audio Frames via Lock-Free Gate (session open)"]
    
    Capture --> StopCond{"Utterance Silence (1200ms)?"}
    StopCond -- No --> Capture
    StopCond -- Yes --> STT["STT Inference Engine < 200ms Bypass"]
    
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
    
    Restore --> Cont{"Session continues?"}
    ClipOnly --> Cont
    StdOut --> Cont
    WarnToast --> Cont
    Cont -- "Yes (next utterance)" --> Capture
    Cont -- "No: toggle-off or rolling idle timeout" --> End(["Session end -> Ready"])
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

| Platform | Injection Mechanism | Simulated Keystroke | Fallback Tier |
| :--- | :--- | :--- | :--- |
| **Linux Wayland** | Clipboard+Ctrl+V via AT-SPI bus where the compositor exposes a data-control clipboard; direct typing via `/dev/uinput` virtual keyboard on GNOME/Mutter (auto-detected, RULE-DICT-08) | `Ctrl+V` / typed text | Clipboard retention with toast |
| **Linux X11** | Direct X11 keyboard event simulation | `Ctrl+V` | Clipboard retention with toast |
| **macOS** | Native Accessibility Event simulation (`CGEvent`) | `Cmd+V` | Clipboard retention with toast |
| **Windows** | Win32 Synthetic Input (`SendInput`) | `Ctrl+V` | Clipboard retention with toast |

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
- **GUI shell**: floating HUD pill (top-center, minimal) showing Listening/Thinking/Pasted state, a level waveform only until the first word arrives, then streaming transcript text (newest words in the primary accent, settling to plain ink; auto-scrolling; copy action; recent-transcript navigation). Buffered in an in-memory ring buffer (up to 15 utterances); wiped on exit.
- **CLI shell**: OS-native notifications (Linux `notify-send` with `--print-id`/`--replace-id` single morphing card, macOS `osascript`, Windows toast) showing the same state sequence plus the live partial preview, alongside stderr lines. A native tray icon for `vox serve` is Layer 3 (`cli-spec.md` v2.0); it is a presence/menu surface, not this feedback card.

### 5.4 Mode 3: Standard Output (`Stdout` — Ephemeral CLI Override)
Writes the finalized transcript line directly to `stdout` for headless CLI sessions and shell pipelines (`cli-spec.md RULE-CLI-02`). Available strictly via ephemeral CLI `--output stdout` (never persisted to `settings.jsonc`). Does not inject keystrokes or alter system clipboard contents.

---

## 6. Architectural Decisions & Alternatives

| Decision | Choice | Rationale | Rejected Alternative |
| :--- | :--- | :--- | :--- |
| **Pipeline Bypass** | Zero-latency event fast-path | Eliminates 1–3s LLM reasoning and TTS audio synthesis delays for pure transcription tasks. | Routing dictation through a simplified LLM prompt (unacceptable latency and high resource usage). |
| **Wayland Input Injection** | Auto-detected transport (RULE-DICT-08): AT-SPI clipboard keystroke where data-control exists; persistent `/dev/uinput` typing on GNOME/Mutter | AT-SPI fake keys proven not to reach Wayland-native clients on Mutter (HITL evidence); uinput is the only kernel-level route under Mutter. | AT-SPI-only injection (silent no-op on Wayland-native apps) or `wtype` (Mutter lacks `zwp_virtual_keyboard_v1`). |
| **Clipboard Safety Window** | 350ms delay with fallback keeper thread | Gives target desktop apps sufficient time to ingest the paste event before clipboard text is restored. | Instant clipboard restoration (causes race condition where original text is pasted instead of the transcript). |
| **Silence Auto-Stop** | 1200ms per-utterance silence finalizes the utterance; the session continues | Thinking pauses insert chunk-by-chunk without ending the session. | Ending the whole turn at the first pause (forces repeated keypresses mid-thought). |

---

## 7. Verification Criteria

- **Bypass Latency Verification**: Benchmarks confirm that from speech boundary detection to transcript delivery, total processing latency is $<200\text{ ms}$ with 0 LLM tokens generated and 0 audio samples synthesized.
- **Clipboard Restoration Check**: Copy `"Original Clip"` to clipboard. Dictate `"Test speech"` in `Paste` mode. Verify that `"Test speech"` is pasted and clipboard contents revert to `"Original Clip"` after 350ms.
- **Wayland Fallback Verification**: In an environment where synthetic input is blocked, trigger dictation. Verify that the transcript remains on the clipboard and an explanatory notification is displayed.
- **Silence Auto-Stop Test**: In PTT mode, trigger speech capture, speak for 2 seconds, and remain silent. Verify that after exactly 1200ms of silence, the utterance finalizes and inserts while the session remains in `Listening`.
- **Session Idle Timeout Test**: Open a session, speak, then remain silent with mocked/resettable time. Verify the session ends exactly at the rolling `session_idle_timeout_secs` after the last speech activity, and that intervening speech resets the deadline.
- **Transcript Cache Retrieval**: Dictate a sentence. Invoke the recovery command and verify that the exact transcript string is returned from memory.
