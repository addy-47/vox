# Vox System Architecture Specification

## 1. Intent & Scope

### 1.1 Lane
Top-Level System Topology & Workspace Boundary Specification. This document defines the crate ownership boundaries, the `VoxRuntime` facade, the host adapter ports, the `CommandGateway`, `HostMode` admission rules, and the specification ledger for Vox.

### 1.2 Purpose
Vox serves multiple execution surfaces—Desktop GUI, Android app, headless background server, CLI harness, future TUI, future Cloud API, and future MCP server—from a single pure-Rust runtime (`vox-core`). Decoupling the runtime from UI frameworks eliminates WebKitGTK RAM overhead in headless mode, enforces compile-time isolation, and keeps command logic in one place across every transport.

### 1.3 Out of Scope
- CLI subcommand syntax, flags, terminal styling, and `vox-trigger` protocol details (governed by `cli-spec.md`).
- Pipeline event state machine transitions and duplex audio laws (governed by `events-spec.md`).
- LLM turn sequencing, context compaction, and tool execution loops (governed by `harness-spec.md`).
- External ML/cloud sidecar binaries and their UDS/Named Pipe wire contracts (governed by `sidecar-spec.md`).
- On-disk tier layout and permissions (governed by `storage-spec.md`).

---

## 2. User Stories

| ID | Story |
| :--- | :--- |
| **US-ARCH-01** | As a user who only needs ambient dictation or background voice, I want to run Vox without launching Tauri or WebKitGTK, so that I avoid UI memory overhead and renderer instability. |
| **US-ARCH-02** | As a user running the headless server or GUI, I want to run text-only CLI commands (`vox run`, `vox status`, `vox session list`) concurrently without colliding on locks, sockets, or shared sidecars. |
| **US-ARCH-03** | As an Android and desktop maintainer, I want one core runtime crate that links in-process on mobile and runs standalone on desktop, so that core logic never forks across platforms. |
| **US-ARCH-04** | As a maintainer planning future Vox Cloud web APIs and MCP servers, I want all command logic centralized in one transport-agnostic gateway, so that new surfaces wrap existing handlers without duplicating business logic. |
| **US-ARCH-05** | As a user launching Vox twice by mistake, I want duplicate audio/hotkey hosts rejected deterministically, so that two processes never contend for the microphone or global shortcuts. |
| **US-ARCH-06** | As a backend engineer, I want to test the full core runtime against mock host ports without initializing Tauri or physical audio hardware. |

---

## 3. Workspace Topology & Crate Boundaries

```text
vox/
├── Cargo.toml                   # Workspace root
├── crates/
│   └── vox-core/                # Pure-Rust runtime library (Desktop + Android safe)
│       └── src/
│           ├── commands/        # Canonical CommandGateway + domain command handlers
│           ├── config/          # Settings, providers, agent prompts, reload policy
│           ├── core/            # VoxRuntime, CoreEventBus, Host ports, VoxEngine, state
│           ├── harness/         # Agent turn loop, stages, tools
│           ├── monitoring/      # Telemetry aggregator, profiler, snapshots
│           ├── persistence/     # Turso MVCC DB gateway & PersistenceWorker
│           ├── pipeline/        # Single-writer vox-router, Assistant & Dictation tracks
│           ├── services/        # Audio/AEC, VAD, STT, LLM, TTS, Memory, Notifications, Remote, Sidecar
│           ├── setup/           # Manifest, ModelManager, setup health checks
│           └── utils/           # Paths (HostPathsConfig), hardware, JSONC, logging, crash
├── cli/
│   ├── vox-cli/                 # Headless `vox` binary (clap v4 + anstyle + vox-core)
│   └── vox-trigger/             # Minimal zero-ML Wayland hotkey dispatcher (<15ms budget)
├── app/
│   └── src-tauri/               # Thin Tauri shell (`Vox` GUI + Android `vox_lib`)
│       └── src/
│           ├── adapters/        # Tauri implementations of EventSink, AlertSink, HotkeyDriver
│           ├── ipc/             # Thin #[tauri::command] wrappers delegating to vox-core::commands
│           ├── halo.rs          # Tauri system tray & halo HUD webview lifecycle
│           ├── window_*.rs      # Main & customizer Tauri webview setup
│           ├── wizard.rs        # Wizard webview setup (health check lives in vox-core)
│           └── lib.rs           # Tauri builder, plugin setup, and VoxRuntime bootstrap
└── sidecars/
    ├── vox-llm/                 # Local GGUF LLM sidecar
    ├── vox-tts-clone/           # Local Chatterbox voice cloning sidecar
    └── vox-tts-cloud/           # Cloud TTS (Google gRPC + Azure Entra) sidecar
```

### 3.1 Dependency Flow Invariant

```mermaid
flowchart TB
    subgraph Shells ["Entry / Transport Shells"]
        GUI["app/src-tauri (Tauri GUI / Android)"]
        CLI["cli/vox-cli (vox binary)"]
        TRIG["cli/vox-trigger (Wayland dispatch)"]
        FUTURE["Future: Vox Cloud API / Vox MCP"]
    end

    subgraph Core ["Core Runtime Crate (Zero UI / Zero CLI Parsing)"]
        RT["crates/vox-core<br/>VoxRuntime + CommandGateway + CoreEventBus"]
    end

    subgraph Workers ["External Sidecars & Storage"]
        SIDECARS["sidecars/: vox-llm, vox-tts-clone, vox-tts-cloud"]
        STORAGE["Turso DB + ~/.vox/ + $XDG_RUNTIME_DIR/vox/"]
    end

    GUI -->|"implements 4 Host Ports + thin IPC wrappers"| RT
    CLI -->|"implements 4 Host Ports + thin CLI wrappers"| RT
    FUTURE -.->|"thin HTTP/WS/MCP wrappers"| RT
    TRIG -->|"vox.sock JSON-line ControlRequest"| CLI
    TRIG -->|"vox.sock JSON-line ControlRequest"| GUI
    RT <-->|"UDS / Named Pipe"| SIDECARS
    RT <-->|"MVCC / File I/O"| STORAGE
```

---

## 4. Behavior Rules & Structural Invariants

### 4.1 Compile-Time Isolation
- **RULE-ARCH-01 (Strict Crate Isolation)**:
  - `crates/vox-core` MUST NOT depend on any UI framework (`tauri`, `gtk`, `webkit2gtk`, `ratatui`) or CLI parser (`clap`).
  - `cli/vox-cli` and `cli/vox-trigger` MUST NOT depend on `tauri`, `gtk`, or `webkit2gtk`.
  - `app/src-tauri` MUST depend on `vox-core` and MUST contain only Tauri plugin setup, window/halo lifecycle, host adapter implementations, and thin command deserialization wrappers.
- **RULE-ARCH-02 (Android Dual-Target Continuity)**:
  - `crates/vox-core` MUST compile cleanly for both desktop targets and `aarch64-linux-android`.
  - Desktop-only integrations (virtual keyboard/clipboard injection, global shortcut hooks, native tray icons, and sidecar process supervision per `sidecar-spec.md §4.3`) MUST be target-gated behind desktop configurations (`cfg(desktop)` / `cfg(not(any(target_os = "android", target_os = "ios")))`).

### 4.2 The Four Host Adapter Ports
- **RULE-ARCH-03 (Host Port Injection)**: `vox-core` MUST interact with its hosting shell exclusively through four injected ports supplied at boot:
  1. **`EventSink`**: Delivers `IpcEvent` payloads to the host surface (Tauri webviews, CLI stdout/JSONL, TUI event channel, or test mock). Under Zero Backward Compatibility (`ZBC`), `EventSink` permanently replaces `IpcEmitter`.
  2. **`AlertSink`**: Delivers ephemeral user alerts (desktop native notifications via `notify-send` / `osascript` / WinRT, Android notification channels, CLI stderr alerts, or test mock).
  3. **`HotkeyDriver`**: Registers and unregisters OS-level global shortcuts for desktop hosts (`tauri-plugin-global-shortcut` in Tauri shell; `global-hotkey` in CLI shell). Desktop CLI shells MUST pump the OS main-thread event loop where required by `global-hotkey` (macOS and Windows). On Linux Wayland, the core-owned runtime socket listener (`vox.sock`) operates uniformly across shells.
  4. **`HostPathsConfig`**: Supplies the storage root and runtime directory before any subsystem accesses disk (`app_data_dir` injected by Tauri on Android; `$VOX_HOME` and runtime socket/lock dir resolved via `RULE-ARCH-08A` on desktop/CLI).

### 4.3 `VoxRuntime` Facade & `RuntimeProfile`
- **RULE-ARCH-04 (Single Runtime Facade)**: Shells MUST NEVER manually assemble `VoxDb`, `Harness`, `TurnExecutionRequest`, `PersistenceWorker`, or audio threads. Every shell MUST initialize and tear down the core exclusively via `VoxRuntime::boot(profile, host_mode, adapters)`.
- **RULE-ARCH-05 (Explicit `RuntimeProfile`)**: `VoxRuntime` MUST support two discrete startup profiles:
  - **`VoiceHost`**: Lazy-loading full voice runtime for `Exclusive` desktop/mobile hosts (`Vox` GUI and `vox serve`). Boots with Assistant in `Idle` (zero LLM, TTS, or embedding weights loaded until `StartSession`), arms `HotkeyDriver` / `vox.sock`, and activates the PTT STT engine on first hotkey press (weights load on first inference; `dictation-spec.md RULE-DICT-04`).
  - **`HeadlessTextAgent`**: Lightweight client profile for `vox run` and `vox session`. Loads config, paths, Turso DB, Memory, `PersistenceWorker`, `BackgroundTaskManager`, and Harness with speech synthesis disabled (`tts_tx = None`), spawning zero `cpal`, VAD, STT, or TTS audio threads.

### 4.4 `CoreEventBus` & Non-Blocking Delivery
- **RULE-ARCH-06 (Core-Owned Event Fanout & Remote Policy)**: `vox-core` MUST own a `CoreEventBus` that distributes `IpcEvent` payloads across the host `EventSink` and the core-owned non-blocking `RemoteEventForwarder` channel (so Remote Control operates identically in GUI and headless `vox serve` modes), enforcing `remote-control-spec.md §9.2`:
  1. When `RemoteLinkState::Connected`, pipeline events (`state_changed`, `transcript_partial`, `transcript_final`, `llm_token`, `turn_metrics`, `telemetry`, `tool_activity`) MUST route exclusively to `RemoteEventForwarder` and MUST be suppressed from the host `EventSink`.
  2. System, network, and remote-state events route to both `EventSink` and `RemoteEventForwarder`.
  3. On controller disconnect (`Paired` or `Unpaired`), `CoreEventBus` MUST immediately resume delivering pipeline events to the host `EventSink`.
- **RULE-ARCH-07 (Non-Blocking `EventSink` Contract)**: Calling `EventSink::emit` MUST NOT block the caller thread or perform synchronous UI window construction. In particular, `vox-router` (`RULE-EVT-01`) MUST never stall waiting on WebKitGTK window creation, resize, or monitor queries; the Tauri `EventSink` MUST dispatch window/halo actions asynchronously to the Tauri main thread.

### 4.5 Unified `CommandGateway`
- **RULE-ARCH-08 (Single Source of Command Logic)**: All domain command logic (session lifecycle, settings mutation, memory operations, project CRUD, voice catalog, model management, remote pairing) MUST live in `vox-core`'s `CommandGateway`, not in `app/src-tauri/src/ipc/`.
  - `app/src-tauri/src/ipc/` handlers MUST act strictly as `#[tauri::command]` deserialization adapters forwarding to `CommandGateway`—with a single explicit carve-out for strictly GUI/webview-only UI commands (window chrome, `show_main_window`, `hide_halo_window`, `get_dictation_pill_status`, `install_gnome_pill`, `reveal_wizard`, `complete_setup_wizard`).
  - Under `ZBC`, `vox-core::commands::CommandGateway` absorbs the command dispatch logic previously inside `remote-control-spec.md`'s `RealCommandGateway`; the remote gateway remains a thin remote policy/redaction guard delegating directly to `CommandGateway`.
  - CLI `vox.sock` RPC and future Cloud HTTP/WS or MCP adapters MUST invoke the same `CommandGateway`.
- **RULE-ARCH-09 (4-Boundary Continuity)**:
  1. **Boundary 1 (Shell / Transport → `CommandGateway`)**: Tauri IPC, CLI `vox.sock`, Remote Control `Req`, or future HTTP/MCP calls enter `CommandGateway`.
  2. **Boundary 2 (`CoreEventBus` → Shell)**: `IpcEvent` and `AlertSink` project state outward asynchronously to the host surface.
  3. **Boundary 3 (`vox-core` ↔ Sidecars / Remote Peers)**: UDS/Named Pipes (`vox-llm`, `vox-tts-clone`, `vox-tts-cloud`) and Noise_XX WebSockets.
  4. **Boundary 4 (`vox-core` ↔ Durable Storage)**: Turso MVCC (`vox.db`) and tiered files under `$VOX_HOME`.

### 4.6 Host Admission Modes (`Exclusive` vs `Client`)
- **RULE-ARCH-10 (Exclusive vs. Client Ownership)**: Every process booting `VoxRuntime` MUST declare a `HostMode`:
  - **`HostMode::Exclusive`** (`Vox` GUI, `vox serve`, `vox service`):
    1. Acquires an exclusive cross-platform advisory `InstanceLock` (`File::try_lock` or OS equivalent) on `vox.pid` inside the resolved runtime directory (`RULE-ARCH-08A`). If locked by another live process, boot MUST fail closed with an explicit duplicate-host error.
    2. Performs startup stale-socket sweeps (`storage-spec.md RULE-STORAGE-11`) before binding `vox.sock`.
    3. Owns `vox.sock`, audio hardware capture, and OS global hotkeys.
    4. Shuts down all sidecars it manages on clean exit.
  - **`HostMode::Client`** (`vox run`, `vox session`, `vox status`, `vox models`):
    1. MUST NOT acquire `vox.pid`.
    2. MUST NOT sweep or unlink `run/*.sock`.
    3. Connects to Turso DB concurrently using MVCC (`BEGIN CONCURRENT`) without blocking an active `Exclusive` host.
    4. If a healthy sidecar socket (e.g., `vox-llm.sock`) is already live, attaches as a client without killing or reaping it on exit; shuts down ONLY sidecar processes that this `Client` process personally spawned.
  - *(Note: `cli/vox-trigger` is a zero-core socket client; it does NOT boot `VoxRuntime` or link `vox-core`.)*
- **RULE-ARCH-08A (Cross-Platform Runtime Directory & `InstanceLock` Precedence)**: Runtime locks (`vox.pid`) and control/sidecar endpoints MUST resolve via `HostPathsConfig` (and identically in `vox-trigger`) using this deterministic 3-tier precedence (`0700` directory mode on Unix):
  1. `$VOX_RUNTIME_DIR` if set (Unix socket/lock dir; on Windows, `vox.pid` dir and scoped Named Pipes `\\.\pipe\vox-ctl-<hash8>`).
  2. Else if `$VOX_HOME` is explicitly set: `$VOX_HOME/run/` on Unix, and deterministic 8-hex-char hashed Named Pipes (`\\.\pipe\vox-ctl-<hash8>`, `\\.\pipe\vox-<name>-<hash8>`) on Windows so isolated tests and profiles never collide.
  3. Else (default `$VOX_HOME`): `$XDG_RUNTIME_DIR/vox/` on Linux (falling back to `~/.vox/run/`), `~/.vox/run/` on macOS, and the scoped hashed pipe `\\.\pipe\vox-ctl-<hash8>` (with `$VOX_HOME/run/vox.pid`) on Windows. All implementations (core server, vox-cli client, vox-trigger) hash the resolved socket path identically; the unscoped form is not used.
  `InstanceLock` MUST use cross-platform advisory file locking (`File::try_lock` / OS equivalent), never POSIX-only `flock`.

### 4.7 Static Architectural Lint Enforcement
- **RULE-ARCH-11 (Automated Boundary Gates)**: The backend static lint gate (`lint-arch.sh`) MUST scan `crates/vox-core/src`, `app/src-tauri/src`, `cli/vox-cli/src`, and `cli/vox-trigger/src`, enforcing:
  1. Zero `tauri`, `gtk`, `webkit2gtk`, or `clap` imports inside `crates/vox-core/src`.
  2. Zero `tauri`, `gtk`, or `webkit2gtk` imports inside `cli/vox-cli/src` or `cli/vox-trigger/src`.
  3. Zero `println!` or `eprintln!` inside `crates/vox-core/src`.
  4. Dependency-tree verification (`Cargo.toml` / `cargo tree`) confirming zero `vox-core`/`ort`/`sherpa-onnx`/`turso`/`tokio` in `cli/vox-trigger` and zero `gtk`/`webkit2gtk`/`tauri` in `cli/vox-cli`.
  5. All existing SQL, path SSOT, named-thread, audio hot-path, remote protocol purity, and 4-tier `harness/` layering checks.

---

## 5. Authoritative Specification Ledger

`architecture-spec.md` governs workspace boundaries and runtime ports. Domain behavior lives in the specialized specs below:

| Domain | Authoritative Spec | Scope Summary |
| :--- | :--- | :--- |
| **System Architecture** | [`architecture-spec.md`](architecture-spec.md) | Crate boundaries, `VoxRuntime`, 4 host ports, `CommandGateway`, `CoreEventBus`, `HostMode`. |
| **CLI & Daemon Surface** | [`cli-spec.md`](cli-spec.md) | `vox` command tree (`v1.0`–`v2.5`), `vox-trigger`, `clap`+`anstyle`, `vox.sock` JSONL protocol. |
| **Pipeline Lifecycle & Events** | [`events-spec.md`](events-spec.md) | Single-writer `vox-router`, 10-state `InteractionState`, duplex speech, barge-in. |
| **LLM Agent Harness** | [`harness-spec.md`](harness-spec.md) | 4-tier cognitive loop, 3-stream demuxer, compaction, parallel tools. |
| **Dictation & Input Injection** | [`dictation-spec.md`](dictation-spec.md) | Zero-LLM bypass, clipboard safety, AT-SPI/Enigo paste, idle STT unload. |
| **Track Ownership & Gating** | [`ownership-spec.md`](ownership-spec.md) | Assistant vs. Dictation focus gating and remote capture exclusivity. |
| **IPC & Command Surface** | [`ipc-spec.md`](ipc-spec.md) | Canonical command contracts and event payloads across all shells. |
| **Sidecars** | [`sidecar-spec.md`](sidecar-spec.md) | `vox-llm`, `vox-tts-clone`, `vox-tts-cloud` lifecycle and UDS/Named Pipe IPC. |
| **Storage & Config** | [`storage-spec.md`](storage-spec.md) | 8-tier `$VOX_HOME` layout, `$XDG_RUNTIME_DIR/vox/`, JSONC split, permissions. |
| **Turso Database** | [`db-spec.md`](db-spec.md) | Pure-Rust Turso MVCC schemas, migrations, vector pushdown. |
| **Working & Personal Memory** | [`memory-spec.md`](memory-spec.md) | Observation ingestion, NLI consolidation, semantic memory versioning. |
| **Notifications** | [`notifications-spec.md`](notifications-spec.md) | Persistent vs. transient notification routing and platform delivery. |
| **Providers & Models** | [`providers-spec.md`](providers-spec.md) | Provider wire formats, catalog sync, capability probing. |
| **Remote Control** | [`remote-control-spec.md`](remote-control-spec.md) | Noise_XX LAN pairing, link supervision, audio tunneling, headless policy. |
| **UI Design System** | [`DESIGN.md`](../../DESIGN.md) | "Liquid Space" desktop/mobile UI design language (root SSOT). |

---

## 6. Vocabulary

| Term | Meaning |
| :--- | :--- |
| **`vox-core`** | The pure-Rust shared runtime crate containing all audio, ML, harness, persistence, and command logic. |
| **`VoxRuntime`** | The single facade entrypoint in `vox-core` that boots and shuts down a `RuntimeProfile`. |
| **`RuntimeProfile`** | Closed boot configuration: `VoiceHost` (lazy-loading GUI / `vox serve`) or `HeadlessTextAgent` (`vox run` / `vox session`). |
| **`HostMode`** | Process admission role: `Exclusive` (owns `vox.pid`, `vox.sock`, mic, hotkeys) or `Client` (concurrent reader/runner). |
| **`CommandGateway`** | Transport-agnostic command router in `vox-core` invoked by Tauri IPC, CLI `vox.sock`, Remote Control, Cloud API, and MCP. |
| **`CoreEventBus`** | Core-owned fanout distributing `IpcEvent` to the host `EventSink` and `RemoteEventForwarder`. |
| **Host Ports** | The four trait/config seams injected at boot: `EventSink`, `AlertSink`, `HotkeyDriver`, `HostPathsConfig`. |

---

## 7. Architectural Decisions & Alternatives

| Decision | Choice | Rationale | Rejected Alternative |
| :--- | :--- | :--- | :--- |
| **Headless Dictation Topology** | Extract unified `crates/vox-core` + thin `cli/vox-cli` shell | Upholds `sidecar-spec.md §3` (native audio/VAD/STT), avoids duplicate `sherpa-onnx` RAM, preserves atomic track gating (`ownership-spec.md`), and links in-process on Android. | Dictation sidecar daemon supervised by Tauri (causes mic/hotkey contention, double STT RAM, and breaks Android W^X). |
| **Crate Extraction Strategy** | Separate `crates/vox-core` workspace crate (no Cargo feature-flag shim) | Enforces zero-Tauri/zero-WebKitGTK at compile time and preserves `--no-default-features` fingerprint caching in `verify-targets.sh`. | Conditional `#[cfg(feature = "tauri")]` inside `app/src-tauri` (violates ZBC and splits cargo caches). |
| **Command Ownership** | `CommandGateway` inside `vox-core` | Eliminates duplicated logic across Tauri IPC, CLI, Remote Control, and future Cloud/MCP surfaces. | Keeping command handlers inside `app/src-tauri/src/ipc/` (forces CLI and Cloud to duplicate logic). |
| **Host Admission Split** | `HostMode::Exclusive` vs `HostMode::Client` | Lets `vox run` and `vox status` run concurrently via Turso MVCC without unlinking a live GUI's `vox.sock` or killing shared `vox-llm`. | Single global `vox.pid` lock blocking all CLI commands, or unguarded concurrent startup sweeps. |

---

## 8. Verification Criteria

- **Compile Isolation Check**: `cargo check -p vox-core` and `cargo check -p vox-cli` succeed with zero `tauri`, `gtk`, or `webkit2gtk` crates in their dependency trees (`cargo tree`).
- **Dual-Target Parity**: `verify-targets.sh` passes with 0 warnings and 0 errors on both desktop and `aarch64-linux-android`.
- **Static Boundary Lint**: `lint-arch.sh` passes across `crates/vox-core/src`, `app/src-tauri/src`, and `cli/vox-cli/src`.
- **Exclusive vs. Client Concurrency**: With an `Exclusive` host holding `vox.pid` and `vox.sock`, launching a `Client` (`vox run` / `vox status`) succeeds without error, does not unlink `vox.sock`, and does not terminate an already-running `vox-llm` sidecar upon exit. Launching a second `Exclusive` host fails closed with exit code `3`.
- **Non-Blocking Router**: Under mock `EventSink` simulating UI delay, `vox-router` state transitions complete without blocking on UI thread dispatch.
- **Headless Runtime Conformance**: `VoxRuntime::boot` with mock ports executes dictation and harness turn tests deterministically with zero `tauri::test::mock_app()` usage.
