import { memo } from "react";
import { FileText } from "lucide-react";
import { cn } from "@/shared/lib/utils";

export interface ArtifactProps {
  title: string;
  kind: string;
  onClick: () => void;
  className?: string;
}

/**
 * Compact clickable document link for a durable artifact. Opens the viewer via
 * `onClick`; the caller owns the `read_artifact` load and panel state.
 */
export const Artifact = memo(({ title, kind, onClick, className }: ArtifactProps) => (
  <a
    href="#"
    onClick={(e) => {
      e.preventDefault();
      onClick();
    }}
    className={cn(
      "inline-flex max-w-full items-center gap-2 rounded-lg bg-[rgba(var(--accent),0.08)] px-2.5 py-1.5 text-[11px] font-medium text-[rgb(var(--accent))] transition-colors hover:bg-[rgba(var(--accent),0.16)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]",
      className
    )}
  >
    <FileText size={13} aria-hidden className="shrink-0" />
    <span className="min-w-0 truncate">
      {`${title} · `}
      <span className="rounded-full bg-[rgba(var(--accent),0.14)] px-1.5 py-0.5 font-mono text-[9px] uppercase tracking-wide">
        {kind}
      </span>
    </span>
  </a>
));

Artifact.displayName = "Artifact";
