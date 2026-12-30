import { memo, useState, type ReactElement, type ReactNode } from "react";
import { Ban, Check, ChevronRight, Circle, Clock, Loader2, X } from "lucide-react";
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

/**
 * Quiet neutral icon tints inspired by assistant-ui's ToolFallback:
 * completed rows stay calm so active and failed calls stand out immediately.
 */
const STATUS_ICON_CLASS: Record<ActivityCallStatus, string> = {
  pending: "text-[rgb(var(--foreground-muted))]/55",
  running: "text-[rgb(var(--accent))]",
  completed: "text-[rgb(var(--foreground-muted))]/70",
  failed: "text-[rgb(var(--error))]",
  cancelled: "text-[rgb(var(--warning))]/80",
  backgrounded: "text-[rgb(var(--info))]/80",
};

const STATUS_LABEL_CLASS: Record<ActivityCallStatus, string> = {
  pending: "text-[rgb(var(--foreground-muted))]/55",
  running: "text-[rgb(var(--accent))]",
  completed: "text-[rgb(var(--foreground-muted))]/50",
  failed: "text-[rgb(var(--error))]",
  cancelled: "text-[rgb(var(--warning))]/80",
  backgrounded: "text-[rgb(var(--info))]/80",
};

export function ActivityStatusIcon({ status }: { status: ActivityCallStatus }): ReactElement {
  const className = cn("h-3 w-3 shrink-0", STATUS_ICON_CLASS[status]);
  switch (status) {
    case "running":
      return <Loader2 aria-hidden className={cn(className, "animate-spin")} />;
    case "completed":
      return <Check aria-hidden className={className} strokeWidth={2} />;
    case "failed":
      return <X aria-hidden className={className} strokeWidth={2} />;
    case "cancelled":
      return <Ban aria-hidden className={className} />;
    case "backgrounded":
      return <Clock aria-hidden className={className} />;
    case "pending":
    default:
      return <Circle aria-hidden className={className} />;
  }
}

export interface ToolProps {
  callId: string;
  name: string;
  status: ActivityCallStatus;
  /** Concise single-line command preview shown under bash rows when a description is also present. */
  commandPreview?: string;
  /** Formatted duration string (e.g. "0 ms", "42 ms", "1.4 s") for finished calls. */
  durationLabel?: string;
  summary?: string;
  error?: string;
  defaultOpen?: boolean;
  /** Tool-specific expandable body (output preview, diff, ...). */
  detail?: ReactNode;
  /** Always-visible controls such as an on-demand task log expander. */
  actions?: ReactNode;
  className?: string;
}

/**
 * Single tool call row modeled after assistant-ui's ToolFallback.
 * Exposes `activity-call-<callId>` and the shared `activity-call` test hook.
 */
export const Tool = memo(
  ({
    callId,
    name,
    status,
    commandPreview,
    durationLabel,
    summary,
    error,
    defaultOpen = false,
    detail,
    actions,
    className,
  }: ToolProps) => {
    const [open, setOpen] = useState(defaultOpen);
    const hasDetail = Boolean(detail);
    const isFailed = status === "failed";

    return (
      <div
        data-testid={`activity-call-${callId}`}
        className={cn(
          "w-full",
          isFailed && "border-l-2 border-[rgba(var(--error),0.6)] bg-[rgba(var(--error),0.04)] rounded-r-md pl-1",
          className
        )}
      >
        <div
          data-testid="activity-call"
          className="flex w-full flex-col gap-0.5 py-0.5"
        >
          <button
            type="button"
            onClick={() => hasDetail && setOpen((prev) => !prev)}
            aria-expanded={hasDetail ? open : undefined}
            className={cn(
              "flex w-full items-center gap-2 rounded-md px-1.5 py-1 text-left transition-colors",
              hasDetail && "cursor-pointer hover:bg-[rgba(var(--foreground),0.04)]",
              "focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]"
            )}
          >
            <ActivityStatusIcon status={status} />
            <span className="min-w-0 truncate font-sans text-[12px] font-medium text-[rgb(var(--foreground))]/85">
              {name}
            </span>
            <span className="ml-auto flex shrink-0 items-center gap-2">
              {durationLabel && (
                <span
                  data-testid="activity-call-duration"
                  className={cn(
                    "font-mono text-[11px] tabular-nums",
                    isFailed
                      ? "text-[rgb(var(--error))]/80"
                      : "text-[rgb(var(--foreground-muted))]/55"
                  )}
                >
                  {durationLabel}
                </span>
              )}
              <span
                className={cn(
                  "font-sans text-[11px] capitalize",
                  STATUS_LABEL_CLASS[status]
                )}
              >
                {ACTIVITY_STATUS_LABEL[status]}
              </span>
            </span>
            {hasDetail && (
              <ChevronRight
                size={12}
                aria-hidden
                className={cn(
                  "shrink-0 text-[rgb(var(--foreground-muted))]/55 transition-transform duration-150",
                  open && "rotate-90"
                )}
              />
            )}
          </button>

          {commandPreview && (
            <code
              data-testid="activity-call-command"
              className="pl-6 pr-1 block truncate font-mono text-[11px] text-[rgb(var(--foreground-muted))]/65"
            >
              {commandPreview}
            </code>
          )}

          {(summary || error) && (
            <p
              className={cn(
                "pl-6 pr-1 text-[11px] leading-relaxed break-words",
                error
                  ? "text-[rgb(var(--error))]"
                  : "text-[rgb(var(--foreground-muted))]/75"
              )}
            >
              {error ?? summary}
            </p>
          )}

          {actions && <div className="pl-6 pt-0.5">{actions}</div>}

          {open && hasDetail && (
            <div className="pl-6 pt-1 text-[11px] text-[rgb(var(--foreground-muted))]">
              {detail}
            </div>
          )}
        </div>
      </div>
    );
  }
);

Tool.displayName = "Tool";
