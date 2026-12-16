import React from "react";
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { render, screen, cleanup, act, waitFor } from "@testing-library/react";
import { HaloApp } from "@/halo/HaloApp";
import {
  setTransport,
  TauriTransport,
  type Transport,
  type UnlistenFn,
} from "@/services/transport";

/**
 * Minimal pill two-beat contract (dictation-spec §5.3, RULE-DICT-05):
 * seven energy bars while waiting for speech; one tail-text line as soon
 * as a partial arrives; no canvas, no waveform, no processing state.
 *
 * SCENE:    GUI dictation feedback renders only in the click-through pill.
 * SEAM:     dictation_feedback / show_halo / hide_halo -> pill DOM.
 * ASSERTS:  bars before text, tail replaces bars, terminal flash clears,
 *           hide dismisses immediately.
 * MUTANT:   rendering the energy bars alongside tail text (must fail).
 */
describe("Halo pill two-beat contract", () => {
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

  it("shows seven energy bars and no text while listening", async () => {
    const container = await renderPill();
    expect(container.querySelector('[data-slot="pill-capsule"]')).toBeNull();

    emit("dictation_feedback", { phase: "listening" });

    await waitFor(() => {
      expect(container.querySelector('[data-slot="pill-capsule"]')).not.toBeNull();
    });
    const bars = container.querySelector('[data-slot="pill-bars"]');
    expect(bars).not.toBeNull();
    expect(bars?.childElementCount).toBe(7);
    expect(container.querySelector('[data-slot="pill-tail"]')).toBeNull();
    expect(container.querySelector("canvas")).toBeNull();
  });

  it("replaces the bars with one tail-text line once speaking", async () => {
    const container = await renderPill();

    emit("dictation_feedback", { phase: "listening" });
    emit("dictation_feedback", {
      phase: "speaking",
      tailText: "hello streaming world",
    });

    await waitFor(() => {
      expect(screen.getByText("hello streaming world")).toBeTruthy();
    });
    expect(container.querySelector('[data-slot="pill-bars"]')).toBeNull();
    expect(container.querySelector('[data-slot="pill-tail"]')).not.toBeNull();

    // Finalizing holds the spoken tail; it must not fall back to bars.
    emit("dictation_feedback", { phase: "finalizing" });
    expect(screen.getByText("hello streaming world")).toBeTruthy();
    expect(container.querySelector('[data-slot="pill-bars"]')).toBeNull();
  });

  it("flashes the terminal receipt inline, then hides", async () => {
    const container = await renderPill();

    emit("dictation_feedback", { phase: "speaking", tailText: "saved words" });
    emit("dictation_feedback", { phase: "idle", terminal: "Saved to Clipboard" });

    await waitFor(() => {
      expect(screen.getByText("Saved to Clipboard")).toBeTruthy();
    });

    await waitFor(
      () => {
        expect(container.querySelector('[data-slot="pill-capsule"]')).toBeNull();
      },
      { timeout: 4000 },
    );
  });

  it("show_halo reveals the bars and hide_halo dismisses the pill", async () => {
    const container = await renderPill();

    emit("show_halo");
    await waitFor(() => {
      expect(container.querySelector('[data-slot="pill-bars"]')).not.toBeNull();
    });

    emit("dictation_feedback", { phase: "speaking", tailText: "live words" });
    expect(screen.getByText("live words")).toBeTruthy();

    emit("hide_halo");
    await waitFor(() => {
      expect(container.querySelector('[data-slot="pill-capsule"]')).toBeNull();
    });
  });
});
