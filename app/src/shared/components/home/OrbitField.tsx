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
  const loopRef = useRef<{ start: () => void } | null>(null);
  const [engineFailed, setEngineFailed] = useState(false);
  const pausedRef = useRef(!!paused);
  const keyRef = useRef<string | null>(null);
  const telemetryPropRef = useRef(telemetryRef);

  useEffect(() => {
    pausedRef.current = !!paused;
    if (!paused && keyRef.current) {
      loopRef.current?.start();
    }
  }, [paused]);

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
    const syncTheme = () => engine.setColors(readAccent(), document.documentElement.dataset.theme === 'light');
    const relayout = () => engine.layout(window.devicePixelRatio || 1);
    syncTheme();
    relayout();

    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(relayout) : null;
    ro?.observe(wrapEl);
    window.addEventListener('resize', relayout);
    const mo = new MutationObserver(syncTheme);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'style'] });

    let raf = 0, last = 0, running = false;
    const stop = () => {
      if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
      running = false;
    };
    const tick = (now: number) => {
      if (
        document.hidden ||
        pausedRef.current ||
        document.documentElement.hasAttribute('data-drawer-open')
      ) {
        running = false;
        raf = 0;
        return;
      }
      if (isViewportResizing()) {
        raf = requestAnimationFrame(tick);
        return;
      }
      if (now - last < FRAME_MS) {
        raf = requestAnimationFrame(tick);
        return;
      }
      const dt = Math.min((now - last) / 1000, 0.1);
      last = now;
      const t = telemetryPropRef.current as { current?: { energy?: number } } | undefined;
      const rawEnergy = t && t.current ? (t.current.energy || 0) : 0;
      engine.frame(reduced ? 0 : dt, rawEnergy);
      if (reduced || engine.isIdle()) {
        running = false;
        raf = 0;
        return;
      }
      raf = requestAnimationFrame(tick);
    };
    const start = () => {
      if (
        running ||
        document.hidden ||
        pausedRef.current ||
        document.documentElement.hasAttribute('data-drawer-open')
      ) {
        return;
      }
      running = true;
      last = performance.now();
      raf = requestAnimationFrame(tick);
    };
    loopRef.current = { start };
    const drawerObserver = new MutationObserver(() => {
      if (document.documentElement.hasAttribute('data-drawer-open')) {
        stop();
      } else if (keyRef.current) {
        start();
      }
    });
    drawerObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['data-drawer-open'],
    });
    const onVis = () => {
      if (document.hidden) stop();
      else if (keyRef.current) start();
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
    if (key) {
      loopRef.current?.start();
    }
  }, [key]);

  return (
    <div ref={wrapRef} className="relative w-full h-full flex items-center justify-center" style={{ overflow: 'visible' }}>
      {engineFailed && (
        <div aria-hidden="true" className="absolute inset-0 rounded-full border border-[rgb(var(--accent))]/20 scale-110 opacity-60" />
      )}
      <div className="relative w-full h-full flex items-center justify-center" style={{ zIndex: 1 }}>{children}</div>
      <canvas ref={canvasRef} aria-hidden="true" style={{ position: 'absolute', zIndex: 2, pointerEvents: 'none' }} />
    </div>
  );
});
OrbitField.displayName = 'OrbitField';
