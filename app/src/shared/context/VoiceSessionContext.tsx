import { createContext, useContext, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { useSessionStore, type DialogueTurn } from "@/store/sessionStore";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import { listSessionArtifacts } from "@/services/artifactService";
import { useVoiceSessionStream } from "@/shared/hooks/useVoiceSessionStream";
import {
  engageSession,
  disengageSession,
  getActiveTasksCount,
  pauseSession,
  resumeSession,
  pttStart,
  pttStop,
  pttCancel,
  submitTextInput,
  setPlaybackMuted,
  setMicMuted,
  setSessionPrivateMode,
  continueSession as continueSessionIpc,
  createSession as createSessionIpc,
  stopEngine,
} from "@/services/pipelineService";
import { ConfirmModal } from "@/shared/ui/ConfirmModal";
import { getRuntimeSnapshot } from "@/services/monitoringService";
import { getSettings, updateSetting } from "@/services/settingsService";
import { useSettingsStore } from "@/store/settingsStore";
import { SESSION_COPY } from "@/data/sessionCopy";
import type { InteractionState, StateChangedPayload, TurnMetricsPayload } from "@/services/eventsService";
import { type InteractionModeUpper, normalizeToInteractionModeUpper } from "@/shared/lib/interactionMode";

export type InteractionMode = InteractionModeUpper;
export type { DialogueTurn };

export interface VoiceSessionContextValue {
  interactionState: InteractionState;
  interactionMode: InteractionMode;
  pipelineMode: "modular" | "realtime";
  isEngaged: boolean;
  isSleeping: boolean;
  isPaused: boolean;
  isThinking: boolean;
  isLaunching: boolean;
  transcript: string;
  assistantText: string;
  cpuWarning: { governor: string } | null;
  isTemporarySession: boolean;
  isTextModeOpen: boolean;
  isPlaybackMuted: boolean;
  isMicMuted: boolean;
  dialogueHistory: DialogueTurn[];
  activeSessionId: number | null;
  isRestoring: boolean;
  restoringSessionId: number | null;
  restoreError: string | null;
  restoreSignal: number;
  sessionListVersion: number;
  pttStatus: "IDLE" | "RECORDING" | "PROCESSING";
  engage: () => Promise<void>;
  cancelLaunch: () => Promise<void>;
  disengage: () => Promise<void>;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  handlePttStart: () => Promise<void>;
  handlePttStop: () => Promise<void>;
  handlePttCancel: () => Promise<void>;
  togglePtt: () => Promise<void>;
  submitText: (text: string) => Promise<void>;
  toggleTemporarySession: () => Promise<void>;
  setTextModeOpen: (open: boolean) => void;
  togglePlaybackMute: () => Promise<void>;
  toggleMicMute: () => Promise<void>;
  selectSession: (sessionId: number) => Promise<void>;
  startNewConversation: (projectId?: string) => Promise<void>;
  dismissRestoreError: () => void;
  handleEngage: () => Promise<void>;
  handleEnd: () => Promise<void>;
  handlePause: () => Promise<void>;
  handleResume: () => Promise<void>;
}

export interface VoiceSessionActionsContextValue {
  engage: () => Promise<void>;
  cancelLaunch: () => Promise<void>;
  disengage: () => Promise<void>;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  handlePttStart: () => Promise<void>;
  handlePttStop: () => Promise<void>;
  handlePttCancel: () => Promise<void>;
  togglePtt: () => Promise<void>;
  submitText: (text: string) => Promise<void>;
  toggleTemporarySession: () => Promise<void>;
  setTextModeOpen: (open: boolean) => void;
  togglePlaybackMute: () => Promise<void>;
  toggleMicMute: () => Promise<void>;
  selectSession: (sessionId: number) => Promise<void>;
  startNewConversation: (projectId?: string) => Promise<void>;
  dismissRestoreError: () => void;
  handleEngage: () => Promise<void>;
  handleEnd: () => Promise<void>;
  handlePause: () => Promise<void>;
  handleResume: () => Promise<void>;
}

const VoiceSessionContext = createContext<VoiceSessionContextValue | null>(null);
const VoiceSessionActionsContext = createContext<VoiceSessionActionsContextValue | null>(null);

function storeApi() {
  return useSessionStore.getState();
}

/**
 * Moves step groups from the live timeline onto their owning turn records.
 * The store stays the single source: groups are read from it and pruned once
 * attached, so the live timeline never grows without bound.
 */
function distributeTimelineGroups(turnIds: Set<number>): void {
  const timeline = useActivityTimelineStore.getState();
  const groupTurnIds = new Set(timeline.stepGroups.map((group) => group.turnId));
  for (const turnId of groupTurnIds) {
    if (!turnIds.has(turnId)) continue;
    const groups = timeline.getTurnGroups(turnId);
    if (groups.length === 0) continue;
    useSessionStore.getState().attachTurnGroups(turnId, groups);
    timeline.pruneTurn(turnId);
  }
}

export const VoiceSessionProvider: React.FC<{ children: ReactNode }> = ({ children }) => {
  const interactionState = useSessionStore((s) => s.interactionState);
  const interactionMode = useSessionStore((s) => s.interactionMode);
  const pipelineMode = useSessionStore((s) => s.pipelineMode);
  const isLaunching = useSessionStore((s) => s.isLaunching);
  const cpuWarning = useSessionStore((s) => s.cpuWarning);
  const isPrivateModeSetting = useSettingsStore((s) => s.settings?.memory?.private_mode ?? false);
  const sessionIsTemporary = useSessionStore((s) => s.isTemporarySession);
  const isTemporarySession = isPrivateModeSetting || sessionIsTemporary;
  const isTextModeOpen = useSessionStore((s) => s.isTextModeOpen);
  const isPlaybackMuted = useSessionStore((s) => s.isPlaybackMuted);
  const isMicMuted = useSessionStore((s) => s.isMicMuted);
  const dialogueHistory = useSessionStore((s) => s.dialogueHistory);
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const isRestoring = useSessionStore((s) => s.isRestoring);
  const restoringSessionId = useSessionStore((s) => s.restoringSessionId);
  const restoreError = useSessionStore((s) => s.restoreError);
  const restoreSignal = useSessionStore((s) => s.restoreSignal);
  const sessionListVersion = useSessionStore((s) => s.sessionListVersion);

  const handleTurnComplete = useCallback((turn: DialogueTurn) => {
    const api = storeApi();
    const current = api.dialogueHistory;
    const groups = useActivityTimelineStore.getState().getTurnGroups(turn.id);
    if (!current.some((t) => t.id === turn.id)) {
      // One store update: append the turn already carrying its groups.
      api.setDialogueHistory([
        ...current,
        groups.length > 0 ? { ...turn, activities: groups } : turn,
      ]);
      api.setTurnIdCounter(Math.max(api.turnIdCounter, turn.id));
    }
    if (groups.length > 0) {
      useActivityTimelineStore.getState().pruneTurn(turn.id);
    }
  }, []);

  // commitTurn/clearTranscript are produced by useVoiceSessionStream below, while
  // onStateChanged (passed into that same hook) must dispatch them on Ready/Idle.
  // Ref indirection resolves the cycle; the hook reads handlers at event time,
  // and the refs are wired in an effect that runs before any IPC event can arrive.
  const commitTurnRef = useRef<() => void>(() => {});
  const clearTranscriptRef = useRef<() => void>(() => {});
  const isDisengagingRef = useRef(false);
  const [confirmDisengageOpen, setConfirmDisengageOpen] = useState(false);
  const [pendingTasksCount, setPendingTasksCount] = useState(0);

  const isEngaged = interactionState !== "Idle";
  const isSleeping = interactionState === "Sleeping";
  const isPaused = interactionState === "Paused";
  const isThinking = interactionState === "Thinking";
  const pttStatus: "IDLE" | "RECORDING" | "PROCESSING" =
    interactionMode === "PTT" && isEngaged
      ? interactionState === "Listening"
        ? "RECORDING"
        : interactionState === "Thinking"
          ? "PROCESSING"
          : "IDLE"
      : "IDLE";

  const handleStateChanged = useCallback(
    (payload: StateChangedPayload) => {
      storeApi().setInteractionState(payload.state as InteractionState);
      storeApi().setActiveActivity(payload.activity ?? null);
      const next = payload.state as InteractionState;
      // An engage failure is stale the moment the pipeline leaves Idle —
      // otherwise the banner outlives the condition it reports.
      if (next !== "Idle" && next !== "Error") {
        storeApi().setSessionError(null);
      }
      if (next === "Ready") {
        commitTurnRef.current();
        if (!isDisengagingRef.current && !storeApi().activeSessionId) {
          void getRuntimeSnapshot().then((snapshot) => {
            if (!isDisengagingRef.current && snapshot && snapshot.conversation_id > 0) {
              storeApi().setActiveSessionId(snapshot.conversation_id);
            }
          }).catch(() => {});
        }
      } else if (next === "Idle") {
        clearTranscriptRef.current();
        useActivityTimelineStore.getState().reset();
        storeApi().setLatestTurnMetrics(null);
      }
    },
    [],
  );

  const handleSettingsUpdated = useCallback(() => {
    void (async () => {
      try {
        const res = await getSettings();
        const mode = res.settings?.interaction?.mode;
        const pmode = res.settings?.interaction?.pipeline_mode;
        if (mode) {
          storeApi().setInteractionMode(normalizeToInteractionModeUpper(mode));
        }
        if (pmode) {
          storeApi().setPipelineMode(pmode.toLowerCase() as "modular" | "realtime");
        }
      } catch {
        // Best-effort; settings sync must never break the session.
      }
    })();
  }, []);

  const handleHydrated = useCallback(
    (result: {
      interactionMode: string | null;
      pipelineMode: "modular" | "realtime" | null;
      cpuWarning: { governor: string } | null;
      activeSessionId: number | null;
      dialogueHistory: DialogueTurn[];
      turnIdCounter: number;
    }) => {
      const api = storeApi();
      if (result.interactionMode) {
        api.setInteractionMode(normalizeToInteractionModeUpper(result.interactionMode));
      }
      if (result.pipelineMode) {
        api.setPipelineMode(result.pipelineMode);
      }
      api.setCpuWarning(result.cpuWarning);
      api.setActiveSessionId(result.activeSessionId);
      if (result.dialogueHistory.length > 0) {
        api.setDialogueHistory(result.dialogueHistory);
        api.setTurnIdCounter(result.turnIdCounter);
        distributeTimelineGroups(new Set(result.dialogueHistory.map((turn) => turn.id)));
      }
    },
    [],
  );

  const handleTurnMetrics = useCallback((payload: TurnMetricsPayload) => {
    storeApi().setLatestTurnMetrics(payload);
  }, []);

  const { commitTurn, clearTranscript } = useVoiceSessionStream({
    onStateChanged: handleStateChanged,
    onSettingsUpdated: handleSettingsUpdated,
    onTurnMetrics: handleTurnMetrics,
    onTurnComplete: handleTurnComplete,
    onHydrated: handleHydrated,
  });

  // Wire the stream functions into the refs consumed by handleStateChanged.
  useEffect(() => {
    commitTurnRef.current = commitTurn;
    clearTranscriptRef.current = clearTranscript;
  }, [commitTurn, clearTranscript]);

  const engage = useCallback(async () => {
    clearTranscript();
    const api = storeApi();
    api.setIsLaunching(true);
    api.setSessionError(null);
    api.setTranscript("");
    try {
      const targetSessionId = storeApi().activeSessionId;
      const result = await engageSession(
        (state) => storeApi().setInteractionState(state),
        8000,
        targetSessionId,
      );
      if (!result.success) {
        api.setSessionError(
          result.reason === "timeout"
            ? "Session start timed out. State resynced from snapshot."
            : "Could not start session.",
        );
      } else {
        try {
          const snapshot = await getRuntimeSnapshot();
          if (snapshot && snapshot.conversation_id > 0) {
            api.setActiveSessionId(snapshot.conversation_id);
          }
        } catch {
          // best-effort snapshot sync
        }
      }
    } catch {
      storeApi().setSessionError("Could not start session.");
    } finally {
      storeApi().setIsLaunching(false);
    }
  }, [clearTranscript]);

  const cancelLaunch = useCallback(async () => {
    storeApi().setIsLaunching(false);
    try {
      await stopEngine();
    } catch {
      // Best-effort engine stop
    }
  }, []);

  const requestDisengageConfirm = useCallback(async (knownCount?: number) => {
    let count = knownCount ?? 0;
    if (count === 0) {
      try {
        count = await getActiveTasksCount();
      } catch (err: unknown) {
        console.debug("[VoiceSession] Active-task count unavailable; requiring force confirmation.", err);
      }
    }
    setPendingTasksCount(Math.max(count, 1));
    setConfirmDisengageOpen(true);
  }, []);

  const executeDisengage = useCallback(
    async (force = false) => {
      isDisengagingRef.current = true;
      storeApi().setIsLaunching(true);
      try {
        const result = await disengageSession(
          (state) => storeApi().setInteractionState(state),
          8000,
          force,
        );
        if (result.success) {
          clearTranscript();
          useActivityTimelineStore.getState().reset();
          const api = storeApi();
          api.setTranscript("");
          api.setAssistantText("");
          api.setDialogueHistory([]);
          api.setActiveSessionId(null);
          api.setActiveSessionLabel({ sessionTitle: null, projectName: null });
          api.setTurnIdCounter(0);
          api.setLatestTurnMetrics(null);
          api.bumpSessionListVersion();
          return;
        }
        if (result.reason === "invalid_state" && !force) {
          await requestDisengageConfirm();
          return;
        }
        console.warn("[VoiceSession] Disengage was not confirmed; local session state preserved.", result.reason);
      } finally {
        storeApi().setIsLaunching(false);
        isDisengagingRef.current = false;
      }
    },
    [clearTranscript, requestDisengageConfirm],
  );

  const disengage = useCallback(async () => {
    try {
      const count = await getActiveTasksCount();
      if (count > 0) {
        await requestDisengageConfirm(count);
        return;
      }
    } catch (err: unknown) {
      console.debug("[VoiceSession] Active-task pre-check unavailable; attempting disengage.", err);
    }
    await executeDisengage(false);
  }, [executeDisengage, requestDisengageConfirm]);

  const pause = useCallback(async () => {
    const current = storeApi().interactionState;
    if (current === "Idle" || current === "Paused" || current === "Sleeping" || current === "Error") return;
    try {
      await pauseSession();
    } catch {
      // State converges via state_changed or snapshot reconcile.
    }
  }, []);

  const resume = useCallback(async () => {
    const current = storeApi().interactionState;
    if (current !== "Paused" && current !== "Sleeping" && current !== "Error") return;
    try {
      await resumeSession();
    } catch {
      // State converges via state_changed or snapshot reconcile.
    }
  }, []);

  const handlePttStart = useCallback(async () => {
    const s = storeApi();
    if (s.interactionState === "Idle" || s.interactionState === "Paused" || s.interactionState === "Sleeping" || s.interactionState === "Error") return;
    try {
      await pttStart();
    } catch {
      // No-op; PTT is best-effort per press.
    }
  }, []);

  const handlePttStop = useCallback(async () => {
    const s = storeApi();
    if (s.interactionState === "Idle" || s.interactionState === "Paused" || s.interactionState === "Sleeping" || s.interactionState === "Error") return;
    try {
      await pttStop();
    } catch {
      // No-op; PTT is best-effort per press.
    }
  }, []);

  const handlePttCancel = useCallback(async () => {
    if (storeApi().interactionState === "Idle") return;
    try {
      await pttCancel();
    } catch {
      // No-op.
    }
  }, []);

  const togglePtt = useCallback(async () => {
    if (!isEngaged || isPaused) return;
    if (pttStatus === "IDLE") {
      await handlePttStart();
    } else {
      await handlePttStop();
    }
  }, [isEngaged, isPaused, pttStatus, handlePttStart, handlePttStop]);

  const submitText = useCallback(
    async (text: string) => {
      const trimmed = text.trim();
      if (!trimmed) return;
      try {
        if (storeApi().interactionState === "Idle") {
          await engage();
        }
        await submitTextInput(trimmed);
      } catch {
        // Defensive re-engagement: if backend was unexpectedly idle, re-engage and retry once
        try {
          await engage();
          await submitTextInput(trimmed);
        } catch (retryErr: unknown) {
          console.error("submitText failed after re-engagement retry:", retryErr);
        }
      }
    },
    [engage],
  );

  const toggleTemporarySession = useCallback(async () => {
    const current = useSettingsStore.getState().settings?.memory?.private_mode ?? storeApi().isTemporarySession;
    const next = !current;
    storeApi().setIsTemporarySession(next);
    try {
      await updateSetting("memory", "private_mode", next);
      await useSettingsStore.getState().loadSettings();
      await setSessionPrivateMode(next);
    } catch {
      // Best-effort IPC notification
    }
  }, []);

  const setTextModeOpen = useCallback((open: boolean) => {
    storeApi().setIsTextModeOpen(open);
  }, []);

  const togglePlaybackMute = useCallback(async () => {
    const next = !storeApi().isPlaybackMuted;
    storeApi().setIsPlaybackMuted(next);
    try {
      await setPlaybackMuted(next);
    } catch {
      storeApi().setIsPlaybackMuted(!next);
    }
  }, []);

  const toggleMicMute = useCallback(async () => {
    const next = !storeApi().isMicMuted;
    storeApi().setIsMicMuted(next);
    try {
      await setMicMuted(next);
    } catch {
      storeApi().setIsMicMuted(!next);
    }
  }, []);

  const selectSession = useCallback(async (sessionId: number) => {
    isDisengagingRef.current = false;
    const s = storeApi();
    // Scenario 1: User clicks the currently active session -> no-op
    if (sessionId === s.activeSessionId || s.isRestoring) return;
    clearTranscript();
    useActivityTimelineStore.getState().reset();
    const api = storeApi();
    api.setActiveSessionId(sessionId);
    api.setIsRestoring(true);
    api.setRestoringSessionId(sessionId);
    api.setRestoreSignal(api.restoreSignal + 1);
    api.setDialogueHistory([]);

    const restoreStartTime = performance.now();
    console.info(`[trace-restore] selectSession start sessionId=${sessionId} at ${restoreStartTime.toFixed(1)}ms`);

    try {
      // Scenarios 2 & 3: continueSessionIpc handles clean disengagement (if active),
      // database continuation retrieval, and auto-engagement into Ready state
      const result = await continueSessionIpc(sessionId, () => {});
      const ipcElapsed = performance.now() - restoreStartTime;
      console.info(`[trace-restore] IPC fetched turns=${result.turns.length} in ${ipcElapsed.toFixed(1)}ms`);

      // continue_session returns the full timeline in one round trip. If it
      // carries no artifacts, fall back to the dedicated list so artifacts
      // written outside the last persisted turn still surface.
      const artifacts = result.artifacts.length
        ? result.artifacts
        : await listSessionArtifacts(sessionId).catch((e: unknown) => {
            console.warn("[VoiceSession] Artifact list fallback failed:", e);
            return [];
          });
      useActivityTimelineStore.getState().hydrateSession({ ...result, artifacts });

      // Data path commits immediately; the ambient RestorePulse ripple plays
      // independently (driven by isRestoring/restoreSignal) and never blocks it.
      const history: DialogueTurn[] = result.turns.map((t) => ({
        user: t.user_text,
        assistant: t.assistant_text,
        id: t.turn_id,
      }));

      const curApi = storeApi();
      curApi.setDialogueHistory(history);
      curApi.setTurnIdCounter(history.reduce((max, h) => Math.max(max, h.id), 0));
      distributeTimelineGroups(new Set(history.map((h) => h.id)));
      curApi.setActiveSessionId(sessionId);
      curApi.setInteractionState("Ready");
      curApi.bumpSessionListVersion();
    } catch (err: unknown) {
      console.error(`[trace-restore] Error restoring session ${sessionId}:`, err);
      storeApi().setRestoreError(err instanceof Error ? err.message : SESSION_COPY.restoreFailedFallback);
    } finally {
      storeApi().setIsRestoring(false);
      storeApi().setRestoringSessionId(null);
    }
  }, [clearTranscript]);

  const startNewConversation = useCallback(async (projectId?: string) => {
    isDisengagingRef.current = false;
    if (storeApi().isRestoring) return;
    clearTranscript();
    useActivityTimelineStore.getState().reset();
    const api = storeApi();
    api.setTranscript("");
    api.setAssistantText("");
    api.setDialogueHistory([]);
    api.setTurnIdCounter(0);
    api.setActiveSessionId(null);
    api.setActiveSessionLabel({ sessionTitle: null, projectName: null });
    api.setRestoreError(null);
    try {
      await createSessionIpc(projectId, (state) => storeApi().setInteractionState(state));
    } catch (err: unknown) {
      storeApi().setRestoreError(err instanceof Error ? err.message : SESSION_COPY.restoreFailedFallback);
    }
    storeApi().bumpSessionListVersion();
  }, [clearTranscript]);

  const dismissRestoreError = useCallback(() => {
    storeApi().setRestoreError(null);
  }, []);

  const value = useMemo<VoiceSessionContextValue>(
    () => ({
      interactionState,
      interactionMode,
      pipelineMode,
      isEngaged,
      isSleeping,
      isPaused,
      isThinking,
      isLaunching,
      transcript: "",
      assistantText: "",
      cpuWarning,
      isTemporarySession,
      isTextModeOpen,
      isPlaybackMuted,
      isMicMuted,
      dialogueHistory,
      activeSessionId,
      isRestoring,
      restoringSessionId,
      restoreError,
      restoreSignal,
      sessionListVersion,
      pttStatus,
      engage,
      cancelLaunch,
      disengage,
      pause,
      resume,
      handlePttStart,
      handlePttStop,
      handlePttCancel,
      togglePtt,
      submitText,
      toggleTemporarySession,
      setTextModeOpen,
      togglePlaybackMute,
      toggleMicMute,
      selectSession,
      startNewConversation,
      dismissRestoreError,
      handleEngage: engage,
      handleEnd: disengage,
      handlePause: pause,
      handleResume: resume,
    }),
    [
      interactionState,
      interactionMode,
      pipelineMode,
      isEngaged,
      isSleeping,
      isPaused,
      isThinking,
      isLaunching,
      cpuWarning,
      isTemporarySession,
      isTextModeOpen,
      isPlaybackMuted,
      isMicMuted,
      dialogueHistory,
      activeSessionId,
      isRestoring,
      restoringSessionId,
      restoreError,
      restoreSignal,
      sessionListVersion,
      pttStatus,
      engage,
      cancelLaunch,
      disengage,
      pause,
      resume,
      handlePttStart,
      handlePttStop,
      handlePttCancel,
      togglePtt,
      submitText,
      toggleTemporarySession,
      setTextModeOpen,
      togglePlaybackMute,
      toggleMicMute,
      selectSession,
      startNewConversation,
      dismissRestoreError,
    ],
  );

  const actionsValue = useMemo<VoiceSessionActionsContextValue>(
    () => ({
      engage,
      cancelLaunch,
      disengage,
      pause,
      resume,
      handlePttStart,
      handlePttStop,
      handlePttCancel,
      togglePtt,
      submitText,
      toggleTemporarySession,
      setTextModeOpen,
      togglePlaybackMute,
      toggleMicMute,
      selectSession,
      startNewConversation,
      dismissRestoreError,
      handleEngage: engage,
      handleEnd: disengage,
      handlePause: pause,
      handleResume: resume,
    }),
    [
      engage,
      cancelLaunch,
      disengage,
      pause,
      resume,
      handlePttStart,
      handlePttStop,
      handlePttCancel,
      togglePtt,
      submitText,
      toggleTemporarySession,
      setTextModeOpen,
      togglePlaybackMute,
      toggleMicMute,
      selectSession,
      startNewConversation,
      dismissRestoreError,
    ],
  );

  return (
    <VoiceSessionActionsContext.Provider value={actionsValue}>
      <VoiceSessionContext.Provider value={value}>
        {children}
        <ConfirmModal
          open={confirmDisengageOpen}
          title="Disengage Session?"
          description={`You have ${pendingTasksCount} background process${pendingTasksCount === 1 ? "" : "es"} running. Disengaging will terminate them.`}
          confirmLabel="Terminate & Disengage"
          cancelLabel="Keep Running"
          isDestructive={true}
          onConfirm={async () => {
            setConfirmDisengageOpen(false);
            await executeDisengage(true);
          }}
          onCancel={() => {
            setConfirmDisengageOpen(false);
          }}
        />
      </VoiceSessionContext.Provider>
    </VoiceSessionActionsContext.Provider>
  );
};

export function useVoiceSession(): VoiceSessionContextValue {
  const ctx = useContext(VoiceSessionContext);
  if (!ctx) throw new Error("useVoiceSession must be used within VoiceSessionProvider");
  return ctx;
}

export function useVoiceSessionActions(): VoiceSessionActionsContextValue {
  const ctx = useContext(VoiceSessionActionsContext);
  if (!ctx) throw new Error("useVoiceSessionActions must be used within VoiceSessionProvider");
  return ctx;
}
