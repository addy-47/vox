# Vox CLI & Headless Server Specification

## 1. Intent & Scope

### 1.1 Lane
Command-Line Interface, Headless Server Control & Terminal UX Specification. This document defines the `vox` CLI binary, the minimal `vox-trigger` Wayland dispatch binary, terminal styling and stream rules, the `vox.sock` JSON-line control protocol, and the versioned rollout contract (`v1.0` through `v2.5`).

### 1.2 Purpose
Users must be able to run Vox dictation, agent harness loops, and full background voice sessions from the terminal or OS autostart without paying Tauri or WebKitGTK memory costs. The CLI follows industry-standard `opencode` / `ollama` / `agy` verb conventions so initial commands remain forward-compatible as TUI, tray controls, and MCP arrive.

### 1.3 Out of Scope
- Internal crate boundaries and `VoxRuntime` ports (governed by `architecture-spec.md`).
- Dictation audio capture, AT-SPI/Enigo paste, and clipboard safety timers (governed by `dictation-spec.md`).
- Harness prompt assembly, compaction, and tool execution internals (governed by `harness-spec.md`).
- Desktop WebView UI design (governed by `design-spec.md`).

---

## 2. User Stories

| ID | Story |
| :--- | :--- |
| **US-CLI-01** | As a user wanting low-RAM dictation, I want to start `vox serve` in headless mode so global hotkeys transcribe and paste speech without opening the Tauri UI. |
| **US-CLI-02** | As a Linux Wayland user, I want my global shortcut to trigger dictation in under 15 ms via `vox-trigger`, so speech capture feels instantaneous. |
| **US-CLI-03** | As a terminal user running `vox` or `vox --help`, I want a clean ASCII block banner and help screen whose colors adapt to my terminal theme and respect `NO_COLOR`. |
| **US-CLI-04** | As a developer running `vox run "<prompt>"` while the Vox GUI or `vox serve` is open, I want my CLI command to execute concurrently without breaking the active voice session or shared sidecars. |
| **US-CLI-05** | As a script author piping `vox run --format stream-json` or `vox serve --output stdout`, I want `stdout` kept free of log messages so output parses cleanly. |
| **US-CLI-06** | As a user running the future `v2.0` headless voice daemon, I want lightweight native tray controls (`Start Session`, `Pause Session`, `End Session`, `Quit`) and CLI controls so I can manage sessions without a browser window. |
| **US-CLI-07** | As a future `v2.5` TUI user, I want bare `vox` to launch an interactive terminal UI attached to the running server without breaking existing `vox serve` or `vox service` scripts. |

---

## 3. CLI Framework & Terminal Styling Contract

### 3.1 Framework Selection
- **Parser:** `clap` (v4, `derive` paradigm) — industry standard in Rust CLI tooling (`cli/vox-cli`).
- **Adaptive Styling:** `anstyle` + `anstream` (`colorchoice`) — allocation-free semantic ANSI styling with automatic TTY detection and environment compliance.

### 3.2 Styling & Stream Rules
- **RULE-CLI-01 (Adaptive Terminal Palette & `NO_COLOR`)**:
  - Every styled CLI output (the bare `vox` ASCII block banner, `clap` help headers, status badges, and error messages) MUST use semantic 16-color ANSI palette tokens (`anstyle::AnsiColor`), NEVER hardcoded 24-bit RGB hex escape sequences (`\x1b[38;2;...`) or raw `\x1b[...` strings.
  - All terminal writes MUST pass through `anstream::AutoStream` (`ColorChoice::Auto`), respecting `NO_COLOR`, `CLICOLOR=0`, `CLICOLOR_FORCE`, and non-TTY pipe detection automatically.
- **RULE-CLI-02 (Strict `stdout` / `stderr` Stream Separation)**:
  - `stdout` is strictly reserved for primary command output (`--help`, `vox status`, `vox models list`, `vox run` response text/JSON/JSONL, and `vox serve --output stdout` transcripts).
  - All `tracing`/`log` records, diagnostic warnings, download progress bars, and interactive `ask_user` prompts MUST write exclusively to `stderr` (and/or `~/.vox/diagnostics/logs/`).
  - `crates/vox-core` MUST contain zero `println!` or `eprintln!` calls (`architecture-spec.md RULE-ARCH-11`).

---

## 4. Command Surface & Versioning Ladder

### 4.1 Entrypoint Stability Rule
- **RULE-CLI-03 (OpenCode Convention Entrypoint Stability)**:
  - Headless server execution MUST ALWAYS use `vox serve` (foreground) or `vox service <start|stop|status|restart>` (background service).
  - In **v1.0–v2.0**, running bare `vox` with no arguments or subcommand prints the adaptive VOX ASCII block-style banner, version, quick-start examples, and grouped subcommand summary to `stdout` and exits `0`.
  - In **v2.5**, bare `vox` in an interactive TTY launches the TUI (attaching to a running `vox service`/`vox serve` by default, or running standalone with `--standalone`), matching `opencode`. Server scripts invoking `vox serve` or `vox service` never break across versions.

### 4.2 Versioned Command Matrix

| Version & Sprint | Command | Host Mode | Runtime Profile | Behavior Contract |
| :--- | :--- | :--- | :--- | :--- |
| **v1.0** *(Sprint 1A)* | `vox` *(bare)* / `--help` | — | — | Prints adaptive ASCII block banner + quick-start + subcommands; exits `0`. |
| **v1.0** *(Sprint 1A)* | `vox serve [--mode ptt\|passive] [--output paste\|clipboard\|stdout]` | `Exclusive` | `VoiceHost` | Acquires `vox.pid`, sweeps stale `run/*.sock`, binds `vox.sock`, registers `HotkeyDriver`. Boots with Assistant `Idle` (zero LLM/TTS RAM); PTT STT engine activates on first press, weights load on first inference (`RULE-DICT-04`). |
| **v1.0** *(Sprint 1A)* | `vox service <start\|stop\|status\|restart> [serve flags]` | `Exclusive` *(start)* / `Client` *(stop, status)* | `VoiceHost` | Cross-platform detached service manager with `vox.sock` readiness handshake and graceful `shutdown` RPC. |
| **v1.0** *(Sprint 1A)* | `vox status [--format text\|json]` | `Client` | — | Queries `vox.sock` (`get_runtime_snapshot`) if an `Exclusive` host is alive; otherwise reports stopped status and local model health. |
| **v1.0** *(Sprint 1A)* | `vox models <list\|pull> [model_id]` | `Client` | — | Lists installed/available models or downloads missing weights via `ModelManager` with `stderr` progress. |
| **v1.0** *(Sprint 1A)* | `vox-trigger <press\|release\|toggle>` *(separate binary)* | Zero-core socket client | — | Minimal binary (`std` socket + minimal JSON only); sends hotkey `ControlRequest` to `vox.sock` in `<15 ms` and exits. |
| **v1.1** *(Sprint 1B)* | `vox run [-c\|--continue] [-s\|--session <id>] [-m\|--model <id>] [--format text\|json\|stream-json] [--non-interactive] [<message...>]` | `Client` | `HeadlessTextAgent` | Executes agent harness turn(s) via Turso MVCC (`tts_tx = None`); reads piped `stdin` if message omitted; streams tokens/tool activity to `stdout`. |
| **v1.1** *(Sprint 1B)* | `vox session <list\|show\|delete> [id]` | `Client` | — | Inspects or deletes persisted sessions in `vox.db` via `CommandGateway`. |
| **v2.0** *(Sprint 2)* | `vox serve [--tray] [--realtime]` | `Exclusive` | `VoiceHost` | Activates full `StartSession` voice assistant, TTS, and Remote Host listener; `--tray` enables pure-Rust native tray menu (`Start Session`, `Pause Session` / `Resume Session`, `End Session`, `Quit`). |
| **v2.0** *(Sprint 2)* | `vox session <start\|pause\|resume\|end\|stop-turn>` | `Client` | — | Sends session control commands (`start_session`, `pause_session`, `resume_session`, `end_session`, `stop_turn`) to the running `Exclusive` host via `vox.sock`. |
| **v2.0** *(Sprint 2)* | `vox pair <approve\|reject>` | `Client` | — | Resolves a pending headless Remote Control pairing request (`approve_pairing`) via `vox.sock`. |
| **v2.5** *(Future)* | `vox` *(TTY)* / `vox tui [--standalone]` | `Client` / `Exclusive` | — | Interactive `ratatui` TUI consuming `CoreEventBus` / `vox.sock` (`subscribe_events`). |
| **v2.5+** *(Future)* | `vox mcp` | `Client` | — | MCP stdio server wrapping `vox-core::commands::CommandGateway`. |

---

## 5. `vox.sock` Control Protocol & `vox-trigger`

### 5.1 Transport & Framing
- **RULE-CLI-04 (Cross-Platform Control Endpoint Precedence)**: `vox-core` and `vox-trigger` MUST resolve the control endpoint using the shared 3-tier precedence from `architecture-spec.md RULE-ARCH-08A`:
  1. `$VOX_RUNTIME_DIR` if set (Unix socket dir; on Windows, scoped Named Pipe `\\.\pipe\vox-ctl-<hash8>`).
  2. Else if `$VOX_HOME` is explicitly overridden: `$VOX_HOME/run/vox.sock` (`0700` dir) on Unix, and `\\.\pipe\vox-ctl-<hash8>` (8-hex-char hash of `$VOX_HOME`) on Windows.
  3. Else (default `$VOX_HOME`): `$XDG_RUNTIME_DIR/vox/vox.sock` on Linux (falling back to `~/.vox/run/vox.sock`), `~/.vox/run/vox.sock` on macOS, and the scoped hashed pipe `\\.\pipe\vox-ctl-<hash8>` (hash of the resolved socket path, identical in core, vox-cli, and vox-trigger) on Windows.
- **RULE-CLI-05 (ZBC JSON-Line Framing & `camelCase` Arguments)**: Every message over `vox.sock` MUST be a single newline-terminated UTF-8 JSON object (`ControlRequest` → `ControlResponse`).
  - All `args` keys MUST use `camelCase` per `ipc-spec.md RULE-IPC-03`.
  - Transport-local commands (`hotkey`, `shutdown`, and reserved v2.5 `subscribe_events`) exist strictly on `vox.sock` and are not Tauri/Remote IPC commands (`VERIFY-RC-07` unaffected).
  - Domain commands (`get_runtime_snapshot`, `start_session`, `pause_session`, `resume_session`, `end_session`, `stop_turn`, `approve_pairing`) delegate directly to `CommandGateway`.
  - Legacy plaintext `"trigger"` / `"press"` / `"release"` messages and shell `nc`/`python3` trigger scripts are permanently deleted (`ZBC`).

```json
// ControlRequest (client -> Exclusive host)
{"id": "1", "command": "hotkey", "args": {"action": "toggle"}}
{"id": "2", "command": "get_runtime_snapshot", "args": {}}
{"id": "3", "command": "start_session", "args": {"sessionId": null}}
{"id": "4", "command": "shutdown", "args": {}}
// Reserved for v2.5 TUI streaming over the same JSON-line stream:
// {"id": "5", "command": "subscribe_events", "args": {}}

// ControlResponse (Exclusive host -> client)
{"id": "1", "ok": true, "payload": {"status": "ok"}}
{"id": "2", "ok": false, "error": {"code": "InvalidState", "message": "Assistant is active"}}
```

### 5.2 Minimal `vox-trigger` Binary Contract
- **RULE-CLI-06 (Sub-15ms Wayland Dispatch)**:
  - `vox-trigger` MUST NOT link `vox-core`, `ort`, `sherpa-onnx`, `turso`, or `tokio`.
  - It links only the Rust standard library (plus minimal JSON serialization), resolves the control endpoint using the exact `RULE-CLI-04` precedence, sends one `hotkey` `ControlRequest` (`press` / `release` / `toggle`), reads `ControlResponse` with a bounded timeout, and exits within `<15 ms` end-to-end.
  - GNOME/Wayland keybindings generated by `vox-core` MUST point directly to the installed `vox-trigger` binary path.

---

## 6. Headless Edge Behaviors & Exit Codes

### 6.1 Headless Mode Rules
- **RULE-CLI-07 (Headless `Tray` Output Fallback & Ephemeral Flag Rule)**:
  - `--mode` and `--output` CLI flags are strictly ephemeral overrides for the active `vox serve` process and MUST NEVER mutate `settings.jsonc`.
  - If `vox serve` runs while `settings.dictation.output_mode == Tray` and no `--output` flag overrides it, the runtime MUST emit a warning (`stderr` + `AlertSink`) and route transcripts deterministically to `Clipboard`.
- **RULE-CLI-08 (Missing Model Fail-Closed Gate & Disabled Dictation Handling)**:
  - Before entering the wait loop, `vox serve` checks `settings.dictation.enabled`: if `false` and neither `--mode` nor `--output` was passed, `vox serve` logs a clear warning on `stderr` rather than silently mutating `settings.jsonc` (leaving dictation `Idle` until enabled or started with explicit CLI overrides, which ephemerally arm dictation `Ready` for that run).
  - Whenever dictation is armed (`Ready`), `vox serve` MUST verify required STT and VAD model files exist on disk before listening; if absent, it MUST exit with code `4` and print `vox models pull` instructions to `stderr` (unless `--auto-setup` is supplied). LLM and TTS models are NOT required at `vox serve` boot and are validated lazily on `StartSession`.
- **RULE-CLI-09 (`ask_user` & Omitted Prompt Resolution in `vox run`)**:
  - Prompt input: if `[<message...>]` is omitted, `vox run` MUST read the prompt from piped `stdin`; if `stdin` is an interactive TTY with no prompt argument, it MUST exit immediately with code `2`.
  - `ask_user`: Interactive TTY pauses, renders questions to `stderr`, reads answers from `stdin`, and submits `UserAnswerSubmitted`. Under `--non-interactive` (or closed `stdin`), it immediately submits `UserAnswerSubmitted { skipped: true }` so automated runs never hang.
- **RULE-CLI-10 (Lightweight Native Tray in Headless Mode — Sprint 2 / v2.0)**:
  - When `vox serve --tray` runs on a desktop with an active display server (`DISPLAY` or `WAYLAND_DISPLAY` on Linux; native window server on macOS/Windows), `vox-cli` spawns a zero-WebKitGTK native tray icon:
    - Linux: pure-Rust D-Bus StatusNotifierItem (`ksni` / `zbus`, strictly zero `gtk` dependencies per `RULE-ARCH-01`).
    - macOS & Windows: `tray-icon` + `muda` (`#[cfg(any(target_os = "macos", target_os = "windows"))]`).
  - The headless tray exposes `Start Session`, `Pause Session` / `Resume Session`, `End Session`, and `Quit`, each dispatching directly to `CommandGateway`.
  - On pure headless environments without a display server (e.g., SSH), `--tray` logs a warning to `stderr` and continues headlessly without failing.
- **RULE-CLI-11 (Graceful Signal & `shutdown` Teardown)**: On `SIGINT`, `SIGTERM`, or `vox.sock` `{"command":"shutdown"}`, `vox serve` MUST flush pending settings saves, stop audio capture, shut down managed sidecars (`RULE-SIDECAR-10`), drain `PersistenceWorker`, unlink `vox.sock`, and release the `vox.pid` `InstanceLock`.

### 6.2 `vox service` Detached Daemon Mechanics
- **Detachment:** `vox service start [serve flags]` spawns `vox serve` as a detached child (`setsid` / new session on Unix; `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS` on Windows), passing `--mode` and `--output` through and redirecting logs to `~/.vox/diagnostics/logs/`.
- **Readiness Handshake:** The parent polls `vox.sock` (`get_runtime_snapshot`) with a bounded 5-second timeout before exiting `0`. If the detached child exits early (e.g., code `3` lock conflict or `4` missing models), `vox service start` propagates that exact non-zero exit code to the caller instead of returning a false-green `0`.
- **Stop & Restart:** `vox service stop` sends the `shutdown` `ControlRequest` over `vox.sock` (ensuring graceful teardown on Windows as well as Unix) and waits for `vox.pid` release before returning; `vox service restart` executes `stop` then `start`.

### 6.3 Canonical Exit Codes

| Exit Code | Meaning |
| :--- | :--- |
| **`0`** | Clean exit / command succeeded. |
| **`1`** | Runtime, pipeline, provider, or database failure. |
| **`2`** | CLI argument / usage / JSON parse error. |
| **`3`** | Exclusive host lock conflict (`vox.pid` already held by running GUI or `vox serve`). |
| **`4`** | Missing required models or incomplete setup (`vox models pull` required). |

---

## 7. Sequence Diagram: `vox serve` + `vox-trigger` (v1.0)

```mermaid
sequenceDiagram
    autonumber
    actor User
    participant TRIG as vox-trigger
    participant CLI as vox serve (vox-cli)
    participant CORE as vox-core (VoxRuntime)
    participant OUT as OutputRouter / AlertSink

    CLI->>CORE: VoxRuntime::boot(VoiceHost, Exclusive, adapters)
    CORE->>CORE: Acquire vox.pid + sweep stale run/*.sock + bind vox.sock
    CORE-->>CLI: Ready (STT idle in RAM until first press)

    User->>TRIG: Presses Wayland Global Shortcut
    TRIG->>CORE: vox.sock {"id":"1","command":"hotkey","args":{"action":"toggle"}}
    CORE-->>TRIG: {"id":"1","ok":true,"payload":{"status":"ok"}}
    Note over CORE: Lazy-load sherpa-onnx + start cpal/earshot (<200ms)
    CORE->>OUT: AlertSink("Listening...")
    User->>CORE: Speaks & pauses 1200ms (or presses hotkey again)
    CORE->>OUT: Paste (AT-SPI/Enigo) or Clipboard + dictation.jsonl
    OUT-->>User: AlertSink("Pasted")
    Note over CORE: After dictation.idle_unload_secs idle -> unload STT (~2.5GB freed)
```

---

## 8. Architectural Decisions & Alternatives

| Decision | Choice | Rationale | Rejected Alternative |
| :--- | :--- | :--- | :--- |
| **CLI Framework** | `clap` v4 + `anstyle` + `anstream` | De facto Rust standard; compile-time derive validation, zero raw ANSI escape strings, built-in `NO_COLOR` and TTY auto-detection. | Hand-rolled arg parser or hardcoded 24-bit RGB escape codes (breaks light/dark user themes and piped JSON). |
| **Bare `vox` Semantics** | Help + banner in v1.0–v2.0; TUI in v2.5 (`vox serve` for server) | Preserves `opencode` / `ollama` ergonomics without breaking existing server scripts when TUI ships in v2.5. | Making bare `vox` block as a server in v1.0 and later changing it to open TUI. |
| **Wayland Hotkey Dispatch** | Separate zero-ML `vox-trigger` binary | Avoids 50–150 ms dynamic linker cold-start overhead of `ort`/`sherpa-onnx` on every keypress. | Invoking full `vox` binary on every hotkey press, or keeping shell `nc`/`python3` scripts. |
| **Headless Tray** | Pure-Rust D-Bus SNI (`ksni` / `zbus`) on Linux; `tray-icon` + `muda` on macOS/Windows (Sprint 2 / v2.0) | Provides Start/Pause/End session controls in ~2–5 MB RAM with zero WebKitGTK and zero `gtk` crates on Linux (`RULE-ARCH-01`). | Launching hidden Tauri WebView for tray (~250 MB+ overhead) or pulling `gtk` into `vox-cli` via `tray-icon` on Linux. |

---

## 9. Verification Criteria

- **Banner & `NO_COLOR` Check**: Running `vox` and `NO_COLOR=1 vox --help` prints the ASCII block banner and help on `stdout` with exit code `0`, emitting zero ANSI escape sequences when `NO_COLOR=1` or piped.
- **Stream Purity Check**: Running `vox run --format stream-json "hello"` and `vox serve --output stdout` produces valid machine-parseable lines on `stdout` with zero log contamination (`RUST_LOG=debug` routes strictly to `stderr`).
- **`vox-trigger` Latency Check**: Measuring `vox-trigger toggle` against a live `vox.sock` confirms end-to-end process spawn + socket round-trip in `<15 ms`.
- **Duplicate `Exclusive` Lock Check**: Starting a second `vox serve` while GUI or `vox serve` holds `vox.pid` fails immediately with exit code `3`.
- **Clean Signal Teardown**: Sending `SIGTERM` to `vox serve` exits `0`, removes `vox.sock`, releases `vox.pid`, and leaves zero orphaned `vox-llm` / `vox-tts-*` child processes.

---

## 10. Open Questions

*None — all v1.0–v2.5 CLI contracts are resolved.*
