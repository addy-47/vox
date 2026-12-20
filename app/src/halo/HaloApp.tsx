import React, { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronLeft, ChevronRight, Copy, Mic, MicOff } from "lucide-react";
import {
  onDictationFeedback,
  onHideHalo,
  onShowHalo,
  onTelemetry,
  type DictationFeedbackPayload,
} from "@/services/eventsService";
import { setPillExpanded } from "@/services/haloService";
import { pttStart, pttStop } from "@/services/pipelineService";
import { useSettingsStore } from "@/store/settingsStore";
import { StreamingText } from "./components/streaming-text";

const BAR_COUNT = 7;
const TERMINAL_FLASH_MS = 1200;
const CHAR_STEP_MS = 22;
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
 * Unified OS dictation pill (dictation-spec §5.3, RULE-DICT-05) matching the
 * GNOME Shell extension visually and behaviorally across Windows, macOS,
 * X11, and KDE/wlroots.
 */
export const HaloApp: React.FC = () => {
  const appearance = useSettingsStore((s) => s.settings?.appearance);
  const [phase, setPhase] = useState<PillPhase>("idle");
  const [committedLines, setCommittedLines] = useState<string[]>([]);
  const [currentUtterance, setCurrentUtterance] = useState("");
  const [terminal, setTerminal] = useState<string | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [micActive, setMicActive] = useState(true);
  const [copied, setCopied] = useState(false);
  const [history, setHistory] = useState<string[]>([]);
  const [historyIndex, setHistoryIndex] = useState(-1);
  const [shownChars, setShownChars] = useState(0);

  const bandsRef = useRef({ energy: 0, low: 0, mid: 0, high: 0 });
  const barValuesRef = useRef<number[]>(new Array(BAR_COUNT).fill(0.22));
  const barRefs = useRef<Array<HTMLDivElement | null>>([]);
  const terminalTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const committedRef = useRef<string[]>([]);
  const currentRef = useRef("");
  const lastPushedRef = useRef("");
  const expandedRef = useRef(false);

  useEffect(() => {
    return () => {
      if (terminalTimerRef.current) clearTimeout(terminalTimerRef.current);
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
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
    let active = true;
    const unlisteners: Array<() => void> = [];

    const commitCurrentUtterance = () => {
      const done = currentRef.current.trim();
      if (!done) return;
      currentRef.current = "";
      setCurrentUtterance("");
      if (committedRef.current[committedRef.current.length - 1] !== done) {
        committedRef.current = [...committedRef.current, done];
        setCommittedLines(committedRef.current);
      }
    };

    const rememberSession = () => {
      commitCurrentUtterance();
      const full = committedRef.current.join("\n").trim();
      if (!full || full === lastPushedRef.current) return;
      lastPushedRef.current = full;
      setHistory((current) => [...current.slice(-(MAX_HISTORY - 1)), full]);
      setHistoryIndex(-1);
    };

    const clearSessionText = () => {
      committedRef.current = [];
      currentRef.current = "";
      setCommittedLines([]);
      setCurrentUtterance("");
      setShownChars(0);
    };

    const flashTerminal = (message: string) => {
      setTerminal(message);
      if (terminalTimerRef.current) clearTimeout(terminalTimerRef.current);
      terminalTimerRef.current = setTimeout(() => {
        if (!active) return;
        rememberSession();
        clearSessionText();
        setTerminal(null);
        setPhase("idle");
      }, TERMINAL_FLASH_MS);
    };

    unlisteners.push(
      onDictationFeedback((payload) => {
        if (!active) return;
        setPhase(payload.phase);
        if (payload.phase === "listening" || payload.phase === "speaking") {
          setMicActive(true);
        }
        if (payload.phase === "listening") {
          commitCurrentUtterance();
          setTerminal(null);
          if (terminalTimerRef.current) {
            clearTimeout(terminalTimerRef.current);
            terminalTimerRef.current = null;
          }
        }
        if (payload.tailText !== undefined) {
          currentRef.current = payload.tailText;
          setCurrentUtterance(payload.tailText);
        }
        if (payload.phase === "finalizing") {
          commitCurrentUtterance();
        }
        if (payload.phase === "idle" && !payload.terminal) {
          rememberSession();
          clearSessionText();
        }
        if (payload.terminal) {
          flashTerminal(payload.terminal);
        }
      }),
    );

    unlisteners.push(
      onShowHalo(() => {
        if (!active) return;
        setMicActive(true);
        setPhase((current) => (current === "idle" ? "listening" : current));
      }),
    );

    unlisteners.push(
      onHideHalo(() => {
        if (!active) return;
        if (terminalTimerRef.current) return;
        rememberSession();
        clearSessionText();
        setPhase("idle");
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
        bandsRef.current = {
          energy: payload.energy ?? 0,
          low: payload.low ?? payload.energy ?? 0,
          mid: payload.mid ?? payload.energy ?? 0,
          high: payload.high ?? payload.energy ?? 0,
        };
      }),
    );

    let raf = 0;
    const paintBars = () => {
      raf = requestAnimationFrame(paintBars);
      const { energy, low, mid, high } = bandsRef.current;
      const targets = [
        Math.min(1, Math.max(0.2, low * 0.75 + energy * 0.15)),
        Math.min(1, Math.max(0.2, low * 0.95 + energy * 0.15)),
        Math.min(1, Math.max(0.2, mid * 0.85 + energy * 0.15)),
        Math.min(1, Math.max(0.2, mid * 1.0 + energy * 0.15)),
        Math.min(1, Math.max(0.2, mid * 0.9 + energy * 0.15)),
        Math.min(1, Math.max(0.2, high * 0.95 + energy * 0.15)),
        Math.min(1, Math.max(0.2, high * 0.75 + energy * 0.15)),
      ];
      for (let i = 0; i < BAR_COUNT; i++) {
        const bar = barRefs.current[i];
        if (!bar) continue;
        const target = targets[i];
        const prev = barValuesRef.current[i];
        const alpha = target > prev ? 0.38 : 0.18;
        const next = prev + (target - prev) * alpha;
        barValuesRef.current[i] = next;
        bar.style.transform = `scaleY(${next.toFixed(3)})`;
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

  const sessionText = useMemo(() => {
    const parts = [...committedLines];
    const live = currentUtterance.trim();
    if (live) parts.push(live);
    return parts.join("\n");
  }, [committedLines, currentUtterance]);

  const activeText =
    historyIndex >= 0
      ? (history[historyIndex] ?? "")
      : sessionText || terminal || history[history.length - 1] || "";

  useEffect(() => {
    if (!expanded || historyIndex >= 0) {
      setShownChars(activeText.length);
      return;
    }
    if (shownChars >= activeText.length) return;
    const timer = setInterval(() => {
      setShownChars((prev) => {
        if (prev >= activeText.length) return prev;
        const rem = activeText.length - prev;
        const step = rem > 24 ? 3 : rem > 10 ? 2 : 1;
        return Math.min(activeText.length, prev + step);
      });
    }, CHAR_STEP_MS);
    return () => clearInterval(timer);
  }, [activeText, expanded, historyIndex, shownChars]);

  useEffect(() => {
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [shownChars, activeText, expanded]);

  const segments = useMemo(
    () => (activeText ? [{ text: activeText }] : []),
    [activeText],
  );

  const visible = phase !== "idle" || terminal !== null;
  const isLight = (appearance?.theme ?? "dark").toLowerCase().includes("light");
  const backgroundHex = appearance
    ? isLight
      ? appearance.light_bg
      : appearance.dark_bg
    : null;
  const pillBackground = backgroundHex
    ? hexToRgba(backgroundHex, 0.74)
    : "rgba(var(--background), 0.74)";
  const accentColor = "rgb(var(--accent))";

  const cycleHistory = (delta: number) => {
    if (history.length === 0) return;
    setHistoryIndex((current) => {
      const base = current < 0 ? history.length - 1 : current + delta;
      if (base >= history.length) return -1;
      return Math.max(0, base);
    });
  };

  const handleToggleMic = (event: React.MouseEvent) => {
    event.stopPropagation();
    const next = !micActive;
    setMicActive(next);
    const call = next ? pttStart() : pttStop();
    call.catch((err) => {
      console.warn("[HaloApp] Failed to toggle mic:", err);
    });
  };

  const handleCopy = (event: React.MouseEvent) => {
    event.stopPropagation();
    if (!activeText) return;
    navigator.clipboard?.writeText(activeText).catch(() => {});
    setCopied(true);
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    copyTimerRef.current = setTimeout(() => setCopied(false), 1200);
  };

  if (!visible) return null;

  return (
    <div className="flex w-full flex-col items-center" aria-hidden="true">
      <div
        data-slot="pill-capsule"
        role="status"
        aria-live="polite"
        onClick={() => applyExpanded(!expanded)}
        className={`vox-pill mt-[6px] flex flex-col cursor-pointer overflow-hidden transition-all duration-200 ${
          expanded ? "rounded-2xl w-[360px]" : "h-[34px] rounded-full"
        }`}
        style={{
          backgroundColor: pillBackground,
          border: "1px solid rgba(var(--foreground), 0.14)",
          boxShadow: "0 12px 32px rgba(0, 0, 0, 0.45)",
          backdropFilter: "blur(24px) saturate(160%)",
          WebkitBackdropFilter: "blur(24px) saturate(160%)",
          pointerEvents: "auto",
        }}
      >
        {!expanded ? (
          <div className="flex h-full items-center gap-[9px] px-[13px]">
            <span
              className={`h-[6.5px] w-[6.5px] shrink-0 rounded-full ${
                micActive ? "animate-pulse" : "opacity-35"
              }`}
              style={{
                backgroundColor: accentColor,
                boxShadow: micActive ? `0 0 8px ${accentColor}` : "none",
              }}
            />
            <div data-slot="pill-bars" className="flex items-center gap-[4px]">
              {Array.from({ length: BAR_COUNT }, (_, index) => (
                <div
                  key={index}
                  ref={(el) => {
                    barRefs.current[index] = el;
                  }}
                  className="h-[16px] w-[2.5px] origin-center rounded-full"
                  style={{
                    backgroundColor: accentColor,
                    opacity: micActive ? 0.92 : 0.3,
                    transform: "scaleY(0.22)",
                  }}
                />
              ))}
            </div>
          </div>
        ) : (
          <>
            <div
              ref={scrollRef}
              className="min-h-[42px] max-h-[176px] w-full overflow-y-auto px-4 pt-3 pb-2.5"
            >
              {activeText ? (
                <StreamingText
                  segments={segments}
                  count={shownChars}
                  streaming={historyIndex < 0 && micActive && terminal === null}
                />
              ) : (
                <span className="text-[13px] text-[rgba(var(--foreground),0.55)]">
                  {micActive ? "Listening..." : "Mic paused"}
                </span>
              )}
            </div>

            <div
              onClick={(e) => e.stopPropagation()}
              className="flex items-center justify-between gap-2 border-t border-[rgba(var(--foreground),0.1)] px-3 py-2 text-[11px]"
            >
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={handleToggleMic}
                  className="flex cursor-pointer items-center gap-1.5 rounded-full border border-[rgba(var(--foreground),0.11)] bg-[rgba(var(--foreground),0.07)] px-2.5 py-1 text-[rgb(var(--foreground))] hover:bg-[rgba(var(--foreground),0.14)]"
                >
                  {micActive ? (
                    <Mic size={13} style={{ color: accentColor }} aria-hidden="true" />
                  ) : (
                    <MicOff size={13} className="opacity-60" aria-hidden="true" />
                  )}
                  <span>{micActive ? "Stop Mic" : "Start Mic"}</span>
                </button>

                <button
                  type="button"
                  onClick={handleCopy}
                  className="flex cursor-pointer items-center gap-1 rounded-full border border-[rgba(var(--foreground),0.11)] bg-[rgba(var(--foreground),0.07)] px-2.5 py-1 text-[rgb(var(--foreground))] hover:bg-[rgba(var(--foreground),0.14)]"
                >
                  {copied ? (
                    <Check size={12} style={{ color: accentColor }} aria-hidden="true" />
                  ) : (
                    <Copy size={12} aria-hidden="true" />
                  )}
                  <span>{copied ? "Copied" : "Copy"}</span>
                </button>
              </div>

              <div className="flex items-center gap-0.5 text-[rgba(var(--foreground),0.7)]">
                <button
                  type="button"
                  aria-label="Previous transcription"
                  onClick={() => cycleHistory(-1)}
                  className="cursor-pointer rounded p-1 hover:bg-[rgba(var(--foreground),0.12)]"
                >
                  <ChevronLeft size={14} aria-hidden="true" />
                </button>
                <span className="min-w-[34px] text-center font-mono text-[11px] tabular-nums">
                  {historyIndex >= 0 ? `${historyIndex + 1}/${history.length}` : "Live"}
                </span>
                <button
                  type="button"
                  aria-label="Next transcription"
                  onClick={() => cycleHistory(1)}
                  className="cursor-pointer rounded p-1 hover:bg-[rgba(var(--foreground),0.12)]"
                >
                  <ChevronRight size={14} aria-hidden="true" />
                </button>
              </div>
            </div>
          </>
        )}
      </div>
    </div>
  );
};
