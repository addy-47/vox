import { StrictMode } from "react";
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";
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
      drawArrays: () => {},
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
    getStats: () => ({ lost, loseContextCalls, deletedBuffers, deletedPrograms, createdContexts }),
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
});
