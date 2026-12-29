import { memo } from "react";
import { Check } from "lucide-react";
import { cn } from "@/shared/lib/utils";

export interface ConfirmationOption {
  label: string;
  description?: string;
  selected: boolean;
  onToggle: () => void;
}

export interface ConfirmationProps {
  options: ConfirmationOption[];
  multiple?: boolean;
  className?: string;
}

/**
 * Interactive choice list for a pending `ask_user` prompt. Renders crisp
 * hairline rows with explicit selection indicators and subtle key hints.
 */
export const Confirmation = memo(({ options, multiple = false, className }: ConfirmationProps) => (
  <div className={cn("flex flex-col gap-2", className)}>
    {options.map((option, index) => (
      <button
        key={option.label}
        type="button"
        onClick={option.onToggle}
        aria-pressed={option.selected}
        className={cn(
          "group flex w-full items-start gap-3 rounded-xl border px-3.5 py-2.5 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]",
          option.selected
            ? "border-[rgba(var(--accent),0.45)] bg-[rgba(var(--accent),0.10)] text-[rgb(var(--foreground))]"
            : "border-[rgba(var(--border),0.08)] bg-[rgba(var(--foreground),0.025)] text-[rgb(var(--foreground))] hover:border-[rgba(var(--border),0.14)] hover:bg-[rgba(var(--foreground),0.05)]"
        )}
      >
        <span
          aria-hidden
          className={cn(
            "mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center border transition-colors",
            multiple ? "rounded-sm" : "rounded-full",
            option.selected
              ? "border-[rgb(var(--accent))] bg-[rgb(var(--accent))] text-[rgb(var(--accent-foreground))]"
              : "border-[rgba(var(--border),0.22)] bg-transparent group-hover:border-[rgba(var(--accent),0.5)]"
          )}
        >
          {option.selected && <Check size={10} strokeWidth={3} />}
        </span>

        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="font-sans text-[13px] font-medium leading-snug">
            {option.label}
          </span>
          {option.description && (
            <span className="font-sans text-[12px] leading-relaxed text-[rgb(var(--foreground-muted))]">
              {option.description}
            </span>
          )}
        </span>

        <span
          aria-hidden
          className="mt-0.5 shrink-0 font-mono text-[11px] text-[rgb(var(--foreground-muted))]/45"
        >
          {index + 1}
        </span>
      </button>
    ))}
  </div>
));

Confirmation.displayName = "Confirmation";
