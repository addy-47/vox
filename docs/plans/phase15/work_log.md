# Phase 15 Work Log

## 2026-12-12 — Phase 15 opened (migrated from Phase 14 close-out)

- **Scope:** Phase 14 closed at version 0.8.93 (Harness v2 complete). Phase 15 covers: (1) implementation of the `vox-core` / headless CLI architecture specifications recorded below, and (2) full testing, bug fixing, optimization, and evaluation of Harness v2.
- **Backlog:** Unclosed Phase 14 items migrated to `docs/plans/phase15/backlog.md`. Phase 14 backlog §6 (remote-control mDNS) closed as implemented against `remote-control-spec.md` §6.1; native barcode scanner ticket implemented in Phase 14 close-out.

## 2026-12-12 — `vox-core` & Headless CLI Architecture Specifications (Tech Lead Review Remediated)

- **Role:** Principal System Architect (`system-architect.md`, `/create-spec`).
- **Scope:** Authored top-level system architecture and CLI specifications, recorded architectural decisions in `docs/decision-framework.md` (§7 Decisions #12–#15), and aligned all sibling specs and `.agents/rules/` (including P0/P1/P2 Tech Lead review remediations). Zero production `.rs` or `.tsx` code modified.
- **New & Updated Specifications:**
  - `docs/specs/architecture-spec.md`: Defines `crates/vox-core`, `cli/vox-cli`, `cli/vox-trigger`, `app/src-tauri`, `VoxRuntime::boot` (`VoiceHost`, `HeadlessTextAgent`), 4 host ports (`EventSink` replacing `IpcEmitter` under ZBC, `AlertSink`, `HotkeyDriver`, `HostPathsConfig`), `CoreEventBus` (`remote-control-spec.md §9.2` policy), `CommandGateway` (with GUI-only carve-out and `RealCommandGateway` ZBC consolidation), `HostMode::{Exclusive, Client}`, 3-tier runtime socket/lock precedence (`RULE-ARCH-08A`), and `lint-arch.sh` dependency checks.
  - `docs/specs/cli-spec.md`: Defines `clap` v4 + `anstyle` + `anstream` adaptive styling (`NO_COLOR` compliant), bare `vox` banner/help (`v1.0`–`v2.0`) promoting to TUI (`v2.5`), unified `vox serve` (`VoiceHost`), `vox service` detached daemon/handshake/passthrough/`shutdown`, `vox run` (piped stdin / TTY exit `2`), `vox status`, `vox models`, `vox session`, `vox pair`, `vox mcp`, zero-ML `vox-trigger` (`<15 ms`), ZBC `camelCase` JSON-line `vox.sock` protocol (`subscribe_events` reserved), and Sprint 2 pure-Rust D-Bus SNI (`ksni`/`zbus` on Linux) / `tray-icon` (`macOS`/`Windows`) `--tray`.
  - `docs/decision-framework.md` (§7 Decisions #12–#15): Recorded chosen architecture, rationale, phasing, and rejected alternatives (consolidated without standalone `docs/adr/`).
- **Sibling Specs & Rules Aligned:** Updated `sidecar-spec.md`, `storage-spec.md` (renumbered duplicate `RULE-STORAGE-10` → `RULE-STORAGE-15`), `dictation-spec.md` (`dictation.idle_unload_secs` metadata & ephemeral `Stdout`), `events-spec.md` (`RULE-EVT-06` #3 Passive vs PTT alignment), `ownership-spec.md`, `ipc-spec.md` (`RULE-IPC-02` carve-out & `get_runtime_snapshot`), `notifications-spec.md` (§5.3 headless routing), `remote-control-spec.md`, `.agents/rules/architectural-invariants.md`, `.agents/rules/backend-style-guide.md`, and `.agents/rules/backend-engineer.md`. Verified zero stale `AppHandle<R>`/`mock_app()`/`DictationOnly`/`FullVoice`/`--dictation-only` drift via cross-spec `rg`.
