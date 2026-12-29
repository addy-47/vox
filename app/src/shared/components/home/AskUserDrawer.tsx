import { memo, useState } from "react";
import { Mic } from "lucide-react";
import { Drawer } from "@/shared/ui/Drawer";
import { Confirmation } from "@/shared/components/ai-elements";
import { useActivityTimelineStore, type PendingQuestion } from "@/store/activityTimelineStore";
import { useSessionStore } from "@/store/sessionStore";
import { submitUserAnswer } from "@/services/pipelineService";
import { ASK_USER_COPY } from "@/data/homeCopy";
import { cn } from "@/shared/lib/utils";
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
      bodyClassName="px-6 py-4"
      title={
        <div className="flex items-center gap-2.5">
          {activeQuestion?.header && (
            <span className="font-sans text-[12px] font-semibold uppercase tracking-wider text-[rgb(var(--accent))]">
              {activeQuestion.header}
            </span>
          )}
          {questions.length > 1 && (
            <span className="font-mono text-[11px] text-[rgb(var(--foreground-muted))]/75">
              {ASK_USER_COPY.progress(activeIndex, questions.length)}
            </span>
          )}
        </div>
      }
      footer={
        <div className="border-t border-[rgba(var(--border),0.06)] px-6 py-3.5">
          <div className="mx-auto flex w-full max-w-2xl items-center justify-end gap-2.5">
            {submitError && (
              <span role="alert" className="mr-auto font-sans text-[12px] text-[rgb(var(--error))]">
                {submitError}
              </span>
            )}
            <button
              type="button"
              disabled={submitting}
              onClick={() => void submit(true)}
              className="rounded-lg px-3.5 py-2 font-sans text-[12px] font-medium text-[rgb(var(--foreground-muted))] transition-colors hover:bg-[rgba(var(--foreground),0.06)] hover:text-[rgb(var(--foreground))] disabled:cursor-not-allowed disabled:opacity-60"
            >
              {ASK_USER_COPY.skip}
            </button>
            <button
              type="button"
              disabled={submitting}
              onClick={() => void submit(false)}
              className="rounded-lg bg-[rgb(var(--accent))] px-4 py-2 font-sans text-[12px] font-semibold text-[rgb(var(--accent-foreground))] transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-55"
            >
              {ASK_USER_COPY.submit}
            </button>
          </div>
        </div>
      }
    >
      {activeQuestion && (
        <div className="mx-auto flex w-full max-w-2xl flex-col gap-4">
          {questions.length > 1 && (
            <div
              role="tablist"
              className="flex items-center gap-4 border-b border-[rgba(var(--border),0.08)]"
            >
              {questions.map((question, index) => (
                <button
                  key={`${question.header}-${index}`}
                  type="button"
                  role="tab"
                  aria-selected={index === activeIndex}
                  aria-pressed={index === activeIndex}
                  onClick={() => setActiveIndex(index)}
                  className={cn(
                    "-mb-px border-b-2 pb-2 font-sans text-[12px] font-medium transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-[rgb(var(--accent))]",
                    index === activeIndex
                      ? "border-[rgb(var(--accent))] text-[rgb(var(--foreground))]"
                      : "border-transparent text-[rgb(var(--foreground-muted))] hover:text-[rgb(var(--foreground))]"
                  )}
                >
                  {question.header}
                </button>
              ))}
            </div>
          )}

          <p className="font-sans text-[15px] font-medium leading-relaxed text-[rgb(var(--foreground))]">
            {activeQuestion.question}
          </p>

          {activeQuestion.options.length > 0 && (
            <Confirmation
              multiple={activeQuestion.multiple}
              options={activeQuestion.options.map((option) => ({
                label: option.label,
                description: option.description,
                selected: (selected[activeIndex] ?? []).includes(option.label),
                onToggle: () =>
                  toggleOption(activeIndex, option.label, activeQuestion.multiple),
              }))}
            />
          )}

          <div className="flex items-center gap-2.5 rounded-xl border border-[rgba(var(--border),0.08)] bg-[rgba(var(--foreground),0.03)] px-3.5 py-2.5 focus-within:border-[rgba(var(--accent),0.5)]">
            <Mic
              size={14}
              aria-hidden
              className="shrink-0 text-[rgb(var(--accent))]/75"
            />
            <input
              type="text"
              value={voiceDraft}
              onChange={(e) => setVoiceDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void submit(false);
                }
              }}
              placeholder={ASK_USER_COPY.inputPlaceholder}
              aria-label={ASK_USER_COPY.inputAriaLabel}
              className="w-full bg-transparent font-sans text-[13px] text-[rgb(var(--foreground))] placeholder:text-[rgb(var(--foreground-muted))]/65 focus:outline-none"
            />
          </div>
        </div>
      )}
    </Drawer>
  );
}
