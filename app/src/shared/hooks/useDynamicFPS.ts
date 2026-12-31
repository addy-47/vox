import { useRef, useEffect, useState, useCallback } from 'react';

interface DynamicFPSOptions {
  /** Callback receives deltaTime in ms since last delivered frame */
  onFrame: (deltaTime: number) => void;
  /** Whether the component is visible (caller-provided boolean) */
  isVisible?: boolean;
  /** Whether the page is visible (document.visibilityState, caller-provided) */
  isPageVisible?: boolean;
  /**
   * Element to observe for visibility. When provided, the hook builds its own
   * IntersectionObserver and ANDs it with `isVisible`.
   */
  observeRef?: React.RefObject<Element | null>;
  /**
   * When true, the hook listens to `document.visibilitychange` itself and ANDs
   * it with `isPageVisible`. Opt-in so existing consumers keep their behaviour.
   */
  trackPageVisibility?: boolean;
  /** FPS target when fully active (default: 60) */
  fpsActive?: number;
  /** FPS target when idle (default: 15) */
  fpsIdle?: number;
  /** Whether the component is in "active" state vs "idle" */
  isActive?: boolean;
  /** Whether to fully pause (0fps, e.g. sleeping) */
  isPaused?: boolean;
  /**
   * Step the effective FPS down when delivered frames consistently overrun
   * their budget (default: true). Recovers upward when headroom returns.
   */
  adaptiveDownscale?: boolean;
}

const FPS_NOTCHES = [60, 45, 33, 24, 15] as const;
const FPS_NOTCHES_ASC = [...FPS_NOTCHES].reverse();
const SLOW_STREAK_TO_STEP_DOWN = 8;
const FAST_STREAK_TO_STEP_UP = 240;
const VSYNC_ALIGN_CUSHION_MS = 18;

/**
 * Manages an animation loop with dynamic frame-rate targeting.
 *
 * Scheduling: targets >= 55fps ride a plain rAF chain. Lower targets sleep
 * on a timer and wake through rAF, so a 15fps loop costs ~15 wakeups/sec
 * instead of 60 empty rAF polls. Adaptive downscale steps the effective
 * target down the notch ladder when frames overrun their budget.
 */
export function useDynamicFPS({
  onFrame,
  isVisible = true,
  isPageVisible = true,
  observeRef,
  trackPageVisibility = false,
  fpsActive = 60,
  fpsIdle = 15,
  isActive = true,
  isPaused = false,
  adaptiveDownscale = true,
}: DynamicFPSOptions) {
  // ── Self-managed visibility: IntersectionObserver + page visibility ──
  const [observedVisible, setObservedVisible] = useState(true);
  const [pageVisibleState, setPageVisibleState] = useState(
    typeof document === "undefined" ? true : document.visibilityState === "visible"
  );

  useEffect(() => {
    const el = observeRef?.current;
    if (!el || typeof IntersectionObserver === "undefined") return;
    setObservedVisible(true);
    const io = new IntersectionObserver(
      ([entry]) => setObservedVisible(entry.isIntersecting),
      { threshold: 0 }
    );
    io.observe(el);
    return () => io.disconnect();
  }, [observeRef]);

  useEffect(() => {
    if (!trackPageVisibility || typeof document === "undefined") return;
    const onVis = () => setPageVisibleState(document.visibilityState === "visible");
    onVis();
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, [trackPageVisibility]);

  const effectiveVisible = isVisible && observedVisible;
  const effectivePageVisible = isPageVisible && pageVisibleState;

  // ── Latest config in a ref, synced after every render (never in render) ──
  const configRef = useRef({
    onFrame,
    isActive,
    isPaused,
    effectiveVisible,
    effectivePageVisible,
    fpsActive,
    fpsIdle,
    adaptiveDownscale,
  });
  useEffect(() => {
    configRef.current = {
      onFrame,
      isActive,
      isPaused,
      effectiveVisible,
      effectivePageVisible,
      fpsActive,
      fpsIdle,
      adaptiveDownscale,
    };
  });

  const rafRef = useRef<number | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastDeliveredRef = useRef(0);
  const effectiveFpsRef = useRef(fpsActive);
  const slowStreakRef = useRef(0);
  const fastStreakRef = useRef(0);
  const lastTargetRef = useRef(fpsActive);

  const cancelPending = useCallback(() => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const resolveTargetFps = useCallback((): number => {
    const config = configRef.current;
    const target = config.isActive ? config.fpsActive : config.fpsIdle;
    if (target !== lastTargetRef.current) {
      lastTargetRef.current = target;
      effectiveFpsRef.current = target;
      slowStreakRef.current = 0;
      fastStreakRef.current = 0;
    }
    if (!config.adaptiveDownscale) return target;
    return Math.min(target, effectiveFpsRef.current);
  }, []);

  const adapt = useCallback((overrunMs: number, targetFps: number) => {
    const config = configRef.current;
    if (!config.adaptiveDownscale || targetFps <= 0) return;
    if (overrunMs > 8) {
      slowStreakRef.current += 1;
      fastStreakRef.current = 0;
      if (slowStreakRef.current >= SLOW_STREAK_TO_STEP_DOWN) {
        slowStreakRef.current = 0;
        const current = effectiveFpsRef.current;
        const next = FPS_NOTCHES.find((notch) => notch < current);
        if (next !== undefined) effectiveFpsRef.current = next;
      }
    } else if (overrunMs <= 2) {
      fastStreakRef.current += 1;
      slowStreakRef.current = 0;
      if (fastStreakRef.current >= FAST_STREAK_TO_STEP_UP) {
        fastStreakRef.current = 0;
        const current = effectiveFpsRef.current;
        const ceiling = config.isActive ? config.fpsActive : config.fpsIdle;
        const nextNotch = FPS_NOTCHES_ASC.find((notch) => notch > current && notch <= ceiling);
        const next = nextNotch ?? (ceiling > current ? ceiling : undefined);
        if (next !== undefined) effectiveFpsRef.current = next;
      }
    } else {
      slowStreakRef.current = 0;
      fastStreakRef.current = 0;
    }
  }, []);

  const loopRef = useRef<(timestamp: number) => void>(() => {});
  const scheduleRef = useRef<() => void>(() => {});

  useEffect(() => {
    scheduleRef.current = () => {
    const config = configRef.current;
    if (
      config.isPaused ||
      !config.effectiveVisible ||
      !config.effectivePageVisible
    ) {
      return;
    }
    const targetFps = resolveTargetFps();
    if (targetFps <= 0) return;
    const intervalMs = 1000 / targetFps;
    if (intervalMs <= 1000 / 55) {
      rafRef.current = requestAnimationFrame(loopRef.current);
    } else {
      // Sleep until the frame is due, then align delivery to the next paint.
      timerRef.current = setTimeout(() => {
        timerRef.current = null;
        rafRef.current = requestAnimationFrame(loopRef.current);
      }, intervalMs);
    }
  };

  loopRef.current = (timestamp: number) => {
    const config = configRef.current;
    if (
      config.isPaused ||
      !config.effectiveVisible ||
      !config.effectivePageVisible
    ) {
      return;
    }
    const targetFps = resolveTargetFps();
    if (targetFps <= 0) return;
    const intervalMs = 1000 / targetFps;
    const delta = timestamp - lastDeliveredRef.current;
    if (delta >= intervalMs) {
      lastDeliveredRef.current = timestamp;
      // Direct rAF measures overrun against intervalMs. On the timer path,
      // normal 60Hz vsync snap adds up to ~18ms above intervalMs: frames
      // within that window are on-budget (0, eligible for gradual recovery),
      // while excess is genuine overrun clamped out of the fast-streak band
      // (>= 4) so slight overruns never trigger a false step-up.
      const overrun =
        intervalMs <= 1000 / 55
          ? delta - intervalMs
          : delta > intervalMs + VSYNC_ALIGN_CUSHION_MS
            ? Math.max(4, delta - (intervalMs + VSYNC_ALIGN_CUSHION_MS))
            : 0;
      adapt(overrun, targetFps);
      config.onFrame(delta);
    }
    scheduleRef.current();
  };
  });

  // ── Lifecycle: start/stop based on control flags ──
  useEffect(() => {
    const targetFps = isActive ? fpsActive : fpsIdle;
    const shouldRun = !isPaused && effectiveVisible && effectivePageVisible && targetFps > 0;

    if (shouldRun) {
      if (rafRef.current === null && timerRef.current === null) {
        lastDeliveredRef.current = performance.now();
        scheduleRef.current();
      }
    } else {
      cancelPending();
    }

    return () => {
      cancelPending();
    };
  }, [isPaused, effectiveVisible, effectivePageVisible, isActive, fpsActive, fpsIdle, cancelPending]);

  const start = useCallback(() => {
    if (rafRef.current === null && timerRef.current === null) {
      lastDeliveredRef.current = performance.now();
      scheduleRef.current();
    }
  }, []);

  const stop = useCallback(() => {
    cancelPending();
  }, [cancelPending]);

  return { start, stop };
}
