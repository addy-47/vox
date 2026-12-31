# AGENTS.md — Vox Workspace Rules

---

## 1. MANDATORY: Work Log Hook

> 🛑 **POST-TASK HOOK: Record Work in `work_log.md`**
> After every completed task, record your entry in `docs/plans/<current_phase>/work_log.md`.

---

## 2. Key Paths

Only paths with non-obvious rules that agents cannot infer from the codebase index.

| Path | Rules |
| ---- | ----- |
| `PRODUCT.md` | Authoritative product purpose, users, positioning, and principles (SSOT). |
| `DESIGN.md` | **Design SSOT** ("Liquid Space"): tokens, type, elevation, motion, overlay grammar. `docs/specs/design-spec.md` was merged here and removed — do not recreate it. |
| `app/src-tauri/src/` | No test logic. No benchmarks. Rust grammar order: `backend-style-guide.md §2.1`. |
| `app/src-tauri/tests/` | Named `<feature>_test.rs`. Public `vox_lib` API only. |
| `scripts/verify-targets.sh` | **The compile gate.** Always use this — never bare `cargo check` on a cross target. |
| `.agents/rules/` | Read the relevant rule file before acting in any named role. `android-style-guide.md` is mandatory for any change touching `cpal`, tray/menu, dictation, `utils/paths.rs`, model loading, `Cargo.toml` target tables, or any `cfg(`. |
| `docs/specs/` | Authoritative behavioral contracts — SSOT. Never contradict. |
| `docs/plans/phase15/` | Active phase. Plans and `work_log.md` live here. |
| `temp/.env` / `temp/server.txt` | API keys and remote GPU server creds. Not versioned. |
| `~/.vox/data/db/vox.db` | Local Turso DB. Inspect via `tursodb ~/.vox/data/db/vox.db "<SQL>"`. |

**Remote GPU server:** creds in `temp/server.txt`. **Never kill running server processes.**

---

## 3. Execution & Testing Invariants

0. **Compile Gate:** Always use script below , NEVER any shallow or ad-hoc cargo checks WITHOUT --release TO VERIFY AS THEY WILL COMPILE IN DEBUG AND WILL NOT USE OUR CACHE.
   ```bash
   ./scripts/verify-targets.sh
   ```
1. **Sequential + Release:** Run benchmarks, evals, test suites, or any cargo command one at a time. Always `--release`.
2. **Test runner (`cargo-nextest`):**
   ```bash
   RAYON_NUM_THREADS=$(nproc) OMP_NUM_THREADS=$(nproc) cargo nextest run --release --test-threads=1 --no-fail-fast
   ```
   > ⏱️ Full suite baseline: ~245.5s (excluding cold compile). Set a timeout or cron — never leave a run unmonitored.
3. **External-dependency tests (`#[ignore]`):** Run only with explicit user approval:
   ```bash
   cargo nextest run -- --ignored
   ```
4. **Tool Economy & Compilation Invariants (Mandatory & Non-Negotiable):**
   - 🛑 **HARD BAN: NEVER RUN 'cargo nextest list' UNDER ANY CIRCUMSTANCES.** It is an interactive command that hangs indefinitely in headless agent shells and halts execution.
   - **Batch First, Compile Once, Test Once:** Write all code and file changes across an entire phase before invoking `cargo`. Incremental compilation loops per file or batch are strictly forbidden. Run `./scripts/verify-targets.sh` or `cargo test --no-run --release` once at phase completion.
   - **No Single-Subtest Serial Looping:** Run the entire test binary once (`cargo test --test <binary> --release`). Never execute loops of individual `-E 'test(<name>)'` invocations across subtests.
   - **Mutation Testing Offloading:** Owned exclusively by the Test Engineer. When `temp/server.txt` is available, prioritize offloading mutation campaigns to the remote 32-core server via `scripts/mutation-runner.py --mode remote`; otherwise run `--mode local` on the remote workspace. Sequential compile-and-revert loops of single mutants on the primary workspace are strictly forbidden.
   - **Reviewer Compile Boundary:** Reviewers use `git diff` only to identify changed files, then read those files in full and enumerate upstream callers and downstream consumers across the repository. Do not re-run full cross-target compiler builds that the Test Engineer already validated.
   - **No Rapid Polling:** Rapid Polling of cargo compilation commands is forbidden; set a minimum of 2 min cron between checks using `/schedule` tool.
5. **Live-Host & Artifact Freshness Gates:** Run `./scripts/test.sh live` (wraps `scripts/live_drive.sh`) for live `vox.sock` verification, and rebuild `app/dist/` / desktop binary from a clean tree before claiming live GUI fixes. Pre-flight blind-spot checklist: `.agents/rules/testing-style-guide.md §14.1`.

---

## 4. Invariants & Gates

### 4.1 Architectural Invariants (Non-Negotiable)

**DATABASE ENGINE (NON-NEGOTIABLE):** WE DO NOT USE SQLITE. Vox exclusively uses the **Turso Database Engine** (`turso` crate: pure-Rust, async-native, MVCC concurrent writers). Never assume SQLite, C toolchains, or rusqlite locking constraints. Reference: `docs/features/turso-database-engine.md`.

**Zero Backward Compatibility (ZBC):** Break, replace, or redesign existing interfaces when that produces the better architecture. Never introduce compatibility layers or legacy paths.

**Local Turso CLI:**
```bash
tursodb ~/.vox/data/db/vox.db "SELECT name FROM sqlite_master WHERE type='table';"
```

### 4.2 Skill & Rule Gating (Mandatory Autonomous Skill Exploitation)

> 🛑 **Autonomous Skill & Rule Loading:** Vox provides 40+ specialized skills in `.agents/skills/` and `~/.gemini/config/skills/`. Agents MUST autonomously search, read, and enforce the matching skill and engineer rule files in `.agents/rules/` before acting in any role:
> - **System Architect & Orchestration:** Read `/architect` (system design), `/create-loop` (loop skeleton & milestone definition), and `/orchestrate` (subagent lifecycle, delegation topologies, and proactive cron check-ins). Enforce `architectural-invariants.md`.
> - **Writing / Modifying Tests:** Read `/create-test` and enforce `testing-style-guide.md`.
> - **Code Implementation & Refactoring:** Read `/implement` and the layer's rule file (`backend-style-guide.md`, `android-style-guide.md`, etc.).
> - **Adversarial Code & Test Review:** Read `/review`, `/review-ui`, and `testing-style-guide.md`.
> - **Debugging & Root Cause Analysis:** Read `/rca`.
> Never wait for explicit user prompting to load required skills. If a task involves a known engineering activity, exploit the corresponding skill immediately.

### 4.3 Code Style and Engineering Integrity (Non-Negotiable)

**CSG-01 — Code Hygiene:** No inline crate imports or direct crate:: path usage, excessive comments, magic numbers, or hardcoded strings and paths. Follow established repository conventions and use explicit configuration where appropriate.

**CSG-02 — Test Discipline:** Follow the test discipline and skill workflow defined in §4.2. Never write or modify tests without first reading `testing-style-guide.md` and `/create-test`.

**CSG-03 — Root Cause Over Bandaids (First-Step Diagnostic Gate):** Never patch symptoms while leaving the underlying problem unresolved. Before writing or proposing any code change, every agent MUST pause at the initial thinking step and answer these 5 mandatory diagnostic questions:
1. *What is the fundamental root cause, and is this failure caused upstream (e.g. invalid test asset, artificial delay, test harness pacing, missing prerequisite)?*
2. *Am I fixing the root cause, or patching a downstream symptom to make a test pass?*
3. *Is this solving an extremely rare synthetic edge case at the cost of production simplicity?*
4. *Is this problem already solved by established industry libraries, models, or standard protocols?*
5. *Am I hand-rolling heuristic math or complex state logic that should belong to an existing crate or neural model?*
If the failure is caused by an upstream or faulty test input, STOP immediately and report it. Never introduce ad hoc conditionals, magic multipliers, duplicate state buffers, or downstream hacks to appease a broken test. Identify the root cause and fix it at the correct architectural layer.

**CSG-04 — No Yes-Man Behavior:** Never agree with the user, orchestrator, or another agent merely to be compliant. Independently evaluate every proposed solution. Challenge incorrect assumptions, flawed designs, ambiguous requirements, and poor technical decisions. Explain why an approach is flawed and propose a better alternative. Prioritize technical correctness over agreement.

**CSG-05 — Architectural Integrity:** No hacks, architectural smells, hidden coupling, duplicated business logic, or bypassed abstractions for implementation convenience. Respect separation of concerns, module boundaries, ownership, and established contracts. Choose the smallest *sound* solution, not simply the smallest diff. Do not overengineer or introduce unnecessary abstractions either.

**CSG-06 — No Silent Compromises:** Never conceal design flaws, ignore architectural conflicts, or invent requirements to force an implementation through. Surface material risks and seek clarification when necessary. Do not claim completion without validating the implementation and reporting unresolved issues.

**CSG-07 — Tool & Compilation Economy:** Never execute incremental compilation or single-test polling loops. Plan and batch all modifications across a phase before invoking the compiler. Test the target binary in a single run. Conserve wall-clock time and cargo locks.

**Core principle:** Think critically before implementing. Diagnose before patching. Challenge before agreeing. Design before hacking. Engineering integrity takes precedence over convenience and blind compliance.

### 4.4 Subagent Orchestration & Lifecycle Invariants (Non-Negotiable)

Subagent lifecycle execution, delegation topologies, the anti-spoon-feeding protocol, proactive cron check-ins, and tool economy enforcement are governed by the [`/orchestrate`](.agents/skills/orchestrate/SKILL.md) skill.

Every system architect and parent orchestrator MUST read and strictly enforce `/orchestrate` before spawning, delegating, or managing subagents across implementation phases. Subagents must never be spoon-fed line-by-line implementations; assign explicit boundaries, spec pointers, and verifiable completion gates. Reviewers must execute as clean-room independent subagents: use `git diff` to find changed files, then review each changed file in full plus its upstream callers and downstream consumers.

---

## 5. Specifications & Spec Alignment (Non-Drift Gate)

Authoritative behavioral specifications live in [`docs/specs/`](file:///home/addy/projects/apps/vox/docs/specs/); the visual design system SSOT is the root [`DESIGN.md`](file:///home/addy/projects/apps/vox/DESIGN.md). Reading the relevant spec is mandatory before designing or modifying code; for UI work, read `DESIGN.md` as well.

> 🛑 **Spec Alignment Invariant:** Every agent must adhere strictly to the approved specifications.
> 1. **Divergence / Additions:** If behavior, commands, or schemas diverge from or are absent from the relevant spec — STOP and ask for approval. If approved, update the spec FIRST (following `/create-spec`), then write code. Specs must never quietly drift from code.
> 2. **Legacy Code:** If existing code implements behavior not captured in the spec — confirm with the user before pruning the code or updating the spec.

---

## 6. Current Phase & Work Log

> 📖 **Phase 15 (active):** Implement the `vox-core` / headless CLI architecture (`docs/specs/architecture-spec.md`, `docs/specs/cli-spec.md`), and fully test, debug, optimize, and evaluate Harness v2. All completed work and previous agent activity are recorded in [`docs/plans/phase15/work_log.md`](file:///home/addy/projects/apps/vox/docs/plans/phase15/work_log.md).
> Read `work_log.md` to understand recent milestones, established architectural patterns, and verified seam implementations.

---

## 7. Backlog

See **[Phase 15 Backlog](file:///home/addy/projects/apps/vox/docs/plans/phase15/backlog.md)** for Cloud TTS quota management, Azure speech integration, setup guide modal overhaul, remote Chatterbox provisioning, and cloud credentials in the Speech card (migrated unclosed from Phase 14).

---
