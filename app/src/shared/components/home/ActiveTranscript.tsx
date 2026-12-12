import React, { memo } from "react";
import { DialogueBubble } from "./DialogueBubble";
import { ActivityTimeline } from "./ActivityTimeline";
import { useSessionStore } from "@/store/sessionStore";
import { useActivityTimelineStore } from "@/store/activityTimelineStore";
import { ASK_USER_COPY } from "@/data/homeCopy";
import { PerfProfiler } from "@/shared/lib/voxPerf";

interface ActiveTranscriptProps {
  transcript?: string;
  assistantText?: string;
}

export const ActiveTranscript: React.FC<ActiveTranscriptProps> = memo(({ transcript: propTranscript, assistantText: propAssistantText }) => {
  const storeTranscript = useSessionStore((s) => s.transcript);
  const storeAssistantText = useSessionStore((s) => s.assistantText);
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const hasActivity = useActivityTimelineStore(
    (s) => s.stepGroups.length > 0 || s.artifacts.length > 0
  );
  const pendingQuestion = useActivityTimelineStore((s) => s.pendingQuestion);
  const questionMinimized = useActivityTimelineStore((s) => s.questionMinimized);
  const setQuestionMinimized = useActivityTimelineStore((s) => s.setQuestionMinimized);

  const transcript = propTranscript ?? storeTranscript;
  const assistantText = propAssistantText ?? storeAssistantText;
  const showQuestionBanner = pendingQuestion !== null && questionMinimized;

  if (!transcript && !assistantText && !hasActivity && !showQuestionBanner) return null;

  return (
    <PerfProfiler id="ActiveTranscript">
    <div className="w-full flex flex-col gap-4 items-center select-text">
      {transcript && (
        <DialogueBubble role="user" content={transcript} />
      )}

      {/* Keyed by session so local timeline error state never survives a session change. */}
      {hasActivity && <ActivityTimeline key={activeSessionId ?? "no-session"} />}

      {showQuestionBanner && (
        <button
          type="button"
          onClick={() => setQuestionMinimized(false)}
          className="pointer-events-auto rounded-full bg-[rgba(var(--accent),0.14)] px-3 py-1 text-[11px] font-semibold text-[rgb(var(--accent))] transition-colors hover:bg-[rgba(var(--accent),0.22)]"
        >
          {ASK_USER_COPY.awaitingBanner}
        </button>
      )}

      {assistantText && (
        <DialogueBubble role="assistant" content={assistantText} />
      )}
    </div>
    </PerfProfiler>
  );
});

ActiveTranscript.displayName = "ActiveTranscript";
