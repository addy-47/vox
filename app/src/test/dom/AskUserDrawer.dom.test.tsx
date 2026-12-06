import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AskUserDrawer } from "@/shared/components/home/AskUserDrawer";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import { useSessionStore } from "@/store/sessionStore";
import { useVoiceSessionStream } from "@/shared/hooks/useVoiceSessionStream";
import {
  setTransport,
  TauriTransport,
  type Transport,
  type UnlistenFn,
} from "@/services/transport";
import type { InteractionState, ToolActivityPayload } from "@/services/eventsService";

vi.mock("@/services/pipelineService", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/services/pipelineService")>();
  return { ...actual, submitUserAnswer: vi.fn() };
});

import { submitUserAnswer } from "@/services/pipelineService";

/**
 * ASK USER DRAWER DOM SEAM
 *
 * PURPOSE:  Catch the question drawer not opening on QuestionPrompted, ignoring
 *           live voice text while AwaitingInput, or submitting the wrong answer shape.
 * SCENARIO: The real voice-session hook receives QuestionPrompted, AwaitingInput,
 *           and a final transcript over the transport; the user selects an option,
 *           submits, then re-opens and skips.
 * ASSERTS:  No dialog exists before the prompt; the prompt opens the drawer; the final
 *           transcript fills the active question input; Submit sends one structured
 *           UserQuestionAnswer[] with skipped=false; Skip sends skipped=true.
 * CLASS:    state-machine
 * REQUIRES: none
 * MUTANT:   (Wiring) drop `tool_activity` in `useVoiceSessionStream`;
 *           (Behavioral) route transcript text to the main transcript instead of the
 *           pending question when interactionState is AwaitingInput.
 */

type Handler = (event: { payload: unknown }) => void;
let handlers: Map<string, Set<Handler>> = new Map();

function installTransport(): void {
  const stub: Transport = {
    invoke<T>(): Promise<T> {
      return Promise.resolve(null as unknown as T);
    },
    listen<T>(event: string, capture: (event: { payload: T }) => void): Promise<UnlistenFn> {
      if (!handlers.has(event)) handlers.set(event, new Set());
      handlers.get(event)!.add(capture as unknown as Handler);
      return Promise.resolve(() => {
        handlers.get(event)?.delete(capture as unknown as Handler);
      });
    },
    convertFileSrc(path: string): string {
      return path;
    },
  };
  setTransport(stub);
}

function emit(event: string, payload: unknown): void {
  act(() => {
    handlers.get(event)?.forEach((handler) => handler({ payload }));
  });
}

function Harness(): React.ReactElement {
  useVoiceSessionStream({
    onStateChanged: (payload) => {
      useSessionStore.getState().setInteractionState(payload.state as InteractionState);
    },
    onSettingsUpdated: () => {},
    onHydrated: () => {},
  });
  return <AskUserDrawer />;
}

function promptQuestion(): void {
  const payload: ToolActivityPayload = {
    type: "question_prompted",
    turnId: 9,
    callId: "call-q",
    questions: [
      {
        header: "Engine",
        question: "Which database engine?",
        options: [{ label: "Turso" }, { label: "Other" }],
        multiple: false,
      },
    ],
  };
  emit("tool_activity", payload);
}

beforeEach(() => {
  handlers = new Map();
  installTransport();
  useSessionStore.setState({ interactionState: "Idle", activeSessionId: 55 });
  useActivityTimelineStore.getState().reset();
  vi.mocked(submitUserAnswer).mockReset();
  vi.mocked(submitUserAnswer).mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  setTransport(new TauriTransport());
});

describe("AskUserDrawer voice draft and submit", () => {
  it("test_d6_13_ask_user_bottom_drawer_options_voice_draft_skip_and_submit", async () => {
    const user = userEvent.setup();
    render(<Harness />);

    await waitFor(() => {
      expect(handlers.get("tool_activity")?.size ?? 0).toBe(1);
    });

    expect(screen.queryByRole("dialog")).toBeNull();

    promptQuestion();
    expect(screen.getByRole("dialog")).toBeTruthy();
    expect(screen.getByText("Which database engine?")).toBeTruthy();

    emit("state_changed", {
      owner: "Assistant",
      state: "AwaitingInput",
      turn_id: 9,
    });
    emit("transcript_final", {
      turn_id: 9,
      text: "use Turso",
      owner: "Assistant",
    });

    const input = screen.getByDisplayValue("use Turso") as HTMLInputElement;
    expect(input).toBeTruthy();

    await user.click(screen.getByRole("button", { name: /Turso/ }));
    await user.click(screen.getByRole("button", { name: /Submit/ }));

    expect(submitUserAnswer).toHaveBeenCalledTimes(1);
    expect(submitUserAnswer).toHaveBeenCalledWith(
      55,
      9,
      "call-q",
      [
        expect.objectContaining({
          questionIndex: 0,
          header: "Engine",
          selected: ["Turso"],
          customText: "use Turso",
        }),
      ],
      false
    );

    promptQuestion();
    await user.click(screen.getByRole("button", { name: /Skip/ }));

    expect(submitUserAnswer).toHaveBeenCalledTimes(2);
    expect(submitUserAnswer).toHaveBeenLastCalledWith(55, 9, "call-q", [], true);
  });
});
