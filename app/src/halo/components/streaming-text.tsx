// Vendored from assistant-ui — packages/ui/src/components/react/assistant-ui/elements/streaming-text.tsx
// (range take/clamp inlined from ../utils/range.shared.ts). Accent colors adapted to Vox tokens
// and character-by-character interpolation for smooth dictation streaming.
//
// MIT License
// Copyright (c) 2026 AgentbaseAI Inc.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

"use client";

import { type ComponentProps, useMemo } from "react";
import { cn } from "@/shared/lib/utils";

/** Constrains a value to `min…max`. */
function clamp(value: number, min: number, max: number) {
  if (Number.isNaN(value)) return min;
  return Math.min(max, Math.max(min, value));
}

/** The first `count` items, for a `count` that may be out of range. */
function take<T>(items: readonly T[], count: number) {
  return items.slice(0, Math.floor(clamp(count, 0, items.length)));
}

export interface Segment {
  text: string;
  mono?: boolean;
}

const ACCENT_TAIL_CHARS = 8;

export function StreamingText({
  segments,
  count,
  streaming,
  className,
  ...props
}: Omit<
  ComponentProps<"p">,
  "children" | "segments" | "count" | "streaming"
> & {
  segments: Segment[];
  count: number;
  streaming: boolean;
}) {
  const chars = useMemo(
    () =>
      segments.flatMap((segment) =>
        Array.from(segment.text).map((ch) => ({
          ch,
          mono: segment.mono ?? false,
        })),
      ),
    [segments],
  );
  const shown = take(chars, count);

  return (
    <p
      data-slot="streaming-text"
      className={cn(
        "max-w-[360px] whitespace-pre-wrap text-[13px] leading-[20px] text-pretty break-words",
        className,
      )}
      {...props}
    >
      {shown.map(({ ch, mono: isMono }, i) => {
        const fresh = streaming && shown.length - 1 - i < ACCENT_TAIL_CHARS;
        return (
          <span
            key={i}
            className={cn(
              "transition-colors duration-700 motion-reduce:transition-none",
              fresh ? "text-[rgb(var(--accent))]" : "text-[rgb(var(--foreground))]",
              isMono && "font-mono text-[0.9em]",
            )}
          >
            {ch}
          </span>
        );
      })}
      {streaming && shown.length > 0 && (
        <span
          aria-hidden
          className="-mb-0.5 ml-0.5 inline-block h-3.5 w-0.5 animate-pulse rounded-full bg-[rgb(var(--accent))]"
        />
      )}
    </p>
  );
}
