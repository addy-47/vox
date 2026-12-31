import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { useDynamicFPS } from "@/shared/hooks/useDynamicFPS";

/**
 * DYNAMIC FPS ADAPTIVE DOWNSCALE CONTRACT
 *
 * PURPOSE:  Verify timer-path overrun accounting on sub-55fps targets:
 *           (1) normal 60Hz vsync snap at 45fps (~33.3ms) does not downscale;
 *           (2) genuine drops (50ms) at 45fps step down promptly (45 -> 33);
 *           (3) slight overruns past the cushion at 33fps (50ms) do NOT invert
 *               into fastStreak and falsely step UP to 45;
 *           (4) sustained healthy frames at 33fps recover upward (33 -> 45).
 */

let origRaf: typeof window.requestAnimationFrame;
let origCaf: typeof window.cancelAnimationFrame;
let rafCallbacks: Map<number, FrameRequestCallback>;
let nextRafId: number;
let nowMs: number;

function advanceFrame(deltaMs: number) {
  nowMs += deltaMs;
  act(() => {
    vi.advanceTimersByTime(deltaMs);
    const entries = Array.from(rafCallbacks.entries());
    rafCallbacks.clear();
    for (const [, cb] of entries) {
      cb(nowMs);
    }
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  nowMs = 1000;
  vi.spyOn(performance, "now").mockImplementation(() => nowMs);
  origRaf = window.requestAnimationFrame;
  origCaf = window.cancelAnimationFrame;
  rafCallbacks = new Map();
  nextRafId = 1;

  window.requestAnimationFrame = (cb) => {
    const id = nextRafId++;
    rafCallbacks.set(id, cb);
    return id;
  };
  window.cancelAnimationFrame = (id) => {
    rafCallbacks.delete(id);
  };
});

afterEach(() => {
  window.requestAnimationFrame = origRaf;
  window.cancelAnimationFrame = origCaf;
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("useDynamicFPS timer-path adaptive scaling", () => {
  it("steps down 45 -> 33 after 8 slow frames (50ms), holds on 33.3ms vsync snap, and never steps up on 50ms overruns", () => {
    const setTimeoutSpy = vi.spyOn(globalThis, "setTimeout");
    const lastDelay = () => {
      const calls = setTimeoutSpy.mock.calls;
      return calls[calls.length - 1]?.[1] as number;
    };
    const onFrame = vi.fn();
    renderHook(() =>
      useDynamicFPS({
        onFrame,
        fpsActive: 45,
        fpsIdle: 12,
        isActive: true,
        isPaused: false,
      })
    );

    // Healthy 60Hz vsync snap frames at 45fps target (delta = 34ms <= 40.22ms) stay at 45.
    for (let i = 0; i < 12; i++) {
      advanceFrame(34);
    }
    expect(onFrame).toHaveBeenCalledTimes(12);
    expect(lastDelay()).toBeCloseTo(1000 / 45, 2);

    // 8 genuinely slow frames (50ms each, > 22.22 + 18 + 8 = 48.22ms) step 45 -> 33.
    const callsBeforeSlow = onFrame.mock.calls.length;
    for (let i = 0; i < 8; i++) {
      advanceFrame(50);
    }
    expect(onFrame).toHaveBeenCalledTimes(callsBeforeSlow + 8);
    expect(lastDelay()).toBeCloseTo(1000 / 33, 2);

    // Regression: 250 frames of 50ms at 33fps (50 > 30.3 + 18 = 48.3, excess = 1.7ms)
    // previously fell into fastStreak (<= 2) and falsely stepped UP to 45fps!
    for (let i = 0; i < 250; i++) {
      advanceFrame(50);
    }
    expect(lastDelay()).toBeCloseTo(1000 / 33, 2);

    // Sustained healthy frames (34ms <= 48.3ms) recover 33 -> 45 after 240 frames.
    for (let i = 0; i < 240; i++) {
      advanceFrame(34);
    }
    expect(lastDelay()).toBeCloseTo(1000 / 45, 2);
  });

  it("steps down and recovers one notch at a time (45 -> 33 -> 24 -> 15 -> 24 -> 33 -> 45)", () => {
    const setTimeoutSpy = vi.spyOn(globalThis, "setTimeout");
    const lastDelay = () => {
      const calls = setTimeoutSpy.mock.calls;
      return calls[calls.length - 1]?.[1] as number;
    };
    const onFrame = vi.fn();
    renderHook(() =>
      useDynamicFPS({
        onFrame,
        fpsActive: 45,
        fpsIdle: 12,
        isActive: true,
        isPaused: false,
      })
    );

    // 45 -> 33 -> 24 -> 15
    for (const [slowDelta, expectedFps] of [
      [50, 33],
      [60, 24],
      [75, 15],
    ] as const) {
      for (let i = 0; i < 8; i++) {
        advanceFrame(slowDelta);
      }
      expect(lastDelay()).toBeCloseTo(1000 / expectedFps, 2);
    }

    // 15 -> 24 -> 33 -> 45
    for (const [fastDelta, expectedFps] of [
      [67, 24],
      [42, 33],
      [34, 45],
    ] as const) {
      for (let i = 0; i < 240; i++) {
        advanceFrame(fastDelta);
      }
      expect(lastDelay()).toBeCloseTo(1000 / expectedFps, 2);
    }
  });
});
