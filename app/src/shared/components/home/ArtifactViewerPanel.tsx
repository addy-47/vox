import { memo, useRef } from "react";
import { motion } from "framer-motion";
import { Copy, X } from "lucide-react";
import { Drawer } from "@/shared/ui/Drawer";
import { Markdown } from "@/shared/ui/Markdown";
import { SmoothScrollArea } from "@/shared/ui/SmoothScrollArea";
import { useOverlay } from "@/shared/hooks/useOverlay";
import { useSessionPanelUiStore } from "@/store/sessionPanelUiStore";
import { ARTIFACT_COPY } from "@/data/homeCopy";
import type { ArtifactDocument } from "@/services/eventsService";

function CopyArtifactButton({ document }: { document: ArtifactDocument }) {
  const handleCopy = () => {
    const clipboard = navigator.clipboard as Clipboard | undefined;
    if (!clipboard) return;
    clipboard.writeText(document.content).catch((e) => {
      console.warn("[ArtifactViewer] Clipboard write failed:", e);
    });
  };

  return (
    <button
      type="button"
      onClick={handleCopy}
      aria-label={ARTIFACT_COPY.copy}
      className="flex h-7 w-7 items-center justify-center rounded-full text-[rgb(var(--foreground-muted))] transition-colors hover:bg-[rgba(var(--foreground),0.06)] hover:text-[rgb(var(--foreground))] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]"
    >
      <Copy size={14} />
    </button>
  );
}

/**
 * Right-hand artifact viewer for the desktop two-column split. Opens whenever
 * an artifact document is loaded and dismisses via the global overlay stack.
 */
export const ArtifactViewerPanel = memo(() => {
  const artifact = useSessionPanelUiStore((s) => s.activeArtifact);
  const closeArtifact = useSessionPanelUiStore((s) => s.closeArtifact);
  const panelRef = useRef<HTMLElement>(null);

  useOverlay({ onClose: closeArtifact, active: artifact !== null, ref: panelRef });

  if (!artifact) return null;

  return (
    <motion.aside
      ref={panelRef}
      data-testid="artifact-viewer-panel"
      initial={{ x: 48, opacity: 0 }}
      animate={{ x: 0, opacity: 1 }}
      transition={{ duration: 0.38, ease: [0.16, 1, 0.3, 1] }}
      className="flex h-full w-[48vw] min-w-[400px] max-w-[740px] shrink-0 flex-col border-l border-[rgba(var(--border),0.08)] bg-[rgb(var(--card))]/85 backdrop-blur-md"
    >
      <header className="flex shrink-0 items-center justify-between gap-3 border-b border-[rgba(var(--border),0.08)] px-5 py-3">
        <h2 className="min-w-0 truncate font-mono text-[13px] font-bold text-[rgb(var(--foreground))]">
          {`# ${artifact.summary.title}`}
        </h2>
        <div className="flex shrink-0 items-center gap-1.5">
          <CopyArtifactButton document={artifact} />
          <button
            type="button"
            onClick={closeArtifact}
            aria-label={ARTIFACT_COPY.close}
            className="flex h-7 w-7 items-center justify-center rounded-full text-[rgb(var(--foreground-muted))] transition-colors hover:bg-[rgba(var(--foreground),0.06)] hover:text-[rgb(var(--foreground))] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]"
          >
            <X size={15} />
          </button>
        </div>
      </header>

      <SmoothScrollArea className="min-h-0 flex-1">
        <div className="px-6 py-5">
          <Markdown content={artifact.content} variant="document" />
        </div>
      </SmoothScrollArea>
    </motion.aside>
  );
});

ArtifactViewerPanel.displayName = "ArtifactViewerPanel";

/**
 * Mobile (< 1024px) fallback: the same artifact body inside the canonical
 * Tier 2 bottom Drawer.
 */
export const ArtifactDrawer = memo(() => {
  const artifact = useSessionPanelUiStore((s) => s.activeArtifact);
  const closeArtifact = useSessionPanelUiStore((s) => s.closeArtifact);

  return (
    <Drawer
      open={artifact !== null}
      onClose={closeArtifact}
      backdrop={false}
      height={62}
      ariaLabel={artifact?.summary.title ?? ARTIFACT_COPY.viewerAria}
      bodyClassName="px-6 py-4"
      headerActions={
        <span className="font-mono text-[11px] uppercase tracking-wide text-[rgb(var(--foreground-muted))]">
          {ARTIFACT_COPY.markdownBadge}
        </span>
      }
    >
      {artifact && <Markdown content={artifact.content} variant="document" />}
    </Drawer>
  );
});

ArtifactDrawer.displayName = "ArtifactDrawer";
