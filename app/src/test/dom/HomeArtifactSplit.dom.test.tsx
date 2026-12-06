import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { Home } from "@/pages/Home";
import { ActivityTimeline } from "@/shared/components/home/ActivityTimeline";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import { useSessionPanelUiStore } from "@/store/sessionPanelUiStore";
import { readArtifact } from "@/services/artifactService";
import { setTransport, TauriTransport } from "@/services/transport";
import { makeTransportStub } from "@/test/harness/transportStub";
import { installOverlayStack } from "@/shared/lib/overlayStack";
import { PanelStateProvider } from "@/shared/context/PanelStateContext";
import { PageDrawerProvider } from "@/shared/context/PageDrawerContext";
import { VoiceSessionProvider } from "@/shared/context/VoiceSessionContext";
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
 * SCENARIO: An ArtifactReady call renders a link; the link is clicked; Home is then
 *           rendered at 1280px with the artifact open and Escape is pressed; finally
 *           Home renders at 800px with the same artifact open.
 * ASSERTS:  The click calls read_artifact and sets activeArtifactId; at >= 1024px the
 *           stage and ArtifactViewerPanel share a flex-row split; Escape clears the
 *           active artifact through the overlay stack; at < 1024px the panel renders
 *           inside a role="dialog" Drawer.
 * CLASS:    contract
 * REQUIRES: none
 * MUTANT:   (Wiring) drop the readArtifact call in the artifact link handler;
 *           (Behavioral) use `activeArtifactId !== null` for the mobile branch too,
 *           so the desktop split renders at every width.
 */

const artifactSummary: SessionArtifactSummary = {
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
    activeArtifactId: artifactSummary.artifactId,
    activeArtifact: artifactDocument,
  } as never);
}

beforeEach(() => {
  setTransport(makeTransportStub());
  installOverlayStack();
  window.innerWidth = 1280;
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
      useActivityTimelineStore.getState().applyToolActivity({
        type: "artifact_ready",
        turnId: 1,
        callId: "call-artifact",
        artifact: artifactSummary,
      });
    });
    await user.click(screen.getByRole("link", { name: /D6 Report/ }));
    expect(readArtifact).toHaveBeenCalledWith("artifact-1");
    expect(useSessionPanelUiStore.getState().activeArtifactId).toBe("artifact-1");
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
    expect(useSessionPanelUiStore.getState().activeArtifactId).toBeNull();
    expect(screen.queryByTestId("artifact-viewer-panel")).toBeNull();
    cleanup();

    window.innerWidth = 800;
    openArtifact();
    renderHome();
    expect(screen.getByRole("dialog")).toBeTruthy();
    expect(screen.getByText("D6 Report")).toBeTruthy();
  });
});
