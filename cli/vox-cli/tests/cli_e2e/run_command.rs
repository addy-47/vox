//! `vox run` subtests: prompt resolution, output formats, stream purity,
//! and `ask_user` handling, all through the real `vox` binary against the
//! fake loopback provider.

use std::{process::Command, time::Duration};

use serde_json::Value;

use super::{
    base_command,
    fake_llm::{seed_fake_llm_config, FakeLlm, Script},
    lossy, run_bounded, run_bounded_with_stdin, vox_bin, TempRoot,
};

const RUN_TIMEOUT: Duration = Duration::from_secs(60);

fn run_cmd(root: &TempRoot) -> Command {
    let mut cmd = base_command(&root.dir);
    cmd.arg("run");
    cmd
}

/// Every non-empty stdout line must be a JSON object emitted by the CLI
/// renderer (each carries a `type`), never a log line.
fn parse_json_lines(stdout: &str) -> Vec<Value> {
    let events: Vec<Value> = stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("stdout line must be pure JSON ({e}): {line:?}"))
        })
        .collect();
    assert!(
        events.iter().all(|event| event.get("type").is_some()),
        "every stdout line must be a CLI event object: {stdout}"
    );
    events
}

/// PURPOSE:  A piped prompt must reach the harness and streamed tokens must
///           reach stdout, or `echo ... | vox run` silently does nothing
///           (RULE-CLI-09).
/// SCENARIO: Temp VOX_HOME pointed at a fake SSE provider; spawn `vox run`
///           with no message and the prompt written to stdin, then closed.
/// SEAM:     vox run -> resolve_prompt(piped stdin) -> headless harness ->
///           LLM transport -> Renderer -> stdout, exit code.
/// ASSERTS:  Exit 0; stdout contains the scripted token exactly once.
/// CLASS:    contract
/// REQUIRES: none (loopback fake provider inside the test process).
/// MUTANT:   In Renderer::render_text (run.rs), delete the
///           `IpcEvent::LlmToken` arm so the turn completes with the token
///           missing from stdout.
#[test]
fn run_piped_prompt_streams_scripted_token() {
    let root = TempRoot::new("run-piped");
    let fake = FakeLlm::start(Script::Token("PIPED_TOKEN_OK"));
    seed_fake_llm_config(&root.dir, &fake.base_url());

    let out = run_bounded_with_stdin(
        run_cmd(&root),
        Some(b"piped prompt from stdin\n"),
        RUN_TIMEOUT,
        "vox run with piped prompt",
    );
    let stdout = lossy(&out.stdout);

    assert_eq!(
        out.code, 0,
        "piped run must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert_eq!(
        stdout.matches("PIPED_TOKEN_OK").count(),
        1,
        "stdout must carry the scripted token exactly once: {stdout}"
    );
}

/// PURPOSE:  `vox run` on an interactive TTY with no prompt must exit 2
///           immediately, or the CLI blocks forever waiting for input
///           (RULE-CLI-09).
/// SCENARIO: Spawn `vox run` under `script -qec` so stdin is a real pty,
///           with a temp VOX_HOME and no prompt argument.
/// SEAM:     vox run -> resolve_prompt(is_terminal) -> exit code.
/// ASSERTS:  Exit 2; the pty output names the missing prompt.
/// CLASS:    error-path
/// REQUIRES: `/usr/bin/script` (util-linux pty allocator).
/// MUTANT:   In resolve_prompt (run.rs), change the interactive-TTY
///           `return Err(2)` to `return Ok(String::new())` so the run
///           proceeds instead of exiting 2.
#[test]
fn run_tty_without_prompt_exits_two() {
    let root = TempRoot::new("run-tty");
    let mut cmd = Command::new("script");
    cmd.arg("-qec")
        .arg(format!("'{}' run", vox_bin().display()))
        .arg("/dev/null")
        .env("VOX_HOME", &root.dir)
        .env_remove("VOX_RUNTIME_DIR")
        .env_remove("VOX_MODELS_DIR");

    let out = run_bounded(cmd, Duration::from_secs(15), "vox run on a TTY");
    let combined = format!("{}{}", lossy(&out.stdout), lossy(&out.stderr));

    assert_eq!(
        out.code, 2,
        "TTY run with no prompt must exit 2, output: {combined}"
    );
    assert!(
        combined.contains("no prompt given"),
        "the run must explain the missing prompt: {combined}"
    );
}

/// PURPOSE:  Under `RUST_LOG=debug`, `--format stream-json` stdout must stay
///           machine-parseable, or every script consuming JSONL breaks on
///           log contamination (RULE-CLI-02).
/// SCENARIO: Temp VOX_HOME pointed at a fake SSE provider; run
///           `vox run --format stream-json "..."` with RUST_LOG=debug.
/// SEAM:     vox run -> Renderer::render_stream_json -> stdout, while the
///           tracing subscriber writes its debug records to stderr.
/// ASSERTS:  Exit 0; every stdout line parses as a JSON object carrying a
///           `type`; one line is the `llm_token` event with the scripted
///           token; one line is `done` with status completed; stderr
///           contains DEBUG records (so the purity check is not vacuous).
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:   In logging::init (utils/logging.rs), change the console fmt
///           layer writer from `std::io::stderr` to `std::io::stdout` so
///           every debug record contaminates stdout.
#[test]
fn run_stream_json_stdout_is_pure_json_under_debug_logs() {
    let root = TempRoot::new("run-stream-json");
    let fake = FakeLlm::start(Script::Token("STREAM_JSON_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());

    let mut cmd = run_cmd(&root);
    cmd.arg("--format")
        .arg("stream-json")
        .arg("stream probe")
        .env("RUST_LOG", "debug");
    let out = run_bounded(cmd, RUN_TIMEOUT, "vox run --format stream-json");
    let stderr = lossy(&out.stderr);

    assert_eq!(out.code, 0, "stream-json run must exit 0, stderr: {stderr}");
    let events = parse_json_lines(&lossy(&out.stdout));
    assert!(
        events.iter().any(|event| event["type"] == "llm_token"
            && event["payload"]["token"] == "STREAM_JSON_TOKEN"),
        "stdout must carry the scripted token event: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "done" && event["status"] == "completed"),
        "stdout must end in a completed done event: {events:?}"
    );
    assert!(
        stderr.contains("DEBUG"),
        "RUST_LOG=debug must actually reach stderr: {stderr}"
    );
}

/// PURPOSE:  `--format json` must emit exactly one machine-readable outcome
/// object, or JSON consumers cannot parse the run.
/// SCENARIO: Temp VOX_HOME pointed at a fake SSE provider; run
///           `vox run --format json "..."`.
/// SEAM:     vox run -> Renderer::finish(Json) -> outcome_value -> stdout.
/// ASSERTS:  Exit 0; stdout parses as one JSON object with status
///           completed, the scripted response, and a numeric session id.
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:   In outcome_value (run.rs), replace the completed status
///           `"completed"` with `"failed"` so the JSON outcome lies.
#[test]
fn run_json_format_emits_single_outcome_object() {
    let root = TempRoot::new("run-json");
    let fake = FakeLlm::start(Script::Token("JSON_FORMAT_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());

    let mut cmd = run_cmd(&root);
    cmd.arg("--format").arg("json").arg("json probe");
    let out = run_bounded(cmd, RUN_TIMEOUT, "vox run --format json");

    assert_eq!(
        out.code, 0,
        "json run must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    let outcome: Value =
        serde_json::from_slice(&out.stdout).expect("stdout must be one JSON outcome object");
    assert_eq!(outcome["status"], "completed", "outcome: {outcome}");
    assert_eq!(outcome["response"], "JSON_FORMAT_TOKEN", "outcome: {outcome}");
    assert!(
        outcome["session_id"].is_i64(),
        "outcome must carry a numeric session id: {outcome}"
    );
}

/// PURPOSE:  `--non-interactive` must resolve an `ask_user` call as skipped
///           and finish the turn, or automated runs hang forever
///           (RULE-CLI-09).
/// SCENARIO: Fake SSE provider scripts an `ask_user` tool call, then a final
///           token once the tool result returns; run
///           `vox run --non-interactive "..."`.
/// SEAM:     vox run -> QuestionPrompted -> answer_question(non_interactive)
///           -> submit_user_answer(skipped) -> ask_user resolution ->
///           second LLM pass -> stdout, exit code.
/// ASSERTS:  Exit 0 within the bound; stdout reports `[question] skipped`
///           and the after-tool token; stderr has no submission failure.
/// CLASS:    edge-case
/// REQUIRES: none.
/// MUTANT:   In answer_question (run.rs), change the non-interactive tuple
///           `(Vec::new(), true)` to `(Vec::new(), false)` so the skip is
///           submitted as an empty answer instead.
#[test]
fn run_non_interactive_skips_ask_user_and_completes() {
    let root = TempRoot::new("run-ask-user");
    let fake = FakeLlm::start(Script::AskUser {
        after_tool: "AFTER_SKIP_OK",
    });
    seed_fake_llm_config(&root.dir, &fake.base_url());

    let mut cmd = run_cmd(&root);
    cmd.arg("--non-interactive").arg("ask the user");
    let out = run_bounded(cmd, RUN_TIMEOUT, "vox run --non-interactive");
    let stdout = lossy(&out.stdout);
    let stderr = lossy(&out.stderr);

    assert_eq!(out.code, 0, "non-interactive run must exit 0: {stderr}");
    assert!(
        stdout.contains("[question] skipped"),
        "the question must resolve as skipped: {stdout}"
    );
    assert!(
        stdout.contains("AFTER_SKIP_OK"),
        "the turn must complete after the skip: {stdout}"
    );
    assert!(
        !stderr.contains("submit_user_answer failed"),
        "the skip submission must not fail: {stderr}"
    );
}
