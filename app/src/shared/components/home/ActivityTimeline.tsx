import { memo, useState, type ReactElement } from "react";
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
import { PerfProfiler } from "@/shared/lib/voxPerf";

const SUMMARY_MAX_CHARS = 120;

/** Caps one line of text for an always-visible row label. */
function truncateLabel(text: string): string {
  return text.length > SUMMARY_MAX_CHARS ? `${text.slice(0, SUMMARY_MAX_CHARS)}…` : text;
}

/** First line of a tool result, capped, for the always-visible row summary. */
function summarizeCall(call: TimelineCall): string | undefined {
  const firstLine = call.outputPreview?.split("\n", 1)[0]?.trim();
  return firstLine ? truncateLabel(firstLine) : undefined;
}

/** Reads a non-empty string argument from a call's dispatch arguments. */
function stringArg(args: unknown, key: string): string | undefined {
  if (typeof args !== "object" || args === null) return undefined;
  const value = (args as Record<string, unknown>)[key];
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

/**
 * Primary row label. `bash` shows the model's human description; rows without
 * one (old persisted calls) fall back to the truncated command, then the name.
 */
function callLabel(call: TimelineCall): string {
  if (call.toolName === "load_skill") {
    const skillName = stringArg(call.args, "name");
    return skillName ? `load_skill: ${skillName}` : call.toolName;
  }
  if (call.toolName !== "bash") return call.toolName;
  const description = call.description?.trim();
  if (description) return description;
  const command = stringArg(call.args, "command");
  return command ? truncateLabel(command) : call.toolName;
}

/** Parses a call's persisted metadata JSON, tolerating absent or malformed values. */
function parseMetadata(metadata?: string): Record<string, unknown> {
  if (!metadata) return {};
  try {
    const parsed: unknown = JSON.parse(metadata);
    return typeof parsed === "object" && parsed !== null
      ? (parsed as Record<string, unknown>)
      : {};
  } catch (e) {
    console.debug("[ActivityTimeline] Unparseable call metadata:", e);
    return {};
  }
}

/** Reads the background task id persisted in a call's metadata JSON. */
function parseTaskId(metadata?: string): string | null {
  const taskId = parseMetadata(metadata).taskId;
  return typeof taskId === "string" ? taskId : null;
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
        className="self-start rounded-md bg-[rgba(var(--info),0.12)] px-2 py-0.5 font-mono text-[11px] font-semibold text-[rgb(var(--info))] transition-colors hover:bg-[rgba(var(--info),0.2)] disabled:opacity-60"
      >
        {error ? ACTIVITY_COPY.retry : ACTIVITY_COPY.viewLog}
      </button>
      {error && (
        <p role="alert" className="text-[11px] text-[rgb(var(--error))]">
          {error}
        </p>
      )}
      {log !== null && (
        <pre className="max-h-40 overflow-auto rounded-md bg-[rgba(var(--foreground),0.05)] p-2 font-mono text-[11px] leading-relaxed">
          {log}
        </pre>
      )}
    </div>
  );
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
          name={callLabel(call)}
          status={call.status}
          summary={summarizeCall(call)}
          error={call.error}
          actions={
            taskId && call.status === "backgrounded" ? (
              <TaskLogTail taskId={taskId} />
            ) : undefined
          }
          detail={
            call.outputPreview ? (
              <pre className="max-h-40 overflow-auto rounded-md bg-[rgba(var(--foreground),0.05)] p-2 font-mono text-[11px]">
                {call.outputPreview}
              </pre>
            ) : undefined
          }
        />
      );
    })}
  </ChainOfThought>
));
StepGroupView.displayName = "StepGroupView";

/** Renders a turn's step groups without the live-timeline root. */
export const ActivityGroupList = memo(({ groups }: { groups: ActivityStepGroup[] }) => (
  <>
    {groups.map((group) => (
      <StepGroupView key={group.groupId} group={group} />
    ))}
  </>
));
ActivityGroupList.displayName = "ActivityGroupList";

/**
 * Frameless agent activity timeline: live step groups with parallel call
 * clusters, six statuses, expandable output previews, and clickable artifact
 * links. Renders directly on the ambient field (no card bubble).
 */
export const ActivityTimeline = memo(() => {
  const stepGroups = useActivityTimelineStore((s) => s.stepGroups);
  const artifacts = useActivityTimelineStore((s) => s.artifacts);
  const [artifactError, setArtifactError] = useState<SessionArtifactSummary | null>(null);

  const handleOpenArtifact = async (summary: SessionArtifactSummary) => {
    try {
      setArtifactError(null);
      const document = await readArtifact(summary.sessionId, summary.filename);
      useSessionPanelUiStore.getState().openArtifact(document);
    } catch (e) {
      console.warn("[ActivityTimeline] Failed to load artifact:", e);
      setArtifactError(summary);
    }
  };

  if (stepGroups.length === 0 && artifacts.length === 0) return null;

  return (
    <PerfProfiler id="ActivityTimeline">
    <div
      data-testid="activity-timeline"
      className="flex w-full flex-col gap-3 bg-transparent text-left"
    >
      <ActivityGroupList groups={stepGroups} />

      {artifacts.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          {artifacts.map((artifact) => (
            <Artifact
              key={artifact.filename}
              title={artifact.title}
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
    </PerfProfiler>
  );
});

ActivityTimeline.displayName = "ActivityTimeline";
