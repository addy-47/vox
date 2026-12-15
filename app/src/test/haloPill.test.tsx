import React from "react";
import { describe, it, expect, beforeAll, beforeEach, afterAll, afterEach, vi } from "vitest";
import { render, screen, cleanup, act, waitFor } from "@testing-library/react";
import { TranscriptRenderer } from "@/halo/components/TranscriptRenderer";
import { HaloApp } from "@/halo/HaloApp";
import {
  setTransport,
  TauriTransport,
  type Transport,
  type UnlistenFn,
} from "@/services/transport";
import { useSettingsStore } from "@/store/settingsStore";
import { minimalSettings } from "./harness/settingsFixtures";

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

/**
 * HaloApp discrete visibility + session text continuity (dictation-spec §5.3):
 * `show_halo` reveals and never hides an already-visible pill; `hide_halo`
 * dismisses it immediately; `Listening` resets accumulated text only when
 * `turn_id` changes, so utterance 2 on the same turn preserves utterance 1.
 *
 * False-green table:
 *   | show_halo hides a visible pill (old toggle)      | must fail |
 *   | Listening on same turn_id wipes prior text       | must fail |
 *   | Listening on a new turn_id keeps prior text      | must fail |
 *   | hide_halo leaves the pill mounted                | must fail |
 */
describe("HaloApp discrete show/hide and turn-keyed text continuity", () => {
  type Handler = (event: { payload: unknown }) => void;
  let handlers: Map<string, Set<Handler>> = new Map();

  function installTransport(): void {
    const stub: Transport = {
      invoke<T>(cmd: string): Promise<T> {
        const value = cmd === "get_transcript_history" ? [] : null;
        return Promise.resolve(value as T);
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

  function emit(event: string, payload?: unknown): void {
    act(() => {
      handlers.get(event)?.forEach((handler) => handler({ payload }));
    });
  }

  function emitListening(turnId: number): void {
    emit("state_changed", { owner: "Dictation", state: "Listening", turn_id: turnId });
  }

  function emitFinal(turnId: number, text: string): void {
    emit("transcript_final", { turn_id: turnId, text, owner: "Dictation" });
  }

  beforeAll(() => {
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

  beforeEach(async () => {
    handlers = new Map();
    installTransport();
    useSettingsStore.setState({ settings: minimalSettings(), isLoading: false });
  });

  afterEach(() => {
    cleanup();
    setTransport(new TauriTransport());
    useSettingsStore.setState({ settings: null, isLoading: true });
  });

  async function renderHalo(): Promise<HTMLElement> {
    const { container } = render(<HaloApp />);
    await waitFor(() => {
      expect(handlers.get("state_changed")?.size ?? 0).toBeGreaterThanOrEqual(1);
      expect(handlers.get("show_halo")?.size ?? 0).toBe(1);
      expect(handlers.get("hide_halo")?.size ?? 0).toBe(1);
    });
    return container;
  }

  it("show_halo never hides an already-visible pill, hide_halo dismisses it", async () => {
    const container = await renderHalo();
    expect(container.querySelector(".glass-card")).toBeNull();

    emit("show_halo");
    await waitFor(() => {
      expect(container.querySelector(".glass-card")).not.toBeNull();
    });

    // A second discrete show must preserve the open pill (never toggle shut).
    emit("show_halo");
    expect(container.querySelector(".glass-card")).not.toBeNull();

    emit("hide_halo");
    await waitFor(() => {
      expect(container.querySelector(".glass-card")).toBeNull();
    });
  });

  it("Listening preserves accumulated text on the same turn_id and resets on a new turn_id", async () => {
    await renderHalo();

    emitListening(7);
    emitFinal(7, "first utterance");
    expect(screen.getAllByText("first").length).toBeGreaterThan(0);

    // Utterance 2 re-arms Listening under the same session turn_id.
    emit("state_changed", { owner: "Dictation", state: "Thinking", turn_id: 7 });
    emitListening(7);
    expect(screen.getAllByText("first").length).toBeGreaterThan(0);

    emitFinal(7, "second utterance");
    expect(screen.getAllByText("first").length).toBeGreaterThan(0);
    // StreamingText groups across the committed-text newline, so the second
    // utterance's first word shares a span with the preceding word.
    expect(screen.getAllByText(/second/).length).toBeGreaterThan(0);

    // A new dictation session (new turn_id) clears accumulated text.
    emitListening(8);
    expect(screen.queryAllByText("first")).toHaveLength(0);
    expect(screen.queryAllByText(/second/)).toHaveLength(0);
  });

  it("hide clears the tracked session turn so same-turn Listening after hide resets", async () => {
    const container = await renderHalo();

    emitListening(7);
    emitFinal(7, "first utterance");
    expect(screen.getAllByText("first").length).toBeGreaterThan(0);

    // Hiding clears accumulated text and must also clear the tracked turn.
    emit("hide_halo");
    await waitFor(() => {
      expect(container.querySelector(".glass-card")).toBeNull();
    });

    // A final landing while hidden re-shows the pill with new text.
    emitFinal(7, "stale words");
    expect(screen.getAllByText(/stale/).length).toBeGreaterThan(0);

    // Same-turn Listening re-delivery must reset now that hide cleared the
    // ref; a stale ref would skip the reset and preserve "stale".
    emitListening(7);
    expect(screen.queryAllByText(/stale/)).toHaveLength(0);
    expect(screen.queryAllByText("first")).toHaveLength(0);

    emitFinal(7, "fresh words");
    expect(screen.getAllByText("fresh").length).toBeGreaterThan(0);
  });
});
