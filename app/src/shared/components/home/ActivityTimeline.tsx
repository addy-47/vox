import { memo, useMemo, useState, type ReactElement } from "react";
import { Loader2, Wrench, AlertCircle } from "lucide-react";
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
const COMMAND_PREVIEW_MAX_CHARS = 72;

/** Caps one line of text for an always-visible row label. */
function truncateLabel(text: string, maxChars = SUMMARY_MAX_CHARS): string {
  return text.length > maxChars ? `${text.slice(0, maxChars)}…` : text;
}

/** Concise single-line bash command preview shown alongside a human description. */
function bashCommandPreview(call: TimelineCall): string | undefined {
  if (call.toolName !== "bash") return undefined;
  if (!call.description?.trim()) return undefined;
  const command = stringArg(call.args, "command");
  if (!command) return undefined;
  const singleLine = command.replace(/\s+/g, " ").trim();
  return truncateLabel(singleLine, COMMAND_PREVIEW_MAX_CHARS);
}

/** Formats call duration for finished/settled calls; keeps 0 ms visible on failures. */
function formatDuration(call: TimelineCall): string | undefined {
  if (call.status === "pending" || call.status === "running") return undefined;
  if (!Number.isFinite(call.durationMs)) return undefined;
  const ms = Math.max(0, Math.round(call.durationMs));
  if (ms < 1000) return `${ms} ms`;
  return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`;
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

/** Computes one clean summary label across all tool calls in a turn. */
function summarizeGroups(groups: ActivityStepGroup[]): {
  label: string;
  hasRunning: boolean;
  hasFailure: boolean;
} {
  let total = 0;
  let running = 0;
  let completed = 0;
  let failed = 0;
  for (const group of groups) {
    for (const call of group.calls) {
      total += 1;
      if (call.status === "running" || call.status === "pending") running += 1;
      else if (call.status === "completed" || call.status === "backgrounded") completed += 1;
      else if (call.status === "failed") failed += 1;
    }
  }
  if (running > 0) {
    return {
      label: ACTIVITY_COPY.runningTools(completed + failed, total),
      hasRunning: true,
      hasFailure: failed > 0,
    };
  }
  if (failed > 0) {
    return {
      label: ACTIVITY_COPY.failedTools(failed, total),
      hasRunning: false,
      hasFailure: true,
    };
  }
  return {
    label: ACTIVITY_COPY.usedTools(total),
    hasRunning: false,
    hasFailure: false,
  };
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
        className="self-start rounded-md bg-[rgba(var(--info),0.10)] px-2 py-0.5 font-sans text-[11px] font-medium text-[rgb(var(--info))] transition-colors hover:bg-[rgba(var(--info),0.18)] disabled:opacity-60"
      >
        {error ? ACTIVITY_COPY.retry : ACTIVITY_COPY.viewLog}
      </button>
      {error && (
        <p role="alert" className="text-[11px] text-[rgb(var(--error))]">
          {error}
        </p>
      )}
      {log !== null && (
        <pre className="max-h-40 overflow-auto rounded-md border border-[rgba(var(--border),0.06)] bg-[rgba(var(--foreground),0.03)] p-2 font-mono text-[11px] leading-relaxed">
          {log}
        </pre>
      )}
    </div>
  );
}

/**
 * Renders one parallel group cluster inside the collapsible ToolGroup without
 * repeating noisy "STEP 1 / STEP 2" headers. Preserves `activity-step-group`.
 */
const StepGroupCluster = memo(({ group }: { group: ActivityStepGroup }) => (
  <div data-testid="activity-step-group" className="flex flex-col gap-0.5">
    {group.calls.map((call) => {
      const taskId = parseTaskId(call.metadata);
      return (
        <Tool
          key={call.callId}
          callId={call.callId}
          name={callLabel(call)}
          status={call.status}
          commandPreview={bashCommandPreview(call)}
          durationLabel={formatDuration(call)}
          summary={summarizeCall(call)}
          error={call.error}
          actions={
            taskId && call.status === "backgrounded" ? (
              <TaskLogTail taskId={taskId} />
            ) : undefined
          }
          detail={
            call.outputPreview ? (
              <pre className="max-h-40 overflow-auto rounded-md border border-[rgba(var(--border),0.06)] bg-[rgba(var(--foreground),0.03)] p-2 font-mono text-[11px] leading-relaxed">
                {call.outputPreview}
              </pre>
            ) : undefined
          }
        />
      );
    })}
  </div>
));
StepGroupCluster.displayName = "StepGroupCluster";

/**
 * Collapsible ToolGroup over all step groups of a turn (assistant-ui pattern).
 * Shows one calm summary row instead of repeating step numbers per call.
 */
export const ActivityGroupList = memo(({ groups }: { groups: ActivityStepGroup[] }) => {
  const { label, hasRunning, hasFailure } = useMemo(() => summarizeGroups(groups), [groups]);
  if (groups.length === 0) return null;

  const icon = hasRunning ? (
    <Loader2 size={12} aria-hidden className="shrink-0 animate-spin text-[rgb(var(--accent))]" />
  ) : hasFailure ? (
    <AlertCircle size={12} aria-hidden className="shrink-0 text-[rgb(var(--error))]" />
  ) : (
    <Wrench size={12} aria-hidden className="shrink-0 text-[rgb(var(--foreground-muted))]/75" />
  );

  return (
    <ChainOfThought label={label} icon={icon} defaultOpen={true}>
      {groups.map((group) => (
        <StepGroupCluster key={group.groupId} group={group} />
      ))}
    </ChainOfThought>
  );
});
ActivityGroupList.displayName = "ActivityGroupList";

/**
 * Frameless agent activity timeline: single collapsible ToolGroup per turn with
 * quiet Liquid Space rows, expandable output previews, and artifact links.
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
        className="flex w-full flex-col gap-2 bg-transparent text-left"
      >
        <ActivityGroupList groups={stepGroups} />

        {artifacts.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 pt-0.5">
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
