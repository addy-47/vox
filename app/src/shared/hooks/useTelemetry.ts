import { useEffect, useRef } from 'react';
import { onTelemetry, type TelemetryData } from '@/services/eventsService';

export type { TelemetryData };

const ZERO_TELEMETRY: TelemetryData = { energy: 0, vad_prob: 0, low: 0, mid: 0, high: 0 };

/**
 * One shared Tauri `telemetry` listener for the whole window, refcounted by
 * subscribers. Every `useTelemetry()` reader still gets its own ref object
 * (rAF loops read it without re-rendering), but the IPC subscription itself
 * is created once and torn down when the last reader unmounts.
 */
let sharedLatest: TelemetryData = ZERO_TELEMETRY;
let sharedUnlisten: (() => void) | null = null;
const sharedSubscribers = new Set<(payload: TelemetryData) => void>();

function ensureSharedListener(): void {
  if (sharedUnlisten) return;
  if (typeof window === 'undefined' || !window.__TAURI_INTERNALS__) return;
  try {
    sharedUnlisten =
      onTelemetry((payload) => {
        sharedLatest = payload;
        sharedSubscribers.forEach((notify) => notify(payload));
      }) ?? null;
  } catch (err) {
    sharedUnlisten = null;
    console.error('[Telemetry] Failed to setup shared listener:', err);
  }
}

function releaseSharedListenerIfIdle(): void {
  if (sharedSubscribers.size > 0) return;
  sharedUnlisten?.();
  sharedUnlisten = null;
  sharedLatest = ZERO_TELEMETRY;
}

/**
 * useTelemetry provides access to high-frequency audio telemetry data
 * without triggering React re-renders. It updates a ref that can be
 * consumed by requestAnimationFrame loops.
 */
export const useTelemetry = () => {
  const telemetryRef = useRef<TelemetryData>(sharedLatest);

  useEffect(() => {
    telemetryRef.current = sharedLatest;
    const notify = (payload: TelemetryData) => {
      telemetryRef.current = payload;
    };
    sharedSubscribers.add(notify);
    ensureSharedListener();
    return () => {
      sharedSubscribers.delete(notify);
      releaseSharedListenerIfIdle();
    };
  }, []);

  return telemetryRef;
};
