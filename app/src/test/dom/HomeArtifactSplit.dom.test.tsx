import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { Home } from "@/pages/Home";
import { Markdown } from "@/shared/ui/Markdown";
import { ActivityTimeline } from "@/shared/components/home/ActivityTimeline";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import { useSessionPanelUiStore } from "@/store/sessionPanelUiStore";
import { useSessionStore } from "@/store/sessionStore";
import { readArtifact } from "@/services/artifactService";
import {
  setTransport,
  TauriTransport,
  type Transport,
  type UnlistenFn,
} from "@/services/transport";
import { makeTransportStub } from "@/test/harness/transportStub";
import { installOverlayStack } from "@/shared/lib/overlayStack";
import { PanelStateProvider } from "@/shared/context/PanelStateContext";
import { PageDrawerProvider } from "@/shared/context/PageDrawerContext";
import {
  useVoiceSessionActions,
  VoiceSessionProvider,
} from "@/shared/context/VoiceSessionContext";
import type { SessionArtifactSummary } from "@/services/eventsService";

vi.mock("@/shared/components/home/AdvancedOrb", () => ({
  VoxOrb: () => <div data-testid="vox-orb" />,
}));

vi.mock("@/services/artifactService", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/services/artifactService")>();
  return { ...actual, readArtifact: vi.fn() };
});

/**
 * HOME ARTIFACT SPLIT DOM SEAM
 *
 * PURPOSE:  Catch the artifact link not loading the document, the desktop layout
 *           refusing to split, Escape not dismissing the viewer, or the mobile
 *           fallback rendering outside a Drawer.
 * SCENARIO: A hydrated disk-scanned artifact renders a link; the link is clicked;
 *           Home is then rendered at 1280px with the artifact open and Escape is
 *           pressed; finally Home renders at 800px with the same artifact open.
 * ASSERTS:  The click calls read_artifact(sessionId, filename) and sets
 *           activeArtifactFilename; at >= 1024px the stage and
 *           ArtifactViewerPanel share a flex-row split; Escape clears the
 *           active artifact through the overlay stack; at < 1024px the panel renders
 *           inside a role="dialog" Drawer.
 * CLASS:    contract
 * REQUIRES: none
 * MUTANT:   (Wiring) drop the readArtifact call in the artifact link handler;
 *           (Behavioral) use `activeArtifactFilename !== null` for the mobile branch too,
 *           so the desktop split renders at every width.
 */

const artifactSummary: SessionArtifactSummary = {
  sessionId: 42,
  title: "D6 Report",
  filename: "report.md",
  byteSize: 20,
  createdAt: 1,
  updatedAt: 2,
};

const artifactDocument = {
  summary: artifactSummary,
  content: "# D6 Report\nbody",
};

function renderHome(): void {
  render(
    <MemoryRouter>
      <PanelStateProvider>
        <PageDrawerProvider>
          <VoiceSessionProvider>
            <Home />
          </VoiceSessionProvider>
        </PageDrawerProvider>
      </PanelStateProvider>
    </MemoryRouter>
  );
}

function openArtifact(): void {
  useSessionPanelUiStore.setState({
    activeArtifactFilename: artifactSummary.filename,
    activeArtifact: artifactDocument,
  } as never);
}

type EventHandler = (event: { payload: unknown }) => void;
let eventHandlers: Map<string, Set<EventHandler>> = new Map();
let invokeCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
let invokeResponses: Record<string, unknown> = {};

/** Transport that delivers real backend envelopes and records every invoke. */
function installCapturingTransport(): void {
  const stub: Transport = {
    invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
      invokeCalls.push({ cmd, args });
      return Promise.resolve((invokeResponses[cmd] ?? null) as unknown as T);
    },
    listen<T>(event: string, capture: (event: { payload: T }) => void): Promise<UnlistenFn> {
      if (!eventHandlers.has(event)) eventHandlers.set(event, new Set());
      eventHandlers.get(event)!.add(capture as unknown as EventHandler);
      return Promise.resolve(() => {
        eventHandlers.get(event)?.delete(capture as unknown as EventHandler);
      });
    },
    convertFileSrc(path: string): string {
      return path;
    },
  };
  setTransport(stub);
}

/** Delivers ONE backend event envelope to every live handler of an event. */
function emit(event: string, payload: unknown): void {
  act(() => {
    eventHandlers.get(event)?.forEach((handler) => handler({ payload }));
  });
}

/** Asserts `first` precedes `second` in document order. */
function expectBefore(first: HTMLElement, second: HTMLElement): void {
  expect(
    first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING
  ).toBeTruthy();
}

/** Button that drives the real `selectSession` hydration action. */
function SessionSelector(): React.ReactElement {
  const { selectSession } = useVoiceSessionActions();
  return (
    <button type="button" onClick={() => void selectSession(77)}>
      restore
    </button>
  );
}

/** Renders Home with the real voice provider plus a selector driving `selectSession`. */
function renderHomeWithSelector(): void {
  render(
    <MemoryRouter>
      <PanelStateProvider>
        <PageDrawerProvider>
          <VoiceSessionProvider>
            <SessionSelector />
            <Home />
          </VoiceSessionProvider>
        </PageDrawerProvider>
      </PanelStateProvider>
    </MemoryRouter>
  );
}

beforeEach(() => {
  setTransport(makeTransportStub());
  installOverlayStack();
  window.innerWidth = 1280;
  invokeResponses = {};
  eventHandlers = new Map();
  invokeCalls = [];
  useActivityTimelineStore.getState().reset();
  vi.mocked(readArtifact).mockReset();
  vi.mocked(readArtifact).mockResolvedValue(artifactDocument as never);
});

afterEach(() => {
  cleanup();
  setTransport(new TauriTransport());
});

describe("Home artifact split", () => {
  it("test_d6_14_artifact_hyperlink_triggers_two_column_split_desktop_and_drawer_mobile", async () => {
    const user = userEvent.setup();

    const timeline = render(<ActivityTimeline />);
    act(() => {
      useActivityTimelineStore.getState().hydrateSession({
        activities: [],
        artifacts: [artifactSummary],
      });
    });
    await user.click(screen.getByRole("link", { name: /D6 Report/ }));
    expect(readArtifact).toHaveBeenCalledWith(42, "report.md");
    expect(useSessionPanelUiStore.getState().activeArtifactFilename).toBe("report.md");
    timeline.unmount();

    window.innerWidth = 1280;
    renderHome();
    expect(screen.getByTestId("home-artifact-split").className).toContain("flex-row");
    expect(screen.getByTestId("artifact-viewer-panel")).toBeTruthy();
    expect(screen.getByText("# D6 Report")).toBeTruthy();

    act(() => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })
      );
    });
    expect(useSessionPanelUiStore.getState().activeArtifactFilename).toBeNull();
    expect(screen.queryByTestId("artifact-viewer-panel")).toBeNull();
    cleanup();

    window.innerWidth = 800;
    openArtifact();
    renderHome();
    expect(screen.getByRole("dialog")).toBeTruthy();
    expect(within(screen.getByRole("dialog")).getByText("D6 Report")).toBeTruthy();
  });

  it("test_d6_19_markdown_local_artifact_links_open_viewer_external_links_stay_external", async () => {
    const user = userEvent.setup();
    useSessionStore.setState({ activeSessionId: 42 });
    render(
      <Markdown
        content={
          "[D6 Report](/home/user/.vox/brain/artifacts/42/report.md) " +
          "[Bare](report.md) [External](https://example.com/report)"
        }
      />
    );

    const external = screen.getByRole("link", { name: "External" });
    expect(external.getAttribute("target")).toBe("_blank");
    expect(external.getAttribute("rel")).toContain("noopener");

    await user.click(screen.getByRole("link", { name: "D6 Report" }));
    await waitFor(() => {
      expect(readArtifact).toHaveBeenCalledWith(42, "report.md");
    });
    expect(useSessionPanelUiStore.getState().activeArtifactFilename).toBe("report.md");

    vi.mocked(readArtifact).mockClear();
    await user.click(screen.getByRole("link", { name: "Bare" }));
    await waitFor(() => {
      expect(readArtifact).toHaveBeenCalledWith(42, "report.md");
    });
    useSessionStore.setState({ activeSessionId: null });
  });

  it("test_d6_17_committed_turn_keeps_groups_above_prose_and_backgrounded_log_expander", async () => {
    const user = userEvent.setup();
    installCapturingTransport();
    useSessionStore.setState({
      interactionState: "Working",
      activeSessionId: null,
      dialogueHistory: [],
      turnIdCounter: 0,
      transcript: "",
      assistantText: "",
    });
    renderHome();
    await waitFor(() => {
      expect(eventHandlers.get("llm_token")?.size ?? 0).toBe(1);
    });

    act(() => {
      useActivityTimelineStore.getState().applyToolActivity({
        type: "step_group_started",
        turnId: 7,
        stepIndex: 0,
        groupId: "group-7",
        calls: [
          {
            callId: "bash-7",
            toolName: "bash",
            status: "backgrounded",
            parallelGroupId: "group-7",
            durationMs: 10,
            metadata: JSON.stringify({ taskId: "task-7" }),
          },
        ],
      });
    });
    emit("llm_token", { turn_id: 7, token: "turn seven" });
    emit("llm_token", { turn_id: 8, token: "turn eight" });

    const committed = useSessionStore.getState().dialogueHistory.find((turn) => turn.id === 7);
    expect(committed?.assistant).toBe("turn seven");
    expect(committed?.activities?.[0]?.calls[0]?.toolName).toBe("bash");
    expect(
      useActivityTimelineStore.getState().stepGroups.some((group) => group.turnId === 7)
    ).toBe(false);

    emit("state_changed", { owner: "Assistant", state: "Ready", turn_id: 8 });

    const group = screen.getByTestId("activity-step-group");
    expectBefore(group, screen.getAllByText("turn seven")[0]);
    expect(screen.getByTestId("activity-call-bash-7")).toBeTruthy();

    const beforeExpand = invokeCalls.filter((call) => call.cmd === "get_task_log_tail");
    expect(beforeExpand).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: /view log/i }));
    const afterExpand = invokeCalls.filter((call) => call.cmd === "get_task_log_tail");
    expect(afterExpand).toHaveLength(1);
    expect(afterExpand[0]?.args).toEqual(expect.objectContaining({ taskId: "task-7" }));
  });

  it("test_d6_18_hydrated_multi_turn_groups_render_beside_their_owning_turn", () => {
    useSessionStore.setState({
      interactionState: "Ready",
      dialogueHistory: [
        {
          id: 1,
          user: "q one",
          assistant: "a one",
          activities: [
            {
              groupId: "g1",
              turnId: 1,
              stepIndex: 0,
              calls: [{ callId: "c1", toolName: "read_file", status: "completed", durationMs: 1 }],
            },
          ],
        },
        {
          id: 2,
          user: "q two",
          assistant: "a two",
          activities: [
            {
              groupId: "g2",
              turnId: 2,
              stepIndex: 0,
              calls: [{ callId: "c2", toolName: "edit_file", status: "completed", durationMs: 1 }],
            },
          ],
        },
      ],
      turnIdCounter: 2,
    });
    renderHome();

    const firstUser = screen.getAllByText("q one")[0];
    const firstGroup = screen.getByText("read_file");
    const firstAssistant = screen.getAllByText("a one")[0];
    const secondUser = screen.getAllByText("q two")[0];
    const secondGroup = screen.getByText("edit_file");
    const secondAssistant = screen.getAllByText("a two")[0];

    expectBefore(firstUser, firstGroup);
    expectBefore(firstGroup, firstAssistant);
    expectBefore(firstAssistant, secondUser);
    expectBefore(secondUser, secondGroup);
    expectBefore(secondGroup, secondAssistant);
  });

  /**
   * HYDRATION DISTRIBUTION DOM SEAM
   *
   * PURPOSE:  Catch restored session groups never moving from the live timeline
   *           onto their owning turns, so history loses every tool card.
   * SCENE:    A user restores a past session with two turns that each carry one
   *           hydrated activity group.
   * SEAM:     selectSession -> continue_session IPC -> hydrateSession ->
   *           distributeTimelineGroups -> attachTurnGroups/pruneTurn -> Home DOM.
   * ASSERTS:  Each turn owns its group (read_file on turn 1, edit_file on turn 2),
   *           the live stepGroups list is emptied, and each group renders between
   *           its turn's user bubble and assistant prose.
   * CLASS:    regression
   * REQUIRES: none
   * MUTANT:   (Wiring) delete `distributeTimelineGroups(...)` in `selectSession`;
   *           (Behavioral) hardcode `turnId: 0` in `groupActivities` so no group
   *           ever matches its owning turn.
   */
  it("test_d6_20_select_session_distributes_hydrated_groups_onto_their_turns", async () => {
    const user = userEvent.setup();
    installCapturingTransport();
    invokeResponses["continue_session"] = {
      session: {
        id: 77,
        project_id: "default",
        title: "Hydrated",
        created_at: 1,
        updated_at: 2,
        is_pinned: false,
        deleted_at: null,
        turn_count: 2,
        first_message: "q one",
        uncompacted_turns: 2,
      },
      turns: [
        {
          id: 1,
          session_id: 77,
          turn_id: 1,
          user_text: "q one",
          assistant_text: "a one",
          created_at: 0,
        },
        {
          id: 2,
          session_id: 77,
          turn_id: 2,
          user_text: "q two",
          assistant_text: "a two",
          created_at: 0,
        },
      ],
      activities: [],
      activityGroups: [
        {
          groupId: "g1",
          turnId: 1,
          stepIndex: 0,
          calls: [
            { callId: "c1", toolName: "read_file", status: "completed", durationMs: 1 },
          ],
        },
        {
          groupId: "g2",
          turnId: 2,
          stepIndex: 0,
          calls: [
            { callId: "c2", toolName: "edit_file", status: "completed", durationMs: 1 },
          ],
        },
      ],
      artifacts: [artifactSummary],
    };
    useSessionStore.setState({
      interactionState: "Ready",
      activeSessionId: null,
      isRestoring: false,
      dialogueHistory: [],
      turnIdCounter: 0,
      transcript: "",
      assistantText: "",
    });

    renderHomeWithSelector();
    await user.click(screen.getByRole("button", { name: "restore" }));
    await waitFor(() => {
      expect(useSessionStore.getState().dialogueHistory).toHaveLength(2);
    });

    const history = useSessionStore.getState().dialogueHistory;
    expect(history[0]?.activities?.[0]?.calls[0]?.toolName).toBe("read_file");
    expect(history[1]?.activities?.[0]?.calls[0]?.toolName).toBe("edit_file");
    expect(useActivityTimelineStore.getState().stepGroups).toHaveLength(0);

    const firstUser = screen.getAllByText("q one")[0];
    const firstGroup = screen.getByText("read_file");
    const firstAssistant = screen.getAllByText("a one")[0];
    const secondUser = screen.getAllByText("q two")[0];
    const secondGroup = screen.getByText("edit_file");
    const secondAssistant = screen.getAllByText("a two")[0];

    expectBefore(firstUser, firstGroup);
    expectBefore(firstGroup, firstAssistant);
    expectBefore(firstAssistant, secondUser);
    expectBefore(secondUser, secondGroup);
    expectBefore(secondGroup, secondAssistant);
  });
});
