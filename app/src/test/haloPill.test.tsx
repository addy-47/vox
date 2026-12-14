import React from "react";
import { describe, it, expect, beforeAll, afterAll, afterEach, vi } from "vitest";
import { render, screen, cleanup } from "@testing-library/react";
import { TranscriptRenderer } from "@/halo/components/TranscriptRenderer";

/**
 * Halo pill hybrid-switch contract (dictation-spec §5.3):
 * waveform shows only while Listening/Thinking with no text yet;
 * once partial text exists, streaming text replaces it.
 *
 * False-green table:
 *   | waveform rendered alongside text        | must fail |
 *   | streaming text absent when partial text | must fail |
 *   | fresh-word accent classes not applied   | must fail |
 */
describe("Halo pill hybrid switch", () => {
  const telemetryRef = {
    current: { energy: 0, vad_prob: 0 },
  } as React.MutableRefObject<{ energy: number; vad_prob: number }>;

  beforeAll(() => {
    // LiveWaveform constructs a ResizeObserver unguarded; jsdom lacks it.
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
  });

  afterAll(() => {
    vi.unstubAllGlobals();
  });

  afterEach(() => {
    cleanup();
  });

  it("shows the waveform while Listening with no text yet", () => {
    const { container } = render(
      <TranscriptRenderer displayText="" interactionState="Listening" telemetryRef={telemetryRef} />,
    );
    expect(container.querySelector("canvas")).not.toBeNull();
    expect(screen.getByText("Listening")).toBeTruthy();
    expect(screen.queryByText("Standby")).toBeNull();
  });

  it("streams text instead of the waveform once partial text exists", () => {
    const { container } = render(
      <TranscriptRenderer
        displayText="hello streaming world"
        interactionState="Listening"
        telemetryRef={telemetryRef}
      />,
    );
    expect(container.querySelector("canvas")).toBeNull();
    expect(container.querySelector('[data-slot="streaming-text"]')).not.toBeNull();
    expect(screen.getByText("hello")).toBeTruthy();
    // Newest words carry the project accent token (not the vendored default blue).
    expect(screen.getByText("world").className).toContain("text-[rgb(var(--accent))]");
  });
});
