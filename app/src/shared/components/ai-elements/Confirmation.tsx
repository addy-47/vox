import { memo } from "react";
import { cn } from "@/shared/lib/utils";

export interface ConfirmationOption {
  label: string;
  description?: string;
  selected: boolean;
  onToggle: () => void;
}

export interface ConfirmationProps {
  options: ConfirmationOption[];
  className?: string;
}

/**
 * Interactive choice list for a pending question. Single or multi-select is
 * decided by the caller; this primitive only reflects selection state.
 */
export const Confirmation = memo(({ options, className }: ConfirmationProps) => (
  <div className={cn("flex flex-col gap-1.5", className)}>
    {options.map((option) => (
      <button
        key={option.label}
        type="button"
        onClick={option.onToggle}
        aria-pressed={option.selected}
        className={cn(
          "flex w-full flex-col items-start gap-0.5 rounded-lg px-3 py-2 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]",
          option.selected
            ? "bg-[rgba(var(--accent),0.16)] text-[rgb(var(--accent))]"
            : "bg-[rgba(var(--foreground),0.04)] text-[rgb(var(--foreground))] hover:bg-[rgba(var(--foreground),0.08)]"
        )}
      >
        <span className="text-[12px] font-semibold">{option.label}</span>
        {option.description && (
          <span className="text-[11px] text-[rgb(var(--foreground-muted))]">
            {option.description}
          </span>
        )}
      </button>
    ))}
  </div>
));

Confirmation.displayName = "Confirmation";
