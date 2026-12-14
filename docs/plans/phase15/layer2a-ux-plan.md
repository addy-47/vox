# Layer 2A UX · Session Lifecycle, Toasts, HUD Pill

> Specs amended first (this commit): `dictation-spec.md` RULE-DICT-03
> (session/utterance lifecycle, rolling `session_idle_timeout_secs`
> default 300s), RULE-DICT-05 (destinations Paste|Clipboard|Stdout,
> legacy `tray`→Paste migration, feedback orthogonal), RULE-DICT-08
> (auto-detected paste transport), §5.3 feedback surface; `cli-spec.md`
> RULE-CLI-07 (tray legacy migration pointer). HITL decisions
> 2026-12-14: session+utterance insert, rolling 5-min idle, all-platform
> toasts, GUI pill now + ksni Layer 3, hybrid waveform.

## Batches

### G1 — Core session lifecycle (Backend)

- Settings: `dictation.session_idle_timeout_secs` (default 300, 0=disable);
  `output_mode` legacy `"tray"` migrates to `Paste` on load, never written back.
- PTT: toggle/hold opens session (`Listening`); per-utterance silence
  finalizes + inserts + returns to `Listening`; session ends on
  toggle-off / hold-release / rolling idle expiry (finalizes pending
  utterance first, then `Ready`).
- Remove `Tray` delivery arm; feedback (HUD show) on session start in
  every mode. Passive mode behavior unchanged.
- Done: lint + desktop/Android clippy; subject
  `feat(dictation): open sessions across utterances with rolling idle end`.

### G2 — OS toasts everywhere (Backend)

- Shared desktop-toast dispatch moved to core notifications; shell
  `toast.rs` becomes thin wrappers with signatures preserved.
- `CliAlertSink`: real desktop delivery (Linux `notify-send`
  `--print-id`/`--replace-id`, macOS `osascript`, Windows toast);
  stderr line kept; missing binary ⇒ 0 ⇒ existing fallback semantics.
- Live partial preview updates the replaceable card (throttled by change).
- Done: lint + clippy both crates + Android; subject
  `feat(notifications): deliver cli alerts as os native toasts`.

### G3 — GUI HUD pill (Frontend)

- Top-center minimal pill: waveform only until first word, then
  streaming text (vendored assistant-ui StreamingText, blue→accent
  token swap, license verified at vendor time); auto-scroll, copy
  action, recent-transcript navigation, mic button (verify existing
  Footer surface first). Shell window positioning top-center.
- Done: frontend build + unit tests; subject
  `feat(tray): restyle hud as top-center streaming pill`.

### G4 — Seams (Test Engineer)

- Session lifecycle integration: multi-utterance one-press insert,
  rolling idle end (short seeded timeout), toggle-end.
- Toast command construction (pure fns / PATH fake notify-send if traced deterministic).
- HUD pill state tests per existing frontend patterns.
- Reruns: dictation_headless, control_protocol, dictation_output, cli_e2e.
