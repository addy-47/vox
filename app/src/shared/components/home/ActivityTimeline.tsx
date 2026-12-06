import { memo, useState, type ReactElement, type ReactNode } from "react";
import { Artifact, ChainOfThought, Tool } from "@/shared/components/ai-elements";
import {
  useActivityTimelineStore,
  type ActivityStepGroup,
  type TimelineCall,
} from "@/store/activityTimelineStore";
import { useSessionPanelUiStore } from "@/store/sessionPanelUiStore";
import { readArtifact } from "@/services/artifactService";
import { getTaskLogTail } from "@/services/pipelineService";
import { ACTIVITY_COPY } from "@/data/homeCopy";
import type { SessionArtifactSummary } from "@/services/eventsService";

const SUMMARY_MAX_CHARS = 120;

/** First line of a tool result, capped, for the always-visible row summary. */
function summarizeCall(call: TimelineCall): string | undefined {
  const firstLine = call.outputPreview?.split("\n", 1)[0]?.trim();
  if (!firstLine) return undefined;
  return firstLine.length > SUMMARY_MAX_CHARS
    ? `${firstLine.slice(0, SUMMARY_MAX_CHARS)}…`
    : firstLine;
}

/** Reads the background task id persisted in a call's metadata JSON. */
function parseTaskId(metadata?: string): string | null {
  if (!metadata) return null;
  try {
    const parsed = JSON.parse(metadata) as { taskId?: unknown };
    return typeof parsed.taskId === "string" ? parsed.taskId : null;
  } catch (e) {
    console.debug("[ActivityTimeline] Unparseable call metadata:", e);
    return null;
  }
}

/** On-demand tail of a background task log; never fetched until expanded. */
function TaskLogTail({ taskId }: { taskId: string }): ReactElement {
  const [log, setLog] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const handleViewLog = async () => {
    if (loading) return;
    setLoading(true);
    setError(null);
    try {
      setLog(await getTaskLogTail(taskId));
    } catch (e) {
      console.warn("[ActivityTimeline] Failed to read task log tail:", e);
      setError(ACTIVITY_COPY.taskLogFailed);
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="flex flex-col gap-1">
      <button
        type="button"
        onClick={() => void handleViewLog()}
        disabled={loading}
        className="self-start rounded-md bg-[rgba(var(--info),0.12)] px-2 py-0.5 font-mono text-[10px] font-semibold text-[rgb(var(--info))] transition-colors hover:bg-[rgba(var(--info),0.2)] disabled:opacity-60"
      >
        {error ? ACTIVITY_COPY.retry : ACTIVITY_COPY.viewLog}
      </button>
      {error && (
        <p role="alert" className="text-[10px] text-[rgb(var(--error))]">
          {error}
        </p>
      )}
      {log !== null && (
        <pre className="max-h-40 overflow-auto rounded-md bg-[rgba(var(--foreground),0.05)] p-2 font-mono text-[10px] leading-relaxed">
          {log}
        </pre>
      )}
    </div>
  );
}

/** Tool-specific expandable body: line bounds, unified diff, output preview. */
function toolDetail(call: TimelineCall): ReactNode {
  const args = (call.args ?? {}) as Record<string, unknown>;

  if (call.toolName === "read_file") {
    const offset = typeof args.offset === "number" ? args.offset : 1;
    const limit = typeof args.limit === "number" ? args.limit : 500;
    return (
      <div className="flex flex-col gap-1 font-mono text-[10px]">
        {typeof args.path === "string" && <span className="truncate">{args.path}</span>}
        <span className="text-[rgb(var(--foreground-muted))]">
          {ACTIVITY_COPY.lineRange(offset, offset + limit - 1)}
        </span>
        {call.outputPreview && (
          <pre className="max-h-40 overflow-auto rounded-md bg-[rgba(var(--foreground),0.05)] p-2">
            {call.outputPreview}
          </pre>
        )}
      </div>
    );
  }

  if (call.toolName === "edit_file") {
    const edits = Array.isArray(args.edits)
      ? (args.edits as Array<{ old_text?: string; new_text?: string }>)
      : [];
    return (
      <div className="flex flex-col gap-1 font-mono text-[10px]">
        {typeof args.path === "string" && <span className="truncate">{args.path}</span>}
        {edits.map((edit, index) => (
          <div key={index} className="flex flex-col">
            <span className="whitespace-pre-wrap text-[rgb(var(--error))]">
              - {edit.old_text ?? ""}
            </span>
            <span className="whitespace-pre-wrap text-[rgb(var(--success))]">
              + {edit.new_text ?? ""}
            </span>
          </div>
        ))}
        {call.outputPreview && (
          <pre className="max-h-40 overflow-auto rounded-md bg-[rgba(var(--foreground),0.05)] p-2">
            {call.outputPreview}
          </pre>
        )}
      </div>
    );
  }

  return call.outputPreview ? (
    <pre className="max-h-40 overflow-auto rounded-md bg-[rgba(var(--foreground),0.05)] p-2 font-mono text-[10px]">
      {call.outputPreview}
    </pre>
  ) : null;
}

const StepGroupView = memo(({ group }: { group: ActivityStepGroup }) => (
  <ChainOfThought
    testId="activity-step-group"
    label={ACTIVITY_COPY.step(group.stepIndex + 1)}
    meta={`${group.calls.length} ${
      group.calls.length === 1 ? ACTIVITY_COPY.toolSingular : ACTIVITY_COPY.toolPlural
    }`}
  >
    {group.calls.map((call) => {
      const taskId = parseTaskId(call.metadata);
      return (
        <Tool
          key={call.callId}
          callId={call.callId}
          name={call.toolName}
          status={call.status}
          summary={summarizeCall(call)}
          error={call.error}
          actions={
            taskId && call.status === "backgrounded" ? (
              <TaskLogTail taskId={taskId} />
            ) : undefined
          }
          detail={toolDetail(call)}
        />
      );
    })}
  </ChainOfThought>
));
StepGroupView.displayName = "StepGroupView";

/**
 * Frameless agent activity timeline: live step groups with parallel call
 * clusters, six statuses, tool-specific expanders, and clickable artifact
 * links. Renders directly on the ambient field (no card bubble).
 */
export const ActivityTimeline = memo(() => {
  const stepGroups = useActivityTimelineStore((s) => s.stepGroups);
  const artifacts = useActivityTimelineStore((s) => s.artifacts);
  const [artifactError, setArtifactError] = useState<SessionArtifactSummary | null>(null);

  const handleOpenArtifact = async (summary: SessionArtifactSummary) => {
    try {
      setArtifactError(null);
      const document = await readArtifact(summary.artifactId);
      useSessionPanelUiStore.getState().openArtifact(document);
    } catch (e) {
      console.warn("[ActivityTimeline] Failed to load artifact:", e);
      setArtifactError(summary);
    }
  };

  if (stepGroups.length === 0 && artifacts.length === 0) return null;

  return (
    <div
      data-testid="activity-timeline"
      className="flex w-full flex-col gap-3 bg-transparent text-left"
    >
      {stepGroups.map((group) => (
        <StepGroupView key={group.groupId} group={group} />
      ))}

      {artifacts.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          {artifacts.map((artifact) => (
            <Artifact
              key={artifact.artifactId}
              title={artifact.title}
              kind={artifact.kind}
              onClick={() => void handleOpenArtifact(artifact)}
            />
          ))}
        </div>
      )}

      {artifactError && (
        <div className="flex items-center gap-2 text-[11px] text-[rgb(var(--error))]">
          <span role="alert">{ACTIVITY_COPY.artifactLoadFailed}</span>
          <button
            type="button"
            onClick={() => void handleOpenArtifact(artifactError)}
            className="font-semibold underline underline-offset-2"
          >
            {ACTIVITY_COPY.retry}
          </button>
        </div>
      )}
    </div>
  );
});

ActivityTimeline.displayName = "ActivityTimeline";
