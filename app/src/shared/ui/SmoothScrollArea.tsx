import { forwardRef, type HTMLAttributes, type ReactNode } from "react";
import { cn } from "@/shared/lib/utils";
import { SMOOTH_SCROLL_CONTAINER_CLASS } from "@/shared/lib/lenisScroll";

export interface SmoothScrollAreaProps extends HTMLAttributes<HTMLDivElement> {
  children: ReactNode;
}

/**
 * Contained scroll surface for long documents. Uses the canonical scroll
 * container classes and native smooth scrolling; Lenis is intentionally not
 * instantiated here because the artifact viewer is a read-only document pane.
 */
export const SmoothScrollArea = forwardRef<HTMLDivElement, SmoothScrollAreaProps>(
  function SmoothScrollArea({ children, className, ...props }, ref) {
    return (
      <div
        ref={ref}
        className={cn(SMOOTH_SCROLL_CONTAINER_CLASS, "scroll-smooth", className)}
        {...props}
      >
        {children}
      </div>
    );
  }
);

SmoothScrollArea.displayName = "SmoothScrollArea";
