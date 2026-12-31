/**
 * Orbit field — a state-driven "living background" around the orb.
 *
 * GPU rendering: one unified WebGL canvas layered over the orb. Ellipse
 * tracks are rebuilt per frame into preallocated buffers and rasterized as
 * LINES; nodes, comet trails, and dust tracks are POINTS with a radial
 * falloff sprite. Depth is encoded per-vertex (near half of each orbit has
 * z >= 0, far half z < 0) and the vertex shader discards far-side fragments
 * inside the orb disc, giving true 3D occlusion without 2D clipping,
 * dashed-ellipse CPU tessellation, rgba() string churn, or sprite blits.
 *
 * Every numeric parameter is lerped toward the active preset, so state
 * changes never pop.
 */

export interface FieldPreset {
  intensity: number; // overall brightness 0..1
  speed: number;     // node/dust speed multiplier
  orbits: number;    // how many orbits are visible (fractional = fade-in of the next one)
  nodes: number;     // nodes per orbit multiplier (fractional = fade-in)
  trail: number;     // comet trail length multiplier
  flow: number;      // concentric waves: + outward (scan), - inward (pull), 0 = still
  scale: number;     // orbit size multiplier (<1 = contracted)
  orbScale: number;  // cutout disc scale, must track VoxOrb TARGET_SCALE (0.94 Listening, 1.10 Speaking)
}

/** Preset registry keys */
export type FieldPresetKey =
  | 'idle'
  | 'ready'
  | 'listening'
  | 'thinking'
  | 'speaking'
  | 'working'
  | 'web_search'
  | 'search_memory'
  | 'compaction';

export const FIELD_PRESETS: Record<FieldPresetKey, FieldPreset> = {
  idle:          { intensity: 0.24, speed: 0.16, orbits: 3,  nodes: 1,   trail: 0.4, flow: 0,    scale: 0.96, orbScale: 1.00 },
  ready:         { intensity: 0.35, speed: 0.35, orbits: 4,  nodes: 1,   trail: 0.5, flow: 0,    scale: 1,    orbScale: 1.00 },
  listening:     { intensity: 0.55, speed: 0.40, orbits: 5,  nodes: 1,   trail: 0.6, flow: -0.4, scale: 0.92, orbScale: 0.94 },
  thinking:      { intensity: 0.75, speed: 0.60, orbits: 6,  nodes: 1,   trail: 0.75, flow: 0,   scale: 1,    orbScale: 1.00 },
  speaking:      { intensity: 0.85, speed: 0.45, orbits: 7,  nodes: 1.5, trail: 1.0, flow: 0.6,  scale: 1.12, orbScale: 1.10 },
  working:       { intensity: 0.90, speed: 0.85, orbits: 7,  nodes: 1.5, trail: 0.9, flow: 0,    scale: 1,    orbScale: 1.00 },
  web_search:    { intensity: 1,    speed: 1.35, orbits: 8,  nodes: 2,   trail: 1.3, flow: 1.0,  scale: 1,    orbScale: 1.00 },
  search_memory: { intensity: 1,    speed: 0.95, orbits: 8,  nodes: 1.5, trail: 1.0, flow: -1.0, scale: 0.94, orbScale: 1.00 },
  compaction:    { intensity: 1,    speed: 1.10, orbits: 7,  nodes: 1,   trail: 0.9, flow: -1.4, scale: 0.86, orbScale: 1.00 },
};

export function isFieldPresetKey(k: string): k is FieldPresetKey {
  return k in FIELD_PRESETS;
}

/** Orb-preset names (DESIGN §8.2) → registry keys. Add aliases freely. */
export const FIELD_ALIASES: Record<string, string> = {
  web: 'web_search',
  globe: 'web_search',
  orbits: 'search_memory',
  morph: 'compaction',
  memory: 'search_memory',
};

export function resolveFieldKey(state?: string, activity?: string): string | null {
  if (state === 'Idle') return 'idle';
  if (state === 'Ready') return 'ready';
  if (state === 'Listening') return 'listening';
  if (state === 'Thinking') return 'thinking';
  if (state === 'Speaking') return 'speaking';
  if (state === 'Working') {
    const a = activity ? (FIELD_ALIASES[activity] ?? activity) : '';
    return isFieldPresetKey(a) ? a : 'working';
  }
  return null;
}

type Motion = 'static' | 'precess' | 'tumble' | 'breathe';
type Style = 'solid' | 'dust' | 'dash' | 'double' | 'band';

interface Orbit {
  a: number;       // semi-major axis, in orb radii
  k: number;       // initial flatten (cos of tilt): b = a*k
  phi: number;     // in-plane angle, degrees
  ox: number; oy: number; // centre offset, in orb radii
  w: number;       // node angular speed, rad/s (sign = direction)
  nodes: number;   // node slots (max 3), 0 = none
  style: Style;    // how the track is drawn
  motion: Motion;  // static = fixed plane; precess = plane rotates; tumble = ring flips end-over-end in 3D; breathe = size/tilt pulse
  rate: number;    // rad/s for the motion above (sign = direction)
  alpha: number;   // base brightness
  shimmer: number; // 0..1 slow independent brightness drift
}

/** Mix of static and moving rings, solid / dotted / dashed / double / band, bright and ghost-faint. */
const ORBITS: Orbit[] = [
  { a: 1.22, k: 0.30, phi: -10, ox: 0,    oy: 0.02, w: 0.9,   nodes: 1, style: 'solid',  motion: 'precess', rate: 0.11,  alpha: 0.6,  shimmer: 0.2 },
  { a: 1.40, k: 0.42, phi: 14,  ox: 0,    oy: 0,    w: -0.7,  nodes: 1, style: 'solid',  motion: 'tumble',  rate: 0.42,  alpha: 0.5,  shimmer: 0.3 },
  { a: 1.75, k: 0.27, phi: -21, ox: 0.05, oy: 0,    w: 0.5,   nodes: 1, style: 'dust',   motion: 'static',  rate: 0,     alpha: 0.65, shimmer: 0.4 },
  { a: 2.25, k: 0.34, phi: -8,  ox: 0,    oy: 0.05, w: 0.45,  nodes: 1, style: 'band',   motion: 'breathe', rate: 0.55,  alpha: 0.3,  shimmer: 0.5 },
  { a: 2.95, k: 0.30, phi: 12,  ox: 0,    oy: 0,    w: -0.38, nodes: 1, style: 'dash',   motion: 'precess', rate: -0.07, alpha: 0.5,  shimmer: 0.3 },
  { a: 3.7,  k: 0.42, phi: -26, ox: 0,    oy: 0,    w: 0.3,   nodes: 0, style: 'solid',  motion: 'static',  rate: 0,     alpha: 0.2,  shimmer: 0.6 },
  { a: 4.6,  k: 0.24, phi: 6,   ox: 0,    oy: 0,    w: -0.25, nodes: 1, style: 'double', motion: 'tumble',  rate: 0.2,   alpha: 0.4,  shimmer: 0.3 },
  { a: 5.5,  k: 0.36, phi: -14, ox: -0.5, oy: -0.1, w: 0.2,   nodes: 1, style: 'dust',   motion: 'precess', rate: 0.045, alpha: 0.4,  shimmer: 0.4 },
  { a: 6.5,  k: 0.30, phi: 20,  ox: 0.2,  oy: 0,    w: -0.16, nodes: 0, style: 'solid',  motion: 'static',  rate: 0,     alpha: 0.16, shimmer: 0.5 },
  { a: 2.6,  k: 0.20, phi: 35,  ox: -0.2, oy: 0,    w: 0.6,   nodes: 1, style: 'dash',   motion: 'breathe', rate: 0.4,   alpha: 0.35, shimmer: 0.4 },
];
const MAX_NODES = 3;
const TAU = Math.PI * 2;
const RING_SEGMENTS = 96;
const MAX_LINE_VERTS = 8192;
const MAX_POINT_VERTS = 2048;
const TRAIL_POINTS = 12;
const DASH_ON_PX = 26;
const DASH_OFF_PX = 16;
const WAVE_RADII = [1.9, 3.1, 4.6, 6.4] as const;
const PASS_SINGLE = [{ scale: 1, alphaMul: 1 }] as const;
const PASS_BAND = [
  { scale: 1, alphaMul: 0.45 },
  { scale: 1, alphaMul: 0.9 },
] as const;
const PASS_DOUBLE = [
  { scale: 1, alphaMul: 1 },
  { scale: 1.045, alphaMul: 0.6 },
] as const;

const VERTEX_HEAD = `
attribute vec3 aPos;
attribute float aAlpha;
uniform vec2 uResolution;
varying float vAlpha;
varying vec3 vPos;
`;

const LINE_VERTEX = VERTEX_HEAD + `
void main() {
  vPos = aPos;
  vAlpha = aAlpha;
  vec2 clip = vec2((aPos.x / uResolution.x) * 2.0 - 1.0, 1.0 - (aPos.y / uResolution.y) * 2.0);
  gl_Position = vec4(clip, 0.0, 1.0);
}
`;

const POINT_VERTEX = VERTEX_HEAD + `
attribute float aSize;
uniform float uDpr;
void main() {
  vPos = aPos;
  vAlpha = aAlpha;
  vec2 clip = vec2((aPos.x / uResolution.x) * 2.0 - 1.0, 1.0 - (aPos.y / uResolution.y) * 2.0);
  gl_Position = vec4(clip, 0.0, 1.0);
  gl_PointSize = aSize * uDpr;
}
`;

const FRAGMENT_HEAD = `
precision mediump float;
uniform vec3 uColor;
uniform vec2 uOrbCenter;
uniform float uOrbRadius;
varying float vAlpha;
varying vec3 vPos;
void discardOccluded() {
  if (distance(vPos.xy, uOrbCenter) < uOrbRadius && vPos.z < 0.0) discard;
}
`;

const LINE_FRAGMENT = FRAGMENT_HEAD + `
void main() {
  discardOccluded();
  gl_FragColor = vec4(uColor, vAlpha);
}
`;

const POINT_FRAGMENT = FRAGMENT_HEAD + `
void main() {
  discardOccluded();
  vec2 uv = gl_PointCoord - vec2(0.5);
  float falloff = smoothstep(0.5, 0.0, length(uv));
  gl_FragColor = vec4(uColor, vAlpha * falloff);
}
`;

function compileShader(gl: WebGLRenderingContext, type: number, source: string): WebGLShader {
  const shader = gl.createShader(type);
  if (!shader) throw new Error("OrbitField: shader allocation failed");
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    const detail = gl.getShaderInfoLog(shader) ?? "unknown compile error";
    gl.deleteShader(shader);
    throw new Error(`OrbitField: shader compile failed: ${detail}`);
  }
  return shader;
}

function linkProgram(
  gl: WebGLRenderingContext,
  vertexSource: string,
  fragmentSource: string
): WebGLProgram {
  const program = gl.createProgram();
  if (!program) throw new Error("OrbitField: program allocation failed");
  const vertex = compileShader(gl, gl.VERTEX_SHADER, vertexSource);
  const fragment = compileShader(gl, gl.FRAGMENT_SHADER, fragmentSource);
  gl.attachShader(program, vertex);
  gl.attachShader(program, fragment);
  gl.linkProgram(program);
  gl.deleteShader(vertex);
  gl.deleteShader(fragment);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    const detail = gl.getProgramInfoLog(program) ?? "unknown link error";
    gl.deleteProgram(program);
    throw new Error(`OrbitField: program link failed: ${detail}`);
  }
  return program;
}

export class OrbitFieldEngine {
  private gl: WebGLRenderingContext;
  private lineProgram: WebGLProgram;
  private pointProgram: WebGLProgram;
  private lineBuffer: WebGLBuffer;
  private pointBuffer: WebGLBuffer;
  private linePosLoc: number;
  private lineAlphaLoc: number;
  private lineResLoc: WebGLUniformLocation | null;
  private lineOrbCenterLoc: WebGLUniformLocation | null;
  private lineOrbRadiusLoc: WebGLUniformLocation | null;
  private lineColorLoc: WebGLUniformLocation | null;
  private pointPosLoc: number;
  private pointAlphaLoc: number;
  private pointSizeLoc: number;
  private pointResLoc: WebGLUniformLocation | null;
  private pointOrbCenterLoc: WebGLUniformLocation | null;
  private pointOrbRadiusLoc: WebGLUniformLocation | null;
  private pointColorLoc: WebGLUniformLocation | null;
  private pointDprLoc: WebGLUniformLocation | null;
  private lineData = new Float32Array(MAX_LINE_VERTS * 4);
  private pointData = new Float32Array(MAX_POINT_VERTS * 5);
  private scratchPt = new Float32Array(3);
  private scratchPrev = new Float32Array(3);
  private scratchCur = new Float32Array(3);
  private cur: FieldPreset = { ...FIELD_PRESETS.thinking, intensity: 0 };
  private tgt: FieldPreset = { ...FIELD_PRESETS.thinking, intensity: 0 };
  private activeKey: string | null = null;
  private phase: number[][] = ORBITS.map((_o, i) => Array.from({ length: MAX_NODES }, (_, j) => (j * TAU) / MAX_NODES + i * 1.1));
  private motion: number[] = ORBITS.map(() => 0);
  private t = 0; private dust = 0; private flowPhase = 0; private smoothedAudio = 0;
  private accent: [number, number, number] = [0, 219, 233];
  private light = false;
  // geometry (css px, canvas-relative)
  private bw = 0; private bh = 0; private cx = 0; private cy = 0; private R = 100; private dpr = 1;
  private cleared = true;

  constructor(private canvas: HTMLCanvasElement, private wrap: HTMLElement) {
    // Disable MSAA on OrbitField: point sprites do falloff in-shader and 1px
    // additive lines avoid a full-viewport multisample resolve buffer on
    // integrated/Tier 1A GPUs without creating an extra probe WebGL context.
    const gl =
      (canvas.getContext('webgl2', { alpha: true, antialias: false, depth: false, stencil: false }) as WebGLRenderingContext | null) ||
      canvas.getContext('webgl', { alpha: true, antialias: false, depth: false, stencil: false });
    if (!gl) throw new Error("OrbitField: WebGL unavailable");
    this.gl = gl;
    this.lineProgram = linkProgram(gl, LINE_VERTEX, LINE_FRAGMENT);
    try {
      this.pointProgram = linkProgram(gl, POINT_VERTEX, POINT_FRAGMENT);
    } catch (err) {
      gl.deleteProgram(this.lineProgram);
      throw err;
    }

    const lineBuffer = gl.createBuffer();
    const pointBuffer = gl.createBuffer();
    if (!lineBuffer || !pointBuffer) {
      if (lineBuffer) gl.deleteBuffer(lineBuffer);
      if (pointBuffer) gl.deleteBuffer(pointBuffer);
      gl.deleteProgram(this.lineProgram);
      gl.deleteProgram(this.pointProgram);
      throw new Error("OrbitField: buffer allocation failed");
    }
    this.lineBuffer = lineBuffer;
    this.pointBuffer = pointBuffer;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.lineBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, this.lineData.byteLength, gl.DYNAMIC_DRAW);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.pointBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, this.pointData.byteLength, gl.DYNAMIC_DRAW);
    this.linePosLoc = gl.getAttribLocation(this.lineProgram, 'aPos');
    this.lineAlphaLoc = gl.getAttribLocation(this.lineProgram, 'aAlpha');
    this.lineResLoc = gl.getUniformLocation(this.lineProgram, 'uResolution');
    this.lineOrbCenterLoc = gl.getUniformLocation(this.lineProgram, 'uOrbCenter');
    this.lineOrbRadiusLoc = gl.getUniformLocation(this.lineProgram, 'uOrbRadius');
    this.lineColorLoc = gl.getUniformLocation(this.lineProgram, 'uColor');
    this.pointPosLoc = gl.getAttribLocation(this.pointProgram, 'aPos');
    this.pointAlphaLoc = gl.getAttribLocation(this.pointProgram, 'aAlpha');
    this.pointSizeLoc = gl.getAttribLocation(this.pointProgram, 'aSize');
    this.pointResLoc = gl.getUniformLocation(this.pointProgram, 'uResolution');
    this.pointOrbCenterLoc = gl.getUniformLocation(this.pointProgram, 'uOrbCenter');
    this.pointOrbRadiusLoc = gl.getUniformLocation(this.pointProgram, 'uOrbRadius');
    this.pointColorLoc = gl.getUniformLocation(this.pointProgram, 'uColor');
    this.pointDprLoc = gl.getUniformLocation(this.pointProgram, 'uDpr');
    gl.enable(gl.BLEND);
    gl.clearColor(0, 0, 0, 0);
  }

  /** Orb silhouette radius as a fraction of the orb box (camera z=6.95, fov 45, sphere 2.30). */
  static ORB_FRAC = 0.423;

  setKey(key: string | null) {
    this.activeKey = key;
    if (key && isFieldPresetKey(key)) {
      this.tgt = { ...FIELD_PRESETS[key] };
    } else {
      this.tgt = { ...this.tgt, intensity: 0 };
    }
  }

  setColors(accent: [number, number, number], light: boolean) {
    this.accent = accent;
    this.light = light;
  }

  /** True when fully faded out — the host may stop its frame loop. */
  isIdle() { return this.cur.intensity < 0.004 && this.tgt.intensity === 0; }

  layout(dprIn: number) {
    const r = this.wrap.getBoundingClientRect();
    this.dpr = Math.min(dprIn, 1.5);
    this.bw = window.innerWidth; this.bh = window.innerHeight;
    this.R = r.width * OrbitFieldEngine.ORB_FRAC;
    // Canvas covers the viewport (like the old back canvas) so large orbits
    // are not clipped to the orb box; vertex positions are canvas-relative.
    this.cx = r.left + r.width / 2; this.cy = r.top + r.height / 2;
    const s = this.canvas.style;
    s.left = `${-r.left}px`; s.top = `${-r.top}px`; s.width = `${this.bw}px`; s.height = `${this.bh}px`;
    this.canvas.width = Math.round(this.bw * this.dpr); this.canvas.height = Math.round(this.bh * this.dpr);
    this.gl.viewport(0, 0, this.canvas.width, this.canvas.height);
  }

  frame(dt: number, rawAudioEnergy = 0) {
    const gl = this.gl;
    const k = dt === 0 ? 1 : 1 - Math.exp(-dt * 2.2);
    const c = this.cur, g = this.tgt;
    c.intensity += (g.intensity - c.intensity) * k;
    c.speed += (g.speed - c.speed) * k;
    c.orbits += (g.orbits - c.orbits) * k;
    c.nodes += (g.nodes - c.nodes) * k;
    c.trail += (g.trail - c.trail) * k;
    c.flow += (g.flow - c.flow) * k;
    c.scale += (g.scale - c.scale) * k;
    c.orbScale += (g.orbScale - c.orbScale) * k;
    if (this.isIdle()) {
      if (!this.cleared) { gl.clear(gl.COLOR_BUFFER_BIT); this.cleared = true; }
      return;
    }
    this.cleared = false;

    const clampedAudio = Math.min(1, Math.max(0, rawAudioEnergy));
    const audioRate = clampedAudio > this.smoothedAudio ? 1 - Math.exp(-dt * 10) : 1 - Math.exp(-dt * 2.8);
    this.smoothedAudio += (clampedAudio - this.smoothedAudio) * audioRate;

    this.t += dt; this.dust += dt * 6 * c.speed * (1 + this.smoothedAudio * 0.2); this.flowPhase += dt * 0.09 * c.flow;
    ORBITS.forEach((o, i) => {
      this.motion[i] += o.rate * c.speed * dt;
      for (let j = 0; j < MAX_NODES; j++) this.phase[i][j] += o.w * c.speed * dt;
    });

    const thinkBob = this.activeKey === 'thinking' ? 0.022 * Math.sin(this.t * 2.3) : 0;
    const effOrbR = this.R * (c.orbScale + thinkBob);
    const gain = (this.light ? 1.25 : 1) * (1 + this.smoothedAudio * 0.22);

    let lineCount = 0;
    let pointCount = 0;
    const pushLine = (x0: number, y0: number, z0: number, a0: number, x1: number, y1: number, z1: number, a1: number) => {
      if (lineCount + 2 > MAX_LINE_VERTS) return;
      const o = lineCount * 4;
      this.lineData[o] = x0; this.lineData[o + 1] = y0; this.lineData[o + 2] = z0; this.lineData[o + 3] = a0;
      this.lineData[o + 4] = x1; this.lineData[o + 5] = y1; this.lineData[o + 6] = z1; this.lineData[o + 7] = a1;
      lineCount += 2;
    };
    const pushPoint = (x: number, y: number, z: number, alpha: number, size: number) => {
      if (pointCount + 1 > MAX_POINT_VERTS) return;
      const o = pointCount * 5;
      this.pointData[o] = x; this.pointData[o + 1] = y; this.pointData[o + 2] = z; this.pointData[o + 3] = alpha; this.pointData[o + 4] = size;
      pointCount += 1;
    };

    const cx = this.cx, cy = this.cy, R = this.R;
    const ring = (radius: number, alpha: number, z: number) => {
      for (let sIdx = 0; sIdx < RING_SEGMENTS; sIdx++) {
        const t0 = (sIdx / RING_SEGMENTS) * TAU;
        const t1 = ((sIdx + 1) / RING_SEGMENTS) * TAU;
        pushLine(
          cx + radius * Math.cos(t0), cy + radius * Math.sin(t0), z, alpha,
          cx + radius * Math.cos(t1), cy + radius * Math.sin(t1), z, alpha
        );
      }
    };

    // Concentric waves — always behind the orb plane (z < 0 discards inside the disc).
    for (let wi = 0; wi < WAVE_RADII.length; wi++) {
      ring(WAVE_RADII[wi] * R * (c.scale + thinkBob), Math.min(1, 0.05 * c.intensity * gain), -0.5);
    }
    const fa = Math.min(1, Math.abs(c.flow));
    if (fa > 0.02) {
      for (let q = 0; q < 3; q++) {
        const u = (((this.flowPhase + q / 3) % 1) + 1) % 1;
        ring(R * (1.3 + 5.5 * u), Math.min(1, Math.sin(Math.PI * u) * 0.16 * fa * c.intensity * gain), -0.5);
      }
    }

    const pt = this.scratchPt;
    for (let i = 0; i < ORBITS.length; i++) {
      const o = ORBITS[i];
      const vis = Math.max(0, Math.min(1, c.orbits - i)) * c.intensity;
      if (vis < 0.01) continue;
      const m = this.motion[i];
      let a = o.a * R * (c.scale + thinkBob), kk = o.k, phi = (o.phi * Math.PI) / 180;
      if (o.motion === 'precess') phi += m;
      if (o.motion === 'breathe') { a *= 1 + 0.07 * Math.sin(m); kk = Math.min(0.95, o.k * (1 + 0.3 * Math.sin(m * 0.7 + 1))); }
      const psi = o.motion === 'tumble' ? Math.acos(Math.min(0.99, o.k)) + m : Math.acos(Math.min(0.99, kk));
      const cosP = Math.cos(psi), sinP = Math.sin(psi);
      const ry = Math.max(0.02 * a, a * Math.abs(cosP));
      const ns = sinP * (cosP >= 0 ? 1 : -1) >= 0 ? 1 : -1;
      const ox = cx + o.ox * R, oy = cy + o.oy * R;
      const cos = Math.cos(phi), sin = Math.sin(phi), dir = o.w >= 0 ? 1 : -1;
      const shim = 1 - o.shimmer + o.shimmer * (0.5 + 0.5 * Math.sin(this.t * 0.5 + i * 2.1));
      const base = o.alpha * vis * gain * shim;

      const writeOrbitPoint = (theta: number, out: Float32Array) => {
        const sinT = Math.sin(theta);
        const xr = a * Math.cos(theta);
        const yr = ry * sinT;
        out[0] = ox + xr * cos - yr * sin;
        out[1] = oy + xr * sin + yr * cos;
        out[2] = sinT * ns;
      };

      if (o.style === 'dust') {
        // Dotted track: points travelling along the ellipse.
        const dustAlpha = Math.min(1, base * 1.1);
        for (let sIdx = 0; sIdx < RING_SEGMENTS; sIdx++) {
          const theta = (sIdx / RING_SEGMENTS) * TAU + this.dust * dir;
          writeOrbitPoint(theta, pt);
          pushPoint(pt[0], pt[1], pt[2], dustAlpha, 3.2);
        }
      } else {
        const passes = o.style === 'band' ? PASS_BAND : o.style === 'double' ? PASS_DOUBLE : PASS_SINGLE;
        const circumference = TAU * a;
        for (let pi = 0; pi < passes.length; pi++) {
          const pass = passes[pi];
          const segAlpha = Math.min(1, base * pass.alphaMul);
          const scale = pass.scale;
          let prev = this.scratchPrev;
          let cur = this.scratchCur;
          writeOrbitPoint(0, prev);
          if (scale !== 1) {
            prev[0] = ox + (prev[0] - ox) * scale;
            prev[1] = oy + (prev[1] - oy) * scale;
          }
          for (let sIdx = 1; sIdx <= RING_SEGMENTS; sIdx++) {
            const theta = (sIdx / RING_SEGMENTS) * TAU;
            writeOrbitPoint(theta, cur);
            if (scale !== 1) {
              cur[0] = ox + (cur[0] - ox) * scale;
              cur[1] = oy + (cur[1] - oy) * scale;
            }
            if (o.style === 'dash') {
              const arcPos = ((theta / TAU) * circumference - this.dust * 3 * dir) % (DASH_ON_PX + DASH_OFF_PX);
              const wrapped = arcPos < 0 ? arcPos + DASH_ON_PX + DASH_OFF_PX : arcPos;
              if (wrapped < DASH_ON_PX) {
                pushLine(prev[0], prev[1], prev[2], segAlpha, cur[0], cur[1], cur[2], segAlpha);
              }
            } else {
              pushLine(prev[0], prev[1], prev[2], segAlpha, cur[0], cur[1], cur[2], segAlpha);
            }
            const tmp = prev;
            prev = cur;
            cur = tmp;
          }
        }
      }

      // Nodes + comet trails as points.
      const slots = o.nodes > 0 ? Math.min(MAX_NODES, Math.ceil(o.nodes * c.nodes)) : 0;
      for (let j = 0; j < slots; j++) {
        const na = Math.max(0, Math.min(1, o.nodes * c.nodes - j)) * vis * (0.55 + 0.45 * shim) * (1 + this.smoothedAudio * 0.25);
        if (na < 0.02) continue;
        const th = this.phase[i][j];
        const step = 0.03 * c.trail;
        for (let sTrail = 0; sTrail < TRAIL_POINTS; sTrail++) {
          const theta = th - dir * sTrail * step;
          writeOrbitPoint(theta, pt);
          const near = pt[2] >= 0;
          const fade = 1 - sTrail / TRAIL_POINTS;
          if (sTrail === 0) {
            pushPoint(pt[0], pt[1], pt[2], Math.min(1, na * (near ? 1 : 0.7)), near ? 30 : 26);
          } else {
            pushPoint(pt[0], pt[1], pt[2], Math.min(1, na * fade * fade * 0.85 * (near ? 1 : 0.7)), 4 + 5 * fade);
          }
        }
      }
    }

    this.drawGpu(lineCount, pointCount, effOrbR);
  }

  private drawGpu(lineCount: number, pointCount: number, orbRadius: number) {
    const gl = this.gl;
    gl.clear(gl.COLOR_BUFFER_BIT);
    if (this.light) {
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    } else {
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE);
    }
    const r = this.accent[0] / 255;
    const g = this.accent[1] / 255;
    const b = this.accent[2] / 255;

    if (lineCount > 0) {
      gl.useProgram(this.lineProgram);
      gl.uniform2f(this.lineResLoc, this.bw, this.bh);
      gl.uniform2f(this.lineOrbCenterLoc, this.cx, this.cy);
      gl.uniform1f(this.lineOrbRadiusLoc, orbRadius);
      gl.uniform3f(this.lineColorLoc, r, g, b);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.lineBuffer);
      gl.bufferSubData(gl.ARRAY_BUFFER, 0, this.lineData.subarray(0, lineCount * 4));
      gl.enableVertexAttribArray(this.linePosLoc);
      gl.enableVertexAttribArray(this.lineAlphaLoc);
      gl.vertexAttribPointer(this.linePosLoc, 3, gl.FLOAT, false, 16, 0);
      gl.vertexAttribPointer(this.lineAlphaLoc, 1, gl.FLOAT, false, 16, 12);
      gl.drawArrays(gl.LINES, 0, lineCount);
      gl.disableVertexAttribArray(this.linePosLoc);
      gl.disableVertexAttribArray(this.lineAlphaLoc);
    }

    if (pointCount > 0) {
      gl.useProgram(this.pointProgram);
      gl.uniform2f(this.pointResLoc, this.bw, this.bh);
      gl.uniform2f(this.pointOrbCenterLoc, this.cx, this.cy);
      gl.uniform1f(this.pointOrbRadiusLoc, orbRadius);
      gl.uniform3f(this.pointColorLoc, r, g, b);
      gl.uniform1f(this.pointDprLoc, this.dpr);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.pointBuffer);
      gl.bufferSubData(gl.ARRAY_BUFFER, 0, this.pointData.subarray(0, pointCount * 5));
      gl.enableVertexAttribArray(this.pointPosLoc);
      gl.enableVertexAttribArray(this.pointAlphaLoc);
      gl.enableVertexAttribArray(this.pointSizeLoc);
      gl.vertexAttribPointer(this.pointPosLoc, 3, gl.FLOAT, false, 20, 0);
      gl.vertexAttribPointer(this.pointAlphaLoc, 1, gl.FLOAT, false, 20, 12);
      gl.vertexAttribPointer(this.pointSizeLoc, 1, gl.FLOAT, false, 20, 16);
      gl.drawArrays(gl.POINTS, 0, pointCount);
      gl.disableVertexAttribArray(this.pointPosLoc);
      gl.disableVertexAttribArray(this.pointAlphaLoc);
      gl.disableVertexAttribArray(this.pointSizeLoc);
    }
  }

  dispose(): void {
    // Shrink the backing store before cleanup (WebKitGTK invariant).
    // Never call loseContext() on a React-owned <canvas> ref: StrictMode
    // Mount 2 reuses the same DOM node and would inherit a lost context.
    this.canvas.width = 1;
    this.canvas.height = 1;
    const gl = this.gl;
    gl.useProgram(null);
    gl.bindBuffer(gl.ARRAY_BUFFER, null);
    gl.deleteBuffer(this.lineBuffer);
    gl.deleteBuffer(this.pointBuffer);
    gl.deleteProgram(this.lineProgram);
    gl.deleteProgram(this.pointProgram);
  }
}
