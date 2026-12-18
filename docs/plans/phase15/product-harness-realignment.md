# Phase 15 Product & Harness Realignment Brief (For System Architect)

> **Status:** Product decisions locked with user (2026-12-17). No code or technical specs modified in this pass.  
> **Authoritative Product Record:** [`PRODUCT.md`](../../../PRODUCT.md) (replaces deleted `docs/vision.md`).

---

## 1. Core Product Shift

Vox is **not** a coding agent or coding harness. Vox is a **voice-first personal AI operator and OS-wide dictation layer** built around an ambient "speak the *what*, not the *how*" workflow:

1. User speaks an open-ended task while working on something else (e.g., building a spreadsheet, running a research workflow, or coding).
2. Vox handles simple tasks directly or delegates complex multi-step work to a configured external agent harness (initially `opencode`) via dynamically loaded harness skills and `bash`.
3. If the delegated subagent has a question, it asks Vox; Vox answers from personal memory/context when possible or escalates to the user via `ask_user`.
4. When the task finishes, Vox **speaks** a concise update so the user does not have to read a long report.

---

## 2. Locked Harness & UX Decisions

### 2.1 Minimal Core Tool Surface (6 Tools)
Prune coding-harness bloat from `ToolRegistry`:

- **Keep (6 tools):** `bash`, `manage_task`, `ask_user`, `search_memory`, `web_search`, `set_title`.
- **Remove (4 tools):** `read_file`, `write_file`, `edit_file`, `artifact` (plus `FileLockRegistry` if no longer needed).
- **Platform gating:** `bash` is **desktop-only** (`Linux`, `macOS`, `Windows`) and hidden on Android (`ToolDomain` / platform capability gate).

### 2.2 `bash` Tool Contract
- **Keep tool name `bash`** (industry standard in Claude Code / OpenCode; LLMs reliably target it).
- **OS shell aliasing:** Keep isolated subshell + process-group execution (`tasks/manager.rs`), mapping to native OS shells underneath (`bash` on Linux/macOS, Windows shell — evaluate `powershell`/`pwsh` vs `cmd /C` for Windows ergonomics).
- **Required `description` parameter:** Short 2–5 word summary of the command for the UI Activity Timeline (replaces raw shell command clutter).
- **Replace `run_in_background: bool` with `async_after_ms: integer`:** Wait up to `async_after_ms` (e.g. default `5000` ms) for synchronous completion before auto-promoting to background; allows low values (e.g. `500` ms) for instant async launch of external harnesses like `opencode` without dead voice silence, paired with a hard ceiling timeout.

### 2.3 Delegation & Two-Way Mediation (Open Architect Evaluation)
- **Skill-driven delegation:** User configures their preferred external harness (initial target: `opencode`). Vox dynamically loads the matching harness skill (e.g. `.agents/skills/opencode-subagent/SKILL.md`) into context and invokes it via `bash` + `manage_task`.
- **Two-way question loop — evaluate Option A vs. Option B for effort & blast radius:**
  - **Option A (Turn-based continuation):** Headless `opencode run -s <sessionID>` exits with a question/status; Vox wakes up, resolves from memory or `ask_user`, and resumes via `opencode run "<answer>" -s <sessionID>`. Zero new wire protocol.
  - **Option B (Live MCP bridge):** External harness calls a Vox MCP tool mid-run to query memory or escalate to `ask_user` without exiting. Architecturally cleaner long-term (aligns with `vox mcp` roadmap), higher implementation scope.

### 2.4 Proactive Task Wakeups (State-Safe Delivery)
Background tasks (`bash` / delegated harnesses) must notify Vox on completion, failure, or escalation rather than requiring the user to poll:
- **Session `Ready`:** Wake Vox and speak the concise update immediately.
- **Mid-turn (`Thinking` / `Working` / `Speaking` / `Listening`):** Queue at the turn boundary (`StepInbox` / existing router latches) — never interrupt active speech.
- **Session `Idle`:** Emit an OS notification (via `AlertSink` / `notifications-spec.md`) — never hijack speakers when disengaged.

### 2.5 Disk-Based Artifacts (Replacing `artifact` Tool)
- **Prompt convention:** Two lines in the system prompt specify the session artifact folder on disk (e.g. `~/.vox/brain/artifacts/<session_id>/`). The model creates/updates Markdown files via `bash`.
- **UI & discovery:** Model includes clickable Markdown links (`[Title](path)`) in its text response. Clicking opens `ArtifactViewerPanel`; the session UI scans the artifact directory on disk so prior artifacts remain browsable without the `session_artifacts` DB table or `ArtifactReady` tool events.
- **Voice hygiene:** TTS / `ClauseChunker` must strip raw file paths/URLs from Markdown links so Vox never reads `/home/...` aloud.

---

## 3. Specs & Docs Impacted (For System Architect Follow-Up)

1. [`docs/specs/harness-spec.md`](../../specs/harness-spec.md) — Tool catalog pruning, dynamic skill injection in prompt assembly, `StepInbox` / background task wakeup wiring, TTS Markdown link path stripping.
2. [`docs/specs/tools-specs/lld.md`](../../specs/tools-specs/lld.md) — `bash` schema (`description`, `async_after_ms`, desktop-only gating), removal of `read_file`/`write_file`/`edit_file`/`artifact`.
3. [`docs/specs/db-spec.md`](../../specs/db-spec.md) — Deprecation/removal of `session_artifacts` table if disk-only discovery is adopted (`ZBC`).
4. [`docs/specs/cli-spec.md`](../../specs/cli-spec.md) — `vox mcp` / skill-based delegation alignment if Option B is chosen.
5. Note on [`DESIGN.md`](../../../DESIGN.md) vs. [`docs/specs/design-spec.md`](../../specs/design-spec.md): Both files exist with minor drift; consolidate or sync when convenient.
