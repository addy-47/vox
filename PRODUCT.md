# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

## Users

Knowledge workers, builders, and technical operators doing focused work who want to delegate open-ended tasks aloud without leaving their context or reading long reports.

## Product Purpose

Vox is a voice-first personal AI operator and OS-wide dictation layer. It serves two core jobs:

1. **Instant Dictation:** Hold a key, speak, and type directly into any focused application.
2. **Ambient Voice Delegation:** Speak an open-ended outcome (the *what*, not the *how*) while working on something else. Vox handles the task directly or delegates it to a capable external agent harness, mediates follow-up questions using personal memory or `ask_user`, and **speaks** a concise completion update so the user does not have to read reports.

Success means the user speaks an intent, stays in their flow, and hears the result—or a single clarifying question—only when human judgment is required.

## Positioning

Vox is **not a chatbot** and **not a coding IDE or coding harness**.

Rather than rebuilding coding-agent tools inside Vox, Vox sits *above* specialized external harnesses (such as `opencode`) as a voice-native supervisor, personal memory layer, and proactive spoken reporter. Conversations, memory, and control remain local-first on the user's machine with opt-in cloud or local model providers.

## Operating Context

- **Surfaces:** Cross-platform desktop app (Linux, macOS, Windows via Tauri + React "Liquid Space" UI), headless CLI & daemon (`vox serve`, `vox run`, `vox-trigger` hotkey binary), and Android companion (`Vox Phone` remote mic, speaker, and screen over local Wi-Fi).
- **External Harness Delegation:** Complex multi-step work (coding, spreadsheets, MCP-backed workflows, deep research) delegates to the user's configured external harness via dynamically loaded harness-specific skills (starting with `opencode`) invoked through `bash`.
- **Two-Way Mediation:** When a delegated subagent has an ambiguity or question, it asks Vox; Vox answers from personal memory and session context when possible, and escalates to the human via `ask_user` only when needed.
- **Artifacts:** Detailed deliverables (reports, plans, documents) are written as Markdown files in a session artifact directory on disk and surfaced as clickable UI links; voice output speaks concise summaries and strips raw file paths.

## Capabilities and Constraints

- **Minimal Core Tool Surface:** `bash` (desktop-only, OS-aliased subshell, required `description`, `async_after_ms` promotion), `manage_task`, `ask_user`, `search_memory`, `web_search`, and `load_skill`. File-manipulation tools (`read_file`, `write_file`, `edit_file`), `artifact`, and `set_title` are excluded to avoid coding-harness bloat (session titling runs asynchronously in the background).
- **State-Safe Proactive Updates:** Background task completions, errors, and escalations wake Vox safely: spoken immediately when `Ready`, queued at the turn boundary during an active turn, or delivered as an OS notification without hijacking audio when `Idle`.
- **Hardware & Latency Floor:** Built for CPU-first 8 GB RAM laptops with sub-800 ms time-to-first-speech, lock-free audio hot-paths, and embedded Turso MVCC storage (`~/.vox/`).
- **Open Technical Evaluation:** Live MCP subagent-to-Vox callback vs. turn-based `opencode run -s <sessionID>` continuation is flagged for System Architect blast-radius evaluation.

## Brand Commitments

- **Name:** Vox.
- **Tone & Voice:** Calm, concise, layman-friendly language in spoken replies and UI copy; internal engine, protocol, and file-path jargon stays out of speech.
- **Visual System:** Governed separately by [DESIGN.md](DESIGN.md) ("Liquid Space").

## Evidence on Hand

- Implemented core, desktop/Android app, and headless CLI under `crates/vox-core/`, `app/`, and `cli/`.
- Behavioral contracts in `docs/specs/` and external harness orchestration pattern in `.agents/skills/opencode-subagent/SKILL.md`.
- No external customer testimonials, pricing, or marketing benchmarks are claimed in this record.

## Product Principles

1. **Speak the What, Not the How.** Users express desired outcomes in natural speech; Vox decides how to execute or delegate.
2. **Orchestrate, Don't Rebuild.** Never duplicate a coding harness inside Vox; wrap and supervise specialized external harnesses via skills and `bash`.
3. **Speak Results, Link Details.** Voice is the primary delivery channel; speak concise outcomes and keep long Markdown deliverables behind clickable links.
4. **Local-First & Hardware-Respectful.** Keep audio, memory, and state on the user's device, running smoothly on 8 GB CPU-first machines.
5. **One Owner Per State.** Backend state machines govern audio, turns, and proactive wakeups so Vox never interrupts mid-sentence or hijacks idle speakers.
