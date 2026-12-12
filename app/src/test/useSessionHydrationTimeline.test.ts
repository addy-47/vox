import React from "react";
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ActivityTimeline } from "@/shared/components/home/ActivityTimeline";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import { continueSession } from "@/services/pipelineService";
import { getSessionTimeline } from "@/services/persistenceService";
import { setTransport, TauriTransport } from "@/services/transport";
import { makeTransportStub, type InvokeRecord } from "@/test/harness/transportStub";
import type {
  ActivityCallSummary,
  SessionArtifactSummary,
} from "@/services/eventsService";

/**
 * SESSION HYDRATION TIMELINE SEAM
 *
 * PURPOSE:  Catch reload hydration losing parallel groups, statuses, or artifact
 *           links, and catch a backgrounded bash card fetching its log eagerly
 *           instead of on demand.
 * SCENARIO: `continueSession` and `getSessionTimeline` return historical activities
 *           and artifacts over the real IPC transport; the store hydrates from both
 *           payloads, ActivityTimeline renders them, and the user expands a
 *           backgrounded bash card.
 * ASSERTS:  The artifact link and both parallel calls render from hydration; the
 *           backgrounded bash card shows no log until expanded; expanding it invokes
 *           get_task_log_tail exactly once with the card's task id.
 * CLASS:    regression
 * REQUIRES: none
 * MUTANT:   (Wiring) drop `hydrateTimeline` in `activityTimelineStore`;
 *           (Behavioral) fetch the task log during render instead of on expand.
 */

const artifact: SessionArtifactSummary = {
  artifactId: "artifact-1",
  sessionId: 42,
  turnId: 1,
  callId: "call-artifact",
  title: "D6 Report",
  kind: "report",
  filename: "artifact-1.md",
  version: 1,
  byteSize: 20,
  createdAt: 1,
  updatedAt: 2,
};

function callSummary(
  overrides: Partial<ActivityCallSummary> &
    Pick<ActivityCallSummary, "callId" | "toolName" | "status">
): ActivityCallSummary {
  return {
    parallelGroupId: "group-1",
    outputPreview: undefined,
    error: undefined,
    durationMs: 0,
    metadata: undefined,
    ...overrides,
  };
}

let calls: InvokeRecord[] = [];

beforeEach(() => {
  calls = [];
  setTransport(
    makeTransportStub({
      calls,
      responses: {
        get_runtime_snapshot: {
          pipeline_state: "Idle",
          conversation_id: 42,
          cpu_governor: "performance",
          cpu_governor_optimal: true,
        },
        continue_session: {
          session: {
            id: 42,
            project_id: "default",
            title: "Hydrated session",
            created_at: 1,
            updated_at: 2,
            is_pinned: false,
            deleted_at: null,
            turn_count: 1,
            first_message: "hello",
            uncompacted_turns: 1,
          },
          turns: [],
          activities: [
            callSummary({
              callId: "call-read",
              toolName: "read_file",
              status: "completed",
            }),
            callSummary({
              callId: "call-edit",
              toolName: "edit_file",
              status: "completed",
            }),
          ],
          artifacts: [artifact],
        },
        get_session_timeline: {
          activities: [
            callSummary({
              callId: "call-bash",
              toolName: "bash",
              status: "backgrounded",
              parallelGroupId: "group-2",
              metadata: JSON.stringify({ taskId: "task-1" }),
            }),
          ],
          artifacts: [artifact],
        },
        get_task_log_tail: "line one\nline two",
      },
    })
  );
  useActivityTimelineStore.getState().reset();
});

afterEach(() => {
  cleanup();
  setTransport(new TauriTransport());
});

describe("session hydration timeline", () => {
  it("test_d6_15_session_hydration_and_task_log_tail_expansion", async () => {
    const user = userEvent.setup();

    const resumed = await continueSession(42);
    const timeline = await getSessionTimeline(42);

    act(() => {
      useActivityTimelineStore.getState().hydrateSession(resumed);
      useActivityTimelineStore.getState().hydrateTimeline(timeline);
    });

    render(React.createElement(ActivityTimeline));

    expect(screen.getByRole("link", { name: /D6 Report/ })).toBeTruthy();
    expect(screen.getByText("read_file")).toBeTruthy();
    expect(screen.getByText("edit_file")).toBeTruthy();

    const bashCard = screen.getByTestId("activity-call-call-bash");
    expect(bashCard.textContent).toContain("backgrounded");
    expect(calls.some((call) => call.cmd === "get_task_log_tail")).toBe(false);

    await user.click(screen.getByRole("button", { name: /view log/i }));

    const logCalls = calls.filter((call) => call.cmd === "get_task_log_tail");
    expect(logCalls).toHaveLength(1);
    expect(logCalls[0]?.args).toEqual(
      expect.objectContaining({ taskId: "task-1" })
    );
    expect(await screen.findByText(/line one/)).toBeTruthy();
  });
});
