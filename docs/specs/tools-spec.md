# Agentic Tools Specification

## 1. Intent & Scope

### 1.1 Lane
Behavioral & Interface Specification. Defines the universal tool runtime contract, provider wire normalization, capability gating, persistence scratchpad rules, and the 6-tool core catalog for Vox.

### 1.2 Purpose
Give the Harness a single, small, provider-agnostic tool contract without duplicating coding-agent tools inside Vox (`PRODUCT.md`). External scraping/ranking internals for `web_search` live in [nexus-web-scraper.md](file:///home/addy/projects/apps/vox/docs/features/nexus-web-scraper.md). Prompt assembly, KV-cache rules, progressive skill disclosure, and loop ceilings live in [harness-spec.md](file:///home/addy/projects/apps/vox/docs/specs/harness-spec.md).

### 1.3 Out of Scope
- `nexus-rs` multi-engine scraping, TLS fingerprinting, SSRF pinning, HTML extraction, and ranking algorithms (see `docs/features/nexus-web-scraper.md`).
- Memory extraction, consolidation, and personal profile semantics (see `memory-spec.md`).
- Cognitive step loop, compaction, and TTS link-stripping rules (see `harness-spec.md`).
- Disk artifact directory lifecycle (see `storage-spec.md RULE-STORAGE-14`).

---

## 2. User Stories

| ID | Story |
| :--- | :--- |
| **US-TOOL-01** | As a user, I want the assistant to run independent tools in parallel without blocking audio playback, so responses stay responsive. |
| **US-TOOL-02** | As a user, I want a failing or timed-out tool to return a structured observation instead of aborting my turn, so the assistant can explain or recover verbally. |
| **US-TOOL-03** | As a desktop user, I want long shell or delegated harness commands to move to the background cleanly with a readable summary label and notify me when finished. |
| **US-TOOL-04** | As a user on Android or desktop, I want Vox to load skill instructions on demand without needing file-editing tools. |
| **US-TOOL-05** | As a user asking about past work or current events, I want grounded memory and web observations delivered within the context budget and safe from prompt injection. |
| **US-TOOL-06** | As a user answering a clarifying question, I want the assistant to pause cleanly inside the same turn and resume once I respond or skip. |

---

## 3. Universal Tool Runtime Contract

### 3.1 Axioms & Rules
- **RULE-TOOL-01 (Model Proposes, Harness Disposes)**: The LLM proposes invocations; the Harness validates eligibility, enforces timeouts and budgets, executes off the audio/router hot-paths, and owns all state transitions.
- **RULE-TOOL-02 (Universal Interface — ZBC)**: Every tool is an async function with a name, description, JSON Schema parameters (no JSON Schema `default` keywords incompatible with Gemini), and a canonical `ToolResult`. Tools MUST NOT declare execution flow categories (`Terminal` / `NonTerminal`, `ToolExecutionMode`) or speech parameters (`spoken_filler`, `spoken_response`).
- **RULE-TOOL-03 (Canonical Ingress Normalization)**: Provider adapters MUST translate tool declarations and buffered complete call arguments into canonical definitions/calls/results before reaching the Harness:
  - *Modular HTTP/SSE:* OpenAI-compatible (`tools[].function`, `delta.tool_calls[]`), Gemini REST (`functionDeclarations`, `parts[].functionCall`), Ollama (`/api/chat` `message.tool_calls[]`), and local GGUF textual fallback (`<tool_call>{...}</tool_call>` stripped before TTS).
  - *Realtime S2S WebSocket:* Gemini Live (`setup.tools` / `serverContent.toolCall` / `toolResponse`) and Deepgram Agent (`functions` / `FunctionCallRequest` / `FunctionCallResponse`).
- **RULE-TOOL-04 (Capability Gate)**: Modular models MUST have tool-calling capability verified from persistent cache or a 4.0s blocking boot probe before entering `Ready` (embedded GGUF checks the manifest). Transient network timeouts are session-scoped. Unsupported models emit a persistent notification (`group_key: "model_tool_unsupported"`) and run text-only.
- **RULE-TOOL-05 (Parallel Batch & `ask_user` Partition)**: Multi-tool batches run concurrently via `join_all`. If `ask_user` appears at `ask_idx`, `calls[0..ask_idx]` run concurrently, `ask_user` runs alone awaiting router-owned `oneshot` resolution, and `calls[ask_idx + 1..]` receive deterministic skipped fallback observations (`is_error: true`) without spawning.
- **RULE-TOOL-06 (Failure & Timeout Isolation)**: Tool failures, malformed args, panics, or deadlines MUST NOT abort the turn. Return `ToolResult { is_error: true, content: <sanitized> }` and let the model recover. Every tool except `ask_user` (`handles_own_timeout() == true`) and `bash` (auto-promotes after `async_after_ms` with **no hard kill timeout**) runs under a per-tool deadline linked to the turn `CancellationToken`.
- **RULE-TOOL-07 (Domain Filtering)**: Each tool declares `ToolDomain::{Modular, Realtime, All}`. `Modular` tools are hidden in Realtime sessions; `Realtime` tools are hidden in Modular sessions; `All` tools are available in both (subject to platform gates such as desktop-only `bash`).
- **RULE-TOOL-08 (Scratchpad Persistence)**: Spoken dialogue lives strictly in `turns`. Tool calls persist in `session_tool_calls` (no `tool_kind` column), with an idempotent session row self-heal before insert and `StepCompleted` dispatched before `ToolCallExecuted` (`db-spec.md §5.12`). Context budget ceilings come exclusively from `ContextBudgetStage` via `ToolExecutionContext`.

---

## 4. Core Tool Catalog (6 Tools)

File-manipulation tools (`read_file`, `write_file`, `edit_file`), `artifact`, `set_title`, and `FileLockRegistry` are permanently removed (`ZBC`). Session titling runs as a background async task rather than a model-invoked tool (`harness-spec.md RULE-HARN-21`), keeping the `tools` array constant across the entire session.

| # | Tool | Domain / Platform | Key Parameters | Behavioral Contract |
| :--- | :--- | :--- | :--- | :--- |
| 1 | **`search_memory`** | `All` | `query` (string, req) | Searches active episodic facts (`objective`, `workdone`, `blocker`, `next_step`, `pitfall`). **Excludes** `personal` facts (owned by `<user_identity>`). Uses hybrid dense cosine (`all-MiniLM-L6-v2` 384-d) + sparse FTS5 BM25 fused via RRF ($k_{\text{rrf}} = 60$). Harness enforces `top_k_facts` (default `10`, clamp `1..=100`) and `semantic_similarity_cutoff` (default `0.35`, clamp `0.0..=1.0`). 10s deadline; empty results return a normal observation, not an error. |
| 2 | **`web_search`** | `Modular` *(gated by `interaction.web_search_enabled`, default `true`)* | `query` (req), `time_filter` (`any\|day\|week\|month\|year`), `ranking_mode` (`sparse\|dense\|hybrid`), `deadline_ms`, `max_passages` (`1..=10`, default `5`) | Delegates retrieval to stateless `nexus-rs` (details in `docs/features/nexus-web-scraper.md`). See §4.1 below for Vox-side contract. |
| 3 | **`bash`** | `All` (**desktop-only**; hidden on Android/iOS) | `command` (req), `description` (opt; short 1-line UI timeline label preferred, fallback `"Run command"`), `async_after_ms` (int, default `5000`, range `200..=120_000`) | Isolated process-group subshell (`bash` on Linux/macOS; Windows precedence `pwsh` → `powershell.exe` → `cmd /C`). Waits `async_after_ms` before auto-promoting to background. Promoted tasks have **no hard ceiling timeout** and notify Vox via `on_task_finished` (enriched with `description` and bounded log tail). Replaces legacy `run_in_background`. |
| 4 | **`manage_task`** | `All` | `action` (`list\|status\|kill\|kill_all`), `task_id?` | Lists background tasks, reads disk log tails, and terminates task process groups. |
| 5 | **`ask_user`** | `Modular` | `questions: [{ header, question, options?, multiple? }]` | Suspends within the active turn (`InteractionState::AwaitingInput`), prompts via Bottom Drawer + TTS + voice-to-input-box routing, and resumes on `UserAnswerSubmitted` (submit or skip). |
| 6 | **`load_skill`** | `All` (`TruncationPolicy::None`) | `name` (string, req) | Validates `name` against `SkillCatalog`, strips YAML frontmatter, and returns `<skill_content name="...">...</skill_content>` plus sibling `references/` and `scripts/` paths without mutating Message 0 (`harness-spec.md RULE-HARN-19`). |

### 4.1 `web_search` Vox-Side Contract
All search fanout, SSRF socket-pinning, HTML extraction, chunking, and ranking internals belong to `nexus-rs` (`docs/features/nexus-web-scraper.md`). Vox owns only:
1. **Deadline Clamping & Watchdog**: Default deadline by mode (`4000ms` sparse, `5000ms` dense, `5500ms` hybrid), clamped to `1000..=12000ms` (`fanout_budget_ms = clamp(effective * 0.18, 1000, 3000)`). Outer harness watchdog is `13000ms`. Execution is wrapped in `catch_unwind` returning `panic_recovered` on internal panic.
2. **Budget Clamping (Progressive Popping)**: Token ceiling is `min(remaining_tokens * 0.30, 2000)` from `ContextBudgetStage`; each passage caps at `2000` chars on word boundaries. If oversized, pop the lowest-ranked passage until it fits. Never withhold all results on minor overshoot; return `budget_constrained` only if zero passages fit.
3. **Structured Output & Failure Attribution**: Success returns `<web_search_evidence>` with source URLs, titles, ranks, scores, and stage durations. Failures/empties never abort the turn and return `<web_search_status>` with `code` (`deadline.hit`, `network.failed`, `empty_results`, `panic_recovered`), `failure_class` (`no_hits`, `fetch_starved`, `answer_absent`, `low_score_floor`, `thin_evidence`, `budget_exhausted`), `retry_recommended`, and stage counters (`raw_hits`, `pages_fetched`, `pages_extracted`, `passages_generated`, `passages_delivered`). Single-passage results fail closed as `thin_evidence`.
4. **Prompt-Injection & TTS Hygiene**: Wrap untrusted content in `<web_search_evidence>` with a system-prompt negative guard forbidding instruction execution. Flatten Markdown links, decode HTML entities, and strip fenced code blocks/breadcrumbs from passages before TTS.
5. **Working History Retention**: Retain admitted evidence in conversation history across the session so follow-up questions resolve with zero extra searches.

---

## 5. Decisions & Alternatives

| Decision | Choice | Rationale | Rejected Alternative |
| :--- | :--- | :--- | :--- |
| **Core Tool Count** | 6 tools (prune `read_file`/`write_file`/`edit_file`/`artifact`/`set_title`) | Vox orchestrates external harnesses via `bash` + skills; background titling keeps the `tools` array constant across turns (no Turn 1 KV-cache miss). | Keeping 10 tools + `FileLockRegistry` or tool-gated `set_title`. |
| **Skill Loading** | Dedicated `load_skill` tool | Works on Android (no `bash`), avoids `TruncationStage` clipping, keeps Message 0 KV-cache stable, emits clean timeline rows. | Shelling out to `cat SKILL.md` via `bash`. |
| **Background `bash`** | `async_after_ms` (`200..=120_000`), no hard kill timeout | Lets `opencode` promote fast without arbitrary kill risk on long legitimate jobs. | Boolean `run_in_background` or arbitrary 10-min ceiling timeout. |
| **Single Spec File** | Consolidate into `docs/specs/tools-spec.md` | 6 concise tools do not justify a multi-file directory with overlapping docs. | Separate `lld.md` + per-tool files. |

---

## 6. Verification Criteria

- **Universal Contract**: `ToolRegistry::with_default_tools()` registers exactly the 6 desktop tools (5 on Android/iOS without `bash`), with zero `spoken_filler`/`spoken_response`/`default` schema fields.
- **Batch Partitioning**: A batch `[tool_a, ask_user, tool_b]` runs `tool_a`, suspends at `ask_user`, and returns a deterministic skipped error for `tool_b` without executing it.
- **`bash` Contract**: Schema rejects out-of-range `async_after_ms`, accepts any non-empty `description` without hard word-count failure (defaults to `"Run command"` when omitted/blank, truncated at UI display), and background promotion occurs at `async_after_ms` with no kill timer.
- **`web_search` Isolation**: Oversized responses pop lowest-rank passages to fit `token_ceiling`; timeouts, panics, and empty results return `<web_search_status>` without aborting the turn.
- **`search_memory` Scope**: Personal facts never appear in `search_memory` results; empty matches return a non-error observation.
- **`load_skill` Integrity**: Returns untruncated body with frontmatter stripped plus sibling asset paths; rejects unknown skill names.

---

## 7. Open Questions

*None — deferred items (multi-turn rollback engine, compensating action registry) remain outside Phase 15 scope.*
