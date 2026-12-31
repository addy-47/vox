import { useEffect, useRef, useState } from "react";

const FPS_WINDOW_MS = 1000;

/**
 * Measures rolling compositor FPS via a bare rAF counter using refs only.
 * Publishes at most once per 1000ms and pauses strictly while `document.hidden`,
 * returning `null` when hidden or before the first sample window completes.
 */
export function useLiveFps(): number | null {
  const [fps, setFps] = useState<number | null>(null);
  const frameCountRef = useRef(0);
  const windowStartRef = useRef<number | null>(null);
  const rafIdRef = useRef(0);

  useEffect(() => {
    if (typeof window === "undefined" || typeof document === "undefined") return;

    const stop = () => {
      if (rafIdRef.current !== 0) {
        cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = 0;
      }
      frameCountRef.current = 0;
      windowStartRef.current = null;
    };

    const tick = (now: number) => {
      if (document.hidden) {
        stop();
        return;
      }
      if (windowStartRef.current === null) {
        windowStartRef.current = now;
        frameCountRef.current = 0;
      } else {
        frameCountRef.current += 1;
        const elapsed = now - windowStartRef.current;
        if (elapsed >= FPS_WINDOW_MS) {
          const nextFps = Math.round((frameCountRef.current * 1000) / elapsed);
          windowStartRef.current = now;
          frameCountRef.current = 0;
          setFps((prev) => (prev === nextFps ? prev : nextFps));
        }
      }
      rafIdRef.current = requestAnimationFrame(tick);
    };

    const start = () => {
      if (document.hidden || rafIdRef.current !== 0) return;
      frameCountRef.current = 0;
      windowStartRef.current = null;
      rafIdRef.current = requestAnimationFrame(tick);
    };

    const handleVisibilityChange = () => {
      if (document.hidden) {
        stop();
        setFps(null);
      } else {
        start();
      }
    };

    document.addEventListener("visibilitychange", handleVisibilityChange);
    start();

    return () => {
      document.removeEventListener("visibilitychange", handleVisibilityChange);
      stop();
    };
  }, []);

  return fps;
}
