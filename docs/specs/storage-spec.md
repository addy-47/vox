# Storage, Filesystem & Configuration Specification

## 1. Intent & Scope

### 1.1 Lane
Filesystem & Configuration Architecture Specification. This document specifies the on-disk directory hierarchy, permissions matrix, configuration decomposition, reload contracts, and boot migration rules for Vox.

### 1.2 Purpose
Vox requires a predictable, partitioned filesystem layout that isolates disposable caches from durable databases, decouples multi-gigabyte neural network models, protects cloud credentials, and enforces atomic configuration reload policies.

### 1.3 Out of Scope
- Database table schemas, indexing, and SQL transactions (governed by `db-spec.md`).
- Memory retrieval algorithms and consolidation schedules (governed by `memory-spec.md`).
- Inter-process communication protocol payloads (governed by `ipc-spec.md`).

---

## 2. User Stories

| ID | Story |
| :--- | :--- |
| **US-STORAGE-01** | As a user, I want heavy model weights stored on a customizable drive, so that my root volume does not run out of space. |
| **US-STORAGE-02** | As a user clearing disk space, I want to wipe the cache directory without losing transcripts, personal memory, or settings, so that system maintenance is risk-free. |
| **US-STORAGE-03** | As an external desktop script, I want to read general application settings without exposing cloud API secrets, so that helper scripts remain secure. |
| **US-STORAGE-04** | As a user tuning agent prompts or temperature, I want changes to apply on the very next turn without restarting the application, so that prompt iteration is instant. |
| **US-STORAGE-05** | As an OS window manager, I want transient runtime sockets kept in dedicated user runtime directories with restricted permissions, so that multi-user or network mount conflicts are avoided. |

---

## 3. Architecture Diagrams

### 3.1 Configuration Decomposition Decision Tree
```mermaid
flowchart TD
    ConfigInput["Incoming Configuration Mutation"] --> CheckSecret{"Contains Private API Keys<br/>or Cloud Tokens?"}
    
    CheckSecret -- Yes --> ProvidersSplit["Route to config/providers.jsonc<br/>Security: Mode 0600<br/>Reload: Instant Hot-Reload or Subsystem Rebind"]
    
    CheckSecret -- No --> CheckCognitive{"Governs Cognitive Persona,<br/>Prompts, or Memory Policies?"}
    
    CheckCognitive -- Yes --> AgentSplit["Route to config/agent.jsonc<br/>Security: Mode 0644<br/>Reload: Next-Turn Hot-Reload 0ms delay"]
    
    CheckCognitive -- No --> SettingsSplit["Route to config/settings.jsonc<br/>Security: Mode 0644<br/>Reload: Live Worker Command or Engine Rebuild"]
```

### 3.2 Startup Boot & Legacy Migration Protocol
```mermaid
flowchart TD
    BootStart([Application Startup]) --> PathCheck["Resolve Paths Gateway"]
    
    PathCheck --> LegacyDb{"Legacy vox.db exists<br/>in ~/.vox root?"}
    LegacyDb -- Yes --> MigrateDb["Move vox.db* into data/db/<br/>No symlinks created"]
    LegacyDb -- No --> SweepTmp
    
    MigrateDb --> SweepTmp["Sweep Stale Config Debris<br/>Purge config/*.tmp and *.corrupt.*"]
    
    SweepTmp --> LegacyHistory{"Legacy dictation_history.jsonl<br/>in ~/.vox/cache/?"}
    LegacyHistory -- Yes --> MigrateHistory["Move to data/history/dictation.jsonl"]
    LegacyHistory -- No --> LegacyCrash
    
    MigrateHistory --> LegacyCrash{"Legacy crash_reports/<br/>directory exists?"}
    LegacyCrash -- Yes --> MigrateCrash["Move logs to diagnostics/crashes/<br/>Remove legacy folder"]
    LegacyCrash -- No --> PermissionsCheck
    MigrateCrash --> PermissionsCheck
    
    PermissionsCheck["Enforce Security Matrix<br/>Set providers.jsonc 0600<br/>Set run/ & data/db/ 0700"] --> EngineBoot([Proceed to Database Open & Engine Bootstrap])
```

---

## 4. Tiered Filesystem Layout

Vox organizes all on-disk artifacts under the root directory (`$VOX_HOME`, defaulting to `~/.vox/`) into six discrete lifecycle tiers:

```
~/.vox/
├── config/             # Tier 1: User & Agent Configuration (0644 / 0600)
│   ├── settings.jsonc  # Host hardware, VAD, UI theme, active engine selections
│   ├── providers.jsonc # Cloud endpoints, model identifiers, API keys (0600)
│   └── agent.jsonc     # Cognitive persona, prompt templates, memory policies
│
├── data/               # Tier 2: Durable User State (Backup & Sync Target)
│   ├── db/             # Primary embedded database files (0700)
│   ├── history/        # Dictation transcripts in JSON Lines format
│   └── voices/         # Custom acoustic samples and precomputed voice packs
│
├── models/             # Tier 3: Static Model Weights (Overridable via VOX_MODELS_DIR)
│   ├── manifests/      # Model registry manifests
│   ├── stt/            # Acoustic & ASR models
│   ├── tts/            # Speech synthesis voice packs
│   ├── vad/            # Voice activity detection weights
│   ├── embedding/      # Dense text embedding models
│   ├── translit/       # Script transliteration models
│   ├── classifier/     # Intent routing models
│   └── llm/            # Local LLM quantized weights
│
├── cache/              # Tier 4: Disposable Scratch (Wipeable at any time)
│   ├── catalog/        # Remote provider model catalog cache
│   ├── updates/        # Update check manifests
│   ├── temp/           # Transient audio resample buffers
│   ├── tool_outputs/   # Scoped tool observation disk spillover cache (<session_id>/<call_id>.txt)
│   ├── assets/         # Materialized desktop notification icons
│   └── tts/            # Transient audio preview cache (25MB LRU boundary)
│
├── diagnostics/        # Tier 5: Observability & Diagnostics
│   ├── logs/           # Rolling daily operational logs
│   └── crashes/        # Panic backtraces, minidumps, and crash logs
│
├── run/                # Tier 6: Ephemeral Runtime State (0700; prefers $XDG_RUNTIME_DIR/vox/ on Linux)
│   ├── vox.sock        # Framed JSON-line control socket (Windows: \\.\pipe\vox-ctl)
│   ├── vox.pid         # Cross-platform advisory InstanceLock held by HostMode::Exclusive
│   ├── vox-llm.sock    # Unix domain socket for local LLM sidecar (Windows: Named Pipe)
│   ├── vox-tts-clone.sock # Unix domain socket for voice cloning sidecar
│   ├── vox-tts-cloud.sock # Unix domain socket for cloud TTS sidecar
│   └── halo.sock       # UDS from the Tauri shell to the GNOME Shell pill extension (VOX_HALO_SOCK override)
│
└── bin/                # Tier 7: Downloadable Sidecar Executables (Mode 0755, Desktop-only)
    ├── vox-llm         # Local GGUF LLM inference runner
    ├── vox-tts-clone   # Local Chatterbox voice cloning runner
    ├── vox-tts-cloud   # Cloud TTS (Google gRPC + Azure Entra) runner
    └── manifest.json   # Downloaded sidecar verification manifest

└── brain/              # Tier 8: Durable Agent Brain & Markdown Artifacts (0700)
    └── artifacts/      # Per-session Markdown outputs (<session_id>/<filename>.md)
```

---

## 5. Behavior Rules & Lifecycle Invariants

### 5.1 Filesystem Tiers
- **RULE-STORAGE-01 (Single Path Gateway)**: All path resolution MUST occur through the centralized paths component. Subsystems MUST NOT hardcode string paths or construct paths independently.
- **RULE-STORAGE-02 (Disposable Cache Invariant)**: The `cache/` directory MUST contain only reproducible or ephemeral assets. If `cache/` is deleted entirely while the application is stopped, Vox MUST boot cleanly, reconstitute temporary assets, and suffer zero loss of user configuration, sessions, or transcripts.
- **RULE-STORAGE-03 (Model Decoupling)**: Model weights MUST default to `~/.vox/models/` but MUST prioritize the `VOX_MODELS_DIR` environment variable when present.
- **RULE-STORAGE-04 (Transient Runtime Sockets & Locks Precedence)**: Unix domain sockets and `vox.pid` (`InstanceLock`) MUST resolve via the deterministic 3-tier precedence (`architecture-spec.md RULE-ARCH-08A`, `0700` dir mode on Unix):
  1. `$VOX_RUNTIME_DIR` if set (Unix socket/lock dir; Windows `vox.pid` dir and scoped Named Pipes `\\.\pipe\vox-ctl-<hash8>`).
  2. Else if `$VOX_HOME` is explicitly overridden: `$VOX_HOME/run/` on Unix and `\\.\pipe\vox-ctl-<hash8>` / `\\.\pipe\vox-<name>-<hash8>` (8-hex-char hash of `$VOX_HOME`) on Windows.
  3. Else (default `$VOX_HOME`): `$XDG_RUNTIME_DIR/vox/` on Linux (falling back to `~/.vox/run/`), `~/.vox/run/` on macOS, and `\\.\pipe\vox-ctl` (with `$VOX_HOME/run/vox.pid`) on Windows.
  `InstanceLock` uses cross-platform advisory file locking (`File::try_lock` or OS equivalent). `vox.sock` speaks the ZBC framed JSON-line protocol defined in `cli-spec.md §5`.
- **RULE-STORAGE-05 (Secret Isolation)**: API keys and server secrets MUST reside strictly in `config/providers.jsonc`. Telemetry, diagnostics, and UI debug logs MUST NEVER record or output the contents of `providers.jsonc`. Cloud TTS credentials follow this rule: `tts.azure_tts.key` (Speech resource key) lives in `providers.jsonc` only; Google uses local ADC with no stored secret; `tts.google_tts.project_override` is a non-secret quota hint.
- **RULE-STORAGE-09 (Voice Asset Storage & LRU Cache)**:
  - Canonical active voice identifier persists as `tts.active_voice_id` and `realtime.active_voice_id` strings in `settings.jsonc`.
  - Bundled voice definitions compile into binary via `voices_manifest.json` under `services/tts/`.
  - Custom cloned audio samples persist in `data/voices/{id}/source.wav`, and precomputed speaker embedding tensors persist in `data/voices/{id}/baked/speaker.safetensors`.
  - On-demand synthesized preview audio files reside in disposable cache `cache/tts/previews/{sha256(provider + voice_id + prompt)}.wav` subject to a 25 MB / 50 files LRU cache boundary.
  - Remote provider catalogs persist directly in Turso database (`voices` table), never in configuration files.
- **RULE-STORAGE-15 (Sidecar Binary Isolation)**: All downloaded sidecar executables MUST reside in `$VOX_HOME/bin/`. They MUST have POSIX permissions `0755` on Unix. On Windows, they MUST have the `.exe` extension. Deleting `$VOX_HOME/bin/` MUST NOT corrupt any user databases, settings, or model weights.
- **RULE-STORAGE-11 (Sidecar IPC Sockets & Exclusive Sweep)**: Sidecar Unix Domain Sockets MUST reside in the resolved runtime directory (`$XDG_RUNTIME_DIR/vox/` or `$VOX_HOME/run/`) with permissions `0700`. Startup stale-socket sweeps MUST execute strictly under `HostMode::Exclusive` (`architecture-spec.md RULE-ARCH-10`); `HostMode::Client` processes MUST NOT sweep or unlink runtime sockets.

- **RULE-STORAGE-16 (Dictation Pill Surface Paths)**: The `halo.sock` UDS lives in the resolved runtime directory with `0700` permissions and MAY be overridden by `VOX_HALO_SOCK`. The bundled GNOME Shell extension is installed per user at `$XDG_DATA_HOME/gnome-shell/extensions/vox-halo@addy-47.github.io/` (falling back to `~/.local/share/gnome-shell/extensions/...`). It is a Shell JS module, not a Vox sidecar; it has no `.pid` file and is never swept by the runtime socket sweep.
- **RULE-STORAGE-12 (Desktop-Only Sidecars)**: The `bin/` directory and sidecar sockets MUST NOT be created or accessed on Android targets. Android relies strictly on in-app native runtimes or remote network services.
- **RULE-STORAGE-13 (Tier 4 Tool Observation Cache Lifecycle)**:
  - Scoped tool observation spillover files MUST reside exclusively in `cache/tool_outputs/<session_id>/<sanitized_call_id>.txt`, resolved through `crate::utils::paths::session_tool_outputs_dir(session_id)`. Direct string construction of `~/.vox/cache` is forbidden (`RULE-STORAGE-01`).
  - Model-supplied `call_id` strings MUST be sanitized (`[a-zA-Z0-9_-]`) prior to filesystem path construction to prevent directory traversal attacks.
  - When a session is deleted, its cache directory `cache/tool_outputs/<session_id>/` MUST be purged immediately.
  - On application boot, `run_startup_sweeps` MUST sweep `tool_outputs/`, purging directories for deleted/nonexistent sessions, deleting spillover files with `mtime > 7 days`, and enforcing a 100MB LRU directory ceiling.
- **RULE-STORAGE-14 (Tier 8 Durable Brain Artifacts Lifecycle)**:
  - Durable agent artifacts MUST reside under `brain/artifacts/<session_id>/<filename>.md` resolved exclusively through `crate::utils::paths::brain_artifacts_dir(session_id)` (`0700` directory mode).
  - Artifact discovery is **disk-only** (`ZBC` — no `session_artifacts` DB table): directory scans include any `*.md` file inside `brain/artifacts/<session_id>/`, deriving display title from the first `# H1` heading (falling back to the filename stem).
  - Reads via `read_artifact(session_id, filename)` MUST canonicalize both the directory and target path and reject any path escaping `brain/artifacts/<session_id>/`.
  - Wiping `cache/` (`RULE-STORAGE-02`) and user-facing session soft deletion (`RULE-DB-09`) MUST preserve `brain/artifacts/<session_id>/`.
  - Only permanent session hard deletion (`delete_session(..., hard=true)`) and startup orphan sweeps (when the session row no longer exists in Turso DB) purge `brain/artifacts/<session_id>/`.

### 5.2 Field-Level Configuration Schema Mapping
The configuration is decomposed into three files according to domain volatility, security tier, and reload semantics:

| Configuration Target | Contained Domain Field Groups | Security Tier | Reload Action & Timing Budget |
| :--- | :--- | :--- | :--- |
| **`config/settings.jsonc`** | - `appearance`: Theme, accent styling<br>- `vad`: Energy threshold, PTT gate, silence duration, onset<br>- `interaction`: Mode (`Passive` \| `PTT`), Pipeline (`Modular` \| `Realtime`), web search toggle<br>- `dictation`: Output mode, silence auto-stop<br>- `system`: Setup completion flag<br>- `memory`: Privacy mode, auto compaction, context share ceiling, context retrieval toggle, fact budgets, semantic cutoff, consolidation schedule, suggestion policy<br>- `engine_selectors`: Uniform `active` (`{ category, provider, model }`) and `last_selected` (`{ embedded, server, cloud }`) across `stt`, `llm`, `tts`, and `realtime` | Public (`0644`) | - Audio DSP/VAD/Memory: Dispatched via worker command ($\le 100\text{ ms}$)<br>- Engine Switch: Coalesced engine restart cycle |
| **`config/providers.jsonc`** | - `llm.servers`: Inventory of named custom servers (`id`, `name`, `url`, optional `model`/`protocol`/`api_key`)<br>- `llm.cloud_keys`: Provider API keys (`nvidia`, `openrouter`, `groq`)<br>- `tts.servers`: Inventory of named custom TTS servers (`id`, `name`, `url`, `remote_path`, `api_key`)<br>- `realtime.api_keys`: Cloud credentials per provider (`gemini_live`, `deepgram_voice_agent`) | Restricted (`0600`) | Instant hot-reload or subsystem rebind on change |
| **`config/agent.jsonc`** | - `persona`: User-customizable `<persona>` slot (`modular_prompt`, injected into the locked modular system prompt base alongside `<voice_delivery>` and `<task_execution>`; never replaces grounding/tool rules — `harness-spec.md RULE-HARN-07`) and `realtime_prompt` (reserved for future MCP tools & agent skills) | Public (`0644`) | Next-turn hot reload ($0\text{ ms}$ delay; read live on each turn) |

- **RULE-STORAGE-06 (Format Standards)**: Configuration files MUST parse as JSONC (lenient JSON permitting comments and trailing commas). Append-only transcripts MUST use JSONL (JSON Lines).
- **RULE-STORAGE-07 (Dynamic Audio Routing Exemption)**: Live microphone input and audio output devices are physical transient system states. They MUST NOT be persisted into `settings.jsonc`, but instead dynamically discovered and updated at runtime.
- **RULE-STORAGE-10 (Sparse Model Provenance Invariant)**: Per-model parameter overrides (speed, context window, temperature, threads, layers) MUST NOT be stored in `settings.jsonc` or `providers.jsonc`. They MUST persist sparsely on-demand in the Turso `models` table (`parameters` JSON column). Untouched catalog models default to catalog parameters without database rows.

### 5.3 Startup Migration Protocol
- **RULE-STORAGE-08 (Automated One-Way Migration)**: On startup before opening database connections or loading models, the system MUST execute an automated legacy layout migration:
  1. If legacy `vox.db` is found in root, move database files into `data/db/`.
  2. If legacy `cache/dictation_history.jsonl` exists, move it into `data/history/dictation.jsonl`.
  3. If legacy `crash_reports/` directory exists, move contents into `diagnostics/crashes/` and remove the old directory.
  4. Sweep and purge abandoned temporary files (`config/*.tmp`, `config/*.corrupt.*`).
  5. Apply Zero Backward Compatibility: do not create legacy symlinks.

### 5.4 Operational Logging & Diagnostics Contract
- **RULE-STORAGE-17 (Dual-Layer Structured Logging)**:
  - **File Layer (`diagnostics/logs/`)**: `vox-core` MUST emit daily rolling structured JSON Lines (`*.jsonl` / one valid JSON object per line with timestamp, level, target, thread ID, message, and active span fields) under `diagnostics/logs/` with 5-file retention and `EnvFilter` defaults.
  - **Console Layer (`stderr`)**: Human-readable ANSI console logging MUST write exclusively to `std::io::stderr` (`cli-spec.md RULE-CLI-02`), keeping `stdout` strictly clean for CLI output and JSON streams.
  - **Repeat-Boot Tolerance**: Logging initialization MUST use `try_init()` so multi-boot processes and test binaries never panic when a global subscriber is already installed.
  - **Zero Print Macros**: `crates/vox-core/src` MUST contain zero `println!` or `eprintln!` calls (`architecture-spec.md RULE-ARCH-11`).
  - **Secret Redaction & Audit Fields**: Logs MUST redact sensitive keys (API keys, auth tokens, `providers.jsonc` secrets per `RULE-STORAGE-05`). `CommandGateway::dispatch` logs `command`, `duration_ms`, and `outcome` (error variant on failure); LLM dispatches log `provider`, `model`, and real token usage when supplied; turn loops attach `tracing` spans carrying `session_id` and `turn_id`.

---

## 6. Security & Permissions Matrix

| Target Directory / File | POSIX Mode | Required Ownership | Rationale |
| :--- | :--- | :--- | :--- |
| `~/.vox/run/` | `0700` (`drwx------`) | Current user | Protects single-instance lock and IPC trigger socket. |
| `~/.vox/config/providers.jsonc` | `0600` (`-rw-------`) | Current user | Contains private cloud API tokens and endpoints. |
| `~/.vox/config/*.jsonc` | `0644` (`-rw-r--r--`) | Current user | User settings accessible to companion desktop scripts. |
| `~/.vox/data/db/` | `0700` (`drwx------`) | Current user | Personal memory, conversation transcripts, and knowledge graph. |
| `~/.vox/brain/` | `0700` (`drwx------`) | Current user | Durable agent-authored Markdown artifacts and session reports. |
| `~/.vox/diagnostics/` | `0700` (`drwx------`) | Current user | Prevents unauthorized access to crash dumps and backtraces. |

---

## 7. Architectural Decisions & Alternatives

| Decision | Choice | Rationale | Rejected Alternative |
| :--- | :--- | :--- | :--- |
| **3-Way Configuration Split** | Separate `settings.jsonc`, `providers.jsonc`, and `agent.jsonc` | Isolates secrets with file permissions (`0600`), decouples slow hardware restarts from fast cognitive prompt changes. | Monolithic `settings.json` (risks accidental credential leakage in diagnostic dumps and requires restarts for prompt tweaks). |
| **Lenient JSONC Format** | JSON with Comments and Trailing Commas | Human-readable, allows inline documentation and comments, easily parsed and edited by users. | Strict JSON (fails on trailing commas and comments) or YAML/TOML (parsing quirks, type ambiguities). |
| **Decoupled Model Weights** | `VOX_MODELS_DIR` environment override | Allows multi-gigabyte models to reside on secondary SSDs or shared volumes without filling home partition. | Mandatory fixed location under `~/.vox/models/` (forces full disk fills on smaller root partitions). |
| **Transient OS Audio State** | Zero persistence for input/output device selections | OS audio routes change dynamically (headsets plug/unplug); saving static device names causes silent failures on disconnect. | Persisting active device IDs in `settings.jsonc` (leads to stale devices and audio dropouts). |

---

## 8. Verification Criteria

- **Cache Wiping Verification**: Execute `rm -rf ~/.vox/cache/` while the application is shut down. Verify that subsequent launch succeeds without errors and that sessions, settings, and personal memory remain fully intact.
- **Model Path Override**: Set `VOX_MODELS_DIR=/custom/models/` and verify that model loading probes resolve models from the custom directory path.
- **Permission Enforcement**: File permission checks on startup verify that `config/providers.jsonc` and `run/` have modes `0600` and `0700` respectively; if too permissive, permissions are corrected automatically.
- **Turn-Hot Agent Reload**: Mutating the prompt in `config/agent.jsonc` during an active session is observed in the prompt sent to the LLM on the immediate subsequent turn without application restart.
- **Migration Verification**: Creating mock legacy files (`~/.vox/vox.db`, `~/.vox/cache/dictation_history.jsonl`) triggers migration into `data/db/` and `data/history/` on boot with 0 legacy symlinks created.
- **Voice Cache Boundary Verification**: Synthesizing previews beyond the 25 MB / 50 files limit confirms LRU eviction of the oldest preview audio files without impacting stored voice records.
- **Structured Logging Verification**: Running `vox-core` emits parseable JSONL records (with `timestamp`, `level`, `target`, `fields`, and turn span IDs when inside a turn) to `diagnostics/logs/`, readable ANSI logs exclusively to `stderr`, and zero secret values from `providers.jsonc`.
