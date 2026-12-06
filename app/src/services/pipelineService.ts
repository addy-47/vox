import { invoke, invokeWithTimeout } from "./transport";
import { getRuntimeSnapshot } from "./monitoringService";
import {
  type ActivityCallSummary,
  type ActivityGroupSummary,
  type InteractionState,
  type InteractionOwner,
  type SessionArtifactSummary,
  type UserQuestionAnswer,
  VALID_INTERACTION_STATES,
} from "@/services/eventsService";
import type { SessionRow, TurnRow } from "./persistenceService";
import { useSessionStore } from "@/store/sessionStore";

// Canonical Rust `InteractionOwner` enum lives in eventsService.ts (core/state.rs).
export type { InteractionOwner };

/** Shared predicate: true when a pipeline event belongs to the dictation owner. */
export function isDictationOwner(owner?: InteractionOwner): boolean {
  return owner === "Dictation";
}

export type VoxIpcError = {
  readonly error_type: string;
  readonly message: string;
};

export function isVoxIpcError(err: unknown): err is VoxIpcError {
  return (
    typeof err === "object" &&
    err !== null &&
    "error_type" in err &&
    "message" in err
  );
}

export function isInvalidStateError(err: VoxIpcError): boolean {
  return err.error_type === "InvalidState";
}

export interface SessionOrchestrationResult {
  readonly success: boolean;
  readonly reason?: "invalid_state" | "timeout" | "error";
}


export interface ContinueSessionResult {
  session: SessionRow;
  turns: TurnRow[];
  /** Flat call list (D6-10 contract, always present). */
  activities: ActivityCallSummary[];
  /** Pre-grouped calls; absent on older payloads that only carry `activities`. */
  activityGroups?: ActivityGroupSummary[];
  artifacts: SessionArtifactSummary[];
}

// ── Engine Lifecycle ────────────────────────────────────────────────────────

export function stopEngine(): Promise<void> {
  return invoke("stop_engine");
}

export function launchEngine(): Promise<void> {
  return invoke("launch_engine");
}

// ── Session Lifecycle (ipc/pipeline.rs) ──────────────────────────────────────

export function startSession(sessionId?: number | null): Promise<void> {
  return invoke("start_session", { sessionId: sessionId ?? null });
}

export function endSession(force?: boolean): Promise<void> {
  return invoke("end_session", { force: force ?? false });
}

export function getActiveTasksCount(sessionId?: number | null): Promise<number> {
  return invoke("get_active_tasks_count", { sessionId: sessionId ?? null });
}

/** On-demand tail of a background task log (`get_task_log_tail`). */
export function getTaskLogTail(taskId: string, lines?: number): Promise<string> {
  return invoke("get_task_log_tail", { taskId, lines: lines ?? null });
}

/**
 * Submits the user's answers (or a skip) to a suspended `ask_user` call
 * (`submit_user_answer`, ipc/pipeline.rs).
 */
export function submitUserAnswer(
  sessionId: number,
  turnId: number,
  callId: string,
  answers: UserQuestionAnswer[],
  skipped: boolean,
): Promise<void> {
  return invoke("submit_user_answer", { sessionId, turnId, callId, answers, skipped });
}

export interface TaskRecordDto {
  taskId: string;
  sessionId: number;
  command: string;
  status: string;
  exitCode?: number | null;
  error?: string | null;
  logPath: string;
  startedAt: number;
  completedAt?: number | null;
  durationMs?: number | null;
}

export function stopTurn(): Promise<void> {
  return invoke("stop_turn");
}

export function pauseSession(): Promise<void> {
  return invoke("pause_session");
}

export function resumeSession(): Promise<void> {
  return invoke("resume_session");
}

export async function createSession(
  projectId?: string,
  notifyState?: (state: InteractionState) => void,
): Promise<SessionRow | null> {
  try {
    const snap = await getRuntimeSnapshot();
    if (snap && snap.pipeline_state !== "Idle") {
      if (notifyState) {
        await disengageSession(notifyState);
      } else {
        await endSession();
      }
    }
  } catch {
    // Best-effort cleanup prior to creating new session
  }
  return invoke("create_session", { projectId: projectId ?? null });
}

export async function continueSession(
  sessionId: number,
  notifyState?: (state: InteractionState) => void,
): Promise<ContinueSessionResult> {
  // 1. If currently active, cleanly end the old session immediately
  try {
    const snap = await getRuntimeSnapshot();
    if (snap && snap.pipeline_state !== "Idle") {
      await endSession();
      if (notifyState) {
        notifyState("Idle");
      }
    }
  } catch {
    // Best-effort cleanup prior to continuing session
  }

  // 2. Fetch session data & set conversation_id in backend (<5ms SQLite query)
  const result = await invoke<ContinueSessionResult>("continue_session", { sessionId });

  // 3. Auto-engage pipeline with the new sessionId in background so caller receives
  // historical turns immediately without waiting for CPAL audio engine boot polling.
  void (async () => {
    try {
      if (notifyState) {
        await engageSession(notifyState, 8000, sessionId);
      } else {
        await startSession(sessionId);
      }
    } catch (e) {
      console.warn("[continueSession] Background auto-engagement notice:", e);
    }
  })();

  return result;
}

// ── Orchestration Helpers ───────────────────────────────────────────────────

/**
 * Shared pipeline readiness poll. Single loop for every readiness check:
 * the main app's engage/disengage waits and the tray's engage-then-start path.
 * Polls `getRuntimeSnapshot` until `pipeline_state` matches `target` or the
 * deadline expires. Failures are best-effort — polling continues until timeout.
 */
export async function waitForPipelineState(
  target: InteractionState,
  options?: { timeoutMs?: number; intervalMs?: number },
): Promise<boolean> {
  const timeoutMs = options?.timeoutMs ?? 8000;
  const intervalMs = options?.intervalMs ?? 100;
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      const snap = await getRuntimeSnapshot();
      const state = snap?.pipeline_state as InteractionState | undefined;
      if (state === target) {
        return true;
      }
    } catch {
      // Best-effort; keep polling until deadline.
    }
    if (Date.now() >= deadline) return false;
    await new Promise((r) => setTimeout(r, intervalMs));
  }
}

export async function engageSession(
  notifyState: (state: InteractionState) => void,
  timeoutMs: number = 8000,
  sessionId?: number | null,
): Promise<SessionOrchestrationResult> {
  try {
    await invokeWithTimeout("start_session", { sessionId: sessionId ?? null }, timeoutMs);
  } catch (err: unknown) {
    if (isVoxIpcError(err) && isInvalidStateError(err)) {
      const synced = await resyncFromSnapshot();
      return { success: synced.success, reason: synced.success ? undefined : "invalid_state" };
    }
    const isTimeout = err instanceof Error && err.message.includes("timed out");
    await resyncFromSnapshot();
    return { success: false, reason: isTimeout ? "timeout" : "error" };
  }

  try {
    const reached = await waitForState("Ready", notifyState, timeoutMs);
    if (!reached) {
      const synced = await resyncFromSnapshot();
      return { success: synced.success, reason: synced.success ? undefined : "timeout" };
    }
    return { success: true };
  } catch {
    const synced = await resyncFromSnapshot();
    return { success: synced.success, reason: synced.success ? undefined : "timeout" };
  }
}

export async function disengageSession(
  notifyState: (state: InteractionState) => void,
  timeoutMs: number = 8000,
  force: boolean = false,
): Promise<SessionOrchestrationResult> {
  try {
    await invokeWithTimeout("end_session", { force }, timeoutMs);
  } catch (err: unknown) {
    if (isVoxIpcError(err) && isInvalidStateError(err)) {
      // A non-Idle snapshot means the backend refused the teardown, e.g. its
      // active-task guard rejected force=false. Do not report that as success.
      const synced = await resyncFromSnapshot("Idle");
      return { success: synced.success, reason: synced.success ? undefined : "invalid_state" };
    }
    const isTimeout = err instanceof Error && err.message.includes("timed out");
    await resyncFromSnapshot("Idle");
    return { success: false, reason: isTimeout ? "timeout" : "error" };
  }

  try {
    const reached = await waitForState("Idle", notifyState, timeoutMs);
    if (!reached) {
      const synced = await resyncFromSnapshot("Idle");
      return { success: synced.success, reason: synced.success ? undefined : "timeout" };
    }
    return { success: true };
  } catch {
    const synced = await resyncFromSnapshot("Idle");
    return { success: synced.success, reason: synced.success ? undefined : "timeout" };
  }
}

async function waitForState(
  target: InteractionState,
  notifyState: (state: InteractionState) => void,
  timeoutMs: number,
): Promise<boolean> {
  // Fast-path: the push event already reached the target state.
  if (useSessionStore.getState().interactionState === target) {
    return true;
  }

  // Only notify when the target is actually confirmed — never push stale
  // intermediate states back to the store.
  const reached = await waitForPipelineState(target, { timeoutMs });
  if (reached) {
    notifyState(target);
  }
  return reached;
}

async function resyncFromSnapshot(confirmedState?: InteractionState): Promise<{ success: boolean }> {
  try {
    const snap = await getRuntimeSnapshot();
    if (!snap?.pipeline_state || !VALID_INTERACTION_STATES.has(snap.pipeline_state as InteractionState)) {
      return { success: false };
    }
    return { success: confirmedState === undefined || snap.pipeline_state === confirmedState };
  } catch {
    return { success: false };
  }
}

// ── Input & Controls ────────────────────────────────────────────────────────

export function submitTextInput(query: string): Promise<void> {
  return invoke("submit_text_input", { query });
}

export function pttStart(): Promise<void> {
  return invoke("ptt_start");
}

export function pttStop(): Promise<void> {
  return invoke("ptt_stop");
}

export function pttCancel(): Promise<void> {
  return invoke("ptt_cancel");
}

export function setPlaybackMuted(muted: boolean): Promise<void> {
  return invoke("set_playback_muted", { muted });
}

export function setMicMuted(muted: boolean): Promise<void> {
  return invoke("set_mic_muted", { muted });
}

export function setSessionPrivateMode(enabled: boolean): Promise<void> {
  return invoke("set_session_private_mode", { enabled });
}
