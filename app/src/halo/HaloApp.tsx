import React, { useEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Mic } from "lucide-react";
import {
  onDictationFeedback,
  onHideHalo,
  onShowHalo,
  onTelemetry,
  type DictationFeedbackPayload,
} from "@/services/eventsService";
import { setPillExpanded } from "@/services/haloService";
import { useSettingsStore } from "@/store/settingsStore";

const BAR_COUNT = 7;
const TERMINAL_FLASH_MS = 1500;
const LEVEL_MIN_INTERVAL_MS = 50;
const MAX_HISTORY = 15;

type PillPhase = DictationFeedbackPayload["phase"];

/** Converts a `#rrggbb` theme color to an rgba() string; falls back to the raw value. */
function hexToRgba(hex: string, alpha: number): string {
  const match = /^#([0-9a-f]{6})$/i.exec(hex.trim());
  if (!match) return hex;
  const value = parseInt(match[1], 16);
  const r = (value >> 16) & 0xff;
  const g = (value >> 8) & 0xff;
  const b = value & 0xff;
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

/**
 * Minimal OS dictation pill (dictation-spec §5.3, RULE-DICT-05).
 * Two beats: seven GPU scaleY energy bars while waiting for speech, then
 * one single-line accent-colored tail of live text on the user's theme
 * background. Clicking the capsule expands a mic/history panel; clicks
 * outside the capsule footprint pass through at the OS window level.
 */
export const HaloApp: React.FC = () => {
  const appearance = useSettingsStore((s) => s.settings?.appearance);
  const [phase, setPhase] = useState<PillPhase>("idle");
  const [tail, setTail] = useState("");
  const [terminal, setTerminal] = useState<string | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [history, setHistory] = useState<string[]>([]);
  const [historyIndex, setHistoryIndex] = useState(-1);

  const levelRef = useRef(0);
  const barRefs = useRef<Array<HTMLDivElement | null>>([]);
  const lastBarPaintRef = useRef(0);
  const terminalTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const tailRef = useRef("");
  const lastPushedRef = useRef("");
  const expandedRef = useRef(false);

  useEffect(() => {
    return () => {
      if (terminalTimerRef.current) clearTimeout(terminalTimerRef.current);
    };
  }, []);

  const applyExpanded = (next: boolean) => {
    expandedRef.current = next;
    setExpanded(next);
    setPillExpanded(next).catch((err) => {
      console.warn("[HaloApp] Failed to resize pill window:", err);
    });
  };

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && expandedRef.current) {
        expandedRef.current = false;
        setExpanded(false);
        setPillExpanded(false).catch((err) => {
          console.warn("[HaloApp] Failed to collapse pill window:", err);
        });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];

    const flashTerminal = (message: string) => {
      setTerminal(message);
      if (terminalTimerRef.current) clearTimeout(terminalTimerRef.current);
      terminalTimerRef.current = setTimeout(() => {
        if (!active) return;
        setTerminal(null);
      }, TERMINAL_FLASH_MS);
    };

    const rememberUtterance = () => {
      const done = tailRef.current;
      if (!done || done === lastPushedRef.current) return;
      lastPushedRef.current = done;
      setHistory((current) => [...current.slice(-(MAX_HISTORY - 1)), done]);
      setHistoryIndex(-1);
    };

    unlisteners.push(
      onDictationFeedback((payload) => {
        if (!active) return;
        setPhase(payload.phase);
        if (payload.phase === "listening") {
          setTail("");
          tailRef.current = "";
          setTerminal(null);
        }
        if (payload.tailText !== undefined) {
          setTail(payload.tailText);
          tailRef.current = payload.tailText;
        }
        if (payload.phase === "finalizing" || payload.phase === "idle") {
          rememberUtterance();
        }
        if (payload.terminal) {
          flashTerminal(payload.terminal);
        }
      }),
    );

    unlisteners.push(
      onShowHalo(() => {
        if (!active) return;
        setPhase((current) => (current === "idle" ? "listening" : current));
      }),
    );

    unlisteners.push(
      onHideHalo(() => {
        if (!active) return;
        setPhase("idle");
        setTail("");
        tailRef.current = "";
        setTerminal(null);
        if (expandedRef.current) {
          expandedRef.current = false;
          setExpanded(false);
        }
      }),
    );

    unlisteners.push(
      onTelemetry((payload) => {
        if (!active) return;
        levelRef.current = payload.energy;
      }),
    );

    let raf = 0;
    const paintBars = (now: number) => {
      raf = requestAnimationFrame(paintBars);
      if (now - lastBarPaintRef.current < LEVEL_MIN_INTERVAL_MS) return;
      lastBarPaintRef.current = now;
      const level = Math.max(0, Math.min(1, levelRef.current));
      for (let i = 0; i < BAR_COUNT; i++) {
        const bar = barRefs.current[i];
        if (!bar) continue;
        const frac = Math.max(0, Math.min(1, level * 1.4 - i * 0.12));
        bar.style.transform = `scaleY(${(0.2 + frac * 0.8).toFixed(3)})`;
      }
    };
    if (typeof requestAnimationFrame !== "undefined") {
      raf = requestAnimationFrame(paintBars);
    }

    return () => {
      active = false;
      if (typeof cancelAnimationFrame !== "undefined") cancelAnimationFrame(raf);
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);

  const visible = phase !== "idle" || terminal !== null;
  const showingText = terminal !== null || tail.length > 0;
  const displayText = terminal ?? tail;

  const isLight = (appearance?.theme ?? "dark").toLowerCase().includes("light");
  const backgroundHex = appearance
    ? isLight
      ? appearance.light_bg
      : appearance.dark_bg
    : null;
  const pillBackground = backgroundHex
    ? hexToRgba(backgroundHex, 0.92)
    : "rgba(var(--background), 0.92)";
  const accentColor = "rgb(var(--accent))";
  const historyText =
    historyIndex >= 0
      ? (history[historyIndex] ?? "")
      : tail || history[history.length - 1] || "";

  const cycleHistory = (delta: number) => {
    if (history.length === 0) return;
    setHistoryIndex((current) => {
      const base = current < 0 ? history.length - 1 : current;
      return Math.max(0, Math.min(history.length - 1, base + delta));
    });
  };

  if (!visible) return null;

  return (
    <div className="flex w-full flex-col items-center" aria-hidden="true">
      <div
        data-slot="pill-capsule"
        role="status"
        aria-live="polite"
        onClick={() => applyExpanded(!expanded)}
        className="vox-pill mt-[6px] flex h-[38px] max-w-[400px] cursor-pointer items-center gap-2 overflow-hidden rounded-full px-4"
        style={{
          backgroundColor: pillBackground,
          border: "1px solid rgba(var(--foreground), 0.14)",
          boxShadow: "0 2px 10px rgba(0, 0, 0, 0.45)",
          pointerEvents: "auto",
        }}
      >
        <span
          className="h-[6px] w-[6px] shrink-0 rounded-full"
          style={{ backgroundColor: accentColor }}
        />
        {showingText ? (
          <span
            data-slot="pill-tail"
            className="min-w-0 flex-1 truncate text-left text-[13px] leading-none"
            style={{
              color: accentColor,
              maskImage: "linear-gradient(90deg, transparent, black 20px)",
              WebkitMaskImage: "linear-gradient(90deg, transparent, black 20px)",
            }}
          >
            {displayText}
          </span>
        ) : (
          <div data-slot="pill-bars" className="flex items-center">
            {Array.from({ length: BAR_COUNT }, (_, index) => (
              <div
                key={index}
                ref={(el) => {
                  barRefs.current[index] = el;
                }}
                className="mx-[1px] h-[14px] w-[2px] origin-bottom rounded-full"
                style={{
                  backgroundColor: accentColor,
                  transform: "scaleY(0.2)",
                }}
              />
            ))}
          </div>
        )}
      </div>

      {expanded && (
        <div
          data-slot="pill-panel"
          className="mt-[6px] w-[400px] max-w-[400px] rounded-2xl px-4 py-3"
          style={{
            backgroundColor: pillBackground,
            border: "1px solid rgba(var(--foreground), 0.14)",
            boxShadow: "0 2px 10px rgba(0, 0, 0, 0.45)",
            pointerEvents: "auto",
          }}
        >
          <div className="flex items-center gap-2">
            <span style={{ color: accentColor }} className="flex shrink-0 items-center">
              <Mic size={16} aria-hidden="true" />
            </span>
            <span
              className="min-w-0 flex-1 truncate text-left text-[12px] leading-snug"
              style={{ color: accentColor }}
            >
              {historyText}
            </span>
            <button
              type="button"
              aria-label="Previous transcription"
              onClick={() => cycleHistory(-1)}
              className="flex shrink-0 cursor-pointer items-center rounded-full p-1 transition-opacity hover:opacity-70"
              style={{ color: accentColor }}
            >
              <ChevronLeft size={16} aria-hidden="true" />
            </button>
            <button
              type="button"
              aria-label="Next transcription"
              onClick={() => cycleHistory(1)}
              className="flex shrink-0 cursor-pointer items-center rounded-full p-1 transition-opacity hover:opacity-70"
              style={{ color: accentColor }}
            >
              <ChevronRight size={16} aria-hidden="true" />
            </button>
          </div>
          <p
            className="mt-1 text-left text-[10px] leading-none"
            style={{ color: "rgba(var(--foreground), 0.55)" }}
          >
            Press Escape to close
          </p>
        </div>
      )}
    </div>
  );
};
