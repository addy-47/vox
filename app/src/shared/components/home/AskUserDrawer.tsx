import { memo, useState } from "react";
import { Drawer } from "@/shared/ui/Drawer";
import { Confirmation } from "@/shared/components/ai-elements";
import { useActivityTimelineStore, type PendingQuestion } from "@/store/activityTimelineStore";
import { useSessionStore } from "@/store/sessionStore";
import { submitUserAnswer } from "@/services/pipelineService";
import { ASK_USER_COPY } from "@/data/homeCopy";
import type { QuestionItem, UserQuestionAnswer } from "@/services/eventsService";

/**
 * Bottom question drawer for `ask_user`. Opens on `QuestionPrompted`, keeps the
 * mic live while `AwaitingInput` (STT fills the active tab's input box), and
 * resumes the turn only through the explicit Skip / Submit actions.
 */
export const AskUserDrawer = memo(() => {
  const pendingQuestion = useActivityTimelineStore((s) => s.pendingQuestion);
  const questionMinimized = useActivityTimelineStore((s) => s.questionMinimized);
  const setQuestionMinimized = useActivityTimelineStore((s) => s.setQuestionMinimized);

  if (!pendingQuestion) return null;

  return (
    <QuestionComposer
      // Remount on a new prompt so selections and errors never leak across questions.
      key={`${pendingQuestion.turnId}:${pendingQuestion.callId}`}
      pendingQuestion={pendingQuestion}
      minimized={questionMinimized}
      onMinimize={() => setQuestionMinimized(true)}
    />
  );
});

AskUserDrawer.displayName = "AskUserDrawer";

interface QuestionComposerProps {
  pendingQuestion: PendingQuestion;
  minimized: boolean;
  onMinimize: () => void;
}

function QuestionComposer({ pendingQuestion, minimized, onMinimize }: QuestionComposerProps) {
  const voiceDraft = useActivityTimelineStore((s) => s.voiceDraft);
  const voiceDrafts = useActivityTimelineStore((s) => s.voiceDrafts);
  const setVoiceDraft = useActivityTimelineStore((s) => s.setVoiceDraft);
  const activeIndex = useActivityTimelineStore((s) => s.activeQuestionIndex);
  const setActiveIndex = useActivityTimelineStore((s) => s.setActiveQuestionIndex);
  const activeSessionId = useSessionStore((s) => s.activeSessionId);

  const [selected, setSelected] = useState<Record<number, string[]>>({});
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const questions = pendingQuestion.questions;
  const activeQuestion: QuestionItem | undefined =
    questions.length > 0 ? questions[Math.min(activeIndex, questions.length - 1)] : undefined;

  const toggleOption = (questionIndex: number, label: string, multiple: boolean) => {
    setSelected((prev) => {
      const current = prev[questionIndex] ?? [];
      const next = multiple
        ? current.includes(label)
          ? current.filter((value) => value !== label)
          : [...current, label]
        : current.includes(label)
          ? []
          : [label];
      return { ...prev, [questionIndex]: next };
    });
  };

  const submit = async (skipped: boolean) => {
    if (submitting) return;
    if (activeSessionId === null) {
      setSubmitError(ASK_USER_COPY.submitFailed);
      return;
    }
    const answers: UserQuestionAnswer[] = skipped
      ? []
      : questions.map((question, index) => ({
          questionIndex: index,
          header: question.header,
          selected: selected[index] ?? [],
          // Each question keeps its own typed/spoken draft across tab switches.
          customText: (voiceDrafts[index] ?? "").trim() || undefined,
        }));
    try {
      setSubmitting(true);
      setSubmitError(null);
      await submitUserAnswer(
        activeSessionId,
        pendingQuestion.turnId,
        pendingQuestion.callId,
        answers,
        skipped
      );
    } catch (e) {
      console.warn("[AskUserDrawer] Failed to submit answer:", e);
      setSubmitError(ASK_USER_COPY.submitFailed);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Drawer
      open={!minimized}
      onClose={onMinimize}
      backdrop={false}
      height={48}
      ariaLabel={ASK_USER_COPY.awaitingBanner}
      bodyClassName="px-6 py-3"
      title={
        <span className="font-mono text-[11px] font-semibold uppercase tracking-widest text-[rgb(var(--foreground-muted))]">
          {ASK_USER_COPY.progress(activeIndex, questions.length)}
          {activeQuestion ? ` · ${activeQuestion.header}` : ""}
        </span>
      }
      footer={
        <div className="flex items-center justify-end gap-2 border-t border-[rgba(var(--accent),0.08)] px-6 py-3">
          {submitError && (
            <span role="alert" className="mr-auto text-[11px] text-[rgb(var(--error))]">
              {submitError}
            </span>
          )}
          <button
            type="button"
            disabled={submitting}
            onClick={() => void submit(true)}
            className="rounded-lg px-3.5 py-1.5 text-[12px] font-semibold text-[rgb(var(--foreground-muted))] transition-colors hover:bg-[rgba(var(--foreground),0.06)] hover:text-[rgb(var(--foreground))] disabled:cursor-not-allowed disabled:opacity-60"
          >
            {ASK_USER_COPY.skip}
          </button>
          <button
            type="button"
            disabled={submitting}
            onClick={() => void submit(false)}
            className="rounded-lg bg-[rgba(var(--accent),0.16)] px-3.5 py-1.5 text-[12px] font-semibold text-[rgb(var(--accent))] transition-colors hover:bg-[rgba(var(--accent),0.26)] disabled:cursor-not-allowed disabled:opacity-60"
          >
            {ASK_USER_COPY.submit}
          </button>
        </div>
      }
    >
      {activeQuestion && (
        <div className="flex flex-col gap-3">
          {questions.length > 1 && (
            <div className="flex flex-wrap gap-1.5">
              {questions.map((question, index) => (
                <button
                  key={`${question.header}-${index}`}
                  type="button"
                  onClick={() => setActiveIndex(index)}
                  aria-pressed={index === activeIndex}
                  className={
                    index === activeIndex
                      ? "rounded-full bg-[rgba(var(--accent),0.16)] px-2.5 py-1 text-[11px] font-semibold text-[rgb(var(--accent))]"
                      : "rounded-full bg-[rgba(var(--foreground),0.05)] px-2.5 py-1 text-[11px] font-medium text-[rgb(var(--foreground-muted))]"
                  }
                >
                  {question.header}
                </button>
              ))}
            </div>
          )}

          <p className="text-[13px] font-medium text-[rgb(var(--foreground))]">
            {activeQuestion.question}
          </p>

          <Confirmation
            options={activeQuestion.options.map((option) => ({
              label: option.label,
              description: option.description,
              selected: (selected[activeIndex] ?? []).includes(option.label),
              onToggle: () =>
                toggleOption(activeIndex, option.label, activeQuestion.multiple),
            }))}
          />

          <input
            type="text"
            value={voiceDraft}
            onChange={(e) => setVoiceDraft(e.target.value)}
            placeholder={ASK_USER_COPY.inputPlaceholder}
            aria-label={ASK_USER_COPY.inputAriaLabel}
            className="w-full rounded-lg bg-[rgba(var(--foreground),0.05)] px-3 py-2 text-[12px] text-[rgb(var(--foreground))] placeholder:text-[rgb(var(--foreground-muted))]/70 focus:outline-none focus:ring-1 focus:ring-[rgb(var(--accent))]"
          />
        </div>
      )}
    </Drawer>
  );
}
