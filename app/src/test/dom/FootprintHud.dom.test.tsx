import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, cleanup, render, renderHook, screen } from "@testing-library/react";
import { useLiveFps } from "@/shared/hooks/useLiveFps";
import { FootprintHudButton } from "@/layout/ResponsiveLayout";
import { setTransport, TauriTransport, type Transport, type UnlistenFn } from "@/services/transport";

/**
 * LIVE FPS COUNTER & FOOTPRINT HUD CONTRACT
 *
 * PURPOSE:  Verify `useLiveFps` publishes rolling FPS once per 1000ms window,
 *           stays active when `[data-drawer-open]` is set, pauses strictly on
 *           `document.hidden` (returning `null`), and that `FootprintHudButton`
 *           formats `CPU% · RAM MB · — FPS` / `CPU% · RAM MB · <n> FPS`.
 */

let origRaf: typeof window.requestAnimationFrame;
let origCaf: typeof window.cancelAnimationFrame;
let origHidden: PropertyDescriptor | undefined;
let rafCallbacks: Map<number, FrameRequestCallback>;
let nextRafId: number;
let hiddenValue: boolean;

function setDocumentHidden(value: boolean) {
  hiddenValue = value;
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

function flushFrame(now: number) {
  const entries = Array.from(rafCallbacks.entries());
  rafCallbacks.clear();
  act(() => {
    for (const [, cb] of entries) {
      cb(now);
    }
  });
}

beforeEach(() => {
  origRaf = window.requestAnimationFrame;
  origCaf = window.cancelAnimationFrame;
  origHidden = Object.getOwnPropertyDescriptor(document, "hidden");
  rafCallbacks = new Map();
  nextRafId = 1;
  hiddenValue = false;

  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => hiddenValue,
  });

  window.requestAnimationFrame = (cb) => {
    const id = nextRafId++;
    rafCallbacks.set(id, cb);
    return id;
  };
  window.cancelAnimationFrame = (id) => {
    rafCallbacks.delete(id);
  };

  const stub: Transport = {
    invoke<T>(cmd: string): Promise<T> {
      if (cmd === "get_runtime_snapshot") {
        return Promise.resolve({
          vox_cpu_usage: 12.34,
          vox_ram_mb: 256.7,
        } as unknown as T);
      }
      return Promise.resolve(null as unknown as T);
    },
    listen(): Promise<UnlistenFn> {
      return Promise.resolve(() => {});
    },
    convertFileSrc(p: string): string {
      return p;
    },
  };
  setTransport(stub);
});

afterEach(() => {
  cleanup();
  delete document.documentElement.dataset.drawerOpen;
  window.requestAnimationFrame = origRaf;
  window.cancelAnimationFrame = origCaf;
  if (origHidden) {
    Object.defineProperty(document, "hidden", origHidden);
  }
  setTransport(new TauriTransport());
  vi.restoreAllMocks();
});

describe("useLiveFps", () => {
  it("publishes rolling FPS once per 1000ms window", () => {
    const { result } = renderHook(() => useLiveFps());
    expect(result.current).toBeNull();

    // Prime window at t = 0
    flushFrame(0);
    expect(result.current).toBeNull();

    // Deliver 30 frames over 1000ms (1 frame every ~33.33ms)
    for (let i = 1; i <= 29; i++) {
      flushFrame((i * 1000) / 30);
      expect(result.current).toBeNull();
    }
    flushFrame(1000);
    expect(result.current).toBe(30);
  });

  it("pauses strictly on document.hidden and resumes on visible", () => {
    const { result } = renderHook(() => useLiveFps());
    flushFrame(0);
    for (let i = 1; i <= 20; i++) {
      flushFrame(i * 50);
    }
    expect(result.current).toBe(20);
    expect(rafCallbacks.size).toBe(1);

    setDocumentHidden(true);
    expect(result.current).toBeNull();
    expect(rafCallbacks.size).toBe(0);

    setDocumentHidden(false);
    expect(rafCallbacks.size).toBe(1);
    flushFrame(2000);
    for (let i = 1; i <= 10; i++) {
      flushFrame(2000 + i * 100);
    }
    expect(result.current).toBe(10);
  });

  it("keeps running while data-drawer-open is set", () => {
    document.documentElement.dataset.drawerOpen = "true";
    const { result } = renderHook(() => useLiveFps());
    flushFrame(0);
    for (let i = 1; i <= 60; i++) {
      flushFrame((i * 1000) / 60);
    }
    expect(result.current).toBe(60);
    expect(rafCallbacks.size).toBe(1);
  });
});

describe("FootprintHudButton", () => {
  it("formats CPU, RAM, and unavailable/live FPS with mono tabular-nums", async () => {
    render(<FootprintHudButton onOpenProfiler={() => {}} />);

    const button = await screen.findByRole("button");
    expect(button.textContent).toBe("12.3% · 257 MB · — FPS");
    expect(button.className).toContain("font-mono");
    expect(button.className).toContain("tabular-nums");

    flushFrame(0);
    for (let i = 1; i <= 45; i++) {
      flushFrame((i * 1000) / 45);
    }
    expect(button.textContent).toBe("12.3% · 257 MB · 45 FPS");

    setDocumentHidden(true);
    expect(button.textContent).toBe("12.3% · 257 MB · — FPS");
  });
});
