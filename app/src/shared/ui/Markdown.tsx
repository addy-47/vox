import { memo, useMemo, type MouseEvent } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import { cn } from "@/shared/lib/utils";
import { readArtifact } from "@/services/artifactService";
import { useSessionPanelUiStore } from "@/store/sessionPanelUiStore";
import { useSessionStore } from "@/store/sessionStore";

export type MarkdownVariant = "document" | "bubble" | "preview";

export interface MarkdownProps {
  content: string;
  variant?: MarkdownVariant;
  className?: string;
  autoHeadings?: boolean;
}

/**
 * Normalizes plain text that uses standalone title lines (e.g. "Overview\n\n...")
 * into Markdown headings ("## Overview\n\n...") so unhashed LLM summaries format properly.
 */
function normalizeMarkdownContent(raw: string, autoHeadings: boolean): string {
  if (!raw) return "";
  let text = raw;

  if (autoHeadings) {
    const lines = text.split("\n");
    const formattedLines: string[] = [];

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const trimmed = line.trim();

      const isHeadingCandidate =
        trimmed.length > 2 &&
        trimmed.length < 50 &&
        /^[A-Z][A-Za-z0-9, &/'"()-]+$/.test(trimmed) &&
        !trimmed.startsWith("#") &&
        !trimmed.startsWith("-") &&
        !trimmed.startsWith("*") &&
        !trimmed.startsWith(">") &&
        !/^\d+\./.test(trimmed);

      const prevEmpty = i === 0 || lines[i - 1].trim() === "";
      const nextNonHeading = i + 1 < lines.length && lines[i + 1].trim().length > 0;

      if (isHeadingCandidate && (prevEmpty || nextNonHeading)) {
        formattedLines.push(`## ${trimmed}`);
      } else {
        formattedLines.push(line);
      }
    }
    text = formattedLines.join("\n");
  }

  return text;
}

interface LocalArtifactRef {
  sessionId: number;
  filename: string;
}

/**
 * Resolves a Markdown link target to a local disk artifact when the target
 * ends in `brain/artifacts/<session_id>/<filename>.md` (absolute or relative
 * path, any prefix depth), or is a bare `*.md` filename (session taken from
 * the active session). External `http(s)`/`//`/scheme targets and all other
 * targets return null. The backend re-checks containment on read.
 */
function resolveLocalArtifactHref(href: string | undefined): LocalArtifactRef | null {
  if (!href) return null;
  const trimmed = href.trim();
  const isWindowsDrivePath = /^[a-zA-Z]:[\\/]/.test(trimmed);
  if (
    !isWindowsDrivePath &&
    (/^(?:[a-z][a-z0-9+.-]*:)?\/\//i.test(trimmed) || /^[a-z][a-z0-9+.-]*:/i.test(trimmed))
  ) {
    return null;
  }

  let decoded = trimmed;
  try {
    decoded = decodeURIComponent(trimmed);
  } catch {
    decoded = trimmed;
  }
  const pathPart = decoded.split(/[?#]/)[0] ?? "";
  const segments = pathPart
    .replace(/\\/g, "/")
    .split("/")
    .filter((segment) => segment.length > 0 && segment !== ".");

  const file = segments[segments.length - 1];
  if (!file || !/\.md$/i.test(file)) return null;

  if (segments.length >= 4) {
    const brainSeg = segments[segments.length - 4];
    const artifactsSeg = segments[segments.length - 3];
    const sessionSeg = segments[segments.length - 2];
    if (
      brainSeg === "brain" &&
      artifactsSeg === "artifacts" &&
      sessionSeg !== undefined &&
      /^\d+$/.test(sessionSeg)
    ) {
      return { sessionId: Number(sessionSeg), filename: file };
    }
  }

  if (segments.length === 1) {
    const sessionId = useSessionStore.getState().activeSessionId;
    if (sessionId !== null && sessionId !== undefined) {
      return { sessionId, filename: file };
    }
  }

  return null;
}

/**
 * Intercepts clicks on local artifact links: prevent navigation, load the
 * document via `read_artifact`, and open it through the same
 * `openArtifact` store path the timeline artifact links use. Non-local
 * links fall through to the default anchor behavior.
 */
function handleArtifactLinkClick(event: MouseEvent<HTMLAnchorElement>, href: string | undefined): void {
  const ref = resolveLocalArtifactHref(href);
  if (!ref) return;
  event.preventDefault();
  void readArtifact(ref.sessionId, ref.filename)
    .then((document) => useSessionPanelUiStore.getState().openArtifact(document))
    .catch((e: unknown) => {
      console.warn("[Markdown] Failed to load artifact:", e);
    });
}

/** Anchor renderer shared by all variants: local artifacts open in the viewer; everything else opens in a new tab. */
function artifactAwareAnchor(className: string): Components["a"] {
  return ({ children, href, ...props }) => {
    const isLocal = resolveLocalArtifactHref(href) !== null;
    return (
      <a
        href={href}
        className={className}
        {...props}
        {...(isLocal ? {} : { target: "_blank", rel: "noopener noreferrer" })}
        onClick={(event) => handleArtifactLinkClick(event, href)}
      >
        {children}
      </a>
    );
  };
}

export const Markdown = memo(
  ({ content, variant = "document", className, autoHeadings = false }: MarkdownProps) => {
    const normalized = useMemo(
      () => normalizeMarkdownContent(content, autoHeadings),
      [content, autoHeadings]
    );

    const components = useMemo((): Components => {
      if (variant === "bubble") {
        return {
          h1: ({ children, ...props }) => (
            <h1 className="font-display text-[13.5px] font-bold text-[rgb(var(--accent))] mt-2 mb-1" {...props}>
              {children}
            </h1>
          ),
          h2: ({ children, ...props }) => (
            <h2 className="font-display text-[13px] font-bold text-[rgb(var(--accent))] mt-2 mb-1" {...props}>
              {children}
            </h2>
          ),
          h3: ({ children, ...props }) => (
            <h3 className="font-display text-[12.5px] font-semibold text-[rgb(var(--foreground))] mt-1.5 mb-1" {...props}>
              {children}
            </h3>
          ),
          p: ({ children, ...props }) => (
            <p className="mb-1.5 last:mb-0 leading-relaxed break-words" {...props}>
              {children}
            </p>
          ),
          ul: ({ children, ...props }) => (
            <ul className="list-disc pl-4 my-1.5 space-y-0.5 marker:text-[rgb(var(--accent))]" {...props}>
              {children}
            </ul>
          ),
          ol: ({ children, ...props }) => (
            <ol className="list-decimal pl-4 my-1.5 space-y-0.5 marker:text-[rgb(var(--accent))]" {...props}>
              {children}
            </ol>
          ),
          li: ({ children, ...props }) => (
            <li className="leading-relaxed" {...props}>
              {children}
            </li>
          ),
          code: ({ children, ...props }) => (
            <code
              className="px-1 py-0.5 rounded font-mono text-[11px] text-[rgb(var(--accent))]"
              {...props}
            >
              {children}
            </code>
          ),
          pre: ({ children, ...props }) => (
            <pre
              className="p-2.5 my-2 rounded-xl bg-[rgba(var(--card),0.9)] border border-[rgba(var(--accent),0.2)] overflow-x-auto font-mono text-[11.5px]"
              {...props}
            >
              {children}
            </pre>
          ),
          strong: ({ children, ...props }) => (
            <strong className="font-bold text-[rgb(var(--accent))]" {...props}>
              {children}
            </strong>
          ),
          blockquote: ({ children, ...props }) => (
            <blockquote
              className="border-l-2 border-[rgb(var(--accent))] pl-2.5 py-0.5 my-1.5 bg-[rgba(var(--accent),0.04)] rounded-r italic text-[rgb(var(--foreground-muted))]"
              {...props}
            >
              {children}
            </blockquote>
          ),
          a: artifactAwareAnchor("text-[rgb(var(--accent))] underline hover:opacity-80 transition-opacity"),
        };
      }

      if (variant === "preview") {
        return {
          h1: ({ children, ...props }) => (
            <h1 className="text-[13px] font-bold mt-2 mb-1 text-[rgb(var(--accent))]" {...props}>
              {children}
            </h1>
          ),
          h2: ({ children, ...props }) => (
            <h2 className="text-[12.5px] font-bold mt-2 mb-1 text-[rgb(var(--accent))]" {...props}>
              {children}
            </h2>
          ),
          h3: ({ children, ...props }) => (
            <h3 className="text-[12px] font-bold mt-1.5 mb-1 text-[rgb(var(--accent))]" {...props}>
              {children}
            </h3>
          ),
          p: ({ children, ...props }) => (
            <p className="mb-1.5 last:mb-0 text-[12px] text-[rgb(var(--foreground))]/80 leading-relaxed" {...props}>
              {children}
            </p>
          ),
          ul: ({ children, ...props }) => (
            <ul className="list-disc list-inside mb-2 pl-1 space-y-1 text-[12px] text-[rgb(var(--foreground))]/80 leading-relaxed marker:text-[rgb(var(--accent))]" {...props}>
              {children}
            </ul>
          ),
          ol: ({ children, ...props }) => (
            <ol className="list-decimal list-inside mb-2 pl-1 space-y-1 text-[12px] text-[rgb(var(--foreground))]/80 leading-relaxed marker:text-[rgb(var(--accent))]" {...props}>
              {children}
            </ol>
          ),
          li: ({ children, ...props }) => <li className="ml-1" {...props}>{children}</li>,
          code: ({ children, ...props }) => {
            const str = String(children);
            if (str === "<lang>" || str === "<script>") {
              return (
                <span className="text-[rgb(var(--warn-soft))] font-mono font-bold bg-[rgba(var(--warn-soft),0.1)] px-1 py-0.5 rounded border border-[rgba(var(--warn-soft),0.2)] text-[11px]">
                  {str}
                </span>
              );
            }
            return (
              <code className="bg-[rgba(var(--foreground),0.06)] px-1 py-0.5 rounded font-mono text-[11px] text-[rgb(var(--accent))]" {...props}>
                {children}
              </code>
            );
          },
          pre: ({ children, ...props }) => (
            <pre className="bg-[rgba(var(--foreground),0.04)] border border-[rgba(var(--accent),0.1)] rounded-lg p-2 font-mono text-[11px] overflow-x-auto my-1.5 w-full" {...props}>
              {children}
            </pre>
          ),
          strong: ({ children, ...props }) => (
            <strong className="font-bold text-[rgb(var(--accent))]" {...props}>
              {children}
            </strong>
          ),
          a: artifactAwareAnchor("text-[rgb(var(--accent))] underline hover:opacity-80 transition-opacity"),
        };
      }

      // Default: "document"
      return {
        h1: ({ children, ...props }) => (
          <h1
            className="font-display text-[15px] font-bold text-[rgb(var(--foreground))] mb-3 mt-7 first:mt-0 tracking-wide uppercase"
            {...props}
          >
            {children}
          </h1>
        ),
        h2: ({ children, ...props }) => (
          <h2
            className="font-display text-[13px] font-bold text-[rgb(var(--accent))] mb-2 mt-6 first:mt-0 tracking-wider uppercase"
            {...props}
          >
            {children}
          </h2>
        ),
        h3: ({ children, ...props }) => (
          <h3
            className="font-display text-[12px] font-semibold text-[rgb(var(--foreground))] mb-1.5 mt-4 tracking-wide"
            {...props}
          >
            {children}
          </h3>
        ),
        p: ({ children, ...props }) => (
          <p
            className="text-[13px] text-[rgb(var(--foreground))]/85 leading-[1.7] mb-3 last:mb-0"
            {...props}
          >
            {children}
          </p>
        ),
        ul: ({ children, ...props }) => (
          <ul
            className="space-y-1.5 my-2.5 list-disc pl-5 marker:text-[rgb(var(--accent))]/70"
            {...props}
          >
            {children}
          </ul>
        ),
        ol: ({ children, ...props }) => (
          <ol
            className="space-y-1.5 my-2.5 list-decimal pl-5 marker:text-[rgb(var(--accent))]/70"
            {...props}
          >
            {children}
          </ol>
        ),
        li: ({ children, ...props }) => (
          <li className="text-[13px] text-[rgb(var(--foreground))]/85 leading-[1.65]" {...props}>
            {children}
          </li>
        ),
        strong: ({ children, ...props }) => (
          <strong className="font-bold text-[rgb(var(--accent))]" {...props}>
            {children}
          </strong>
        ),
        em: ({ children, ...props }) => (
          <em className="italic text-[rgb(var(--foreground))]/80" {...props}>
            {children}
          </em>
        ),
        blockquote: ({ children, ...props }) => (
          <blockquote
            className="border-l-2 border-[rgb(var(--accent))] pl-3 py-1 my-2.5 bg-[rgba(var(--accent),0.04)] rounded-r text-[13px] italic text-[rgb(var(--foreground-muted))]"
            {...props}
          >
            {children}
          </blockquote>
        ),
        code: ({ children, ...props }) => (
          <code
            className="px-1.5 py-0.5 rounded-md bg-[rgba(var(--foreground),0.08)] border border-[rgba(var(--border),0.15)] font-mono text-[11.5px] text-[rgb(var(--accent))]"
            {...props}
          >
            {children}
          </code>
        ),
        pre: ({ children, ...props }) => (
          <pre
            className="p-3 my-2.5 rounded-xl bg-[rgba(var(--card),0.95)] border border-[rgba(var(--accent),0.25)] overflow-x-auto font-mono text-[12px] text-[rgb(var(--foreground))]"
            {...props}
          >
            {children}
          </pre>
        ),
        a: artifactAwareAnchor("text-[rgb(var(--accent))] underline hover:opacity-80 transition-opacity"),
        hr: ({ ...props }) => (
          <hr className="my-4 border-[rgba(var(--border),0.15)]" {...props} />
        ),
      };
    }, [variant]);

    // Plain-text fast path (§4.9): while tokens stream in, content with no
    // markdown syntax renders as pre-wrapped text and skips AST compilation
    // entirely. Anything with syntax falls through to ReactMarkdown.
    const isPlainText =
      !autoHeadings &&
      !/[*_#`[\]]/.test(content) &&
      !/(^|\n)\s*([-*+]|\d+\.|>)/.test(content) &&
      !content.includes("<");
    if (isPlainText) {
      return (
        <div className={cn("select-text whitespace-pre-wrap break-words", className)}>
          {content}
        </div>
      );
    }

    return (
      <div className={cn("select-text", className)}>
        <ReactMarkdown components={components}>{normalized}</ReactMarkdown>
      </div>
    );
  }
);

Markdown.displayName = "Markdown";
