import React, { memo, useState, useRef, useEffect } from "react";
import { cn } from "@/shared/lib/utils";
import { DIALOGUE_COPY } from "@/data/homeCopy";
import { Message, MessageContent, MessageResponse } from "@/shared/components/ai-elements";

interface DialogueBubbleProps {
  role: "user" | "assistant";
  content: string;
  className?: string;
}

export const DialogueBubble: React.FC<DialogueBubbleProps> = memo(({
  role,
  content,
  className,
}) => {
  const [isExpanded, setIsExpanded] = useState(false);
  const [isOverflowing, setIsOverflowing] = useState(false);
  const contentRef = useRef<HTMLDivElement>(null);
  const prevLenRef = useRef(0);

  const isUser = role === "user";

  useEffect(() => {
    const prevLen = prevLenRef.current;
    prevLenRef.current = content.length;

    if (isExpanded) return;
    if (content.length < 90) {
      setIsOverflowing((prev) => (prev ? false : prev));
      return;
    }
    // Once already overflowing and tokens only append, skip the measure entirely.
    if (isOverflowing && content.length >= prevLen) {
      return;
    }
    // Coalesce the layout read into rAF so streaming updates don't force
    // a synchronous scrollHeight reflow per token batch.
    let raf = 0;
    raf = requestAnimationFrame(() => {
      const el = contentRef.current;
      if (!el) return;
      const overflows = el.scrollHeight > el.clientHeight + 4;
      setIsOverflowing((prev) => (prev === overflows ? prev : overflows));
    });
    return () => cancelAnimationFrame(raf);
  }, [content, isExpanded, isOverflowing]);

  return (
    <Message from={role} className={cn("w-fit max-w-full", isUser ? "self-end" : "self-start", className)}>
      <MessageContent
        from={role}
        className={cn(
          "max-w-full break-words text-left font-medium text-[13px] leading-relaxed select-text",
          isUser ? "font-normal" : "text-[rgb(var(--foreground))] bg-transparent"
        )}
      >
        <div
          ref={contentRef}
          className={cn(
            "overflow-hidden",
            !isExpanded && "line-clamp-4"
          )}
        >
          <MessageResponse content={content} variant="bubble" />
        </div>

        {isOverflowing && (
          <button
            type="button"
            onClick={() => setIsExpanded((prev) => !prev)}
            className={cn(
              "inline-flex items-center gap-1 mt-1.5 text-[11px] font-mono tracking-wider font-semibold transition-opacity hover:opacity-100 cursor-pointer",
              isUser
                ? "text-[rgb(var(--foreground-muted))] opacity-75"
                : "text-[rgb(var(--accent))] opacity-85"
            )}
            aria-expanded={isExpanded}
          >
            {isExpanded ? (
              <span>{DIALOGUE_COPY.readLess}</span>
            ) : (
              <React.Fragment>
                <span className="font-bold tracking-normal opacity-60">...</span>
                <span className="underline underline-offset-2">{DIALOGUE_COPY.readMore}</span>
              </React.Fragment>
            )}
          </button>
        )}
      </MessageContent>
    </Message>
  );
});

DialogueBubble.displayName = "DialogueBubble";
