import { create } from "zustand";
import type { ArtifactDocument } from "@/services/eventsService";

interface SessionPanelUiState {
  expandedProjectIds: string[];
  /** Filename of the open artifact driving the two-column Home split; null closes the viewer. */
  activeArtifactFilename: string | null;
  /** Cached artifact body for the open viewer, loaded via `readArtifact`. */
  activeArtifact: ArtifactDocument | null;
  toggleProjectExpanded: (projectId: string) => void;
  openArtifact: (document: ArtifactDocument) => void;
  closeArtifact: () => void;
}

/**
 * UI state for the sessions panel. The panel unmounts on close (EdgePanel +
 * AnimatePresence), so this lives outside the component tree to survive
 * open/close cycles.
 */
export const useSessionPanelUiStore = create<SessionPanelUiState>((set) => ({
  expandedProjectIds: [],
  activeArtifactFilename: null,
  activeArtifact: null,
  toggleProjectExpanded: (projectId) =>
    set((s) => ({
      expandedProjectIds: s.expandedProjectIds.includes(projectId)
        ? s.expandedProjectIds.filter((id) => id !== projectId)
        : [...s.expandedProjectIds, projectId],
    })),
  openArtifact: (document) =>
    set({ activeArtifactFilename: document.summary.filename, activeArtifact: document }),
  closeArtifact: () => set({ activeArtifactFilename: null, activeArtifact: null }),
}));

/**
 * Scroll offset of the panel's scroll container. Plain mutable box (not
 * store state) so writing it never re-renders subscribers.
 */
export const sessionPanelScrollTop = { value: 0 };
