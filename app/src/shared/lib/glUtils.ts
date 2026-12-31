const SOFTWARE_RASTER_RE = /llvmpipe|softpipe|swiftshader|software|basic render/i;
const INTEGRATED_GPU_RE =
  /mesa intel|intel(?:\(r\))?\s+(?:uhd|hd(?:\s+graphics)?|iris(?:\(r\))?\s+xe|iris(?:\(r\))?\s+(?:plus|pro|graphics)|xe\s+graphics)|radeon(?:\(tm\))?\s+vega|amd\s+radeon(?:\(tm\))?\s+graphics|adreno|mali|powervr|videocore/i;

let cachedRendererStr: string | null = null;

function getRendererString(): string {
  if (cachedRendererStr !== null) return cachedRendererStr;
  if (typeof document === "undefined") return "";
  try {
    const gl = document.createElement("canvas").getContext("webgl");
    if (!gl) {
      cachedRendererStr = "";
      return cachedRendererStr;
    }
    const ext = gl.getExtension("WEBGL_debug_renderer_info");
    cachedRendererStr = ext
      ? String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL))
      : "";
    gl.getExtension("WEBGL_lose_context")?.loseContext();
    return cachedRendererStr;
  } catch {
    cachedRendererStr = "";
    return cachedRendererStr;
  }
}

/**
 * Detects whether the current WebGL context is backed by a CPU-only software rasterizer
 * (llvmpipe, SwiftShader, softpipe, etc.). Cached at module level so the probe
 * only runs once per app lifecycle.
 */
export function isSoftwareRasterizer(): boolean {
  return SOFTWARE_RASTER_RE.test(getRendererString());
}

/**
 * Detects whether the current WebGL context runs on an integrated/Tier 1A GPU
 * or a CPU software rasterizer. Shares the single cached probe with `isSoftwareRasterizer`.
 */
export function isIntegratedOrSoftwareGpu(): boolean {
  const rendererStr = getRendererString();
  return SOFTWARE_RASTER_RE.test(rendererStr) || INTEGRATED_GPU_RE.test(rendererStr);
}
