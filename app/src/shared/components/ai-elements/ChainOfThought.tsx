import { memo, useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { cn } from "@/shared/lib/utils";

export interface ChainOfThoughtProps {
  label: ReactNode;
  meta?: ReactNode;
  icon?: ReactNode;
  defaultOpen?: boolean;
  className?: string;
  testId?: string;
  children: ReactNode;
}

/**
 * Collapsible tool-activity group modeled after assistant-ui's ToolGroup.
 * Frameless by design: renders directly on the ambient field with a single
 * quiet disclosure row and a subtle hairline rail for nested calls.
 */
export const ChainOfThought = memo(
  ({
    label,
    meta,
    icon,
    defaultOpen = true,
    className,
    testId,
    children,
  }: ChainOfThoughtProps) => {
    const [open, setOpen] = useState(defaultOpen);

    return (
      <section
        data-testid={testId}
        className={cn("flex w-full flex-col gap-1 text-left", className)}
      >
        <button
          type="button"
          onClick={() => setOpen((prev) => !prev)}
          aria-expanded={open}
          className="group flex items-center gap-1.5 self-start rounded-md px-1 py-0.5 text-left transition-colors hover:bg-[rgba(var(--foreground),0.04)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]"
        >
          {icon}
          <span className="font-sans text-[12px] font-medium text-[rgb(var(--foreground-muted))] transition-colors group-hover:text-[rgb(var(--foreground))]">
            {label}
          </span>
          {meta && (
            <span className="font-mono text-[11px] text-[rgb(var(--foreground-muted))]/60">
              {meta}
            </span>
          )}
          <ChevronRight
            size={12}
            aria-hidden
            className={cn(
              "shrink-0 text-[rgb(var(--foreground-muted))]/60 transition-transform duration-150",
              open && "rotate-90"
            )}
          />
        </button>

        {open && (
          <div className="ml-2 flex flex-col gap-0.5 border-l border-[rgba(var(--border),0.08)] pl-3 pt-0.5">
            {children}
          </div>
        )}
      </section>
    );
  }
);

ChainOfThought.displayName = "ChainOfThought";
