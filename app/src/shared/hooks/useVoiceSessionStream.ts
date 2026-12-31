import { useCallback, useEffect, useRef } from "react";
import {
  onLlmToken,
  onSettingsUpdated,
  onStateChanged,
  onToolActivity,
  onTranscriptFinal,
  onTranscriptPartial,
  onTurnMetrics,
  VALID_INTERACTION_STATES,
  type InteractionState,
  type LlmTokenPayload,
  type SessionTimelineResult,
  type StateChangedPayload,
  type ToolActivityPayload,
  type TranscriptPayload,
  type TurnMetricsPayload,
} from "@/services/eventsService";
import { isDictationOwner } from "@/services/pipelineService";
import { getSettings } from "@/services/settingsService";
import { getRuntimeSnapshot } from "@/services/monitoringService";
import { getSessionTimeline, getTurns } from "@/services/persistenceService";
import { useSessionStore, type DialogueTurn } from "@/store/sessionStore";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";

/** True while the active turn is suspended on an `ask_user` question. */
function isAwaitingInput(): boolean {
  return useSessionStore.getState().interactionState === "AwaitingInput";
}

/** A completed dialogue turn flushed into the session history. */
export type VoiceSessionTurn = DialogueTurn;

/** Initial-state snapshot assembled from settings, runtime snapshot, and persisted turns. */
export interface VoiceSessionHydration {
  interactionMode: string | null;
  pipelineMode: "modular" | "realtime" | null;
  cpuWarning: { governor: string } | null;
  activeSessionId: number | null;
  dialogueHistory: VoiceSessionTurn[];
  turnIdCounter: number;
}

export interface VoiceSessionStreamHandlers {
  onStateChanged: (payload: StateChangedPayload) => void;
  onSettingsUpdated: () => void;
  onTurnMetrics?: (payload: TurnMetricsPayload) => void;
  /** Invoked when an in-flight streaming turn is flushed into history. */
  onTurnComplete?: (turn: VoiceSessionTurn) => void;
  /** Invoked once after the first (post-subscription) hydration pass completes. */
  onHydrated: (result: VoiceSessionHydration) => void;
}

const PARTIAL_COMMIT_THROTTLE_MS = 30;
const LLM_TOKEN_COMMIT_THROTTLE_MS = 90;

/**
 * Single lifecycle hook owning the voice session event stream. Consolidates the
 * former useSessionEvents + useSessionHydration + useTranscriptStream trio:
 * one subscription set (state_changed, transcript partial/final, llm tokens,
 * settings-updated, turn metrics), streaming transcript state with throttled
 * commits (30ms partials, 90ms LLM tokens for ReactMarkdown), and first-mount
 * state hydration.
 */
export function useVoiceSessionStream(handlers: VoiceSessionStreamHandlers): {
  commitTurn: () => void;
  clearTranscript: () => void;
} {
  // Streaming text lives only in sessionStore (written below at the same
  // throttle cadence). Local useState copies forced the root provider to
  // re-render the whole tree on every 30ms commit for values it never read.

  const mounted = useRef(true);
  const handlersRef = useRef(handlers);

  useEffect(() => {
    handlersRef.current = handlers;
  }, [handlers]);

  const activeTurnIdRef = useRef<number | null>(null);
  // Stable fallback id for turns with no backend turn_id, so repeated
  // commits of the same in-flight turn dedup instead of Date.now() churn.
  const fallbackTurnIdRef = useRef<number | null>(null);
  const committedTurnIdsRef = useRef<Set<number>>(new Set());
  const activeUserTextRef = useRef("");
  const activeAiTextRef = useRef("");
  const partialThrottleTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const tokenThrottleTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimers = useCallback(() => {
    if (partialThrottleTimer.current) {
      clearTimeout(partialThrottleTimer.current);
      partialThrottleTimer.current = null;
    }
    if (tokenThrottleTimer.current) {
      clearTimeout(tokenThrottleTimer.current);
      tokenThrottleTimer.current = null;
    }
  }, []);

  const commitTurn = useCallback(() => {
    clearTimers();

    const turnId = activeTurnIdRef.current;
    const user = activeUserTextRef.current.trim();
    const assistant = activeAiTextRef.current.trim();
    console.info("[Stream] commitTurn", { turnId, userLen: user.length, assistantLen: assistant.length });
    const resolvedId = turnId ?? (fallbackTurnIdRef.current ??= Date.now());
    const alreadyCommitted = committedTurnIdsRef.current.has(resolvedId);
    if ((user || assistant) && handlersRef.current.onTurnComplete && !alreadyCommitted) {
      committedTurnIdsRef.current.add(resolvedId);
      if (committedTurnIdsRef.current.size > 200) committedTurnIdsRef.current.clear();
      handlersRef.current.onTurnComplete({
        id: resolvedId,
        user,
        assistant,
      });
    } else if (turnId !== null) {
      // No turn record is appended (stopped or tool-only turn): reap its
      // groups so they do not leak into the live timeline for the session.
      useActivityTimelineStore.getState().pruneTurn(turnId);
    }

    activeTurnIdRef.current = null;
    fallbackTurnIdRef.current = null;
    activeUserTextRef.current = "";
    activeAiTextRef.current = "";
    useSessionStore.getState().setTranscript("");
    useSessionStore.getState().setAssistantText("");
  }, [clearTimers]);

  const clearTranscript = useCallback(() => {
    clearTimers();
    activeTurnIdRef.current = null;
    fallbackTurnIdRef.current = null;
    activeUserTextRef.current = "";
    activeAiTextRef.current = "";
    useSessionStore.getState().setTranscript("");
    useSessionStore.getState().setAssistantText("");
  }, [clearTimers]);

  // Subscriptions register synchronously on mount, before any await.
  // Declared before the hydration effect below so listeners exist first.
  useEffect(() => {
    mounted.current = true;

    const cleanups = [
      onStateChanged((payload: StateChangedPayload) => {
        if (!mounted.current) return;
        if (isDictationOwner(payload.owner)) return;
        if (!VALID_INTERACTION_STATES.has(payload.state as InteractionState)) {
          console.warn(`[VoiceSessionStream] Invalid state received: ${payload.state}`);
          return;
        }
        handlersRef.current.onStateChanged(payload);
      }),
      onTranscriptPartial((payload: TranscriptPayload) => {
        if (!mounted.current) return;
        if (isDictationOwner(payload.owner)) return;
        // While awaiting a question answer, live STT fills the drawer input box
        // instead of the main transcript (no barge-in, no new turn).
        if (isAwaitingInput()) {
          useActivityTimelineStore.getState().setVoiceDraft(payload.text);
          return;
        }
        if (
          payload.turn_id !== undefined &&
          activeTurnIdRef.current !== null &&
          payload.turn_id !== activeTurnIdRef.current
        ) {
          commitTurn();
        }

        if (payload.turn_id !== undefined && payload.turn_id !== activeTurnIdRef.current) {
          activeTurnIdRef.current = payload.turn_id;
          activeUserTextRef.current = payload.text;
          activeAiTextRef.current = "";
          useSessionStore.getState().setAssistantText("");
        } else {
          activeUserTextRef.current = payload.text;
        }

        if (!partialThrottleTimer.current) {
          partialThrottleTimer.current = setTimeout(() => {
            if (!mounted.current) return;
            useSessionStore.getState().setTranscript(activeUserTextRef.current);
            partialThrottleTimer.current = null;
          }, PARTIAL_COMMIT_THROTTLE_MS);
        }
      }),
      onTranscriptFinal((payload: TranscriptPayload) => {
        if (!mounted.current) return;
        if (isDictationOwner(payload.owner)) return;
        if (isAwaitingInput()) {
          useActivityTimelineStore.getState().setVoiceDraft(payload.text);
          return;
        }
        if (partialThrottleTimer.current) {
          clearTimeout(partialThrottleTimer.current);
          partialThrottleTimer.current = null;
        }
        if (
          payload.turn_id !== undefined &&
          activeTurnIdRef.current !== null &&
          payload.turn_id !== activeTurnIdRef.current
        ) {
          commitTurn();
        }
        if (payload.turn_id !== undefined && payload.turn_id !== activeTurnIdRef.current) {
          activeTurnIdRef.current = payload.turn_id;
          activeAiTextRef.current = "";
          useSessionStore.getState().setAssistantText("");
        }
        activeUserTextRef.current = payload.text;
        useSessionStore.getState().setTranscript(payload.text);
      }),
      onLlmToken((payload: LlmTokenPayload) => {
        if (!mounted.current) return;
        if (
          payload.turn_id !== undefined &&
          activeTurnIdRef.current !== null &&
          payload.turn_id !== activeTurnIdRef.current
        ) {
          commitTurn();
        }
        if (payload.turn_id !== undefined && payload.turn_id !== activeTurnIdRef.current) {
          activeTurnIdRef.current = payload.turn_id;
          activeAiTextRef.current = payload.token;
          console.info("[Stream] llm_token: new turn", payload.turn_id, "first token chars", payload.token.length);
        } else {
          activeAiTextRef.current += payload.token;
        }

        if (!tokenThrottleTimer.current) {
          tokenThrottleTimer.current = setTimeout(() => {
            if (!mounted.current) return;
            useSessionStore.getState().setAssistantText(activeAiTextRef.current);
            tokenThrottleTimer.current = null;
          }, LLM_TOKEN_COMMIT_THROTTLE_MS);
        }
      }),
      onSettingsUpdated(() => {
        if (!mounted.current) return;
        handlersRef.current.onSettingsUpdated();
      }),
      onTurnMetrics((payload: TurnMetricsPayload) => {
        if (!mounted.current) return;
        handlersRef.current.onTurnMetrics?.(payload);
      }),
      onToolActivity((payload: ToolActivityPayload) => {
        if (!mounted.current) return;
        useActivityTimelineStore.getState().applyToolActivity(payload);
      }),
    ];

    return () => {
      mounted.current = false;
      cleanups.forEach((fn) => fn());
      clearTimers();
    };
  }, [commitTurn, clearTimers]);

  // Hydration runs after the subscription above is established.
  useEffect(() => {
    let cancelled = false;

    const hydrate = async () => {
      try {
        const res = await getSettings();
        const interactionMode = res.settings.interaction.mode ?? null;
        const pipelineMode = res.settings.interaction.pipeline_mode
          ? (res.settings.interaction.pipeline_mode.toLowerCase() as "modular" | "realtime")
          : null;

        const snap = await getRuntimeSnapshot();
        if (cancelled) return;

        const cpuWarning = snap?.cpu_governor && !snap.cpu_governor_optimal
          ? { governor: snap.cpu_governor }
          : null;

        let activeSessionId: number | null = null;
        let dialogueHistory: VoiceSessionTurn[] = [];
        let turnIdCounter = 0;

        if (snap?.conversation_id && snap.conversation_id !== 0) {
          activeSessionId = snap.conversation_id;
          const turns = await getTurns(snap.conversation_id);
          if (cancelled) return;
          const history = turns.slice(-100).map((t) => ({
            user: t.user_text,
            assistant: t.assistant_text,
            id: t.turn_id,
          }));
          dialogueHistory = history;
          if (history.length > 0) {
            turnIdCounter = Math.max(...history.map((h) => h.id));
          }

          // Boot refresh cannot call continue_session (it engages audio), so the
          // read-only timeline hydrates activity groups and artifact links here.
          try {
            const timeline: SessionTimelineResult | null = await getSessionTimeline(activeSessionId);
            if (!cancelled && timeline) {
              useActivityTimelineStore.getState().reset();
              useActivityTimelineStore.getState().hydrateTimeline(timeline);
            }
          } catch (e) {
            console.warn("[VoiceSessionStream] Failed to hydrate session timeline:", e);
          }
        }

        if (!cancelled) {
          handlersRef.current.onHydrated({ interactionMode, pipelineMode, cpuWarning, activeSessionId, dialogueHistory, turnIdCounter });
        }
      } catch (e) {
        if (!cancelled) {
          console.warn("[VoiceSessionStream] Failed to sync initial state:", e);
        }
      }
    };

    const id = setTimeout(() => {
      void hydrate();
    }, 0);
    return () => { cancelled = true; clearTimeout(id); };
  }, []);

  return {
    commitTurn,
    clearTranscript,
  };
}
