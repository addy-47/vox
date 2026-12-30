import fs from "node:fs";
import path from "node:path";
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";

const telemetry = { energy: 0, vad_prob: 0, low: 0, mid: 0, high: 0 };

vi.mock("@/shared/hooks/useTelemetry", () => ({
  useTelemetry: () => ({ current: telemetry }),
}));

import { AmbientBackground } from "@/shared/components/common/AmbientBackground";

/**
 * AMBIENT BACKGROUND DRAWER PAUSE CONTRACT
 *
 * PURPOSE:  Ensure drawer open/close actually pauses/resumes `.rp-ring` via CSS
 *           (never dead non-inherited `animationPlayState` on `.rp-wrapper`) and
 *           stops/resumes the rAF glow loop cleanly across `data-drawer-open`.
 * MUTANT:   (1) Remove `[data-drawer-open] .amb-background-container .rp-ring`
 *               from `index.css`; (2) restore `rippleRef.current.style.animationPlayState`
 *               writes in `AmbientBackground.tsx`.
 */

beforeEach(() => {
  telemetry.energy = 0;
  delete document.documentElement.dataset.drawerOpen;
});

afterEach(() => {
  cleanup();
  delete document.documentElement.dataset.drawerOpen;
});

describe("AmbientBackground drawer pause contract", () => {
  it("pauses .rp-ring directly via CSS when [data-drawer-open] is present", () => {
    const cssPath = path.resolve(process.cwd(), "src/index.css");
    const css = fs.readFileSync(cssPath, "utf-8");
    expect(css).toMatch(/\[data-drawer-open\]\s+\.amb-background-container\s+\.rp-ring\s*\{[^}]*animation-play-state:\s*paused/s);
  });

  it("does not write non-inherited animationPlayState to .rp-wrapper and pauses/wakes rAF with drawer", async () => {
    const callbacks = new Map<number, FrameRequestCallback>();
    const origRaf = window.requestAnimationFrame;
    const origCaf = window.cancelAnimationFrame;
    let nextId = 1;
    window.requestAnimationFrame = (cb) => {
      const id = nextId++;
      callbacks.set(id, cb);
      return id;
    };
    window.cancelAnimationFrame = (id) => {
      callbacks.delete(id);
    };

    try {
      const { container } = render(<AmbientBackground instanceId="test" />);
      const wrapper = container.querySelector(".rp-wrapper") as HTMLDivElement;
      expect(wrapper).toBeTruthy();
      expect(wrapper.style.animationPlayState).toBe("");

      // Active energy keeps the rAF loop running until a drawer opens.
      telemetry.energy = 0.4;
      expect(callbacks.size).toBe(1);
      const first = callbacks.values().next().value!;
      callbacks.clear();
      first(performance.now());
      expect(callbacks.size).toBe(1);

      document.documentElement.dataset.drawerOpen = "true";
      await Promise.resolve();
      expect(callbacks.size).toBe(0);
      expect(wrapper.style.animationPlayState).toBe("");

      delete document.documentElement.dataset.drawerOpen;
      await Promise.resolve();
      expect(callbacks.size).toBe(1);
      expect(wrapper.style.animationPlayState).toBe("");
    } finally {
      window.requestAnimationFrame = origRaf;
      window.cancelAnimationFrame = origCaf;
    }
  });
});
