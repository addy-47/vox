//! `vox session` subtests: list/show/delete over sessions seeded through
//! the real `vox run` turn path (fake loopback provider), asserting the
//! CLI's observable stdout, exit codes, and persisted rows.

use std::time::Duration;

use serde_json::Value;

use vox_core::persistence::VoxDb;

use super::{
    assert_no_escape, base_command,
    fake_llm::{seed_fake_llm_config, FakeLlm, Script},
    lossy, run_bounded, ProcOutput, TempRoot,
};

const SESSION_TIMEOUT: Duration = Duration::from_secs(60);

/// Seeds one session with one completed turn through the real `vox run`
/// path and returns the persisted session id.
fn seed_session(root: &TempRoot, prompt: &str) -> i64 {
    let mut cmd = base_command(&root.dir);
    cmd.arg("run").arg("--format").arg("json").arg(prompt);
    let out = run_bounded(cmd, SESSION_TIMEOUT, "seed vox run turn");
    assert_eq!(
        out.code, 0,
        "seed run must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    let outcome: Value =
        serde_json::from_slice(&out.stdout).expect("seed run stdout must be one JSON outcome");
    outcome["session_id"]
        .as_i64()
        .expect("seed outcome must carry a session id")
}

fn session_cmd(root: &TempRoot, args: &[&str]) -> ProcOutput {
    let mut cmd = base_command(&root.dir);
    cmd.arg("session").args(args);
    run_bounded(cmd, SESSION_TIMEOUT, "vox session")
}

/// Reads the persisted turn rows for one session through the production
/// Turso persistence API (independent of the CLI's own filtering).
fn turns_in_db(root: &TempRoot, session_id: i64) -> usize {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build turso runtime");
    runtime.block_on(async {
        let db = VoxDb::open(root.db()).await.expect("open temp vox.db");
        let conn = db.connect().expect("connect temp vox.db");
        vox_core::persistence::sessions::fetch_turns(&conn, session_id)
            .await
            .expect("fetch persisted turns")
            .len()
    })
}

/// PURPOSE:  `vox session list` must render every active persisted session in
///           the text table, or users cannot discover sessions to show or
///           delete.
/// SCENARIO: Temp VOX_HOME seeded with two sessions (one turn each) through
///           `vox run`; run `vox session list`.
/// SEAM:     vox session list -> Client boot -> get_sessions gateway ->
///           print_session_list -> stdout, exit code.
/// ASSERTS:  Exit 0; stdout contains both seeded ids; zero ESC bytes.
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:   In print_session_list (session.rs), delete the per-session
///           `anstream::println!` so the table prints no rows.
#[test]
fn session_list_text_prints_seeded_sessions() {
    let root = TempRoot::new("session-list-text");
    let fake = FakeLlm::start(Script::Token("SEED_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());
    let first = seed_session(&root, "first seeded prompt");
    let second = seed_session(&root, "second seeded prompt");

    let out = session_cmd(&root, &["list"]);
    let stdout = lossy(&out.stdout);

    assert_eq!(
        out.code, 0,
        "session list must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    for id in [first, second] {
        assert!(
            stdout.contains(&id.to_string()),
            "list must name session {id}: {stdout}"
        );
    }
    assert_no_escape(&out.stdout, "session list stdout");
}

/// PURPOSE:  `vox session list --format json` must be machine-parseable and
///           carry every active session, or eval scripts cannot consume it.
/// SCENARIO: Temp VOX_HOME seeded with two sessions; run
///           `vox session list --format json`.
/// SEAM:     vox session list -> get_sessions gateway -> print_json -> stdout.
/// ASSERTS:  Exit 0; stdout parses; the sessions array has exactly the two
///           seeded ids.
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:   In session::list (session.rs), print `json!({})` instead of
///           `json!({ "sessions": sessions })` so the payload drops every row.
#[test]
fn session_list_json_parses_with_seeded_ids() {
    let root = TempRoot::new("session-list-json");
    let fake = FakeLlm::start(Script::Token("SEED_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());
    let first = seed_session(&root, "alpha seeded prompt");
    let second = seed_session(&root, "beta seeded prompt");

    let out = session_cmd(&root, &["list", "--format", "json"]);
    assert_eq!(
        out.code, 0,
        "session list json must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    let payload: Value =
        serde_json::from_slice(&out.stdout).expect("session list json must parse");
    let sessions = payload["sessions"]
        .as_array()
        .expect("payload must carry a sessions array");
    assert_eq!(sessions.len(), 2, "payload: {payload}");
    let ids: Vec<i64> = sessions.iter().filter_map(|s| s["id"].as_i64()).collect();
    assert!(
        ids.contains(&first) && ids.contains(&second),
        "json must carry both seeded ids {first},{second}: {ids:?}"
    );
}

/// PURPOSE:  `vox session show <id>` must print the session metadata and its
///           persisted turns, or the command cannot inspect a session.
/// SCENARIO: Temp VOX_HOME seeded with one session+turn; run
///           `vox session show <id>`.
/// SEAM:     vox session show -> get_sessions + get_turns gateway ->
///           print_session_detail -> stdout.
/// ASSERTS:  Exit 0; stdout has the `# session <id>` header, `turns: 1`,
///           `## turn 1`, the seeded user text, and the scripted assistant
///           text.
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:   In print_session_detail (session.rs), change the assistant row
///           lookup from `assistant_text` to `assistant_response` so the
///           assistant line is always empty.
#[test]
fn session_show_prints_session_and_turns() {
    let root = TempRoot::new("session-show");
    let fake = FakeLlm::start(Script::Token("SEED_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());
    let id = seed_session(&root, "show this turn");

    let out = session_cmd(&root, &["show", &id.to_string()]);
    let stdout = lossy(&out.stdout);

    assert_eq!(
        out.code, 0,
        "session show must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert!(
        stdout.contains(&format!("# session {id}:")),
        "show must print the session header: {stdout}"
    );
    assert!(
        stdout.contains("turns: 1"),
        "show must print the turn count: {stdout}"
    );
    assert!(
        stdout.contains("## turn 1"),
        "show must print the turn block: {stdout}"
    );
    assert!(
        stdout.contains("user: show this turn"),
        "show must print the persisted user text: {stdout}"
    );
    assert!(
        stdout.contains("assistant: SEED_TOKEN"),
        "show must print the persisted assistant text: {stdout}"
    );
}

/// PURPOSE:  `vox session show` for an unknown id must fail cleanly (exit 1,
///           empty stdout), or scripts cannot distinguish a miss from data.
/// SCENARIO: Fresh temp VOX_HOME; run `vox session show 987654321`.
/// SEAM:     vox session show -> find_session miss -> report_failure ->
///           stderr, exit code.
/// ASSERTS:  Exit 1; stdout is empty; stderr names the missing session.
/// CLASS:    error-path
/// REQUIRES: none.
/// MUTANT:   In find_session (session.rs), delete the id equality filter so
///           any session matches the requested id.
#[test]
fn session_show_unknown_id_exits_one_with_empty_stdout() {
    let root = TempRoot::new("session-show-missing");
    let out = session_cmd(&root, &["show", "987654321"]);
    let stderr = lossy(&out.stderr);

    assert_eq!(out.code, 1, "unknown id must exit 1, stderr: {stderr}");
    assert!(
        out.stdout.is_empty(),
        "stdout must stay empty on failure: {}",
        lossy(&out.stdout)
    );
    assert!(
        stderr.contains("not found"),
        "stderr must name the missing session: {stderr}"
    );
}

/// PURPOSE:  A default (soft) delete must hide the row from the CLI while
///           keeping its turns, or history is destroyed without `--hard`.
/// SCENARIO: Temp VOX_HOME seeded with one session+turn; run
///           `vox session delete <id>`, then list/show, then read the DB.
/// SEAM:     vox session delete -> delete_session(hard=false) ->
///           deleted_at filter in get_sessions, turns retained.
/// ASSERTS:  Delete exits 0 naming the soft mode; list omits the id; show
///           exits 1 with empty stdout; the turn row still exists.
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:  In delete_session (commands/persistence.rs), change
///          `hard.unwrap_or(false)` to `true` so a soft delete purges turns.
#[test]
fn session_delete_soft_hides_row_and_keeps_turns() {
    let root = TempRoot::new("session-delete-soft");
    let fake = FakeLlm::start(Script::Token("SEED_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());
    let id = seed_session(&root, "soft delete me");
    assert_eq!(turns_in_db(&root, id), 1, "seed must persist one turn");

    let out = session_cmd(&root, &["delete", &id.to_string()]);
    assert_eq!(
        out.code, 0,
        "soft delete must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert!(
        lossy(&out.stdout).contains(&format!("deleted session {id} (soft)")),
        "delete must name the soft mode: {}",
        lossy(&out.stdout)
    );

    let list = session_cmd(&root, &["list"]);
    assert!(
        !lossy(&list.stdout).contains(&id.to_string()),
        "soft-deleted row must vanish from list: {}",
        lossy(&list.stdout)
    );

    let show = session_cmd(&root, &["show", &id.to_string()]);
    assert_eq!(show.code, 1, "soft-deleted show must exit 1");
    assert!(show.stdout.is_empty(), "soft-deleted show stdout must be empty");

    assert_eq!(
        turns_in_db(&root, id),
        1,
        "soft delete must keep the turn rows"
    );
}

/// PURPOSE:  `--hard` delete must purge the session row and cascade its
///           turns, or deleted sessions leak storage forever.
/// SCENARIO: Temp VOX_HOME seeded with one session+turn; run
///           `vox session delete --hard <id>`, then list/show, then read DB.
/// SEAM:     vox session delete --hard -> delete_session(hard=true) with
///           foreign-key connection -> cascade.
/// ASSERTS:  Delete exits 0 naming the hard mode; list omits the id; show
///           exits 1; zero turn rows remain.
/// CLASS:    contract
/// REQUIRES: none.
/// MUTANT:  In delete_session (commands/persistence.rs), replace
///          `state.db.connect_with_foreign_keys()` with `state.db.connect()`
///          so the hard delete leaves orphaned turns.
#[test]
fn session_delete_hard_purges_row_and_turns() {
    let root = TempRoot::new("session-delete-hard");
    let fake = FakeLlm::start(Script::Token("SEED_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());
    let id = seed_session(&root, "hard delete me");
    assert_eq!(turns_in_db(&root, id), 1, "seed must persist one turn");

    let out = session_cmd(&root, &["delete", "--hard", &id.to_string()]);
    assert_eq!(
        out.code, 0,
        "hard delete must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert!(
        lossy(&out.stdout).contains(&format!("deleted session {id} (hard)")),
        "delete must name the hard mode: {}",
        lossy(&out.stdout)
    );

    let list = session_cmd(&root, &["list"]);
    assert!(
        !lossy(&list.stdout).contains(&id.to_string()),
        "hard-deleted row must vanish from list: {}",
        lossy(&list.stdout)
    );

    let show = session_cmd(&root, &["show", &id.to_string()]);
    assert_eq!(show.code, 1, "hard-deleted show must exit 1");

    assert_eq!(
        turns_in_db(&root, id),
        0,
        "hard delete must purge the turn rows"
    );
}

/// PURPOSE:  `vox session list|show|delete` must work concurrently while a
///           live Exclusive host holds `vox.db`, because Turso 0.9 MVCC locks
///           the database file per OS process.
/// SCENARIO: Seed one session+turn via `vox run`, start `vox service start`
///           with dummy dictation models, then run `list`, `show`, and `delete`
///           against the running host.
/// SEAM:     vox session -> vox.sock (get_sessions/get_turns/delete_session) ->
///           CommandGateway on host's single VoxDb.
/// ASSERTS:  All three exit 0 without Turso locking errors; list returns the
///           seeded id before delete and omits it after delete; show includes
///           the seeded turn.
/// CLASS:    regression
/// REQUIRES: none.
/// MUTANT:   Skip the `vox.sock` probe in `session::run_with_fallback` so CLI
///           always boots locally and hits `Locking error: Failed locking file`.
#[test]
fn session_list_show_delete_succeed_while_serve_holds_db() {
    let root = TempRoot::new("session-live-sock");
    let fake = FakeLlm::start(Script::Token("LIVE_SOCK_TOKEN"));
    seed_fake_llm_config(&root.dir, &fake.base_url());
    let id = seed_session(&root, "live socket prompt");

    super::plant_dummy_dictation_models(&root);
    let _guard = super::ServiceGuard {
        home: root.dir.clone(),
    };
    let mut start = base_command(&root.dir);
    start.arg("service").arg("start");
    let started = run_bounded(start, Duration::from_secs(15), "service start");
    assert_eq!(
        started.code,
        0,
        "service start must exit 0, stderr: {}",
        lossy(&started.stderr)
    );

    let list_before = session_cmd(&root, &["list", "--format", "json"]);
    assert_eq!(
        list_before.code,
        0,
        "live session list must exit 0, stderr: {}",
        lossy(&list_before.stderr)
    );
    let parsed_before: Value =
        serde_json::from_slice(&list_before.stdout).expect("list json must parse");
    let ids_before: Vec<i64> = parsed_before["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .filter_map(|s| s["id"].as_i64())
        .collect();
    assert!(
        ids_before.contains(&id),
        "live session list must contain {id}: {ids_before:?}"
    );

    let show = session_cmd(&root, &["show", &id.to_string(), "--format", "json"]);
    assert_eq!(
        show.code,
        0,
        "live session show must exit 0, stderr: {}",
        lossy(&show.stderr)
    );
    let parsed_show: Value = serde_json::from_slice(&show.stdout).expect("show json must parse");
    assert_eq!(parsed_show["turns"].as_array().map(Vec::len), Some(1));

    let delete = session_cmd(&root, &["delete", &id.to_string(), "--format", "json"]);
    assert_eq!(
        delete.code,
        0,
        "live session delete must exit 0, stderr: {}",
        lossy(&delete.stderr)
    );

    let list_after = session_cmd(&root, &["list", "--format", "json"]);
    assert_eq!(
        list_after.code,
        0,
        "post-delete live session list must exit 0, stderr: {}",
        lossy(&list_after.stderr)
    );
    let parsed_after: Value =
        serde_json::from_slice(&list_after.stdout).expect("post-delete list json must parse");
    let ids_after: Vec<i64> = parsed_after["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .filter_map(|s| s["id"].as_i64())
        .collect();
    assert!(
        !ids_after.contains(&id),
        "deleted session {id} must vanish from live list: {ids_after:?}"
    );
}
