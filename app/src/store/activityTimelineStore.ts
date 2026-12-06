import { create } from "zustand";
import type {
  ActivityCallSummary,
  QuestionItem,
  SessionArtifactSummary,
  ToolActivityPayload,
} from "@/services/eventsService";

/** A tool call held in the live timeline, enriched with dispatch arguments. */
export interface TimelineCall extends ActivityCallSummary {
  args?: unknown;
  startedAt?: number;
}

/** One step group: the calls dispatched together in a single parallel batch. */
export interface ActivityStepGroup {
  groupId: string;
  turnId: number;
  stepIndex: number;
  calls: TimelineCall[];
}

/** The `ask_user` question awaiting an answer, mirrored from `QuestionPrompted`. */
export interface PendingQuestion {
  turnId: number;
  callId: string;
  questions: QuestionItem[];
}

/** Minimal shape shared by `continue_session` and `get_session_timeline` payloads. */
export interface TimelineHydration {
  activities: ActivityCallSummary[];
  artifacts: SessionArtifactSummary[];
}

export interface ActivityTimelineState {
  stepGroups: ActivityStepGroup[];
  pendingQuestion: PendingQuestion | null;
  /** True when the question drawer was minimized; a transcript banner re-opens it. */
  questionMinimized: boolean;
  /** Live STT text bound to the active question input box while AwaitingInput. */
  voiceDraft: string;
  artifacts: SessionArtifactSummary[];

  applyToolActivity: (payload: ToolActivityPayload) => void;
  setQuestionMinimized: (minimized: boolean) => void;
  setVoiceDraft: (text: string) => void;
  clearVoiceDraft: () => void;
  hydrateSession: (result: TimelineHydration) => void;
  hydrateTimeline: (result: TimelineHydration) => void;
  getTurnActivities: (turnId: number) => ActivityCallSummary[];
  reset: () => void;
}

const INITIAL_STATE = {
  stepGroups: [] as ActivityStepGroup[],
  pendingQuestion: null as PendingQuestion | null,
  questionMinimized: false,
  voiceDraft: "",
  artifacts: [] as SessionArtifactSummary[],
};

/** Groups hydrated calls by their parallel group, falling back to one group per call. */
function groupActivities(activities: ActivityCallSummary[]): ActivityStepGroup[] {
  const groups = new Map<string, ActivityStepGroup>();
  for (const call of activities) {
    const groupId = call.parallelGroupId ?? `call-${call.callId}`;
    const existing = groups.get(groupId);
    if (existing) {
      existing.calls.push({ ...call });
    } else {
      groups.set(groupId, { groupId, turnId: 0, stepIndex: 0, calls: [{ ...call }] });
    }
  }
  return [...groups.values()];
}

/** Merges incoming groups into existing ones by groupId, then by callId. */
function mergeGroups(
  current: ActivityStepGroup[],
  incoming: ActivityStepGroup[]
): ActivityStepGroup[] {
  const merged = current.map((group) => ({ ...group, calls: [...group.calls] }));
  const byGroup = new Map(merged.map((group) => [group.groupId, group]));

  for (const group of incoming) {
    const target = byGroup.get(group.groupId);
    if (!target) {
      const copy = { ...group, calls: [...group.calls] };
      merged.push(copy);
      byGroup.set(copy.groupId, copy);
      continue;
    }
    for (const call of group.calls) {
      const index = target.calls.findIndex((existing) => existing.callId === call.callId);
      if (index >= 0) {
        target.calls[index] = { ...call, ...target.calls[index] };
      } else {
        target.calls.push({ ...call });
      }
    }
  }
  return merged;
}

/** Upserts artifact summaries by artifactId, newest metadata win. */
function upsertArtifacts(
  current: SessionArtifactSummary[],
  incoming: SessionArtifactSummary[]
): SessionArtifactSummary[] {
  const map = new Map(current.map((artifact) => [artifact.artifactId, artifact]));
  for (const artifact of incoming) {
    map.set(artifact.artifactId, artifact);
  }
  return [...map.values()];
}

function toMetadata(metadata: unknown): string | undefined {
  if (metadata === undefined || metadata === null) return undefined;
  return typeof metadata === "string" ? metadata : JSON.stringify(metadata);
}

export const useActivityTimelineStore = create<ActivityTimelineState>((set, get) => ({
  ...INITIAL_STATE,

  applyToolActivity: (payload) =>
    set((state) => {
      switch (payload.type) {
        case "step_group_started": {
          const existing = state.stepGroups.find((group) => group.groupId === payload.groupId);
          if (!existing) {
            return {
              stepGroups: [
                ...state.stepGroups,
                {
                  groupId: payload.groupId,
                  turnId: payload.turnId,
                  stepIndex: payload.stepIndex,
                  calls: payload.calls.map((call) => ({ ...call })),
                },
              ],
            };
          }
          return {
            stepGroups: state.stepGroups.map((group) => {
              if (group.groupId !== payload.groupId) return group;
              const calls = [...group.calls];
              for (const call of payload.calls) {
                const index = calls.findIndex((c) => c.callId === call.callId);
                if (index >= 0) calls[index] = { ...call, ...calls[index] };
                else calls.push({ ...call });
              }
              return { ...group, calls };
            }),
          };
        }

        case "call_started":
          return {
            stepGroups: updateCall(state.stepGroups, payload.callId, payload.groupId, payload.turnId, payload.stepIndex, {
              toolName: payload.toolName,
              status: "running",
              args: payload.args,
              startedAt: payload.startedAt,
            }),
          };

        case "call_finished":
          return {
            stepGroups: updateCall(state.stepGroups, payload.callId, undefined, payload.turnId, payload.stepIndex, {
              status: payload.status,
              durationMs: payload.durationMs,
              outputPreview: payload.outputPreview ?? payload.summary,
              error: payload.error,
              metadata: toMetadata(payload.metadata),
            }),
          };

        case "question_prompted":
          return {
            pendingQuestion: {
              turnId: payload.turnId,
              callId: payload.callId,
              questions: payload.questions,
            },
            questionMinimized: false,
            voiceDraft: "",
          };

        case "question_resolved":
          return {
            pendingQuestion:
              state.pendingQuestion?.callId === payload.callId ? null : state.pendingQuestion,
            questionMinimized: false,
            voiceDraft: "",
          };

        case "artifact_ready":
          return { artifacts: upsertArtifacts(state.artifacts, [payload.artifact]) };

        default:
          return {};
      }
    }),

  setQuestionMinimized: (questionMinimized) => set({ questionMinimized }),
  setVoiceDraft: (voiceDraft) => set({ voiceDraft }),
  clearVoiceDraft: () => set({ voiceDraft: "" }),

  hydrateSession: (result) =>
    set({
      stepGroups: groupActivities(result.activities),
      artifacts: upsertArtifacts([], result.artifacts),
      pendingQuestion: null,
      questionMinimized: false,
      voiceDraft: "",
    }),

  hydrateTimeline: (result) =>
    set((state) => ({
      stepGroups: mergeGroups(state.stepGroups, groupActivities(result.activities)),
      artifacts: upsertArtifacts(state.artifacts, result.artifacts),
    })),

  getTurnActivities: (turnId) =>
    get()
      .stepGroups.filter((group) => group.turnId === turnId)
      .flatMap((group) => group.calls),

  reset: () => set({ ...INITIAL_STATE }),
}));

/**
 * Applies a patch to the call with `callId`, creating it in `groupId` when it is
 * not yet tracked. Group identity always comes from the payload groupId; a
 * finished call is located by callId alone because CallFinished carries no group.
 */
function updateCall(
  groups: ActivityStepGroup[],
  callId: string,
  groupId: string | undefined,
  turnId: number,
  stepIndex: number,
  patch: Partial<TimelineCall>
): ActivityStepGroup[] {
  const alreadyTracked = groups.some((group) =>
    group.calls.some((call) => call.callId === callId)
  );
  const next = groups.map((group) => {
    const index = group.calls.findIndex((call) => call.callId === callId);
    if (index < 0) return group;
    const calls = [...group.calls];
    calls[index] = { ...calls[index], ...patch };
    return { ...group, calls };
  });
  if (alreadyTracked || !groupId) return next;

  const target = next.find((group) => group.groupId === groupId);
  if (target) {
    return next.map((group) =>
      group.groupId === groupId
        ? {
            ...group,
            calls: [
              ...group.calls,
              { callId, toolName: "", status: "pending", durationMs: 0, ...patch },
            ],
          }
        : group
    );
  }
  return [
    ...next,
    {
      groupId,
      turnId,
      stepIndex,
      calls: [{ callId, toolName: "", status: "pending", durationMs: 0, ...patch }],
    },
  ];
}
