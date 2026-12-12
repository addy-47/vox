import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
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
 *           step group into separate groups, or re-introducing assistant bubble chrome.
 * SCENARIO: A StepGroupStarted carries two parallel calls; each call then starts and
 *           finishes out of order; user and assistant dialogue render beside the timeline.
 * ASSERTS:  Both parallel calls live inside ONE step group, a call card flips
 *           running -> completed from the real CallFinished payload, and only the
 *           user message keeps card border/background chrome while the timeline and
 *           assistant prose stay frameless.
 * CLASS:    concurrency
 * REQUIRES: none
 * MUTANT:   (Wiring) drop CallFinished in `activityTimelineStore.applyToolActivity`;
 *           (Behavioral) key step groups by callId instead of groupId so parallel
 *           calls split into separate groups.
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
        callSummary({ callId: "call-read", toolName: "read_file" }),
        callSummary({ callId: "call-edit", toolName: "edit_file" }),
      ],
    });

    const group = screen.getByTestId("activity-step-group");
    expect(within(group).getByText("read_file")).toBeTruthy();
    expect(within(group).getByText("edit_file")).toBeTruthy();

    apply({
      type: "call_started",
      turnId: 1,
      stepIndex: 0,
      groupId: "group-1",
      callId: "call-edit",
      toolName: "edit_file",
      args: { path: "a.txt" },
      startedAt: 1,
    });
    const editCard = screen.getByTestId("activity-call-call-edit");
    expect(within(editCard).getByText(/running/i)).toBeTruthy();

    apply({
      type: "call_finished",
      turnId: 1,
      stepIndex: 0,
      callId: "call-edit",
      status: "completed",
      durationMs: 12,
      summary: "edited a.txt",
    });
    expect(within(editCard).getByText(/completed/i)).toBeTruthy();
    expect(within(editCard).queryByText(/running/i)).toBeNull();

    apply({
      type: "call_started",
      turnId: 1,
      stepIndex: 0,
      groupId: "group-1",
      callId: "call-read",
      toolName: "read_file",
      args: { path: "a.txt" },
      startedAt: 2,
    });
    apply({
      type: "call_finished",
      turnId: 1,
      stepIndex: 0,
      callId: "call-read",
      status: "failed",
      durationMs: 3,
      error: "permission denied",
    });
    expect(within(screen.getByTestId("activity-call-call-read")).getByText(/failed/i)).toBeTruthy();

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

  it("test_d6_19_hydrated_edit_file_renders_persisted_diff_without_args", async () => {
    const user = userEvent.setup();
    render(<ActivityTimeline />);

    apply({
      type: "step_group_started",
      turnId: 3,
      stepIndex: 0,
      groupId: "g-edit",
      calls: [
        callSummary({
          callId: "edit-hydrated",
          toolName: "edit_file",
          status: "completed",
        }),
      ],
    });
    // Hydrated history carries no args.edits; the backend persisted the applied diff.
    apply({
      type: "call_finished",
      turnId: 3,
      stepIndex: 0,
      callId: "edit-hydrated",
      status: "completed",
      durationMs: 5,
      metadata: { diff: "@@ -1 +1 @@\n-old line\n+new line" },
    });

    const card = screen.getByTestId("activity-call-edit-hydrated");
    expect(within(card).queryByText(/@@ -1 \+1 @@/)).toBeNull();
    await user.click(within(card).getByRole("button"));
    expect(within(card).getByText(/@@ -1 \+1 @@/)).toBeTruthy();
    expect(within(card).getByText(/\+new line/)).toBeTruthy();
  });
});
