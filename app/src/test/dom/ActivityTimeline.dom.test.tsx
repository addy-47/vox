import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { ActivityTimeline } from "@/shared/components/home/ActivityTimeline";
import { DialogueBubble } from "@/shared/components/home/DialogueBubble";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import type {
  ActivityCallSummary,
  ToolActivityPayload,
} from "@/services/eventsService";

/**
 * EVENT ACTIVITY TIMELINE DOM SEAM
 *
 * PURPOSE:  Catch the timeline dropping live tool events, splitting one parallel
 *           step group into separate groups, re-introducing assistant bubble chrome,
 *           or hiding the bash command preview / duration / failure state.
 * SCENARIO: A StepGroupStarted carries two parallel calls; each call then starts and
 *           finishes out of order; a bash call carries a human description, an old
 *           bash call carries only its command, and a persisted row carries neither.
 * ASSERTS:  Both parallel calls live inside ONE step group, a call card flips
 *           running -> completed from the real CallFinished payload, bash rows prefer
 *           the description as primary label while showing a concise command preview
 *           and duration_ms (including 0 ms on failures), and only the user message
 *           keeps card border/background chrome while the timeline and assistant prose
 *           stay frameless.
 * CLASS:    concurrency
 * REQUIRES: none
 * MUTANT:   (Wiring) drop CallFinished in `activityTimelineStore.applyToolActivity`;
 *           (Behavioral) key step groups by callId instead of groupId so parallel
 *           calls split into separate groups; (Behavioral) label bash rows with the
 *           tool name instead of `description`.
 */

function callSummary(
  overrides: Partial<ActivityCallSummary> &
    Pick<ActivityCallSummary, "callId" | "toolName">
): ActivityCallSummary {
  return {
    status: "pending",
    parallelGroupId: "group-1",
    outputPreview: undefined,
    error: undefined,
    durationMs: 0,
    metadata: undefined,
    ...overrides,
  };
}

function apply(payload: ToolActivityPayload): void {
  act(() => {
    useActivityTimelineStore.getState().applyToolActivity(payload);
  });
}

beforeEach(() => {
  useActivityTimelineStore.getState().reset();
  useActivityTimelineStore.setState({ stepGroups: [], pendingQuestion: null, voiceDraft: "" });
});

afterEach(cleanup);

describe("ActivityTimeline live group rendering", () => {
  it("test_d6_12_activity_timeline_live_groups_parallel_clusters_and_frameless_prose", () => {
    render(<ActivityTimeline />);

    apply({
      type: "step_group_started",
      turnId: 1,
      stepIndex: 0,
      groupId: "group-1",
      calls: [
        callSummary({ callId: "call-bash", toolName: "bash" }),
        callSummary({ callId: "call-task", toolName: "manage_task" }),
      ],
    });

    const group = screen.getByTestId("activity-step-group");
    expect(within(group).getByText("bash")).toBeTruthy();
    expect(within(group).getByText("manage_task")).toBeTruthy();

    apply({
      type: "call_started",
      turnId: 1,
      stepIndex: 0,
      groupId: "group-1",
      callId: "call-task",
      toolName: "manage_task",
      args: { action: "list" },
      startedAt: 1,
    });
    const taskCard = screen.getByTestId("activity-call-call-task");
    expect(within(taskCard).getByText(/running/i)).toBeTruthy();

    apply({
      type: "call_finished",
      turnId: 1,
      stepIndex: 0,
      callId: "call-task",
      status: "completed",
      durationMs: 12,
      summary: "listed tasks",
    });
    expect(within(taskCard).getByText(/completed/i)).toBeTruthy();
    expect(within(taskCard).queryByText(/running/i)).toBeNull();

    apply({
      type: "call_started",
      turnId: 1,
      stepIndex: 0,
      groupId: "group-1",
      callId: "call-bash",
      toolName: "bash",
      args: { command: "ls" },
      startedAt: 2,
    });
    apply({
      type: "call_finished",
      turnId: 1,
      stepIndex: 0,
      callId: "call-bash",
      status: "failed",
      durationMs: 0,
      error: "missing required field: command",
    });
    const failedBash = screen.getByTestId("activity-call-call-bash");
    expect(within(failedBash).getByText(/failed/i)).toBeTruthy();
    expect(within(failedBash).getByTestId("activity-call-duration").textContent).toBe("0 ms");
    expect(failedBash.className).toContain("border-[rgba(var(--error),0.6)]");
    expect(within(taskCard).getByTestId("activity-call-duration").textContent).toBe("12 ms");

    // One group, two parallel calls: the group identity is the payload groupId.
    expect(screen.getAllByTestId("activity-step-group")).toHaveLength(1);
    expect(within(screen.getByTestId("activity-step-group")).getAllByTestId("activity-call")).toHaveLength(2);

    // Frameless agent surface: timeline root carries no card chrome.
    const timelineRoot = screen.getByTestId("activity-timeline");
    expect(timelineRoot.className).not.toContain("border");
    expect(timelineRoot.className).not.toContain("bg-[rgb(var(--card))]");

    // User messages stay in a bubble; assistant prose is frameless.
    render(
      <>
        <DialogueBubble role="user" content="show me the tool run" />
        <DialogueBubble role="assistant" content="here is the summary" />
      </>
    );
    const userBubble = screen.getByText("show me the tool run").closest(".rounded-xl");
    const assistantBubble = screen.getByText("here is the summary").closest(".rounded-xl");
    expect(userBubble).not.toBeNull();
    // Assistant prose is frameless: no rounded card surface at all.
    expect(assistantBubble).toBeNull();
    expect(userBubble?.className).toContain("border");
    expect(userBubble?.className).toContain("bg-[rgba(var(--accent),0.10)]");
    expect(userBubble?.className).toContain("border-[rgba(var(--accent),0.22)]");
    expect(userBubble?.className).not.toContain("shadow-md");
  });

  it("test_d6_19_bash_rows_show_description_and_fall_back_to_command", () => {
    render(<ActivityTimeline />);

    const longCommand = `cargo test --release ${"x".repeat(200)}`;

    apply({
      type: "step_group_started",
      turnId: 2,
      stepIndex: 0,
      groupId: "g-bash",
      calls: [
        callSummary({ callId: "bash-described", toolName: "bash" }),
        callSummary({ callId: "bash-command", toolName: "bash" }),
        callSummary({ callId: "bash-persisted", toolName: "bash", status: "completed" }),
      ],
    });

    apply({
      type: "call_started",
      turnId: 2,
      stepIndex: 0,
      groupId: "g-bash",
      callId: "bash-described",
      toolName: "bash",
      args: { command: "rm -rf build", description: "Cleaning build output" },
      description: "Cleaning build output",
      startedAt: 1,
    });
    apply({
      type: "call_started",
      turnId: 2,
      stepIndex: 0,
      groupId: "g-bash",
      callId: "bash-command",
      toolName: "bash",
      args: { command: longCommand },
      startedAt: 2,
    });

    // New rows: the human description is the primary label, with a concise command preview alongside.
    const described = screen.getByTestId("activity-call-bash-described");
    expect(within(described).getByText("Cleaning build output")).toBeTruthy();
    expect(within(described).getByTestId("activity-call-command").textContent).toBe("rm -rf build");

    // Old rows without a description fall back to the truncated command without duplicating it.
    const legacy = screen.getByTestId("activity-call-bash-command");
    expect(within(legacy).getByText(`${longCommand.slice(0, 120)}…`)).toBeTruthy();
    expect(within(legacy).queryByTestId("activity-call-command")).toBeNull();

    // Persisted rows carry neither description nor args: the tool name remains.
    expect(within(screen.getByTestId("activity-call-bash-persisted")).getByText("bash")).toBeTruthy();

    // Non-finite durations (e.g. missing/NaN field) omit the badge instead of showing "NaN s".
    apply({
      type: "call_finished",
      turnId: 2,
      stepIndex: 0,
      callId: "bash-persisted",
      status: "completed",
      durationMs: Number.NaN,
    });
    expect(within(screen.getByTestId("activity-call-bash-persisted")).queryByTestId("activity-call-duration")).toBeNull();
  });
});
