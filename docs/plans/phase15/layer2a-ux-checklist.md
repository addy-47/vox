# Layer 2A UX Checklist

> Rationale in `layer2a-ux-plan.md`. Specs already amended (dictation/cli).

## G1 — Session lifecycle (Backend)

- Depends on: spec commit.
- `config` dictation settings — NEW `session_idle_timeout_secs` (default 300, 0=off); `output_mode` deserialization migrates `"tray"`→`Paste`
- `pipeline/dictation/ptt.rs` + `transcript.rs` — utterance finalize loops to `Listening`; session-end paths (toggle-off, hold-release, idle expiry)
- `core/state.rs` (or atomics) — last-speech-activity timestamp for rolling idle; idle watcher task
- `services/dictation/output_router.rs` — Tray arm deleted; `Echo`/`Stdout` arms unchanged
- `services/dictation/hotkey.rs` — feedback show on session start in every mode (remove is_tray gate)
- Done: lint + desktop/Android clippy clean

## G2 — Toasts (Backend)

- Depends on: G1 (independent files, same session sequential).
- NEW core `services/notifications/desktop_toast.rs` — notify-send/osascript/windows dispatch moved from shell
- `app/src-tauri/src/toast.rs` — thin wrappers, public signatures preserved
- `cli/vox-cli/src/ports.rs` — CliAlertSink real delivery (print-id/replace-id), stderr kept
- dictation partial hook — replaceable card live-preview updates
- Done: lint + clippy vox-core/vox-cli/Vox + Android clean

## G3 — HUD pill (Frontend)

- Depends on: G1 session semantics (states unchanged for HUD: Listening/Thinking/Ready).
- `app/src/halo/**` — top-center minimal pill; waveform-until-first-word; vendored StreamingText (accent token); copy/history/mic (verify existing Footer first)
- shell window positioning — top-center per monitor
- Done: `pnpm build` + frontend unit tests green

## G4 — Seams (Test)

- Depends on: G1+G2 (G3 for pill tests).
- Session lifecycle integration subtests; toast construction tests; HUD state tests
- Reruns: dictation_headless, control_protocol, dictation_output, cli_e2e whole-binary once each
