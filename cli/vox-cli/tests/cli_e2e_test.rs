//! ============================================================================
//! cli_e2e_test.rs — `vox` CLI binary end-to-end seam
//! ============================================================================
//! Category  : E2E (Scene — real `vox` / `vox-trigger` binaries as child
//!             processes against a temp VOX_HOME)
//! Component : cli/vox-cli (main/serve/service/status/models/client),
//!             cli/vox-trigger, vox-core control server + boot gates
//! Binary    : cli_e2e_test (binaries via CARGO_BIN_EXE_vox; vox-trigger
//!             located by traced sibling search in the target dir)
//! Prereqs   : `cargo build --release -p vox-trigger` first (gate step 1)
//! Run       : cargo test -p vox-cli --test cli_e2e_test --release -- --test-threads=1
//! ============================================================================
//!
//! Serve-root recipe (ONE deterministic recipe, shared by every serve
//! seam): temp VOX_HOME with empty dummy VAD + STT files at the traced
//! `check_dictation_models` paths (health.rs:25-34 constants, existence
//! only). Traced choice over seeded-disabled settings: default settings
//! arm dictation (DEFAULT_DICTATION_ENABLED=true), so dummy files let
//! the real RULE-CLI-08 gate pass through the armed path every serve
//! seam exercises; the disabled-settings recipe would skip the gate.
//! All children run with VOX_HOME=<temp root> and VOX_RUNTIME_DIR /
//! VOX_MODELS_DIR removed, so the socket is deterministically
//! <root>/run/vox.sock (non-default root rule, RULE-ARCH-08A).

use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use vox_core::services::{
    stt::{MODEL_FILE_ASR_ENCODER, NEMOTRON_MODEL_DIR},
    vad::{MODEL_DIR_VAD, MODEL_FILE_VAD},
};

#[path = "cli_e2e/fake_llm.rs"]
mod fake_llm;
#[path = "cli_e2e/run_command.rs"]
mod run_command;
#[path = "cli_e2e/session_command.rs"]
mod session_command;

const STATUS_POLL_TIMEOUT: Duration = Duration::from_secs(10);

fn vox_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_vox"))
}

/// Locates `vox-trigger` by traced target-dir search: sibling of the
/// `vox` binary first (the gate builds it into the same target dir),
/// then ancestors of this test binary (`release/` and bare layouts).
fn trigger_bin() -> PathBuf {
    let mut candidates = Vec::new();
    if let Some(dir) = vox_bin().parent() {
        candidates.push(dir.join("vox-trigger"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            candidates.push(ancestor.join("vox-trigger"));
            candidates.push(ancestor.join("release").join("vox-trigger"));
        }
    }
    for candidate in &candidates {
        if candidate.exists() {
            return candidate.clone();
        }
    }
    panic!(
        "vox-trigger not found; searched {candidates:?} — build it first: cargo build --release -p vox-trigger"
    );
}

/// Temp VOX_HOME root; removes its tree on drop. Stands in for a user's
/// `~/.vox` without ever touching the real one.
struct TempRoot {
    dir: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("vox-cli-e2e-{}-{}-{tag}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp VOX_HOME");
        Self { dir }
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("run").join("vox.sock")
    }

    fn models(&self) -> PathBuf {
        self.dir.join("models")
    }

    fn db(&self) -> PathBuf {
        self.dir
            .join("data")
            .join("db")
            .join(vox_core::utils::paths::DB_FILENAME)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Child-process guard: kills and reaps the child on drop, including
/// panic unwind paths, so no serve process outlives a failed seam.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn take_child(&mut self) -> Child {
        self.child.take().expect("child already taken")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Service-lifecycle guard: the detached serve grandchild is not owned
/// by a Child handle, so teardown goes through the production stop RPC
/// (`vox service stop`), best-effort and panic-safe.
struct ServiceGuard {
    home: PathBuf,
}

impl Drop for ServiceGuard {
    fn drop(&mut self) {
        let mut cmd = base_command(&self.home);
        cmd.arg("service").arg("stop");
        let _ = run_bounded(cmd, Duration::from_secs(10), "service stop (guard)");
    }
}

/// Every child gets a deterministic environment: pinned VOX_HOME,
/// ambient socket/models overrides removed, no GNOME session (so the
/// serve child never shells out to gsettings), and a dummy
/// WAYLAND_DISPLAY so the CliHotkeyDriver takes its Linux no-op
/// registration arm instead of probing X11.
fn base_command(home: &Path) -> Command {
    let mut cmd = Command::new(vox_bin());
    cmd.env("VOX_HOME", home)
        .env_remove("VOX_RUNTIME_DIR")
        .env_remove("VOX_MODELS_DIR")
        .env_remove("XDG_CURRENT_DESKTOP")
        .env("WAYLAND_DISPLAY", "wayland-e2e");
    cmd
}

fn trigger_command(home: &Path) -> Command {
    let mut cmd = Command::new(trigger_bin());
    cmd.env("VOX_HOME", home)
        .env_remove("VOX_RUNTIME_DIR")
        .env_remove("VOX_MODELS_DIR");
    cmd
}

struct ProcOutput {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Spawns a short-lived child with piped streams drained on threads
/// (no pipe-fill deadlock), waits with a deadline, and kills on
/// timeout. Stands in for a bounded CLI invocation by an operator.
fn run_bounded(cmd: Command, timeout: Duration, what: &str) -> ProcOutput {
    run_bounded_with_stdin(cmd, None, timeout, what)
}

/// Same bounded invocation, optionally feeding `input` to the child's
/// stdin and closing it afterwards (the piped-stdin operator path).
fn run_bounded_with_stdin(
    mut cmd: Command,
    input: Option<&[u8]>,
    timeout: Duration,
    what: &str,
) -> ProcOutput {
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {what} failed: {e}"));
    if let Some(bytes) = input {
        let mut pipe = child.stdin.take().expect("stdin piped");
        pipe.write_all(bytes)
            .unwrap_or_else(|e| panic!("write {what} stdin failed: {e}"));
        // `pipe` drops here, closing stdin so the child reads EOF.
    }
    let mut out_pipe = child.stdout.take().expect("stdout piped");
    let mut err_pipe = child.stderr.take().expect("stderr piped");
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });
    let status = wait_bounded(&mut child, timeout, what);
    ProcOutput {
        code: status.code().unwrap_or(-1),
        stdout: out_thread.join().expect("stdout reader panicked"),
        stderr: err_thread.join().expect("stderr reader panicked"),
    }
}

fn wait_bounded(child: &mut Child, timeout: Duration, what: &str) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) => {
                assert!(
                    Instant::now() < deadline,
                    "{what} did not exit within {timeout:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("polling {what} failed: {e}"),
        }
    }
}

/// Deadline poll on a production-observable condition (never a bare
/// sleep-to-state). Panics naming the awaited condition on timeout.
fn poll_until<F: FnMut() -> bool>(timeout: Duration, what: &str, mut condition: F) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn assert_no_escape(bytes: &[u8], label: &str) {
    assert!(
        !bytes.contains(&0x1b),
        "{label} must contain zero ESC bytes, got: {:?}",
        lossy(bytes)
    );
}

/// Plants empty dummy VAD + STT files at the `check_dictation_models`
/// paths. Stands in for `vox models pull` output; the gate is
/// existence-only (health.rs:25-34).
fn plant_dummy_dictation_models(root: &TempRoot) {
    let vad_file = root.models().join(MODEL_DIR_VAD).join(MODEL_FILE_VAD);
    let stt_file = root
        .models()
        .join(NEMOTRON_MODEL_DIR)
        .join(MODEL_FILE_ASR_ENCODER);
    for file in [&vad_file, &stt_file] {
        std::fs::create_dir_all(file.parent().expect("model parent dir"))
            .expect("create dummy model dir");
        std::fs::write(file, b"").expect("plant dummy model file");
    }
}

/// Spawns a foreground `vox serve` child under the shared recipe with
/// output redirected to log files (never an undrained pipe), and
/// returns its guard once `vox status` reports the host running.
/// Stands in for an operator launching `vox serve`.
fn spawn_live_serve(root: &TempRoot, tag: &str) -> ChildGuard {
    let logs = root.dir.join("logs");
    std::fs::create_dir_all(&logs).expect("create serve logs dir");
    let stdout_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(logs.join(format!("{tag}.out.log")))
        .expect("open serve stdout log");
    let stderr_file = stdout_file.try_clone().expect("clone serve log handle");
    let mut cmd = base_command(&root.dir);
    cmd.arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));
    let child = cmd.spawn().expect("spawn vox serve");
    let guard = ChildGuard::new(child);
    wait_status_running(&root.dir);
    guard
}

fn status_output(home: &Path) -> ProcOutput {
    let mut cmd = base_command(home);
    cmd.arg("status");
    run_bounded(cmd, Duration::from_secs(10), "vox status")
}

fn wait_status_running(home: &Path) {
    poll_until(STATUS_POLL_TIMEOUT, "status: running", || {
        let out = status_output(home);
        out.code == 0 && lossy(&out.stdout).contains("status: running")
    });
}

/// PURPOSE:  Bare `vox` piped must print the banner + help with zero
///           ANSI bytes, or every script capturing its output breaks
///           on escape noise (RULE-CLI-01/02).
/// SCENARIO: Spawn `vox` with no arguments, stdout captured via pipe.
/// SEAM:     vox binary entry -> banner/help on stdout, exit code.
/// USES:     CARGO_BIN_EXE_vox; piped (non-TTY) streams.
/// ASSERTS:  Exit 0; stdout contains the ASCII banner art, the
///           headless-runtime line, and each v1.0 subcommand name
///           (serve, service, status, models); zero ESC bytes.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Force ANSI styling on the banner (`Style::render` with
///           forced color) so escapes leak into piped output.
#[test]
fn bare_vox_prints_banner_help_without_escape_bytes() {
    let root = TempRoot::new("bare");
    let out = run_bounded(base_command(&root.dir), Duration::from_secs(10), "bare vox");
    let stdout = lossy(&out.stdout);

    assert_eq!(
        out.code,
        0,
        "bare vox must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert!(
        stdout.contains("__   __"),
        "banner ASCII art must appear: {stdout}"
    );
    assert!(
        stdout.contains("headless dictation"),
        "runtime line must appear: {stdout}"
    );
    for subcommand in ["serve", "service", "status", "models"] {
        assert!(
            stdout.contains(subcommand),
            "help must name subcommand {subcommand}: {stdout}"
        );
    }
    assert_no_escape(&out.stdout, "bare vox stdout");
}

/// PURPOSE:  `NO_COLOR=1 vox --help` must be totally escape-free on
///           both streams, or NO_COLOR compliance is cosmetic only
///           (RULE-CLI-01).
/// SCENARIO: Spawn `vox --help` with NO_COLOR=1, both streams captured.
/// SEAM:     vox binary entry -> clap help + banner, exit code.
/// USES:     CARGO_BIN_EXE_vox with NO_COLOR=1 in the child env.
/// ASSERTS:  Exit 0; stdout names the usage line; zero ESC bytes in
///           stdout AND stderr combined.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Set clap `ColorChoice::Always` on the command so styling
///           ignores NO_COLOR and pipes alike.
#[test]
fn no_color_help_has_zero_escape_bytes() {
    let root = TempRoot::new("nocolor");
    let mut cmd = base_command(&root.dir);
    cmd.arg("--help").env("NO_COLOR", "1");
    let out = run_bounded(cmd, Duration::from_secs(10), "vox --help");
    let stdout = lossy(&out.stdout);

    assert_eq!(
        out.code,
        0,
        "--help must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert!(
        stdout.contains("Usage:"),
        "help must print a usage line: {stdout}"
    );
    assert_no_escape(&out.stdout, "--help stdout");
    assert_no_escape(&out.stderr, "--help stderr");
}

/// PURPOSE:  A second Exclusive host on one root must fail closed with
///           exit 3, or two hosts fight over the lock, socket, and DB
///           (RULE-ARCH-10, exit code 3).
/// SCENARIO: Recipe root with dummy models; serve #1 live (status
///           reports running); spawn serve #2 on the same root.
/// SEAM:     vox serve -> ExclusiveLockHeld boot error -> exit code.
/// USES:     shared dummy-models recipe; ChildGuard owns serve #1.
/// ASSERTS:  Serve #2 exits 3 within the bound and stderr names the
///           held lock.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Map `BootError::ExclusiveLockHeld` to exit 0 in serve::run.
#[test]
fn duplicate_serve_same_root_exits_three() {
    let root = TempRoot::new("dup");
    plant_dummy_dictation_models(&root);
    let _serve1 = spawn_live_serve(&root, "serve1");

    let mut cmd = base_command(&root.dir);
    cmd.arg("serve");
    let out = run_bounded(cmd, Duration::from_secs(15), "duplicate serve");
    let stderr = lossy(&out.stderr);

    assert_eq!(out.code, 3, "duplicate serve must exit 3, stderr: {stderr}");
    assert!(
        stderr.contains("already holds the lock"),
        "duplicate serve must name the held lock: {stderr}"
    );
}

/// PURPOSE:  Armed dictation with no model files must fail closed at
///           exit 4 with the pull hint before any lock is taken, or
///           `vox serve` idles forever unable to transcribe
///           (RULE-CLI-08).
/// SCENARIO: Fresh temp root — no model files, no settings file
///           (traced defaults arm dictation: DEFAULT_DICTATION_ENABLED
///           is true); run `vox serve`.
/// SEAM:     vox serve -> check_dictation_models gate -> exit code.
/// USES:     empty temp root; default-settings arming traced in
///           serve.rs:59-73.
/// ASSERTS:  Exit 4 within the bound; stderr contains "vox models
///           pull" and names the missing-models check.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Delete the `check_dictation_models` gate in serve::run so
///           armed serve boots anyway (bounded run then times out).
#[test]
fn serve_missing_models_exits_four_with_pull_hint() {
    let root = TempRoot::new("missing-models");

    let mut cmd = base_command(&root.dir);
    cmd.arg("serve");
    let out = run_bounded(cmd, Duration::from_secs(15), "serve without models");
    let stderr = lossy(&out.stderr);

    assert_eq!(
        out.code, 4,
        "missing-models serve must exit 4, stderr: {stderr}"
    );
    assert!(
        stderr.contains("vox models pull"),
        "stderr must carry the pull hint: {stderr}"
    );
    assert!(
        stderr.contains("dictation models missing"),
        "stderr must name the missing-models check: {stderr}"
    );
}

/// PURPOSE:  The detached service lifecycle must round-trip honestly:
///           start only succeeds once the host answers, stop leaves
///           no socket, and status reflects both states.
/// SCENARIO: Recipe root; `service start`, `status`, `service stop`,
///           `status` again, all as child vox processes.
/// SEAM:     vox service -> detached serve child -> vox.sock ->
///           shutdown RPC teardown.
/// USES:     shared dummy-models recipe; ServiceGuard stops the host
///           on panic paths.
/// ASSERTS:  Start exits 0 announcing ready; live status exits 0 with
///           "status: running" and no stopped line; stop exits 0 and
///           the socket path disappears; final status exits 0 with
///           "status: stopped".
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Return 0 from `service start` immediately after spawn
///           without the readiness poll, swallowing early child exits.
#[test]
fn service_lifecycle_start_status_stop_leaves_host_stopped() {
    let root = TempRoot::new("service");
    plant_dummy_dictation_models(&root);
    let _guard = ServiceGuard {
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
    assert!(
        lossy(&started.stdout).contains("running (ready)"),
        "service start must announce ready only after the host answers: {}",
        lossy(&started.stdout)
    );

    let live = status_output(&root.dir);
    let live_stdout = lossy(&live.stdout);
    assert_eq!(
        live.code,
        0,
        "live status must exit 0, stderr: {}",
        lossy(&live.stderr)
    );
    assert!(
        live_stdout.contains("status: running"),
        "live status must report running: {live_stdout}"
    );
    assert!(
        !live_stdout.contains("status: stopped"),
        "live status must not report stopped: {live_stdout}"
    );

    let mut stop = base_command(&root.dir);
    stop.arg("service").arg("stop");
    let stopped = run_bounded(stop, Duration::from_secs(15), "service stop");
    assert_eq!(
        stopped.code,
        0,
        "service stop must exit 0, stderr: {}",
        lossy(&stopped.stderr)
    );

    poll_until(
        Duration::from_secs(5),
        "socket unlinked after service stop",
        || !root.socket().exists(),
    );

    let after = status_output(&root.dir);
    assert_eq!(
        after.code,
        0,
        "post-stop status must exit 0, stderr: {}",
        lossy(&after.stderr)
    );
    assert!(
        lossy(&after.stdout).contains("status: stopped"),
        "post-stop status must report stopped: {}",
        lossy(&after.stdout)
    );
}

/// PURPOSE:  Status against a root that never served must report
///           stopped (exit 0), or operators cannot distinguish a dead
///           host from a broken query.
/// SCENARIO: Fresh temp root, no serve ever started; run `vox status`.
/// SEAM:     vox status -> snapshot_query failure arm -> stopped +
///           model-health lines.
/// USES:     empty temp root.
/// ASSERTS:  Exit 0; stdout contains "status: stopped" and the
///           dictation-models health line naming the missing models.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Invert the status match arms so a failed snapshot query
///           prints "status: running".
#[test]
fn status_on_never_served_root_reports_stopped() {
    let root = TempRoot::new("never-served");

    let out = status_output(&root.dir);
    let stdout = lossy(&out.stdout);

    assert_eq!(
        out.code,
        0,
        "never-served status must exit 0, stderr: {}",
        lossy(&out.stderr)
    );
    assert!(
        stdout.contains("status: stopped"),
        "status must report stopped: {stdout}"
    );
    assert!(
        stdout.contains("dictation_models: missing VAD and STT models"),
        "status must report the missing-models health line: {stdout}"
    );
}

/// PURPOSE:  `vox models list` on a root without a manifest must not
///           crash the CLI; with a seeded manifest it prints the
///           catalog line and exits 0.
/// SCENARIO: Temp root seeded with a one-group `models_manifest.json`
///           at the traced catalog path (models/<manifest>, read by
///           commands/catalog.rs:50-58; an unseeded root instead takes
///           the NotFound arm there); run `vox models list`.
/// SEAM:     vox models list -> Client boot -> get_model_catalog ->
///           catalog lines on stdout.
/// USES:     seeded minimal manifest (empty files list reads as
///           installed per models.rs:98-99).
/// ASSERTS:  Exit 0; stdout contains the seeded group id and the
///           "installed" label; neither stream contains "panicked".
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Make `get_model_catalog` always return the NotFound error
///           (ignore the on-disk manifest), so list exits 1.
#[test]
fn models_list_on_seeded_root_prints_catalog_line() {
    let root = TempRoot::new("models-list");
    let manifest = root.models().join("models_manifest.json");
    std::fs::create_dir_all(manifest.parent().expect("models dir")).expect("create models dir");
    std::fs::write(
        &manifest,
        r#"{"models_version":"e2e","release_notes":null,"total_size_bytes":0,"model_groups":[{"id":"e2e-probe-group","name":"E2E Probe","category":"vad","version":"0","required":true,"files":[]}]}"#,
    )
    .expect("seed manifest");

    let mut cmd = base_command(&root.dir);
    cmd.arg("models").arg("list");
    let out = run_bounded(cmd, Duration::from_secs(30), "models list");
    let stdout = lossy(&out.stdout);
    let stderr = lossy(&out.stderr);

    assert_eq!(out.code, 0, "models list must exit 0, stderr: {stderr}");
    assert!(
        stdout.contains("e2e-probe-group"),
        "catalog line must name the seeded group: {stdout}"
    );
    assert!(
        stdout.contains("installed"),
        "catalog line must carry the installed label: {stdout}"
    );
    assert!(
        !stdout.contains("panicked") && !stderr.contains("panicked"),
        "models list must not panic: stdout={stdout} stderr={stderr}"
    );
}

/// PURPOSE:  The shutdown RPC must tear the serve child down cleanly:
///           ok reply, exit 0, socket unlinked (RULE-CLI-11).
/// SCENARIO: Recipe root, live serve child; send one shutdown
///           JSON line to vox.sock over a raw UnixStream.
/// SEAM:     vox.sock shutdown arm -> serve wait loop -> runtime
///           teardown -> child exit + unlink.
/// USES:     shared dummy-models recipe; ChildGuard owns the child.
/// ASSERTS:  The reply line contains `"ok":true`; the child exits 0
///           within 10 s; the socket path no longer exists.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Delete `shutdown_signal.notify_one();` in
///           `handle_connection` (core/control.rs) so the RPC acks but
///           serve never exits.
#[test]
fn shutdown_rpc_stops_serve_child_and_unlinks_socket() {
    let root = TempRoot::new("shutdown-rpc");
    plant_dummy_dictation_models(&root);
    let mut serve = spawn_live_serve(&root, "shutdown");

    let mut stream = UnixStream::connect(root.socket()).expect("connect to control socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("set write timeout");
    stream
        .write_all(b"{\"id\":\"e2e-shutdown\",\"command\":\"shutdown\",\"args\":{}}\n")
        .expect("send shutdown line");
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply).expect("read shutdown reply");
    assert!(
        reply.contains("\"ok\":true"),
        "shutdown reply must be ok:true: {reply}"
    );

    let mut child = serve.take_child();
    let status = wait_bounded(
        &mut child,
        Duration::from_secs(10),
        "serve child after shutdown RPC",
    );
    assert_eq!(
        status.code(),
        Some(0),
        "serve child must exit 0 after shutdown RPC"
    );

    poll_until(
        Duration::from_secs(5),
        "socket unlinked after child exit",
        || !root.socket().exists(),
    );
}

/// PURPOSE:  `vox-trigger toggle` must round-trip spawn-to-exit under
///           15 ms against a live host, or the Wayland shortcut feels
///           broken (RULE-CLI-06). Every sample is asserted; the
///           distribution is recorded for the report channel.
/// SCENARIO: Recipe root, live serve; 3 warm-up toggles (exit asserted,
///           latency ignored), then 20 measured toggles, each timed
///           from spawn to exit.
/// SEAM:     vox-trigger binary -> vox.sock hotkey arm -> ack -> exit.
/// USES:     traced sibling search for vox-trigger; shared recipe.
/// ASSERTS:  Every measured sample exits 0 and is < 15 ms; the failure
///           message (and a report file in the OS temp dir) carries
///           all 20 samples so machine noise is visible, never hidden.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Insert `std::thread::sleep(Duration::from_millis(20));`
///           immediately before the `ExitCode::from(0)` return in
///           vox-trigger's `main` Ok(true) arm — every sample then
///           exceeds the 15 ms budget.
#[test]
fn trigger_toggle_round_trips_under_15ms_every_sample() {
    let root = TempRoot::new("latency");
    plant_dummy_dictation_models(&root);
    let _serve = spawn_live_serve(&root, "latency");

    let run_trigger = |what: &str| -> Duration {
        let mut cmd = trigger_command(&root.dir);
        cmd.arg("toggle");
        let started = Instant::now();
        let mut child = cmd
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {what} failed: {e}"));
        let status = wait_bounded(&mut child, Duration::from_secs(5), what);
        let elapsed = started.elapsed();
        assert_eq!(status.code(), Some(0), "{what} must exit 0");
        elapsed
    };

    for _ in 0..3 {
        let _ = run_trigger("warm-up vox-trigger toggle");
    }

    let mut samples = Vec::new();
    for _ in 0..20 {
        samples.push(run_trigger("measured vox-trigger toggle"));
    }

    // Report channel: the gate command discards captured test output on
    // success, so the distribution is also written aside for the
    // operator report (removed by the operator after reading).
    let report_path =
        std::env::temp_dir().join(format!("vox-cli-e2e-latency-{}.txt", std::process::id()));
    let listing = samples
        .iter()
        .map(|s| format!("{:.3}", s.as_secs_f64() * 1000.0))
        .collect::<Vec<_>>()
        .join("\n");
    let _ = std::fs::write(&report_path, format!("{listing}\n"));

    let offenders: Vec<String> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| **s >= Duration::from_millis(15))
        .map(|(i, s)| format!("#{i}={:.3}ms", s.as_secs_f64() * 1000.0))
        .collect();
    assert!(
        offenders.is_empty(),
        "every vox-trigger sample must be <15ms; offenders: {}; all samples(ms): {}",
        offenders.join(", "),
        listing.replace('\n', ", ")
    );
}
