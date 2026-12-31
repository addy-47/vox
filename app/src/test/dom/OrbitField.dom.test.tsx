import { StrictMode } from "react";
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { OrbitField } from "@/shared/components/home/OrbitField";
import { FIELD_PRESETS, resolveFieldKey } from "@/shared/components/home/orbitFieldEngine";

/**
 * ORBIT FIELD STRICTMODE REMOUNT CONTRACT
 *
 * PURPOSE:  Catch `loseContext()` killing a React-owned `<canvas>` on StrictMode
 *           Mount 1 -> Cleanup 1 -> Mount 2, and catch `Idle` reverting to a dead
 *           static ring (`resolveFieldKey("Idle") === null`).
 * CLASS:    lifecycle / WebGL resource ownership
 * MUTANT:   (1) Restore `gl.getExtension('WEBGL_lose_context')?.loseContext()` in
 *               `OrbitFieldEngine.dispose()`; (2) revert `resolveFieldKey("Idle")`
 *               to return `null`.
 */

function createStrictModeCanvasMock() {
  let lost = false;
  let loseContextCalls = 0;
  let deletedBuffers = 0;
  let deletedPrograms = 0;
  let createdContexts = 0;
  let drawCalls = 0;
  const originalGetContext = HTMLCanvasElement.prototype.getContext;

  const makeContext = () => {
    createdContexts += 1;
    return {
      VERTEX_SHADER: 0x8b31,
      FRAGMENT_SHADER: 0x8b30,
      COMPILE_STATUS: 0x8b81,
      LINK_STATUS: 0x8b82,
      ARRAY_BUFFER: 0x8892,
      DYNAMIC_DRAW: 0x88e8,
      BLEND: 0x0be2,
      COLOR_BUFFER_BIT: 0x4000,
      SRC_ALPHA: 0x0302,
      ONE_MINUS_SRC_ALPHA: 0x0303,
      ONE: 1,
      FLOAT: 0x1406,
      LINES: 0x0001,
      POINTS: 0x0000,
      createShader: () => ({}),
      shaderSource: () => {},
      compileShader: () => {},
      getShaderParameter: () => true,
      getShaderInfoLog: () => "",
      deleteShader: () => {},
      createProgram: () => ({}),
      attachShader: () => {},
      linkProgram: () => {},
      getProgramParameter: () => true,
      getProgramInfoLog: () => "",
      deleteProgram: () => {
        deletedPrograms += 1;
      },
      createBuffer: () => ({}),
      bindBuffer: () => {},
      bufferData: () => {},
      bufferSubData: () => {},
      deleteBuffer: () => {
        deletedBuffers += 1;
      },
      getAttribLocation: () => 0,
      getUniformLocation: () => ({}),
      enableVertexAttribArray: () => {},
      disableVertexAttribArray: () => {},
      vertexAttribPointer: () => {},
      useProgram: () => {},
      uniform1f: () => {},
      uniform2f: () => {},
      uniform3f: () => {},
      enable: () => {},
      blendFunc: () => {},
      clearColor: () => {},
      clear: () => {},
      viewport: () => {},
      drawArrays: () => {
        drawCalls += 1;
      },
      isContextLost: () => lost,
      getExtension: (name: string) =>
        name === "WEBGL_lose_context"
          ? {
              loseContext: () => {
                loseContextCalls += 1;
                lost = true;
              },
            }
          : null,
    } as unknown as WebGLRenderingContext;
  };

  let ctx: WebGLRenderingContext | null = null;
  HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, kind: string) {
    if (kind !== "webgl2" && kind !== "webgl") {
      return null;
    }
    if (lost) {
      return null;
    }
    if (!ctx) {
      ctx = makeContext();
    }
    return ctx;
  } as unknown as typeof HTMLCanvasElement.prototype.getContext;

  return {
    getStats: () => ({ lost, loseContextCalls, deletedBuffers, deletedPrograms, createdContexts, drawCalls }),
    restore: () => {
      HTMLCanvasElement.prototype.getContext = originalGetContext;
    },
  };
}

let mock: ReturnType<typeof createStrictModeCanvasMock>;
let origMatchMedia: typeof window.matchMedia | undefined;

beforeEach(() => {
  origMatchMedia = window.matchMedia;
  window.matchMedia = vi.fn().mockReturnValue({
    matches: false,
    media: "",
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }) as unknown as typeof window.matchMedia;
  mock = createStrictModeCanvasMock();
});

afterEach(() => {
  cleanup();
  mock.restore();
  if (origMatchMedia) {
    window.matchMedia = origMatchMedia;
  }
});

describe("OrbitField StrictMode & Idle preset contract", () => {
  it("resolves Idle to a calm living orbit preset lower than Ready", () => {
    expect(resolveFieldKey("Idle")).toBe("idle");
    expect(resolveFieldKey("Sleeping")).toBeNull();
    expect(FIELD_PRESETS.idle.intensity).toBeGreaterThan(0);
    expect(FIELD_PRESETS.idle.intensity).toBeLessThan(FIELD_PRESETS.ready.intensity);
    expect(FIELD_PRESETS.idle.speed).toBeGreaterThan(0);
    expect(FIELD_PRESETS.idle.speed).toBeLessThan(FIELD_PRESETS.ready.speed);
  });

  it("survives React.StrictMode double-mount without losing the canvas context", () => {
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    const { container } = render(
      <StrictMode>
        <OrbitField interactionState="Idle">
          <div>orb</div>
        </OrbitField>
      </StrictMode>
    );

    const stats = mock.getStats();
    expect(stats.loseContextCalls).toBe(0);
    expect(stats.lost).toBe(false);
    // StrictMode Mount 1 cleaned up its two buffers and two programs on unmount.
    expect(stats.deletedBuffers).toBe(2);
    expect(stats.deletedPrograms).toBe(2);
    // Mount 2 must not fall back to the CSS ring or log an init failure.
    expect(warnSpy).not.toHaveBeenCalled();
    expect(container.querySelector(".rounded-full.border")).toBeNull();
    warnSpy.mockRestore();
  });

  it("snaps to preset and stops rAF under prefers-reduced-motion", () => {
    window.matchMedia = vi.fn().mockReturnValue({
      matches: true,
      media: "(prefers-reduced-motion: reduce)",
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }) as unknown as typeof window.matchMedia;

    const callbacks: FrameRequestCallback[] = [];
    const origRaf = window.requestAnimationFrame;
    const origCaf = window.cancelAnimationFrame;
    let nextId = 1;
    window.requestAnimationFrame = (cb) => {
      callbacks.push(cb);
      return nextId++;
    };
    window.cancelAnimationFrame = () => {};

    try {
      render(
        <OrbitField interactionState="Idle">
          <div>orb</div>
        </OrbitField>
      );

      expect(callbacks.length).toBe(1);
      const cb = callbacks.shift()!;
      cb(performance.now() + 100);
      expect(mock.getStats().drawCalls).toBeGreaterThan(0);
      // Reduced-motion renders one static frame and stops looping.
      expect(callbacks.length).toBe(0);
    } finally {
      window.requestAnimationFrame = origRaf;
      window.cancelAnimationFrame = origCaf;
    }
  });

  it("stops rAF while data-drawer-open is set and resumes when removed", async () => {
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
      render(
        <OrbitField interactionState="Idle">
          <div>orb</div>
        </OrbitField>
      );

      expect(callbacks.size).toBe(1);
      document.documentElement.dataset.drawerOpen = "true";
      await Promise.resolve();
      expect(callbacks.size).toBe(0);

      delete document.documentElement.dataset.drawerOpen;
      await Promise.resolve();
      expect(callbacks.size).toBe(1);
    } finally {
      delete document.documentElement.dataset.drawerOpen;
      window.requestAnimationFrame = origRaf;
      window.cancelAnimationFrame = origCaf;
    }
  });

  it("paces frames with setTimeout (~30fps), settles after 3s, and wakes on hover or state change", () => {
    vi.useFakeTimers();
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
      const { container, rerender } = render(
        <OrbitField interactionState="Idle">
          <div>orb</div>
        </OrbitField>
      );

      // Immediate first rAF, then sleeps on setTimeout (no 60Hz rAF poll).
      expect(callbacks.size).toBe(1);
      const firstEntry = callbacks.entries().next().value!;
      callbacks.delete(firstEntry[0]);
      firstEntry[1](16);
      expect(callbacks.size).toBe(0);

      // After FRAME_MS (~33.3ms), next paint is queued.
      vi.advanceTimersByTime(34);
      expect(callbacks.size).toBe(1);

      const drawsBeforeSettle = mock.getStats().drawCalls;
      // Idle settle timeout (3000ms) stops pending work and paints one calm snapped frame.
      vi.advanceTimersByTime(3000);
      expect(callbacks.size).toBe(0);
      expect(mock.getStats().drawCalls).toBeGreaterThan(drawsBeforeSettle);

      // Hovering wakes the loop immediately.
      fireEvent.pointerEnter(container.firstElementChild!);
      expect(callbacks.size).toBe(1);

      // Leaving re-arms idle settle.
      fireEvent.pointerLeave(container.firstElementChild!);
      vi.advanceTimersByTime(3000);
      expect(callbacks.size).toBe(0);

      // Engaging wakes the loop immediately.
      rerender(
        <OrbitField interactionState="Speaking">
          <div>orb</div>
        </OrbitField>
      );
      expect(callbacks.size).toBe(1);
    } finally {
      window.requestAnimationFrame = origRaf;
      window.cancelAnimationFrame = origCaf;
      vi.useRealTimers();
    }
  });

  it("defers the calm settled frame while drawer is open and paints it on close and resize", async () => {
    vi.useFakeTimers();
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
      render(
        <OrbitField interactionState="Idle">
          <div>orb</div>
        </OrbitField>
      );

      document.documentElement.dataset.drawerOpen = "true";
      await Promise.resolve();
      expect(callbacks.size).toBe(0);

      const drawsWhileBlocked = mock.getStats().drawCalls;
      vi.advanceTimersByTime(3000);
      // Must NOT draw while drawer blocks the canvas.
      expect(mock.getStats().drawCalls).toBe(drawsWhileBlocked);
      expect(callbacks.size).toBe(0);

      // Closing drawer paints the deferred settled calm frame without starting a loop.
      delete document.documentElement.dataset.drawerOpen;
      await Promise.resolve();
      expect(mock.getStats().drawCalls).toBeGreaterThan(drawsWhileBlocked);
      expect(callbacks.size).toBe(0);

      // Resizing while settled repaints the cleared backing store.
      const drawsBeforeResize = mock.getStats().drawCalls;
      window.dispatchEvent(new Event("resize"));
      expect(mock.getStats().drawCalls).toBeGreaterThan(drawsBeforeResize);
      expect(callbacks.size).toBe(0);
    } finally {
      delete document.documentElement.dataset.drawerOpen;
      window.requestAnimationFrame = origRaf;
      window.cancelAnimationFrame = origCaf;
      vi.useRealTimers();
    }
  });
});
