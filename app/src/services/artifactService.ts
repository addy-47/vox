import { invoke } from "./transport";
import type { ArtifactDocument, SessionArtifactSummary } from "./eventsService";

/**
 * Loads a durable artifact with its full Markdown body on demand
 * (`read_artifact`, ipc/persistence.rs). `filename` is the bare `*.md`
 * name inside `brain/artifacts/<sessionId>/`.
 */
export function readArtifact(sessionId: number, filename: string): Promise<ArtifactDocument> {
  return invoke("read_artifact", { sessionId, filename });
}

/**
 * Lists the durable artifacts belonging to a session
 * (`list_session_artifacts`, ipc/persistence.rs).
 */
export function listSessionArtifacts(sessionId: number): Promise<SessionArtifactSummary[]> {
  return invoke("list_session_artifacts", { sessionId });
}
