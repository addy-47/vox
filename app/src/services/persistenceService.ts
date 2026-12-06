import { invoke } from "./transport";
import { SESSION_COPY } from "@/data/sessionCopy";
import type { SessionTimelineResult } from "./eventsService";

/**
 * Mirror of `SessionRow` (persistence/sessions.rs).
 * v2 schema: replaces legacy `started_at`/`ended_at`/`last_activity` with
 * `project_id`, `is_pinned`, `deleted_at`, and `updated_at`.
 */
export interface SessionRow {
  id: number;
  project_id: string;
  title: string | null;
  is_pinned: boolean;
  deleted_at: number | null;
  created_at: number;
  updated_at: number;
  turn_count: number;
  first_message: string | null;
  uncompacted_turns: number;
}

/**
 * Mirror of `TurnRow` (persistence/sessions.rs).
 * v2 schema: removes latency columns (`stt_latency_ms`, `ttft_ms`).
 */
export interface TurnRow {
  id: number;
  session_id: number;
  turn_id: number;
  user_text: string;
  assistant_text: string;
  created_at: number;
}

/** Result payload returned by `continue_session` (ipc/pipeline.rs). */
export type { ContinueSessionResult } from "./pipelineService";

/** Optional fields for `update_session`. All are nullable to support partial updates. */
export interface SessionUpdate {
  title?: string | null;
  isPinned?: boolean | null;
  projectId?: string | null;
}

/**
 * Mirror of `HistorySearchHit` (persistence/sessions.rs).
 */
export interface HistorySearchHit {
  session: SessionRow;
  match_type: "title" | "turn" | "first_message";
  matched_snippet?: string;
  matched_role?: "user" | "assistant";
  turn_index?: number;
}

/**
 * Searches conversation sessions and turns directly via Turso SQL index.
 */
export function searchHistory(
  query: string,
  projectId?: string | null,
  limit?: number
): Promise<HistorySearchHit[]> {
  return invoke("search_history", {
    query,
    projectId: projectId ?? null,
    limit: limit ?? 20,
  });
}

/** Ephemeral in-memory transcript history (tray buffer). */
export function getTranscriptHistory(): Promise<string[]> {
  return invoke("get_transcript_history");
}

// Lifecycle functions moved to pipelineService to match ipc/pipeline.rs domain
export { createSession, continueSession } from "./pipelineService";

const sessionsInFlight = new Map<string, Promise<SessionRow[]>>();
let cachedSessions: SessionRow[] | null = null;

/** Returns active sessions synchronously if already cached in memory. */
export function getCachedSessions(): SessionRow[] | null {
  return cachedSessions;
}

function fetchSessionsFromBackend(projectId?: string): Promise<SessionRow[]> {
  const key = projectId ?? "__all__";
  const existing = sessionsInFlight.get(key);
  if (existing) {
    return existing;
  }
  const promise = invoke<SessionRow[]>("get_sessions", { projectId: projectId ?? null })
    .then((data) => {
      if (!projectId) {
        cachedSessions = data;
      }
      return data;
    })
    .finally(() => {
      sessionsInFlight.delete(key);
    });
  sessionsInFlight.set(key, promise);
  return promise;
}

/**
 * Stale-while-revalidate read: a warm cache is served synchronously so route
 * remounts paint with zero IPC latency, while a deduped background revalidate
 * refreshes the cache for the next read. Invalidation paths (`sessions_changed`
 * handlers, local mutations) MUST use `refreshSessions` — routing them through
 * this stale read would serve pre-mutation data.
 */
export function getSessions(projectId?: string): Promise<SessionRow[]> {
  if (!projectId && cachedSessions) {
    void fetchSessionsFromBackend(projectId).catch(() => {});
    return Promise.resolve(cachedSessions);
  }
  return fetchSessionsFromBackend(projectId);
}

/**
 * Forced session-list read for invalidation paths. Always hits the backend
 * (deduped against concurrent in-flight calls) and updates the shared cache.
 */
export function refreshSessions(projectId?: string): Promise<SessionRow[]> {
  return fetchSessionsFromBackend(projectId);
}

const turnsInFlight = new Map<number, Promise<TurnRow[]>>();
const turnsCache = new Map<number, TurnRow[]>();
const MAX_TURNS_CACHE = 20;

/** Number of sessions currently pinned in the turns cache. */
export function getTurnsCacheSize(): number {
  return turnsCache.size;
};

/** Returns all turns for a session, oldest first, backed by an in-memory session cache. */
export function getTurns(sessionId: number): Promise<TurnRow[]> {
  const cached = turnsCache.get(sessionId);
  if (cached) {
    return Promise.resolve(cached);
  }
  const existing = turnsInFlight.get(sessionId);
  if (existing) {
    return existing;
  }
  const promise = invoke<TurnRow[]>("get_turns", { sessionId })
    .then((turns) => {
      turnsCache.set(sessionId, turns);
      while (turnsCache.size > MAX_TURNS_CACHE) {
        const oldest = turnsCache.keys().next();
        if (oldest.done) break;
        turnsCache.delete(oldest.value);
      }
      return turns;
    })
    .finally(() => {
      turnsInFlight.delete(sessionId);
    });
  turnsInFlight.set(sessionId, promise);
  return promise;
}

/**
 * Read-only activity and artifact history for a session
 * (`get_session_timeline`, ipc/pipeline.rs). Used by History details and boot
 * refresh where `continue_session` cannot run because it engages audio.
 */
export function getSessionTimeline(sessionId: number): Promise<SessionTimelineResult> {
  return invoke("get_session_timeline", { sessionId });
}

/**
 * Applies partial metadata updates to a session.
 * Emits `SessionsChanged` on success.
 */
export function updateSession(sessionId: number, updates: SessionUpdate): Promise<void> {
  cachedSessions = null;
  return invoke("update_session", {
    sessionId,
    title: updates.title ?? null,
    isPinned: updates.isPinned ?? null,
    projectId: updates.projectId ?? null,
  });
}

/**
 * Deletes a session. `hard = true` permanently purges with CASCADE; default is soft delete.
 * Emits `SessionsChanged` on success.
 */
export function deleteSession(sessionId: number, hard = false): Promise<void> {
  cachedSessions = null;
  turnsCache.delete(sessionId);
  return invoke("delete_session", { sessionId, hard });
}

export interface CompactionIpcResult {
  session_id: number;
  status: "compacted" | "no_op" | "failed";
  facts_enqueued: number;
  error?: string | null;
}

/**
 * Triggers manual compaction for a session.
 * Directly awaits backend compaction execution and returns the final status.
 */
export function compactSession(sessionId: number): Promise<CompactionIpcResult> {
  return invoke("compact_session", { sessionId });
}

// ─── Presentation Utilities ──────────────────────────────────────────────────

/**
 * Display title for a session list entry: generated title once available,
 * first persisted user message as interim context, otherwise neutral placeholder.
 */
export function resolveSessionTitle(session: SessionRow): string {
  const generated = session.title?.trim();
  if (generated) return generated;
  const first = session.first_message?.trim();
  if (first) return first;
  return SESSION_COPY.untitledSession;
}

/** Timestamp driving newest-first ordering: `updated_at` reflects the last persisted turn only (metadata edits never bump it). */
export function sessionLastActivity(session: SessionRow): number {
  return session.updated_at;
}

/** Sorts sessions pinned-first then newest by `updated_at` without mutating the input. */
export function sortSessionsNewestFirst(sessions: SessionRow[] | null | undefined): SessionRow[] {
  if (!Array.isArray(sessions)) return [];
  return [...sessions].sort((a, b) => {
    if (a.is_pinned !== b.is_pinned) return a.is_pinned ? -1 : 1;
    return sessionLastActivity(b) - sessionLastActivity(a);
  });
}

export { formatSessionRecency, formatDateShort, formatDateTime } from "@/shared/lib/dateTime";
