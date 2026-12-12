import { memo, useState, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { cn } from "@/shared/lib/utils";

export interface ChainOfThoughtProps {
  label: ReactNode;
  meta?: ReactNode;
  defaultOpen?: boolean;
  className?: string;
  testId?: string;
  children: ReactNode;
}

/**
 * Collapsible reasoning/step phase. Frameless by design: the agent activity
 * timeline renders directly on the ambient field, never in a card bubble.
 */
export const ChainOfThought = memo(
  ({ label, meta, defaultOpen = true, className, testId, children }: ChainOfThoughtProps) => {
    const [open, setOpen] = useState(defaultOpen);

    return (
      <section
        data-testid={testId}
        className={cn("flex w-full flex-col gap-1.5 text-left", className)}
      >
        <button
          type="button"
          onClick={() => setOpen((prev) => !prev)}
          aria-expanded={open}
          className="flex items-center gap-2 self-start rounded-md px-1 py-0.5 text-left transition-colors hover:bg-[rgba(var(--foreground),0.04)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]"
        >
          <ChevronDown
            size={12}
            aria-hidden
            className={cn(
              "shrink-0 text-[rgb(var(--foreground-muted))] transition-transform duration-200",
              !open && "-rotate-90"
            )}
          />
          <span className="font-mono text-[11px] font-semibold uppercase tracking-widest text-[rgb(var(--foreground-muted))]">
            {label}
          </span>
          {meta && (
            <span className="font-mono text-[11px] text-[rgb(var(--foreground-muted))]/70">
              {meta}
            </span>
          )}
        </button>

        {open && <div className="flex flex-col gap-1.5">{children}</div>}
      </section>
    );
  }
);

ChainOfThought.displayName = "ChainOfThought";
