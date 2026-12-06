# Harness v2 Architecture Master Roadmap

This document is the authoritative master tracking ledger for the Vox Harness v2 transformation.
Each domain represents an independent architectural layer executed in strict sequential order.

---

## Domain Progress Overview

```mermaid
flowchart LR
    D1["Domain 1: 3-Stream Demuxing"] --> D2["Domain 2: ReAct Step Loop"]
    D2 --> D3["Domain 3: Guardrails & Spillover"]
    D3 --> D4["Domain 4: Mid-Work Interruption"]
    D4 --> D5["Domain 5: Background Tasks"]
    D5 --> D6["Domain 6: Core Tool Registry"]
```

| # | Domain | Artifact Link | Status |
| :-: | :--- | :--- | :--- |
| **1** | **3-Stream Demuxing & Interim Speech** | [domain-1-3-stream-demuxing.md](file:///home/addy/.gemini/antigravity/brain/0c12a585-e6e0-4aad-bda8-dead1cbc64a6/domain-1-3-stream-demuxing.md) | **COMPLETED** |
| **2** | **ReAct Step Loop & Concurrency Barriers** | [domain-2-react-loop.md](file:///home/addy/.gemini/antigravity/brain/0c12a585-e6e0-4aad-bda8-dead1cbc64a6/domain-2-react-loop.md) | **COMPLETED** |
| **3** | **Loop Guardrails & Context Spillover** | [domain-3-guardrails.md](file:///home/addy/.gemini/antigravity/brain/0c12a585-e6e0-4aad-bda8-dead1cbc64a6/domain-3-guardrails.md) | **COMPLETED** |
| **4** | **Mid-Work Interruption & Step Steering** | [domain-4-interruption.md](file:///home/addy/.gemini/antigravity/brain/0c12a585-e6e0-4aad-bda8-dead1cbc64a6/domain-4-interruption.md) | **COMPLETED** |
| **5** | **Background Tasks & Proactive Wake-Up** | [domain-5-background-tasks.md](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-5-background-tasks.md) | **COMPLETED** |
| **6** | **Core Built-In Tool Registry, Timeline & Brain** | [domain-6-tool-registry-and-activity-timeline.md](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-6-tool-registry-and-activity-timeline.md) · [Plan](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-6-plan.md) | **CLEARED FOR IMPLEMENTATION** |
| **7** | **Vox Headless CLI & Self-Improving Evals** | `domain-7-cli-and-self-improving-evals.md` | Pending |

---

## Domain Checklists

### Domain 1: 3-Stream Demuxing & Interim Speech
- [x] **Discussion & Architecture Alignment:** Review v1 dropped prefix text vs v2 3-stream demuxing, `Thinking` isolation, and `InterimFiller`.
- [x] **Spec Formalization:** Lock boundary types in [harness-spec.md](file:///home/addy/projects/apps/vox/docs/specs/harness-spec.md) and [events-spec.md](file:///home/addy/projects/apps/vox/docs/specs/events-spec.md).
- [x] **Implementation Gate (User Team):** Orchestrate tickets, write unit tests, implement code, and run internal review (Batches 1–6).
- [x] **Architect Verification & Parity Audit:** Principal architect and Lead verify code diffs, target compilation gate (`verify-targets.sh`), and runtime parity.
- [x] **Domain Completed** (Closed with Lead Sign-Off)

### Domain 2: ReAct Step Loop, Concurrency Barriers & Step Commits
- [x] **Discussion & Architecture Alignment:** Review reentrant ReAct step loop, `ToolExecutionMode::{Parallel, Exclusive}` wave scheduling, immediate step persistence, and step-budget tracking.
- [x] **Spec Formalization:** Update loop state machine and tool execution contract in [harness-spec.md](file:///home/addy/projects/apps/vox/docs/specs/harness-spec.md).
- [x] **Implementation Gate (User Team):** Tickets, tests, code, and review.
- [x] **Architect Verification & Parity Audit:** Validate loop invariants, barrier concurrency, cancellation safety, and Turso DB step recording.
- [x] **Domain Completed** (Closed with Lead Sign-Off)

### Domain 3: Loop Guardrails & Context Budget Truncation
- [x] **Discussion & Architecture Alignment:** Review 2-strike signature detector (`A -> B -> A -> B`), head/tail disk spillover, and inline budget evaluation.
- [x] **Spec Formalization:** Lock guardrail rules and cache spillover layout in [harness-spec.md](file:///home/addy/projects/apps/vox/docs/specs/harness-spec.md) and [storage-spec.md](file:///home/addy/projects/apps/vox/docs/specs/storage-spec.md).
- [x] **Implementation Gate (User Team):** Tickets, tests, code, and review.
- [x] **Architect Verification & Parity Audit:** Audit guardrail test assertions and file leak protections.
- [x] **Domain Completed** (Closed with Lead Sign-Off)

### Domain 4: Two-Phase Mid-Work Interruption & Step Steering
- [x] **Discussion & Architecture Alignment:** Review `SpeechStart` hold in `Working` without killing in-flight tools, `StepInbox`, three-scenario steering engine, and two-step `Esc` / Disengage UX.
- [x] **Spec Formalization:** Update interaction state transitions in [events-spec.md](file:///home/addy/projects/apps/vox/docs/specs/events-spec.md), [ipc-spec.md](file:///home/addy/projects/apps/vox/docs/specs/ipc-spec.md), and [harness-spec.md](file:///home/addy/projects/apps/vox/docs/specs/harness-spec.md).
- [x] **Implementation Gate (User Team):** Tickets, tests, code, and review (Batches 1–3 landed in commits `7ddce6dd3`, `9ef295929`, and `e40eb7f1e`).
- [x] **Architect Verification & Parity Audit:** 50/50 test suites green, 10/10 remote mutants killed (100.0%), and reviewer clean-room approval.
- [x] **Domain Completed** (Closed with Lead Sign-Off)

### Domain 5: Background Tasks, Timeout Promotion & Router Wake-Up
- [x] **Discussion & Architecture Alignment:** Review `BackgroundTaskManager`, 5s auto-promotion on shell tasks, and proactive voice wake-ups on `Ready`.
- [x] **Spec Formalization:** Lock task lifecycle events and router dispatch in [events-spec.md](file:///home/addy/projects/apps/vox/docs/specs/events-spec.md), [ipc-spec.md](file:///home/addy/projects/apps/vox/docs/specs/ipc-spec.md), and [domain-5-background-tasks.md](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-5-background-tasks.md).
- [x] **Implementation Gate (User Team):** Tickets, tests, code, and review (Batches 1–6).
- [x] **Architect Verification & Parity Audit:** Cross-platform process trees, 13/13 mutants killed, 581/581 backend tests & 276/276 frontend tests green.
- [x] **Domain Completed** (Closed with Lead Sign-Off)

### Domain 6: Foundational Built-In Tool Registry, Activity Timeline & Vox Brain
- [x] **Discussion & Architecture Alignment:** Remove `ToolExecutionMode` via `FileLockRegistry`, 10 universal tools (split `write_file`/`edit_file`), same-turn `AwaitingInput` + Bottom Drawer + voice draft, `ai-elements` frameless timeline, `~/.vox/brain/` + 2-column split UI.
- [x] **Spec Formalization:** Lock vertical contract in `docs/specs/` and [domain-6-tool-registry-and-activity-timeline.md](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-6-tool-registry-and-activity-timeline.md); create [domain-6-plan.md](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-6-plan.md) & [domain-6-checklist.md](file:///home/addy/projects/apps/vox/docs/plans/phase14/domain-6-checklist.md).
- [ ] **Implementation Gate (User Team):** Red-Seam First / TDD across Checkpoints A, B, and C.
- [ ] **Architect Verification & Parity Audit:** Adversarial review, CUJ tracing, mutation proof, and compile/test gates.
- [ ] **Domain Completed**

### Domain 7: Vox Headless CLI, Honest Benchmark Suite & Self-Improving Harness
- [ ] **Discussion & Architecture Alignment:** Thin headless `vox-cli` adapter over `vox_lib::harness`, Terminal-Bench / SWE-bench adapters, `/create-eval` near-miss distributions, and offline ADAS/RHI loop.
- [ ] **Spec Formalization:** Author `domain-7-cli-and-self-improving-evals.md`.
- [ ] **Implementation Gate (User Team):** Tickets, tests, evals, and review.
- [ ] **Architect Verification & Parity Audit:** Held-out regression verification.
- [ ] **Domain Completed**
