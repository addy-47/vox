export const GOVERNOR_LABELS: Record<string, string> = {
  powersave: "Power Saver",
  performance: "High Performance",
  schedutil: "Balanced",
  ondemand: "Adaptive",
};

export const HOME_CONTROLS_COPY = {
  engage: {
    ariaLabel: "Engage Vox",
    stopAriaLabel: "Stop Vox",
    stopTurnAriaLabel: "Stop current turn (Esc)",
  },
  passive: {
    pauseAriaLabel: "Pause Vox",
    resumeAriaLabel: "Resume Vox",
    pauseTooltip: "Pause Audio & Passthrough",
    resumeTooltip: "Resume Audio & Passthrough",
  },
  ptt: {
    micAriaLabel: "Hold to Talk (Push-To-Talk)",
    micTooltip: "Hold or Tap to Talk",
  },
  error: {
    reconnectAriaLabel: "Reconnect Vox Session",
    reconnectLabel: "Reconnect",
    reconnectTooltip: "Attempt Session Reconnection",
  },
  textMode: {
    toggleAriaLabel: "Toggle Text Input Mode",
    toggleTooltip: "Type Query (Text Input)",
    placeholder: "Type a message to Vox...",
    sendAriaLabel: "Send Message",
    sendTooltip: "Send",
    discardAriaLabel: "Discard & Close",
    discardTooltip: "Discard & Close",
    muteSpeakerAriaLabel: "Mute Speaker Output",
    muteSpeakerTooltip: "Mute Speaker Output",
    unmuteSpeakerAriaLabel: "Unmute Speaker Output",
    unmuteSpeakerTooltip: "Unmute Speaker Output",
    muteMicAriaLabel: "Mute Microphone",
    muteMicTooltip: "Mute Microphone",
    unmuteMicAriaLabel: "Unmute Microphone",
    unmuteMicTooltip: "Unmute Microphone",
  },
  temporary: {
    toggleAriaLabel: "Toggle Incognito Mode",
    toggleTooltip: "Incognito Mode (RAM only — nothing saved to disk)",
    activeBadge: "Incognito",
  },
  /** Prefix on the Home error banner shown when the rocket dial to the paired host fails. */
  remoteFailurePrefix: "Remote connect failed:",
  /**
   * Host-side status for the remote link (`RemoteLinkState` → badge). The
   * single status badge carries remote state; there is no separate REMOTE
   * kicker.
   */
  remoteStatus: {
    connected: "Remote Session",
    reconnecting: "Reconnecting",
    connecting: "Linking",
    failed: "Remote Failed",
  },
  /** Accessible name for the pipeline status capsule. */
  statusAriaLabel: (label: string) => `Vox Status: ${label}`,
} as const;

export const ERROR_BANNER_COPY = {
  dismissButton: "Dismiss",
} as const;

export const DIALOGUE_COPY = {
  userBadge: "USER",
  assistantBadge: "VOX",
  readMore: "Read more",
  readLess: "Show less",
  toolCallInputs: "Inputs:",
  toolCallOutputs: "Output:",
} as const;

export const ASK_USER_COPY = {
  awaitingBanner: "Question awaiting answer",
  inputPlaceholder: "Type or speak your answer...",
  inputAriaLabel: "Answer to the current question",
  skip: "Skip",
  submit: "Submit",
  submitFailed: "Could not submit your answer.",
  progress: (index: number, total: number) => `${index + 1} of ${total}`,
} as const;

export const ARTIFACT_COPY = {
  viewerAria: "Artifact viewer",
  markdownBadge: "Markdown",
  close: "Close artifact",
  copy: "Copy",
} as const;

export const ACTIVITY_COPY = {
  step: (index: number) => `Step ${index}`,
  toolSingular: "tool",
  toolPlural: "tools",
  usedTools: (count: number) => (count === 1 ? "Used 1 tool" : `Used ${count} tools`),
  runningTools: (done: number, total: number) =>
    total === 1 ? "Running 1 tool" : `Running ${done} of ${total} tools`,
  failedTools: (failed: number, total: number) =>
    total === 1
      ? "1 tool failed"
      : `${failed} of ${total} tools failed`,
  viewLog: "View log",
  retry: "Retry",
  lineRange: (start: number, end: number) => `lines ${start}–${end}`,
  artifactLoadFailed: "Could not open the artifact.",
  taskLogFailed: "Could not load the task log.",
} as const;

