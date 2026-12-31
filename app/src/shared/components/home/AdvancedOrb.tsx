import React, { useEffect, useRef, useState, useCallback } from 'react';
import * as THREE from 'three';
import { useDynamicFPS } from '@/shared/hooks/useDynamicFPS';
import { type InteractionState } from '@/services/eventsService';
import { useMemoryTrace } from '@/shared/hooks/useMemoryTrace';
import { isIntegratedOrSoftwareGpu, isSoftwareRasterizer } from '@/shared/lib/glUtils';
import { getThemeTransitioning, subscribeThemeTransition } from '@/shared/theme';
import { isViewportResizing, subscribeViewportGate } from '@/layout/viewportResize';


interface VoxOrbProps {
  telemetryRef?: React.MutableRefObject<{ energy: number; vad_prob: number; low: number; mid: number; high: number }>;
  amplitude?: number;
  interactionState?: InteractionState;
  isSleeping?: boolean;
  paused?: boolean;
  onFirstFrame?: () => void;
}


/**
 * Disc radius = sphere surface radius where each disc projects to.
 * Injected into GLSL as a literal so the shader can reference it as a const.
 */
const DISC_R = 2.26;

/** Outer glow shell — slightly larger than the disc hemisphere radius. */
const SHELL_R = 2.30;

/** Number of silk-sheet disc layers. */
const NUM_SHEETS = 7;
const NUM_SHEETS_SOFTWARE = 4;

/**
 * State-dependent scale target for the root group.
 * The 2nd-order critically damped spring smoothly drives group scale to these values.
 */
const TARGET_SCALE: Record<string, number> = {
  Idle:      1.0,
  Ready:     1.0,
  Listening: 0.94,
  Thinking:  1.0,
  Working:   1.0,
  Speaking:  1.10,
  Paused:    1.0,
  Sleeping:  0.98,
  Error:     1.0,
};

/** Target amplitude per interaction state (calm breathing floor; live multi-band audio drives dynamic range). */
const BASE_AMP: Record<string, number> = {
  Idle:      0.02,
  Ready:     0.08,
  Listening: 0.16,
  Thinking:  0.20,
  Working:   0.20,
  Speaking:  0.28,
  Paused:    0.02,
  Sleeping:  0.02,
  Error:     0.02,
};

/**
 * Last-known-good orb theme, cached at module scope so scene rebuilds
 * (Home remounts on every visit) never flash hardcoded base tokens while
 * the async settings store re-applies appearance.
 */
interface OrbTheme {
  theme: string;
  accent: THREE.Color;
  glow: THREE.Color;
}
let cachedOrbTheme: OrbTheme | null = null;

function getCSSColor(varName: string, fallbackHex: string): THREE.Color {
  if (typeof window === 'undefined') return new THREE.Color(fallbackHex);
  const root = document.documentElement;
  const val = root.style.getPropertyValue(varName).trim() || getComputedStyle(root).getPropertyValue(varName).trim();
  if (val) {
    const parts = val.split(',').map(s => parseInt(s.trim(), 10));
    if (parts.length === 3 && !parts.some(isNaN)) {
      return new THREE.Color(parts[0] / 255, parts[1] / 255, parts[2] / 255);
    }
    try {
      return new THREE.Color(val);
    } catch (e) {
      console.debug("[AdvancedOrb] Failed to parse CSS color:", e);
    }
  }

  // Pre-boot fallback: check if localStorage has a saved appearance accent before using hardcoded fallbackHex.
  // This completely eliminates any microsecond cyan flash on cold mount before settingsStore finishes hydration.
  try {
    const raw = localStorage.getItem("vox_appearance");
    if (raw) {
      const saved = JSON.parse(raw) as {
        dark_accent?: unknown;
        light_accent?: unknown;
        theme?: unknown;
      } | null;
      if (!saved) return new THREE.Color(fallbackHex);
      const isLight = saved.theme === 'light';
      const accent = isLight
        ? (typeof saved.light_accent === 'string' ? saved.light_accent : null)
        : (typeof saved.dark_accent === 'string' ? saved.dark_accent : null);
      if (accent) {
        if (varName === '--accent-dark' || varName.includes('glow')) {
          return new THREE.Color(accent).multiplyScalar(isLight ? 0.70 : 0.40);
        }
        return new THREE.Color(accent);
      }
    }
  } catch (e) {
    console.debug("[AdvancedOrb] Failed to read cached appearance:", e);
  }

  return new THREE.Color(fallbackHex);
}


/**
 * Disc with concentric ring subdivision so the vertex shader's noise
 * displacement has adequate spatial resolution.
 *
 * UV layout: (0.5, 0.5) = centre; distance 0.5 from centre = outer edge.
 */
function createDiscGeometry(
  radius: number,
  radialSegs: number,
  ringSegs: number,
): THREE.BufferGeometry {
  const positions: number[] = [];
  const uvs: number[] = [];
  const indices: number[] = [];

  // Centre vertex
  positions.push(0, 0, 0);
  uvs.push(0.5, 0.5);

  for (let ring = 1; ring <= ringSegs; ring++) {
    const rFrac = ring / ringSegs;
    const r = rFrac * radius;
    for (let seg = 0; seg < radialSegs; seg++) {
      const angle = (seg / radialSegs) * Math.PI * 2;
      const cos = Math.cos(angle);
      const sin = Math.sin(angle);
      positions.push(r * cos, r * sin, 0);
      uvs.push(0.5 + rFrac * 0.5 * cos, 0.5 + rFrac * 0.5 * sin);
    }
  }

  // Centre → first ring fan
  for (let seg = 0; seg < radialSegs; seg++) {
    const next = (seg + 1) % radialSegs;
    indices.push(0, 1 + seg, 1 + next);
  }

  // Ring quads
  for (let ring = 0; ring < ringSegs - 1; ring++) {
    const base = 1 + ring * radialSegs;
    const nextBase = 1 + (ring + 1) * radialSegs;
    for (let seg = 0; seg < radialSegs; seg++) {
      const next = (seg + 1) % radialSegs;
      const a = base + seg;
      const b = base + next;
      const c = nextBase + seg;
      const d = nextBase + next;
      indices.push(a, c, b, b, c, d);
    }
  }

  const geo = new THREE.BufferGeometry();
  geo.setAttribute('position', new THREE.Float32BufferAttribute(positions, 3));
  geo.setAttribute('uv', new THREE.Float32BufferAttribute(uvs, 2));
  geo.setIndex(indices);
  geo.computeVertexNormals();
  return geo;
}


const SNOISE_GLSL = `
  vec3 mod289(vec3 x) { return x - floor(x * (1.0 / 289.0)) * 289.0; }
  vec4 mod289(vec4 x) { return x - floor(x * (1.0 / 289.0)) * 289.0; }
  vec4 permute(vec4 x) { return mod289(((x * 34.0) + 1.0) * x); }
  vec4 taylorInvSqrt(vec4 r) { return 1.79284291400159 - 0.85373472095314 * r; }
  float snoise(vec3 v) {
    const vec2 C = vec2(1.0/6.0, 1.0/3.0);
    const vec4 D = vec4(0.0, 0.5, 1.0, 2.0);
    vec3 i  = floor(v + dot(v, C.yyy));
    vec3 x0 = v - i + dot(i, C.xxx);
    vec3 g  = step(x0.yzx, x0.xyz);
    vec3 l  = 1.0 - g;
    vec3 i1 = min(g.xyz, l.zxy);
    vec3 i2 = max(g.xyz, l.zxy);
    vec3 x1 = x0 - i1 + C.xxx;
    vec3 x2 = x0 - i2 + C.yyy;
    vec3 x3 = x0 - D.yyy;
    i = mod289(i);
    vec4 p = permute(permute(permute(
      i.z + vec4(0.0, i1.z, i2.z, 1.0))
      + i.y + vec4(0.0, i1.y, i2.y, 1.0))
      + i.x + vec4(0.0, i1.x, i2.x, 1.0));
    float n_ = 1.0/7.0;
    vec3 ns = n_ * D.wyz - D.xzx;
    vec4 j = p - 49.0 * floor(p * ns.z * ns.z);
    vec4 x_ = floor(j * ns.z);
    vec4 y_ = floor(j - 7.0 * x_);
    vec4 x = x_ * ns.x + ns.yyyy;
    vec4 y = y_ * ns.x + ns.yyyy;
    vec4 h = 1.0 - abs(x) - abs(y);
    vec4 b0 = vec4(x.xy, y.xy);
    vec4 b1 = vec4(x.zw, y.zw);
    vec4 s0 = floor(b0)*2.0 + 1.0;
    vec4 s1 = floor(b1)*2.0 + 1.0;
    vec4 sh = -step(h, vec4(0.0));
    vec4 a0 = b0.xzyw + s0.xzyw*sh.xxyy;
    vec4 a1 = b1.xzyw + s1.xzyw*sh.zzww;
    vec3 p0 = vec3(a0.xy, h.x);
    vec3 p1 = vec3(a0.zw, h.y);
    vec3 p2 = vec3(a1.xy, h.z);
    vec3 p3 = vec3(a1.zw, h.w);
    vec4 norm = taylorInvSqrt(vec4(
      dot(p0,p0), dot(p1,p1), dot(p2,p2), dot(p3,p3)));
    p0 *= norm.x; p1 *= norm.y; p2 *= norm.z; p3 *= norm.w;
    vec4 m = max(0.6 - vec4(
      dot(x0,x0), dot(x1,x1), dot(x2,x2), dot(x3,x3)), 0.0);
    m = m * m;
    return 42.0 * dot(m*m, vec4(
      dot(p0,x0), dot(p1,x1), dot(p2,x2), dot(p3,x3)));
  }
`;


/**
 * DISC VERTEX SHADER
 *
 * Core idea — hemisphere projection:
 *   Each flat disc vertex (x, y, 0) is lifted to the sphere surface:
 *   z = sqrt(SR² − x² − y²)
 *   giving point (x, y, z) on the front hemisphere of radius SR.
 *
 * The outward sphere normal at that point is normalize(x, y, z).
 * After the model-matrix rotation, the Fresnel in the fragment shader
 * is naturally highest at the equatorial rim (edge-on) and zero at the
 * pole (face-on) — producing the hairline-to-ribbon gradient the eye sees.
 *
 * Noise displacement is applied radially: it crumples the hemisphere
 * organically so the rim is no longer a perfect circle but a wavy curve,
 * which is exactly the undulating silk look in the target images.
 */
const DISC_VERT = `
  uniform float u_time;
  uniform float u_amplitude;
  uniform float u_phase;
  uniform float u_waveScale;
  uniform float u_highs;
  uniform float u_lows;
  uniform float u_mids;

  varying vec3  vWorldPos;
  varying vec3  vNormal;    // world-space sphere normal
  varying float vRadius;    // normalised radial coord 0 (centre) → 1 (equator)

  const float SR = ${DISC_R.toFixed(2)};

  ${SNOISE_GLSL}

  void main() {
    float px = position.x;
    float py = position.y;
    float r2 = px * px + py * py;

    // Project disc XY to front hemisphere surface
    float z    = sqrt(max(0.0, SR * SR - r2));
    vec3  hemi = vec3(px, py, z);

    // Outward sphere normal in local space
    vec3 sNorm = normalize(hemi);
    vRadius    = sqrt(r2) / SR;           // 0 at centre, 1 at equator

    // ── Noise radial displacement ──────────────────────────────────────
    // Two noise octaves at different frequencies / drift speeds.
    // Displacement tapers smoothly to zero near the equator so the rim
    // stays well-defined; maximum crumple is at ~60 % of the radius.
    // Lows drive deep silk wave amplitude, mids shape the secondary octave, highs scale outer ripple.
    float dispScale = 0.18 + u_amplitude * 0.75 + u_lows * 0.25;
    float taper     = sin(vRadius * 3.14159) * smoothstep(1.0, 0.6, vRadius);

    float currentWaveScale = u_waveScale * (1.0 + u_highs * 0.45);
    vec3 nc1 = hemi * currentWaveScale
               + vec3(u_time * 0.11, u_time * 0.08,  u_phase);
    vec3 nc2 = hemi * currentWaveScale * 2.5
               + vec3(-u_time * 0.17, u_time * 0.14, u_phase + 5.3);
    float midOctave = 0.45 + u_mids * 0.30;
    float disp = -abs(snoise(nc1) + snoise(nc2) * midOctave) * dispScale * taper * 0.85;

    vec3 pos = hemi + sNorm * disp;

    // World-space normal — since the mesh only has rotation (no scale),
    // mat3(modelMatrix) correctly rotates the local normal to world space.
    vNormal   = normalize(mat3(modelMatrix) * sNorm);

    vec4 worldPos = modelMatrix * vec4(pos, 1.0);
    vWorldPos     = worldPos.xyz;

    gl_Position = projectionMatrix * viewMatrix * worldPos;
  }
`;

/**
 * DISC FRAGMENT SHADER
 *
 * Fresnel on the hemisphere surface:
 *   • facing = dot(viewDir, sphereNormal)
 *   • edgeGlow = 1 − facing         → 0 at the pole, 1 at the equator
 *
 * This is the "thin-line ↔ ribbon" mechanism: the same geometry appears
 * as a hairline when nearly edge-on and a wide translucent band when the
 * hemisphere is rotated so the equator sweeps across the centre of view.
 */
const DISC_FRAG = `
  uniform vec3  u_colorGlow;
  uniform vec3  u_colorAccent;
  uniform float u_baseOpacity;
  uniform float u_amplitude;
  uniform float u_sleeping;

  varying vec3  vWorldPos;
  varying vec3  vNormal;
  varying float vRadius;

  void main() {
    vec3  viewDir = normalize(cameraPosition - vWorldPos);

    // Fresnel: 0 = pole (face-on, dark), 1 = equator (edge-on, bright)
    float facing   = abs(dot(viewDir, vNormal));
    float edgeGlow = 1.0 - facing;
    edgeGlow       = pow(edgeGlow, 1.7);   // concentrate glow near rim

    // Radial blend — gently suppresses the extreme centre so the dark
    // void reads clearly at idle amplitude.
    float radialBlend = smoothstep(0.12, 0.80, vRadius);

    // Tiny fill at high amplitude floods the interior (matching screenshot 1)
    float fill = u_amplitude * 0.055 * (1.0 - radialBlend * 0.6);

    float alpha = (edgeGlow * radialBlend * 0.92 + fill) * u_baseOpacity;
    alpha *= (1.0 + u_amplitude * 1.8);
    alpha *= mix(1.0, 0.85, u_sleeping);

    if (alpha < 0.004) discard;

    // Colour: glow base → accent white-cyan at the bright rim
    vec3 color = mix(u_colorGlow, u_colorAccent, edgeGlow);

    gl_FragColor = vec4(color, clamp(alpha, 0.0, 0.95));
  }
`;

/**
 * OUTER SHELL VERTEX SHADER
 * Passes world-space position and normal for Fresnel rim calculation.
 */
const OUTER_VERT = `
  varying vec3 vWorldPos;
  varying vec3 vNormal;
  void main() {
    vec4 worldPos = modelMatrix * vec4(position, 1.0);
    vWorldPos     = worldPos.xyz;
    vNormal       = normalize(mat3(modelMatrix) * normal);
    gl_Position   = projectionMatrix * viewMatrix * worldPos;
  }
`;

/**
 * OUTER SHELL FRAGMENT SHADER
 * Sharp, bright Fresnel rim — the iconic glowing circle border.
 */
const OUTER_FRAG = `
  uniform vec3  u_colorGlow;
  uniform vec3  u_colorAccent;
  uniform float u_amplitude;
  uniform float u_sleeping;
  varying vec3  vWorldPos;
  varying vec3  vNormal;

  void main() {
    vec3  viewDir = normalize(cameraPosition - vWorldPos);
    float fresnel = 1.0 - abs(dot(viewDir, vNormal));

    // Very sharp rim — tight but bright
    float rim   = smoothstep(0.52, 1.0, fresnel);
    float alpha = rim * (0.65 + u_amplitude * 0.30);
    alpha *= mix(1.0, 0.90, u_sleeping);

    if (alpha < 0.008) discard;

    vec3 color = mix(u_colorGlow, u_colorAccent, pow(rim, 1.1));
    gl_FragColor = vec4(color, alpha);
  }
`;


export const VoxOrb = React.memo(({
  telemetryRef,
  amplitude = 0.0,
  interactionState = 'Idle',
  isSleeping = false,
  paused = false,
  onFirstFrame,
}: VoxOrbProps) => {
  useMemoryTrace("VoxOrb (Three.js Shader)");
  const onFirstFrameRef = useRef(onFirstFrame);
  useEffect(() => {
    onFirstFrameRef.current = onFirstFrame;
  }, [onFirstFrame]);
  const firstFrameFiredRef = useRef(false);

  // ── Entrance animation ──────────────────────────────────────────────────
  // The orb container stays invisible until the first WebGL frame is painted,
  // then blooms in (opacity + gentle scale). Without this, the canvas popped
  // from nothing to fully-drawn the instant scene init finished (~100–200 ms
  // after mount). Honours prefers-reduced-motion by starting entered.
  const prefersReducedMotion = useState(
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  )[0];
  const [entered, setEntered] = useState(prefersReducedMotion);

  const mountRef     = useRef<HTMLDivElement>(null);
  const stateRef     = useRef(interactionState);
  const sleepingRef  = useRef(isSleeping);
  const amplitudeRef = useRef(amplitude);

  useEffect(() => { stateRef.current     = interactionState; }, [interactionState]);
  useEffect(() => { sleepingRef.current  = isSleeping;       }, [isSleeping]);
  useEffect(() => { amplitudeRef.current = amplitude;         }, [amplitude]);

  // ── Page visibility tracking ─────────────────────────────────────────────
  const [isPageVisible, setIsPageVisible] = useState(
    typeof document !== 'undefined' ? document.visibilityState === 'visible' : true,
  );

  useEffect(() => {
    const handler = () => setIsPageVisible(document.visibilityState === 'visible');
    document.addEventListener('visibilitychange', handler);
    return () => document.removeEventListener('visibilitychange', handler);
  }, []);

  // ── Theme observer to prevent Layout Thrashing during 60fps rendering ────
  useEffect(() => {
    let observer: MutationObserver | null = null;
    let lastTheme = '';
    let lastAccentStr = '';

    const updateTheme = () => {
      if (typeof document === 'undefined') return;
      if (getThemeTransitioning()) return;
      const root = document.documentElement;
      const currentTheme = root.getAttribute('data-theme') || 'dark';
      const rawAccent = root.style.getPropertyValue('--accent').trim() || (typeof window !== 'undefined' ? getComputedStyle(root).getPropertyValue('--accent').trim() : '');
      if (currentTheme === lastTheme && rawAccent === lastAccentStr) return;
      lastTheme = currentTheme;
      lastAccentStr = rawAccent;
      const accent = getCSSColor('--accent', '#00dbe9');
      const glow = accent.clone().multiplyScalar(currentTheme === 'light' ? 0.70 : 0.40);

      themeRef.current = {
        theme: currentTheme,
        accent,
        glow
      };
      cachedOrbTheme = {
        theme: currentTheme,
        accent: accent.clone(),
        glow: glow.clone(),
      };
    };

    updateTheme();

    // Subscribe to theme transition settlement so final values commit once without per-frame thrash
    const unsubTransition = subscribeThemeTransition(() => {
      if (!getThemeTransitioning()) {
        updateTheme();
      }
    });

    if (typeof window !== 'undefined') {
      observer = new MutationObserver(updateTheme);
      observer.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["data-theme", "style"]
      });
    }

    return () => {
      unsubTransition();
      if (observer) {
        observer.disconnect();
      }
    };
  }, []);

  // ── IntersectionObserver for component visibility ────────────────────────
  const [isVisible, setIsVisible] = useState(true);

  useEffect(() => {
    const el = mountRef.current;
    if (!el) return;
    const obs = new IntersectionObserver(
      ([entry]) => setIsVisible(entry.isIntersecting),
      { threshold: 0.1 },
    );
    obs.observe(el);
    return () => obs.disconnect();
  }, []);

  // ── Dynamic FPS controls ─────────────────────────────────────────────────
  // Maintain 60 FPS while state is actively engaged OR during state transitions
  // so the orb settles smoothly without dropping frames mid-shrink.
  const [isTransitioning, setIsTransitioning] = useState(false);
  const isInitialMountRef = useRef(true);

  useEffect(() => {
    if (isInitialMountRef.current) {
      isInitialMountRef.current = false;
      return;
    }
    setIsTransitioning(true);
    const timer = setTimeout(() => {
      setIsTransitioning(false);
    }, 1400);
    return () => clearTimeout(timer);
  }, [interactionState, isSleeping]);

  const isActive = (interactionState !== 'Idle' && interactionState !== 'Paused') || isTransitioning;

  // B1: coarse-pointer (touch/Android) low-power arm — when the orb is calm
  // (Idle/Paused/Sleeping, no transition) and off-screen, fully pause the RAF
  // loop instead of idling at 12fps. Resume is instant (context kept alive).
  // Desktop behaviour unchanged.
  const [isCoarsePointer] = useState(
    () =>
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(pointer: coarse)').matches,
  );
  const isCalm = interactionState === 'Idle' || interactionState === 'Paused' || isSleeping;
  const lowPowerPause = isCoarsePointer && isCalm && !isTransitioning && !isVisible;

  // Idle settle power arm: when the orb has been calm (Idle or Paused) for > 3.0s,
  // pause rendering completely to permit CPU C-state package sleep and preserve battery.
  // Active states, hover, interaction, or state change wake it immediately.
  const [isSettledIdle, setIsSettledIdle] = useState(false);
  const [isUserHovering, setIsUserHovering] = useState(false);

  useEffect(() => {
    if (paused || !isCalm || isTransitioning || isUserHovering) {
      setIsSettledIdle(false);
      return;
    }
    const timer = setTimeout(() => {
      setIsSettledIdle(true);
    }, 3000);
    return () => clearTimeout(timer);
  }, [isCalm, isTransitioning, isUserHovering, paused]);

  /**
   * Runtime scene context — populated by the init effect below.
   * The tick function reads from this ref so it doesn't need closure captures.
   */
  interface SceneContext {
    renderer: THREE.WebGLRenderer;
    scene: THREE.Scene;
    camera: THREE.PerspectiveCamera;
    sharedUni: {
      u_time: { value: number };
      u_amplitude: { value: number };
      u_colorGlow: { value: THREE.Color };
      u_colorAccent: { value: THREE.Color };
      u_sleeping: { value: number };
      u_highs: { value: number };
      u_lows: { value: number };
      u_mids: { value: number };
    };
    discGroup: THREE.Group;
    group: THREE.Group;
    outerMat: THREE.ShaderMaterial;
    discAnims: { speedX: number; speedY: number; speedZ: number }[];
    curGlow: THREE.Color;
    curAccent: THREE.Color;
    tgtGlow: THREE.Color;
    tgtAccent: THREE.Color;
    whiteColor: THREE.Color;
    t0: number;
    discMats: THREE.ShaderMaterial[];
    outerGeo: THREE.SphereGeometry;
    resizeObs: ResizeObserver;
    container: HTMLDivElement;
    curScale: number;
    scaleVelocity: number;
    curBaseVal: number;
    heartbeatPhase: number;
    noiseTime: number;
    smoothedEnergy: number;
    smoothedLow: number;
    smoothedMid: number;
    smoothedHigh: number;
    baseWave: number[];   // per-sheet original u_waveScale
    baseOpac: number[];   // per-sheet original u_baseOpacity
    think: number;        // 0..1 smoothed weight
    work: number;         // 0..1 smoothed weight
  }

  const sceneRef = useRef<SceneContext | null>(null);
  // Seed from the module cache so remounts reuse the last-known-good theme
  // instead of flashing hardcoded base tokens on the first frames. The
  // observer effect owns all later updates; only the first kept value matters.
  const themeSeed = cachedOrbTheme;
  const themeRef = useRef({
    theme: themeSeed?.theme ?? "",
    accent: themeSeed?.accent.clone() ?? getCSSColor('--accent', '#00dbe9'),
    glow: themeSeed?.glow.clone() ?? getCSSColor('--accent-dark', '#0891b2'),
  });

  const tickFn = useCallback((dt: number) => {
    const ctx = sceneRef.current;
    if (!ctx) return;
    // Suspend orb rendering while a bottom drawer is open (perf budget).
    if (document.documentElement.hasAttribute('data-drawer-open')) return;

    const dtSec = dt / 1000;
    const t = (performance.now() - ctx.t0) / 1000;
    const state = stateRef.current;
    const sleeping = sleepingRef.current;

    // State weights — exponential smoothing for think/work (lambda=2.2 → ~1.5s cross-fade)
    const k = (l: number) => 1 - Math.exp(-dtSec * l);
    ctx.think += ((state === 'Thinking' ? 1 : 0) - ctx.think) * k(2.2);
    ctx.work  += ((state === 'Working'  ? 1 : 0) - ctx.work)  * k(2.2);

    // 1. Calculate raw voice/VAD multi-band inputs based on current state
    let rawEnergy = 0;
    let rawLow = 0;
    let rawMid = 0;
    let rawHigh = 0;

    if (telemetryRef?.current) {
      const e = telemetryRef.current.energy || 0;
      const l = telemetryRef.current.low || 0;
      const m = telemetryRef.current.mid || 0;
      const h = telemetryRef.current.high || 0;
      const v = telemetryRef.current.vad_prob || 0;
      
      if (state === 'Listening' || state === 'Speaking' || state === 'Working') {
        rawEnergy = e;
        rawLow = l;
        rawMid = m;
        rawHigh = h;
      } else if (state === 'Ready') {
        // Subtle ambient feedback when ready based on mic energy
        rawEnergy = e * 0.35 + v * 0.15;
        rawLow = l * 0.25;
        rawMid = m * 0.25;
        rawHigh = h * 0.25;
      }
    } else if (amplitudeRef.current > 0) {
      rawEnergy = amplitudeRef.current;
      rawLow = rawEnergy * 0.8;
      rawMid = rawEnergy * 0.5;
      rawHigh = rawEnergy * 0.3;
    }

    // Synthetic silk drive — Thinking/Working have no mic input to animate the silk
    rawLow  += ctx.think * (0.22 + 0.16 * Math.sin(t * 1.05)) + ctx.work * 0.12;
    rawMid  += ctx.work  * (0.30 + 0.18 * Math.sin(t * 2.3));
    rawHigh += ctx.work  * 0.28 * (0.5 + 0.5 * Math.sin(t * 3.1 + 1.0));

    // 2. Smoothed multi-band audio envelopes (dt-normalized attack/decay followers)
    const rate = (lambda: number) => 1 - Math.exp(-dtSec * lambda);
    // Low band (vocal pitch, deep vowel core): slow, warm attack and decay
    const prevLow = ctx.smoothedLow ?? 0;
    const lowRate = rawLow > prevLow ? rate(9) : rate(2);
    ctx.smoothedLow = prevLow + (Math.min(rawLow, 1.0) - prevLow) * lowRate;

    // Mid band (formants, articulation, clarity): balanced tracking
    const prevMid = ctx.smoothedMid ?? 0;
    const midRate = rawMid > prevMid ? rate(9.5) : rate(2.4);
    ctx.smoothedMid = prevMid + (Math.min(rawMid, 1.0) - prevMid) * midRate;

    // High band (sibilance, consonants, crispness): responsive but smooth
    const prevHigh = ctx.smoothedHigh ?? 0;
    const highRate = rawHigh > prevHigh ? rate(11) : rate(3);
    ctx.smoothedHigh = prevHigh + (Math.min(rawHigh, 1.0) - prevHigh) * highRate;

    // Overall energy envelope
    const targetEnergy = Math.min(rawEnergy, 1.0);
    const prevEnergy = ctx.smoothedEnergy ?? 0;
    const energyRate = targetEnergy > prevEnergy ? rate(10) : rate(2.5);
    ctx.smoothedEnergy = prevEnergy + (targetEnergy - prevEnergy) * energyRate;
    const audioEnergy = ctx.smoothedEnergy;

    // 3. Critically Damped Spring Scale Transition (silky acceleration & deceleration)
    // Symmetrically guides both expansion and contraction without instantaneous jerk or abrupt snap.
    const targetScale = (TARGET_SCALE[state] ?? 1.0)
      + ctx.think * 0.022 * Math.sin(t * 2.3)
      + ctx.work  * 0.018 * Math.pow(Math.abs(Math.sin(t * 2.8)), 3);
    const prevScale = ctx.curScale ?? 1.0;
    const scaleVel = ctx.scaleVelocity ?? 0;

    const springFreq = 3.6; // Natural frequency in rad/s
    const damping = 0.92;   // Near critical damping (zero harsh bounce, organic liquid ease)
    const f = 1.0 + 2.0 * dtSec * damping * springFreq;
    const oo = springFreq * springFreq;
    const ho = dtSec * oo;
    const hhoo = dtSec * ho;
    const detInv = 1.0 / (f + hhoo);

    const delta = prevScale - targetScale;
    const nextScale = (f * prevScale + dtSec * scaleVel + hhoo * targetScale) * detInv;
    ctx.scaleVelocity = (scaleVel - ho * delta) * detInv;
    ctx.curScale = nextScale;
    ctx.group.scale.set(ctx.curScale, ctx.curScale, ctx.curScale);

    // 4. Smoothly transition base offset value on state changes (eliminates instant state-jump visual pops)
    const targetBase = BASE_AMP[state] ?? 0.02;
    const baseVal = (sleeping ? targetBase * 0.35 : targetBase);
    if (ctx.curBaseVal === undefined) {
      ctx.curBaseVal = baseVal;
    }
    ctx.curBaseVal += (baseVal - ctx.curBaseVal) * rate(4);

    // 5. Calculate internal vertex deformation amplitude (u_amplitude) from smoothed audio energy
    // Silk deepens fluidly and holds its shape during speech, without rhythmic bouncing.
    const targetAmp = ctx.curBaseVal + audioEnergy * 0.38
      + ctx.think * 0.05 * (0.5 + 0.5 * Math.sin(t * 2.3))
      + ctx.work  * 0.07 * Math.pow(Math.abs(Math.sin(t * 2.8)), 3);
    const curAmp = ctx.sharedUni.u_amplitude.value;
    const ampRate = targetAmp > curAmp ? rate(11) : rate(3.5);
    ctx.sharedUni.u_amplitude.value += (targetAmp - curAmp) * ampRate;

    // 6. Internal noise/texture boiling (accelerate time drift based on voice activity & mid frequencies)
    const speedBoost = 1.0 + audioEnergy * 2.2 + ctx.smoothedMid * 1.2;
    ctx.noiseTime += dtSec * (speedBoost + ctx.think * 0.15 + ctx.work * 0.9);
    ctx.sharedUni.u_time.value = ctx.noiseTime;

    // 7. Update multi-band uniforms
    ctx.sharedUni.u_lows.value = ctx.smoothedLow;
    ctx.sharedUni.u_mids.value = ctx.smoothedMid;
    ctx.sharedUni.u_highs.value = ctx.smoothedHigh;
    ctx.sharedUni.u_sleeping.value += (Number(sleeping) - ctx.sharedUni.u_sleeping.value) * rate(5.5);

    const themeAccent = themeRef.current.accent;
    const themeGlow = themeRef.current.glow;

    if (sleeping || state === 'Sleeping') {
      // Calm dimmed stage during remote session: fully visible orb with muted accent color
      ctx.tgtGlow.copy(themeGlow).multiplyScalar(0.40);
      ctx.tgtAccent.copy(themeAccent).multiplyScalar(0.40);
    } else if (state === 'Idle' || state === 'Paused' || state === 'Error') {
      ctx.tgtGlow.copy(themeGlow);
      ctx.tgtAccent.copy(themeAccent);
    } else if (state === 'Speaking') {
      ctx.tgtGlow.copy(themeAccent);
      const isDark = themeRef.current.theme !== 'light';
      if (isDark) {
        ctx.tgtAccent.copy(themeAccent).lerp(ctx.whiteColor, 0.75);
      } else {
        ctx.tgtAccent.copy(ctx.whiteColor);
      }
    } else {
      ctx.tgtGlow.copy(themeGlow);
      ctx.tgtAccent.copy(themeAccent);
    }

    // Response morph rate
    ctx.curGlow.lerp(ctx.tgtGlow, rate(5.5));
    ctx.curAccent.lerp(ctx.tgtAccent, rate(5.5));

    ctx.sharedUni.u_colorGlow.value.copy(ctx.curGlow);
    ctx.sharedUni.u_colorAccent.value.copy(ctx.curAccent);

    (ctx.outerMat.uniforms['u_colorGlow'].value as THREE.Color).copy(ctx.curGlow);
    (ctx.outerMat.uniforms['u_colorAccent'].value as THREE.Color).copy(ctx.curAccent);

    // 8. Mid & Energy drive rotational drift across sheets. Sleeping halves the
    // drift so the calm state all but stills the orb.
    let speedMult = 1.0 + audioEnergy * 0.6 + ctx.smoothedMid * 0.5 - ctx.think * 0.3 + ctx.work * 0.9;
    if (sleeping) speedMult *= 0.5;
    // Bound by live child count, not the module constant, so the
    // software-rasteriser sheet reduction (see sheetCount) stays in sync.
    for (let i = 0; i < ctx.discGroup.children.length; i++) {
      const mesh = ctx.discGroup.children[i] as THREE.Mesh;
      const anim = ctx.discAnims[i];
      const step = speedMult * dtSec * 60; // frame-rate independent (idle runs at 12fps)
      mesh.rotation.x += anim.speedX * step;
      mesh.rotation.y += anim.speedY * step;
      mesh.rotation.z += anim.speedZ * step;
      const u = (mesh.material as THREE.ShaderMaterial).uniforms;
      u.u_waveScale.value = ctx.baseWave[i] * (1 + ctx.think * (0.22 + 0.06 * Math.sin(t * 0.8 + i)) + ctx.work * 0.5);
      u.u_baseOpacity.value = ctx.baseOpac[i] * (1 + ctx.think * (0.35 + 0.3 * Math.sin(t * 1.2 + i * 0.9)) + ctx.work * (0.45 + 0.4 * Math.sin(t * 2.6 + i * 1.1)));
    }

    ctx.group.rotation.y = t * 0.033;
    ctx.group.rotation.x = Math.sin(t * 0.021) * 0.055;

    ctx.renderer.render(ctx.scene, ctx.camera);
    if (!firstFrameFiredRef.current) {
      firstFrameFiredRef.current = true;
      onFirstFrameRef.current?.();
      // Begin the entrance bloom only once there is a frame to show.
      setEntered(true);
    }
  }, [telemetryRef]);

  // State-calibrated frame targets: calm states need far fewer frames.
  // Integrated/software GPUs cap active speaking/listening at 45fps (which
  // rides the timer path and snaps smoothly to ~30fps on 60Hz displays).
  const [isLowPowerGpu] = useState(() => isIntegratedOrSoftwareGpu());
  const orbFpsActive =
    interactionState === 'Ready'
      ? 15
      : interactionState === 'Thinking' || interactionState === 'Working'
        ? 33
        : isLowPowerGpu
          ? 45
          : 60;

  const isOrbPaused = paused || lowPowerPause || isSettledIdle;

  // Suspend the full-viewport micro-grain overlay while the orb is actively
  // animating (design-spec.md §2), restoring it as soon as idle settle pauses.
  useEffect(() => {
    const root = document.documentElement;
    const animating = !isOrbPaused && isVisible && isPageVisible;
    if (animating) {
      root.setAttribute('data-orb-animating', 'true');
    } else {
      root.removeAttribute('data-orb-animating');
    }
    return () => {
      root.removeAttribute('data-orb-animating');
    };
  }, [isOrbPaused, isVisible, isPageVisible]);

  useDynamicFPS({
    onFrame: tickFn,
    isVisible,
    isPageVisible,
    fpsActive: orbFpsActive,
    fpsIdle: 12,
    isActive,
    isPaused: isOrbPaused,
  });

  // ── Scene initialisation (runs once) ─────────────────────────────────────
  useEffect(() => {
    if (!mountRef.current) return;

    const container = mountRef.current;
    let width = container.clientWidth;
    let height = container.clientHeight;

    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(45, width / height, 0.1, 1000);
    const isSoftwareRaster = isSoftwareRasterizer();
    const sheetCount = isSoftwareRaster ? NUM_SHEETS_SOFTWARE : NUM_SHEETS;
    const renderer = new THREE.WebGLRenderer({
      alpha: true,
      antialias: !isSoftwareRaster,
      powerPreference: isSoftwareRaster ? "low-power" : "high-performance",
    });
    renderer.setSize(width, height, false);
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, isSoftwareRaster ? 1 : 1.5));
    renderer.setClearColor(0x000000, 0);
    renderer.domElement.style.cssText =
      'position:absolute;top:0;left:0;width:100%;height:100%;margin:0;padding:0;';
    container.appendChild(renderer.domElement);

    if (typeof window !== "undefined") {
      window.__VOX_THREE_METRICS__ = {
        getMetrics: () => ({
          geometries: renderer.info.memory.geometries,
          textures: renderer.info.memory.textures,
          calls: renderer.info.render.calls,
          triangles: renderer.info.render.triangles,
          points: renderer.info.render.points,
          lines: renderer.info.render.lines,
          frame: renderer.info.render.frame,
        }),
      };
    }

    // Seed uniforms from the cached theme when available to avoid a cyan flash
    // on mount. Fall back to DOM read only when cache is empty.
    const seedForInit = cachedOrbTheme;
    const initGlow = seedForInit
      ? seedForInit.glow.clone()
      : getCSSColor('--accent-dark', '#0891b2');
    const initAccent = seedForInit
      ? seedForInit.accent.clone()
      : getCSSColor('--accent', '#00dbe9');

    const sharedUni = {
      u_time: { value: 0.0 },
      u_amplitude: { value: 0.02 },
      u_colorGlow: { value: initGlow.clone() },
      u_colorAccent: { value: initAccent.clone() },
      u_sleeping: { value: 0.0 },
      u_highs: { value: 0.0 },
      u_lows: { value: 0.0 },
      u_mids: { value: 0.0 },
    };

    const discGroup = new THREE.Group();
    const discMats: THREE.ShaderMaterial[] = [];

    type DiscAnim = { speedX: number; speedY: number; speedZ: number };
    const discAnims: DiscAnim[] = [];

    // Share a single BufferGeometry across all silk-sheet meshes.
    // Tier-aware density: integrated/software GPUs use fewer segments to cut
    // per-vertex simplex noise cost while keeping a smooth silhouette.
    const sharedDiscGeo = isSoftwareRaster
      ? createDiscGeometry(DISC_R, 32, 12)
      : isLowPowerGpu
        ? createDiscGeometry(DISC_R, 40, 16)
        : createDiscGeometry(DISC_R, 64, 24);

    const baseWave: number[] = [];
    const baseOpac: number[] = [];
    for (let i = 0; i < sheetCount; i++) {
      const waveScale = 0.38 + Math.random() * 0.48;
      const baseOpacity = 0.11 + Math.random() * 0.28;
      baseWave.push(waveScale);
      baseOpac.push(baseOpacity);
      const mat = new THREE.ShaderMaterial({
        uniforms: {
          u_time: sharedUni.u_time,
          u_amplitude: sharedUni.u_amplitude,
          u_colorGlow: sharedUni.u_colorGlow,
          u_colorAccent: sharedUni.u_colorAccent,
          u_sleeping: sharedUni.u_sleeping,
          u_highs: sharedUni.u_highs,
          u_lows: sharedUni.u_lows,
          u_mids: sharedUni.u_mids,
          u_phase: { value: i * 1.73 + Math.random() * 2.1 },
          u_waveScale: { value: waveScale },
          u_baseOpacity: { value: baseOpacity },
        },
        transparent: true,
        depthWrite: false,
        side: THREE.DoubleSide,
        blending: THREE.NormalBlending,
        vertexShader: DISC_VERT,
        fragmentShader: DISC_FRAG,
      });
      discMats.push(mat);

      const mesh = new THREE.Mesh(sharedDiscGeo, mat);
      mesh.rotation.order = 'ZYX';
      mesh.rotation.x = (Math.random() - 0.5) * Math.PI;
      mesh.rotation.y = Math.random() * Math.PI * 2;
      mesh.rotation.z = (Math.random() - 0.5) * Math.PI * 0.5;
      discGroup.add(mesh);

      discAnims.push({
        speedX: (Math.random() - 0.5) * 0.0024,
        speedY: (Math.random() - 0.5) * 0.0017,
        speedZ: (Math.random() - 0.5) * 0.0031,
      });
    }

    const outerGeo = new THREE.SphereGeometry(SHELL_R, 32, 24);
    const outerMat = new THREE.ShaderMaterial({
      uniforms: {
        u_colorGlow: { value: initGlow.clone() },
        u_colorAccent: { value: initAccent.clone() },
        u_amplitude: sharedUni.u_amplitude,
        u_sleeping: sharedUni.u_sleeping,
      },
      transparent: true,
      depthWrite: false,
      side: THREE.FrontSide,
      blending: THREE.NormalBlending,
      vertexShader: OUTER_VERT,
      fragmentShader: OUTER_FRAG,
    });
    const outerMesh = new THREE.Mesh(outerGeo, outerMat);

    discGroup.renderOrder = 1;
    outerMesh.renderOrder = 2;

    const group = new THREE.Group();
    group.add(discGroup);
    group.add(outerMesh);
    scene.add(group);

    function updateCamera(w: number, h: number) {
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      renderer.setSize(w, h, false);
      const fovRad = (45 * Math.PI) / 180;
      const fitDist = SHELL_R / Math.tan(fovRad / 2);
      camera.position.z = Math.max(fitDist * 1.05, 6.95);
    }
    updateCamera(width, height);

    const applyResize = (w: number, h: number) => {
      if (w > 0 && h > 0) {
        updateCamera(w, h);
        if (sceneRef.current) {
          renderer.render(scene, camera);
        }
      }
    };

    let pendingWidth = 0;
    let pendingHeight = 0;

    const resizeObs = new ResizeObserver(([entry]) => {
      if (!entry) return;
      const { width: w, height: h } = entry.contentRect;
      if (isViewportResizing()) {
        pendingWidth = w;
        pendingHeight = h;
        return;
      }
      applyResize(w, h);
    });
    resizeObs.observe(container);

    const unsubGate = subscribeViewportGate((active) => {
      if (!active && pendingWidth > 0 && pendingHeight > 0) {
        applyResize(pendingWidth, pendingHeight);
        pendingWidth = 0;
        pendingHeight = 0;
      }
    });

    const curGlow = initGlow.clone();
    const curAccent = initAccent.clone();
    const tgtGlow = new THREE.Color();
    const tgtAccent = new THREE.Color();
    const whiteColor = new THREE.Color(1, 1, 1);

    // Flash fix: seed the live lerp from the muted cached theme (not the vivid
    // raw token), so the first painted frame already matches the Idle target.
    // Null only pre-boot (cache always HIT in practice) — fallback keeps old behaviour.
    const seed = cachedOrbTheme;
    if (seed) {
      curGlow.copy(seed.glow);
      curAccent.copy(seed.accent);
    }
    sceneRef.current = {
      renderer,
      scene,
      camera,
      sharedUni,
      discGroup,
      group,
      outerMat,
      discAnims,
      curGlow,
      curAccent,
      tgtGlow,
      tgtAccent,
      whiteColor,
      t0: performance.now(),
      discMats,
      outerGeo,
      resizeObs,
      container,
      curScale: 1.0,
      scaleVelocity: 0.0,
      curBaseVal: 0.02,
      heartbeatPhase: 0,
      noiseTime: 0,
      smoothedEnergy: 0,
      smoothedLow: 0,
      smoothedMid: 0,
      smoothedHigh: 0,
      baseWave,
      baseOpac,
      think: 0,
      work: 0,
    };

    // Immediately paint an initial static frame so the WebGL canvas is never blank or transparent on mount
    try {
      renderer.render(scene, camera);
      if (!firstFrameFiredRef.current) {
        firstFrameFiredRef.current = true;
        onFirstFrameRef.current?.();
        setEntered(true);
      }
    } catch (e) {
      console.debug("[AdvancedOrb] Failed to render initial frame:", e);
    }

    const handleContextRestored = () => {
      console.info("[AdvancedOrb] WebGL context restored; re-rendering static frame");
      try {
        renderer.render(scene, camera);
      } catch (e) {
        console.debug("[AdvancedOrb] Error rendering on context restore:", e);
      }
    };
    renderer.domElement.addEventListener("webglcontextrestored", handleContextRestored);

    return () => {
      renderer.domElement.removeEventListener("webglcontextrestored", handleContextRestored);
      sceneRef.current = null;
      resizeObs.disconnect();
      unsubGate();
      // Remove DOM immediately; defer heavy GPU teardown off the navigation path.
      if (container.contains(renderer.domElement)) {
        container.removeChild(renderer.domElement);
      }
      setTimeout(() => {
        sharedDiscGeo.dispose();
        outerGeo.dispose();
        outerMat.dispose();
        discMats.forEach((m) => m.dispose());
        if (typeof window !== "undefined") {
          delete window.__VOX_THREE_METRICS__;
        }
        if (renderer.domElement) {
          renderer.domElement.width = 1;
          renderer.domElement.height = 1;
        }
        try {
          const gl = renderer.getContext();
          if (gl && !gl.isContextLost()) {
            renderer.forceContextLoss();
          }
        } catch (e) {
          console.debug("[AdvancedOrb] WebGL context loss error during cleanup:", e);
        }
        renderer.dispose();
      }, 0);
    };
  }, [isLowPowerGpu]);

  return (
    <div
      ref={mountRef}
      onPointerEnter={() => setIsUserHovering(true)}
      onPointerLeave={() => setIsUserHovering(false)}
      style={{
        width: '100%',
        height: '100%',
        background: 'transparent',
        position: 'relative',
        contain: 'strict',
        // translateZ(0) keeps the compositing hint the container always had;
        // the scale/opacity pair is the entrance bloom (compositor-only).
        transform: entered ? 'translateZ(0) scale(1)' : 'translateZ(0) scale(0.92)',
        opacity: entered ? 1 : 0,
        transition: prefersReducedMotion
          ? 'none'
          : 'opacity 700ms cubic-bezier(0.16, 1, 0.3, 1), transform 700ms cubic-bezier(0.16, 1, 0.3, 1)',
      }}
    />
  );
});

VoxOrb.displayName = "VoxOrb";
