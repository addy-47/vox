import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { render, screen, cleanup, act, waitFor, fireEvent } from "@testing-library/react";
import { HaloApp } from "@/halo/HaloApp";
import {
  setTransport,
  TauriTransport,
  type Transport,
  type UnlistenFn,
} from "@/services/transport";

/**
 * Unified Halo pill contract (dictation-spec §5.3, RULE-DICT-05):
 * collapsed capsule shows sphere + 7 energy bars; clicking the capsule
 * expands into wrapped character-by-character StreamingText, Mic Start/Stop,
 * Copy, and History chevrons; terminal receipt flashes briefly then hides.
 */
describe("Halo pill unified contract", () => {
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

  beforeEach(() => {
    handlers = new Map();
    installTransport();
  });

  afterEach(() => {
    cleanup();
    setTransport(new TauriTransport());
  });

  async function renderPill(): Promise<HTMLElement> {
    const { container } = render(<HaloApp />);
    await waitFor(() => {
      expect(handlers.get("dictation_feedback")?.size ?? 0).toBe(1);
      expect(handlers.get("show_halo")?.size ?? 0).toBe(1);
      expect(handlers.get("hide_halo")?.size ?? 0).toBe(1);
    });
    return container;
  }

  it("shows seven energy bars while collapsed (listening & speaking)", async () => {
    const container = await renderPill();
    expect(container.querySelector('[data-slot="pill-capsule"]')).toBeNull();

    emit("dictation_feedback", { phase: "listening" });

    await waitFor(() => {
      expect(container.querySelector('[data-slot="pill-capsule"]')).not.toBeNull();
    });
    const bars = container.querySelector('[data-slot="pill-bars"]');
    expect(bars).not.toBeNull();
    expect(bars?.childElementCount).toBe(7);
    expect(container.querySelector('[data-slot="streaming-text"]')).toBeNull();

    // Collapsed pill keeps showing bars even while speaking.
    emit("dictation_feedback", {
      phase: "speaking",
      tailText: "hello streaming world",
    });
    expect(container.querySelector('[data-slot="pill-bars"]')).not.toBeNull();
    expect(container.querySelector('[data-slot="streaming-text"]')).toBeNull();
  });

  it("expands on click to show StreamingText, Stop Mic, Copy, and History chevrons", async () => {
    const container = await renderPill();

    emit("dictation_feedback", { phase: "listening" });
    emit("dictation_feedback", {
      phase: "speaking",
      tailText: "hello streaming",
    });

    const capsule = container.querySelector('[data-slot="pill-capsule"]')!;
    fireEvent.click(capsule);

    await waitFor(() => {
      expect(container.querySelector('[data-slot="streaming-text"]')).not.toBeNull();
    });
    expect(container.querySelector('[data-slot="pill-bars"]')).toBeNull();
    expect(screen.getByText("Stop Mic")).toBeTruthy();
    expect(screen.getByText("Copy")).toBeTruthy();
    expect(screen.getByLabelText("Previous transcription")).toBeTruthy();
    expect(screen.getByLabelText("Next transcription")).toBeTruthy();
  });

  it("accumulates multi-utterance speech on new lines until session closes", async () => {
    const container = await renderPill();

    emit("dictation_feedback", { phase: "listening" });
    emit("dictation_feedback", { phase: "speaking", tailText: "first sentence" });
    emit("dictation_feedback", { phase: "finalizing" });
    emit("dictation_feedback", { phase: "listening" });
    emit("dictation_feedback", { phase: "speaking", tailText: "second sentence" });

    const capsule = container.querySelector('[data-slot="pill-capsule"]')!;
    fireEvent.click(capsule);

    await waitFor(() => {
      const text = container.querySelector('[data-slot="streaming-text"]')?.textContent ?? "";
      expect(text).toContain("first sentence");
      expect(text).toContain("second sentence");
    });
  });

  it("flashes the terminal receipt, then auto-hides", async () => {
    const container = await renderPill();

    emit("dictation_feedback", { phase: "idle", terminal: "Saved to Clipboard" });

    const capsule = container.querySelector('[data-slot="pill-capsule"]')!;
    fireEvent.click(capsule);

    await waitFor(() => {
      expect(container.querySelector('[data-slot="streaming-text"]')?.textContent).toContain(
        "Saved to Clipboard",
      );
    });

    await waitFor(
      () => {
        expect(container.querySelector('[data-slot="pill-capsule"]')).toBeNull();
      },
      { timeout: 3000 },
    );
  });

  it("show_halo reveals the bars and hide_halo dismisses the pill", async () => {
    const container = await renderPill();

    emit("show_halo");
    await waitFor(() => {
      expect(container.querySelector('[data-slot="pill-bars"]')).not.toBeNull();
    });

    emit("hide_halo");
    await waitFor(() => {
      expect(container.querySelector('[data-slot="pill-capsule"]')).toBeNull();
    });
  });
});
