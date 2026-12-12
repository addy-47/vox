import { Profiler, type ReactNode } from "react";

/**
 * Opt-in performance observability. Zero overhead unless enabled via
 * `?perf=1` or `localStorage["vox.perf"] === "1"`. When enabled it tracks
 * long tasks, rAF frame-time distribution, IPC event counts, and React
 * commit durations, exposed as `window.__VOX_PERF__.report()`.
 */

export function isPerfEnabled(): boolean {
  try {
    if (typeof window === "undefined") return false;
    if (new URLSearchParams(window.location.search).get("perf") === "1") return true;
    return window.localStorage.getItem("vox.perf") === "1";
  } catch {
    return false;
  }
}

const PERF_ENABLED = isPerfEnabled();

const MAX_LONGTASKS = 300;
const MAX_FRAME_SAMPLES = 1200;

const longTaskDurations: number[] = [];
const frameDurations: number[] = [];
const ipcCounts = new Map<string, number>();
const commitStats = new Map<string, { count: number; totalMs: number; maxMs: number }>();

function recordLongTask(durationMs: number): void {
  longTaskDurations.push(durationMs);
  if (longTaskDurations.length > MAX_LONGTASKS) {
    longTaskDurations.splice(0, longTaskDurations.length - MAX_LONGTASKS);
  }
}

let frameLoopStarted = false;
function startFrameLoop(): void {
  if (frameLoopStarted || typeof window === "undefined") return;
  frameLoopStarted = true;
  let last = performance.now();
  const tick = (now: number) => {
    const delta = now - last;
    last = now;
    if (delta > 0 && delta < 1000) {
      frameDurations.push(delta);
      if (frameDurations.length > MAX_FRAME_SAMPLES) {
        frameDurations.splice(0, frameDurations.length - MAX_FRAME_SAMPLES);
      }
    }
    window.requestAnimationFrame(tick);
  };
  window.requestAnimationFrame(tick);
}

function startLongTaskObserver(): void {
  if (typeof window === "undefined" || typeof PerformanceObserver === "undefined") return;
  try {
    const observer = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        recordLongTask(entry.duration);
      }
    });
    observer.observe({ entryTypes: ["longtask"] });
  } catch {
    // longtask entries are unsupported on some WebKitGTK builds; the rAF
    // frame histogram still covers jank detection there.
  }
}

if (PERF_ENABLED) {
  startFrameLoop();
  startLongTaskObserver();
}

/** Called by the events service for every delivered IPC event (no-op when disabled). */
export function recordIpcEvent(eventName: string): void {
  if (!PERF_ENABLED) return;
  ipcCounts.set(eventName, (ipcCounts.get(eventName) ?? 0) + 1);
}

/** Called by PerfProfiler on every React commit (no-op when disabled). */
export function recordCommit(id: string, actualDurationMs: number): void {
  if (!PERF_ENABLED) return;
  const current = commitStats.get(id) ?? { count: 0, totalMs: 0, maxMs: 0 };
  current.count += 1;
  current.totalMs += actualDurationMs;
  current.maxMs = Math.max(current.maxMs, actualDurationMs);
  commitStats.set(id, current);
}

function percentile(sorted: number[], fraction: number): number {
  if (sorted.length === 0) return 0;
  const index = Math.min(sorted.length - 1, Math.floor(sorted.length * fraction));
  return sorted[index] ?? 0;
}

export interface VoxPerfReport {
  enabled: boolean;
  longtasks: { count: number; totalMs: number; maxMs: number };
  frames: { samples: number; p50Ms: number; p95Ms: number; maxMs: number };
  ipc: Record<string, number>;
  commits: Record<string, { count: number; totalMs: number; maxMs: number }>;
}

export function voxPerfReport(): VoxPerfReport {
  const sortedFrames = [...frameDurations].sort((a, b) => a - b);
  return {
    enabled: PERF_ENABLED,
    longtasks: {
      count: longTaskDurations.length,
      totalMs: longTaskDurations.reduce((sum, value) => sum + value, 0),
      maxMs: longTaskDurations.reduce((max, value) => Math.max(max, value), 0),
    },
    frames: {
      samples: sortedFrames.length,
      p50Ms: percentile(sortedFrames, 0.5),
      p95Ms: percentile(sortedFrames, 0.95),
      maxMs: sortedFrames.length > 0 ? (sortedFrames[sortedFrames.length - 1] ?? 0) : 0,
    },
    ipc: Object.fromEntries(ipcCounts),
    commits: Object.fromEntries(commitStats),
  };
}

export function voxPerfReset(): void {
  longTaskDurations.length = 0;
  frameDurations.length = 0;
  ipcCounts.clear();
  commitStats.clear();
}

declare global {
  interface Window {
    __VOX_PERF__?: { report: () => VoxPerfReport; reset: () => void };
  }
}

if (PERF_ENABLED && typeof window !== "undefined") {
  window.__VOX_PERF__ = { report: voxPerfReport, reset: voxPerfReset };
}

/** React Profiler wrapper: transparent (no DOM) when perf mode is off. */
export function PerfProfiler({ id, children }: { id: string; children: ReactNode }) {
  if (!PERF_ENABLED) {
    return <>{children}</>;
  }
  return (
    <Profiler
      id={id}
      onRender={(_id, _phase, actualDuration) => {
        recordCommit(id, actualDuration);
      }}
    >
      {children}
    </Profiler>
  );
}
