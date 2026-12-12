import { memo, useState, type ReactElement, type ReactNode } from "react";
import { Ban, CheckCircle2, ChevronDown, Circle, Info, Loader2, XCircle } from "lucide-react";
import { cn } from "@/shared/lib/utils";
import type { ActivityCallStatus } from "@/services/eventsService";

/** Human status label per canonical call status (rendered lowercase, CSS-capitalized). */
const ACTIVITY_STATUS_LABEL: Record<ActivityCallStatus, string> = {
  pending: "pending",
  running: "running",
  completed: "completed",
  failed: "failed",
  cancelled: "cancelled",
  backgrounded: "backgrounded",
};

const STATUS_TEXT_CLASS: Record<ActivityCallStatus, string> = {
  pending: "text-[rgb(var(--foreground-muted))]",
  running: "text-[rgb(var(--accent))]",
  completed: "text-[rgb(var(--success))]",
  failed: "text-[rgb(var(--error))]",
  cancelled: "text-[rgb(var(--warning))]",
  backgrounded: "text-[rgb(var(--info))]",
};

export function ActivityStatusIcon({ status }: { status: ActivityCallStatus }): ReactElement {
  const className = cn("h-3.5 w-3.5 shrink-0", STATUS_TEXT_CLASS[status]);
  switch (status) {
    case "running":
      return <Loader2 aria-hidden className={cn(className, "animate-spin")} />;
    case "completed":
      return <CheckCircle2 aria-hidden className={className} />;
    case "failed":
      return <XCircle aria-hidden className={className} />;
    case "cancelled":
      return <Ban aria-hidden className={className} />;
    case "backgrounded":
      return <Info aria-hidden className={className} />;
    case "pending":
    default:
      return <Circle aria-hidden className={className} />;
  }
}

export interface ToolProps {
  callId: string;
  name: string;
  status: ActivityCallStatus;
  summary?: string;
  error?: string;
  defaultOpen?: boolean;
  /** Tool-specific expandable body (diff, line bounds, ...). */
  detail?: ReactNode;
  /** Always-visible controls such as an on-demand task log expander. */
  actions?: ReactNode;
  className?: string;
}

/**
 * One tool call row in the activity timeline. Exposes the stable
 * `activity-call-<callId>` card hook and the shared `activity-call` marker.
 */
export const Tool = memo(
  ({ callId, name, status, summary, error, defaultOpen = false, detail, actions, className }: ToolProps) => {
    const [open, setOpen] = useState(defaultOpen);
    const hasDetail = Boolean(detail);

    return (
      <div data-testid={`activity-call-${callId}`} className={cn("w-full", className)}>
        <div
          data-testid="activity-call"
          className="flex w-full flex-col gap-1 rounded-xl bg-[rgba(var(--foreground),0.03)] px-3 py-2"
        >
          <button
            type="button"
            onClick={() => hasDetail && setOpen((prev) => !prev)}
            aria-expanded={hasDetail ? open : undefined}
            className={cn(
              "flex w-full items-center gap-2 text-left",
              hasDetail && "cursor-pointer",
              "focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]"
            )}
          >
            <ActivityStatusIcon status={status} />
            <span className="min-w-0 truncate font-mono text-[11px] font-semibold text-[rgb(var(--foreground))]">
              {name}
            </span>
            <span
              className={cn(
                "ml-auto shrink-0 font-mono text-[11px] capitalize",
                STATUS_TEXT_CLASS[status]
              )}
            >
              {ACTIVITY_STATUS_LABEL[status]}
            </span>
            {hasDetail && (
              <ChevronDown
                size={12}
                aria-hidden
                className={cn(
                  "shrink-0 text-[rgb(var(--foreground-muted))] transition-transform duration-200",
                  open && "rotate-180"
                )}
              />
            )}
          </button>

          {(summary || error) && (
            <p
              className={cn(
                "pl-5 text-[11px] leading-relaxed break-words",
                error
                  ? "text-[rgb(var(--error))]"
                  : "text-[rgb(var(--foreground-muted))]"
              )}
            >
              {error ?? summary}
            </p>
          )}

          {actions && <div className="pl-5">{actions}</div>}

          {open && hasDetail && (
            <div className="pl-5 pt-1 text-[11px] text-[rgb(var(--foreground-muted))]">
              {detail}
            </div>
          )}
        </div>
      </div>
    );
  }
);

Tool.displayName = "Tool";
