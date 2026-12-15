import React, { useState, useEffect, useMemo, useCallback, useRef } from "react";
import { motion, AnimatePresence } from "framer-motion";
import { Header } from "./components/Header";
import { TranscriptRenderer } from "./components/TranscriptRenderer";
import { Footer } from "./components/Footer";
import { useVisibility, useInteraction } from "./useHaloState";
import { useTelemetry } from "@/shared/hooks/useTelemetry";
import { hideHaloWindow, setWindowClickThrough } from "@/services/haloService";
import { pttStart, pttStop } from "@/services/pipelineService";
import { getTranscriptHistory } from "@/services/persistenceService";
import { HALO_COPY } from "@/data/haloCopy";
import { useSettingsStore } from "@/store/settingsStore";
import { ErrorBoundary } from "@/shared/components/common";
import {
  onStateChanged,
  onTranscriptPartial,
  onTranscriptFinal,
  onSystemStats,
  onShowHalo,
  onHideHalo,
  type InteractionState,
} from "@/services/eventsService";

interface SystemStats {
  system_cpu: number;
  system_ram_pct: number;
  vox_cpu: number;
  vox_ram_mb: number;
  threads: number;
}

export const HaloApp: React.FC = () => {
  const settings = useSettingsStore((s) => s.settings);
  const isLoading = useSettingsStore((s) => s.isLoading);
  
  const [history, setHistory] = useState<string[]>([]);
  const [historyIndex, setHistoryIndex] = useState<number>(-1);
  const [viewingHistory, setViewingHistory] = useState(false);

  const { 
    interactionId, committedText, partialText, 
    startNewInteraction, endSpeechSegment, updatePartial, commitFinal, reset 
  } = useInteraction();
  const telemetryRef = useTelemetry();
  
  const liveTargetText = useMemo(() => {
    const separator = committedText && partialText ? "\n" : "";
    return committedText + separator + partialText;
  }, [committedText, partialText]);

  const currentTargetText = useMemo(() => {
    if (viewingHistory && historyIndex >= 0) {
      return history[historyIndex] || "";
    }
    return liveTargetText;
  }, [viewingHistory, historyIndex, history, liveTargetText]);

  const displayText = currentTargetText;
  
  const { 
    state: visibilityState, setIsHovered, show, startFade, cancelFade, hideImmediately 
  } = useVisibility();

  const [interactionState, setInteractionState] = useState<InteractionState>("Idle");
  const [copied, setCopied] = useState(false);
  const [stats, setStats] = useState<SystemStats | null>(null);
  const [pttBusy, setPttBusy] = useState(false);
  const [micError, setMicError] = useState<string | null>(null);

  const activeSessionTurnIdRef = useRef<number | null>(null);
  const pttBusyRef = useRef(false);
  const micErrorTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    return () => {
      if (micErrorTimerRef.current) clearTimeout(micErrorTimerRef.current);
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    };
  }, []);

  const flashMicError = useCallback((msg: string) => {
    setMicError(msg);
    if (micErrorTimerRef.current) clearTimeout(micErrorTimerRef.current);
    micErrorTimerRef.current = setTimeout(() => setMicError(null), 2500);
  }, []);

  // Sync React state to OS Window and Backend state
  useEffect(() => {
    const syncVisibility = async () => {
      try {
        if (visibilityState === 'HIDDEN') {
          await hideHaloWindow();
          await setWindowClickThrough("halo", true);
          activeSessionTurnIdRef.current = null;
          reset();
          setInteractionState("Idle");
          setCopied(false);
          setHistoryIndex(-1);
          setViewingHistory(false);
        } else if (visibilityState === 'ACTIVE' || visibilityState === 'APPEARING') {
          await setWindowClickThrough("halo", false);
        } else if (visibilityState === 'FADING') {
          await setWindowClickThrough("halo", true);
        }
      } catch (e) {
        console.warn("[HaloApp] Failed to sync visibility:", e);
      }
    };
    void syncVisibility();
  }, [visibilityState, reset]);

  const stateRef = useRef({
    visibilityState,
    interactionId,
    interactionState,
    history,
    liveTargetText,
    callbacks: {
      startNewInteraction,
      updatePartial,
      commitFinal,
      endSpeechSegment,
      show,
      startFade,
      cancelFade,
      hideImmediately,
      reset
    }
  });

  useEffect(() => {
    stateRef.current = { 
      visibilityState, 
      interactionId, 
      interactionState, 
      history,
      liveTargetText,
      callbacks: {
        startNewInteraction,
        updatePartial,
        commitFinal,
        endSpeechSegment,
        show,
        startFade,
        cancelFade,
        hideImmediately,
        reset
      }
    };
  }, [visibilityState, interactionId, interactionState, history, 
      liveTargetText, startNewInteraction, updatePartial, commitFinal, endSpeechSegment, show, startFade, cancelFade, hideImmediately, reset]);

  const copyToClipboard = async () => {
    const textToCopy = currentTargetText;
    if (!textToCopy) return;
    try {
      await navigator.clipboard.writeText(textToCopy);
      setCopied(true);
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
      copyTimerRef.current = setTimeout(() => setCopied(false), 2000);
    } catch (err) {
      console.error("[HaloApp] Failed to copy text: ", err);
    }
  };

  const handleClose = useCallback(() => {
    const textToCommit = stateRef.current.liveTargetText;
    if (textToCommit.trim()) {
      getTranscriptHistory()
        .then((h) => {
          setHistory(h);
        })
        .catch((e) => {
          console.warn("[HaloApp] Failed to load history on close:", e);
        });
    }
    stateRef.current.callbacks.reset();
    setHistoryIndex(-1);
    setViewingHistory(false);
    stateRef.current.callbacks.hideImmediately();
  }, []);

  const handlePrev = useCallback(() => {
    if (history.length === 0) return;
    setViewingHistory(true);
    setHistoryIndex(prev => (prev === -1 ? history.length - 1 : Math.max(0, prev - 1)));
  }, [history]);

  const handleNext = useCallback(() => {
    setHistoryIndex(prev => {
      if (prev === -1 || prev >= history.length - 1) {
        setViewingHistory(false);
        return -1;
      }
      return prev + 1;
    });
  }, [history]);

  // Mic button acts as Push-To-Talk Toggle for Dictation from the Halo HUD.
  const handleMicPress = useCallback(async () => {
    if (pttBusyRef.current) return;
    pttBusyRef.current = true;
    setPttBusy(true);
    try {
      if (interactionState === "Listening") {
        await pttStop();
      } else {
        await pttStart();
      }
    } catch (e) {
      console.error("[HaloApp] Mic press failed:", e);
      flashMicError(
        interactionState === "Listening"
          ? HALO_COPY.micStopFailed
          : HALO_COPY.micEngageFailed
      );
    } finally {
      pttBusyRef.current = false;
      setPttBusy(false);
    }
  }, [interactionState, flashMicError]);

  useEffect(() => {
    let active = true;
    const localUnlisteners: (() => void)[] = [];

    try {
      localUnlisteners.push(
        onStateChanged((payload) => {
          if (!active || !payload) return;
          if (payload.owner === "Assistant") return;
          const canonicalState = (payload.state.charAt(0).toUpperCase() + payload.state.slice(1).toLowerCase()) as InteractionState;
          
          if (canonicalState === "Listening") {
            // Wake up if fading (user resumed mid-fade), then existing behaviour.
            stateRef.current.callbacks.cancelFade();
            if (payload.turn_id !== activeSessionTurnIdRef.current) {
              activeSessionTurnIdRef.current = payload.turn_id;
              stateRef.current.callbacks.reset();
            }
            setViewingHistory(false);
            if (stateRef.current.visibilityState === 'HIDDEN') {
              stateRef.current.callbacks.show();
            }
          } else if (
            canonicalState === "Ready" ||
            canonicalState === "Idle" ||
            canonicalState === "Sleeping"
          ) {
            // Auto-sleep: the halo earned its ambient dismissal. Hover-pause
            // inside startFade keeps the card while the user is reading it.
            stateRef.current.callbacks.startFade();
          }
          
          if (stateRef.current.visibilityState !== 'HIDDEN' || canonicalState === "Listening") {
            setInteractionState(canonicalState);
          }
        })
      );

      localUnlisteners.push(
        onTranscriptPartial((payload) => {
          if (!active) return;
          if (payload.owner === "Assistant") return;
          if (payload.text) {
            if (stateRef.current.visibilityState === 'HIDDEN') {
              stateRef.current.callbacks.show();
            }
            stateRef.current.callbacks.updatePartial(payload.text);
          }
        })
      );

      localUnlisteners.push(
        onTranscriptFinal((payload) => {
          if (!active) return;
          if (payload.owner === "Assistant") return;
          if (payload.text) {
            if (stateRef.current.visibilityState === 'HIDDEN') {
              stateRef.current.callbacks.show();
            }
            stateRef.current.callbacks.commitFinal(payload.text);
          }
        })
      );

      localUnlisteners.push(
        onSystemStats((payload) => {
          if (!active) return;
          if (stateRef.current.visibilityState === 'HIDDEN') return;
          setStats(payload);
        })
      );

      localUnlisteners.push(
        onShowHalo(() => {
          if (!active) return;
          stateRef.current.callbacks.cancelFade();
          stateRef.current.callbacks.show();
        })
      );

      localUnlisteners.push(
        onHideHalo(() => {
          if (!active) return;
          stateRef.current.callbacks.hideImmediately();
        })
      );
    } catch (err) {
      console.error("[HaloApp] Failed to setup listeners:", err);
    }

    // Initial History Sync
    getTranscriptHistory()
      .then((h: string[]) => {
        if (active) setHistory(h);
      })
      .catch((e) => {
        console.warn("[HaloApp] Failed to load initial transcript history:", e);
      });

    return () => {
      active = false;
      localUnlisteners.forEach((u) => u());
    };
  }, []); // Stable Listeners

  const containerVariants = {
    HIDDEN: { opacity: 0, x: 20, scale: 0.98, pointerEvents: "none" as const },
    APPEARING: { opacity: 1, x: 0, scale: 1 },
    ACTIVE: { opacity: 1, x: 0, scale: 1, pointerEvents: "auto" as const },
    FADING: { opacity: 0, x: 10, scale: 0.99, transition: { duration: 0.5 }, pointerEvents: "none" as const }
  };

  if (isLoading || !settings) return null;

  return (
    <div
      className="halo-container w-full h-full select-none overflow-hidden relative flex flex-col"
      style={{ alignItems: "center", paddingRight: 0 }}
    >
      <AnimatePresence>
        {visibilityState !== 'HIDDEN' && (
          <motion.div 
            key="halo-card"
            variants={containerVariants}
            initial="HIDDEN"
            animate={visibilityState}
            exit="HIDDEN"
            transition={{ duration: 0.15, ease: "easeOut" }}
      className="w-[520px] h-[180px] flex flex-col glass-card overflow-hidden rounded-full transition-all "
            onMouseEnter={() => setIsHovered(true)}
            onMouseLeave={() => setIsHovered(false)}
            style={{ 
               backdropFilter: `blur(20px) saturate(180%)`,
               WebkitBackdropFilter: `blur(20px) saturate(180%)`,
               backgroundColor: `rgba(var(--card), 0.88)`,
            }}
          >
            <ErrorBoundary name="HaloAppContent">
              <Header 
                isListening={interactionState === "Listening"} 
                hasContent={!!currentTargetText} 
                copied={copied} 
                interactionMode={String(settings.dictation?.interaction_mode || "ptt").toUpperCase()}
                silenceAutoStopMs={settings.dictation?.silence_auto_stop_ms ?? 1200}
                onCopy={copyToClipboard}
                onClose={handleClose}
                onTogglePtt={handleMicPress}
                pttBusy={pttBusy}
                micError={micError}
              />

              <div className="flex-1 flex flex-col relative overflow-hidden group">
                <TranscriptRenderer 
                  displayText={displayText} 
                  interactionState={interactionState}
                  telemetryRef={telemetryRef}
                />
              </div>

              <Footer 
                stats={stats} 
                onPrev={handlePrev}
                onNext={handleNext}
                historyIndex={historyIndex}
                viewingHistory={viewingHistory}
                historyCount={history.length}
              />
            </ErrorBoundary>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
};
