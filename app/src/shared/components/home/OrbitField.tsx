import React, { memo, useEffect, useRef, useState } from 'react';
import type { InteractionState } from '@/services/eventsService';
import { isViewportResizing } from '@/layout/viewportResize';
import { OrbitFieldEngine, resolveFieldKey } from './orbitFieldEngine';

export interface OrbitFieldProps {
  interactionState?: InteractionState;
  /** Resolved activity key (activity.name, else orb preset such as 'web'). */
  activity?: string;
  /** Optional live audio telemetry ref so orbit nodes resonate with voice syllables. */
  telemetryRef?: React.MutableRefObject<{ energy: number; vad_prob: number; low: number; mid: number; high: number }>;
  paused?: boolean;
  children: React.ReactNode;
}

const FRAME_MS = 1000 / 30; // living background doesn't need 60fps
const IDLE_SETTLE_MS = 3000; // matches VoxOrb idle settle power arm

function readAccent(): [number, number, number] {
  const v = getComputedStyle(document.documentElement).getPropertyValue('--accent').split(',').map((s) => parseInt(s, 10));
  return v.length === 3 && !v.some(Number.isNaN) ? [v[0], v[1], v[2]] : [0, 219, 233];
}

/**
 * Wraps the orb and draws the orbit field on ONE WebGL canvas layered over
 * the orb. Far orbit halves inside the orb disc are discarded in-shader
 * (per-vertex depth), near halves render over the orb face. When WebGL is
 * unavailable (jsdom, exotic webviews) the field is skipped entirely.
 */
export const OrbitField = memo(({ interactionState, activity, telemetryRef, paused, children }: OrbitFieldProps) => {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const engineRef = useRef<OrbitFieldEngine | null>(null);
  const loopRef = useRef<{ start: () => void; stop: () => void; settle: () => void } | null>(null);
  const [engineFailed, setEngineFailed] = useState(false);
  const [isUserHovering, setIsUserHovering] = useState(false);
  const pausedRef = useRef(!!paused);
  const settledIdleRef = useRef(false);
  const needsSettleFrameRef = useRef(false);
  const keyRef = useRef<string | null>(null);
  const telemetryPropRef = useRef(telemetryRef);

  const isCalm = interactionState === 'Idle' || interactionState === 'Paused';

  useEffect(() => {
    pausedRef.current = !!paused;
    if (paused) {
      loopRef.current?.stop();
    } else if (!settledIdleRef.current && keyRef.current) {
      loopRef.current?.start();
    }
  }, [paused]);

  useEffect(() => {
    if (paused || !isCalm || isUserHovering) {
      settledIdleRef.current = false;
      needsSettleFrameRef.current = false;
      if (!paused && keyRef.current) {
        loopRef.current?.start();
      }
      return;
    }
    const timer = window.setTimeout(() => {
      settledIdleRef.current = true;
      loopRef.current?.settle();
    }, IDLE_SETTLE_MS);
    return () => clearTimeout(timer);
  }, [paused, isCalm, isUserHovering, interactionState, activity]);

  useEffect(() => {
    telemetryPropRef.current = telemetryRef;
  }, [telemetryRef]);

  useEffect(() => {
    const canvasEl = canvasRef.current;
    const wrapEl = wrapRef.current;
    if (!canvasEl || !wrapEl) return;

    let engine: OrbitFieldEngine;
    try {
      engine = new OrbitFieldEngine(canvasEl, wrapEl);
    } catch (err) {
      // No WebGL (jsdom / unsupported webview): skip the field, show CSS ring.
      console.warn("[OrbitField] WebGL init failed; orbit field disabled:", err);
      setEngineFailed(true);
      return;
    }
    engineRef.current = engine;
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const isBlocked = () =>
      document.hidden ||
      pausedRef.current ||
      document.documentElement.hasAttribute('data-drawer-open');

    const drawSettledFrame = () => {
      if (isBlocked() || !keyRef.current) {
        needsSettleFrameRef.current = true;
        return;
      }
      needsSettleFrameRef.current = false;
      // Render one snapped calm frame so the orbit remains visible while paused.
      engine.frame(0, 0);
    };

    const syncTheme = () => {
      engine.setColors(readAccent(), document.documentElement.dataset.theme === 'light');
      if ((settledIdleRef.current || reduced) && keyRef.current) {
        drawSettledFrame();
      }
    };
    const relayout = () => {
      engine.layout(window.devicePixelRatio || 1);
      // Assigning canvas.width/height clears the backing store; repaint if paused.
      if ((settledIdleRef.current || reduced) && keyRef.current) {
        drawSettledFrame();
      }
    };
    syncTheme();
    relayout();

    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(relayout) : null;
    ro?.observe(wrapEl);
    window.addEventListener('resize', relayout);
    const mo = new MutationObserver(syncTheme);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'style'] });

    let raf = 0;
    let timer = 0;
    let last = 0;
    let running = false;

    const stop = () => {
      if (timer) {
        clearTimeout(timer);
        timer = 0;
      }
      if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
      running = false;
    };

    const scheduleNext = () => {
      if (!running || timer || raf) return;
      // Sleep until the 30fps slot is due, then align delivery to the next paint
      // (mirrors useDynamicFPS so idle/active orbits never poll rAF at 60Hz).
      timer = window.setTimeout(() => {
        timer = 0;
        if (!running || isBlocked() || settledIdleRef.current) {
          running = false;
          return;
        }
        raf = requestAnimationFrame(tick);
      }, FRAME_MS);
    };

    const tick = (now: number) => {
      raf = 0;
      if (isBlocked() || settledIdleRef.current) {
        running = false;
        return;
      }
      if (isViewportResizing()) {
        scheduleNext();
        return;
      }
      const dt = Math.min(Math.max(now - last, 0) / 1000, 0.1);
      last = now;
      const t = telemetryPropRef.current as { current?: { energy?: number } } | undefined;
      const rawEnergy = t && t.current ? (t.current.energy || 0) : 0;
      engine.frame(reduced ? 0 : dt, rawEnergy);
      if (reduced || engine.isIdle()) {
        running = false;
        return;
      }
      scheduleNext();
    };

    const start = () => {
      if (running || isBlocked() || settledIdleRef.current) {
        return;
      }
      running = true;
      last = performance.now();
      raf = requestAnimationFrame(tick);
    };

    const settle = () => {
      stop();
      drawSettledFrame();
    };

    const resumeIfNeeded = () => {
      if (isBlocked() || !keyRef.current) return;
      if (settledIdleRef.current) {
        if (needsSettleFrameRef.current) {
          drawSettledFrame();
        }
        return;
      }
      start();
    };

    loopRef.current = { start, stop, settle };
    const drawerObserver = new MutationObserver(() => {
      if (document.documentElement.hasAttribute('data-drawer-open')) {
        stop();
      } else {
        resumeIfNeeded();
      }
    });
    drawerObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['data-drawer-open'],
    });
    const onVis = () => {
      if (document.hidden) stop();
      else resumeIfNeeded();
    };
    document.addEventListener('visibilitychange', onVis);

    return () => {
      stop();
      ro?.disconnect();
      mo.disconnect();
      drawerObserver.disconnect();
      window.removeEventListener('resize', relayout);
      document.removeEventListener('visibilitychange', onVis);
      engine.dispose();
      engineRef.current = null;
      loopRef.current = null;
    };
  }, []);

  const key = resolveFieldKey(interactionState, activity);
  useEffect(() => {
    keyRef.current = key;
    engineRef.current?.setKey(key);
    if (key && !settledIdleRef.current) {
      loopRef.current?.start();
    }
  }, [key]);

  return (
    <div
      ref={wrapRef}
      onPointerEnter={() => setIsUserHovering(true)}
      onPointerLeave={() => setIsUserHovering(false)}
      className="relative w-full h-full flex items-center justify-center"
      style={{ overflow: 'visible' }}
    >
      {engineFailed && (
        <div aria-hidden="true" className="absolute inset-0 rounded-full border border-[rgb(var(--accent))]/20 scale-110 opacity-60" />
      )}
      <div className="relative w-full h-full flex items-center justify-center" style={{ zIndex: 1 }}>{children}</div>
      <canvas ref={canvasRef} aria-hidden="true" style={{ position: 'absolute', zIndex: 2, pointerEvents: 'none' }} />
    </div>
  );
});
OrbitField.displayName = 'OrbitField';
