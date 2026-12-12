import React, { memo, useMemo, type CSSProperties } from "react";
import { motion } from "framer-motion";
import { cn } from "@/shared/lib/utils";

export interface TextShimmerProps {
  children: string;
  as?: keyof React.JSX.IntrinsicElements;
  className?: string;
  duration?: number;
  spread?: number;
}

const ShimmerComponent: React.FC<TextShimmerProps> = ({
  children,
  as: Component = "span",
  className,
  duration = 2.2,
  spread = 2,
}) => {
  const dynamicSpread = useMemo(
    () => (children.length ?? 0) * spread,
    [children, spread]
  );

  const MotionComponent =
    (motion as unknown as Partial<Record<keyof React.JSX.IntrinsicElements, React.ComponentType>>)[Component] ??
    motion.span;

  // GPU-composited opacity pulse only: animating backgroundPosition on
  // bg-clip-text forces non-composited repaints over active surfaces.
  return (
    <MotionComponent
      animate={{ opacity: [1, 0.55, 1] }}
      transition={{
        duration,
        ease: "easeInOut",
        repeat: Number.POSITIVE_INFINITY,
      }}
      className={cn(
        "relative inline-block bg-clip-text text-transparent select-none",
        className
      )}
      style={
        {
          "--spread": `${dynamicSpread}px`,
          backgroundImage: "linear-gradient(currentColor, currentColor)",
        } as CSSProperties
      }
    >
      {children}
    </MotionComponent>
  );
};

export const Shimmer = memo(ShimmerComponent);
Shimmer.displayName = "Shimmer";
